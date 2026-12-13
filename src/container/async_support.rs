//! 非同期 Provider の入口は read → mount → rebuild → start_async。
//! ここで Loading を返し、以降は poll_async が要求の処理と結果の反映を担う。

use alloc::{boxed::Box, rc::Rc, vec::Vec};
use core::task::Context;

use crate::{
    async_runtime::{
        AsyncJob, AsyncPollReport, AsyncRef, AsyncSource, AsyncUpdate, AsyncUpdatesSender,
        AsyncValue, Inbox, JobEvent,
    },
    dependency::edge::DependencyEdge,
    element::{AsyncNotifierElement, ProviderElement},
    lifecycle::LifecycleScope,
    notifier::{AsyncNotifier, AsyncNotifierContext},
    provider::{
        AsyncNotifierProvider, Family, FutureProvider, ProviderBase, ProviderId, ReadableProvider,
        StreamProvider,
    },
    reference::build_context::BuildFrame,
    scheduler::RefreshFailure,
};

use super::{ContainerError, ProviderContainer, ProviderPointer};

// mount は定義、状態の保存先、再計算関数を結び付ける。再読込で Job を増やさない。
impl ProviderContainer {
    pub(crate) fn mount_future<T: PartialEq + 'static, E: PartialEq + 'static>(
        &mut self,
        provider: &'static FutureProvider<T, E>,
    ) {
        self.pointer_manager.upsert_with(provider.id(), || {
            ProviderPointer::from_parts(
                provider,
                ProviderElement::new(provider),
                Self::rebuild_future::<T, E>,
            )
        });
    }

    pub(crate) fn mount_stream<T: PartialEq + 'static, E: PartialEq + 'static>(
        &mut self,
        provider: &'static StreamProvider<T, E>,
    ) {
        self.pointer_manager.upsert_with(provider.id(), || {
            ProviderPointer::from_parts(
                provider,
                ProviderElement::new(provider),
                Self::rebuild_stream::<T, E>,
            )
        });
    }

    pub(crate) fn mount_async_notifier<N: AsyncNotifier>(
        &mut self,
        provider: &'static AsyncNotifierProvider<N>,
    ) {
        self.pointer_manager.upsert_with(provider.id(), || {
            ProviderPointer::from_parts(
                provider,
                AsyncNotifierElement::new(provider),
                Self::rebuild_async_notifier::<N>,
            )
        });
    }

    fn async_definition<P: ProviderBase>(
        &self,
        id: ProviderId,
    ) -> Result<&'static P, ContainerError> {
        self.pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?
            .definition::<P>()
            .ok_or(ContainerError::TypeMismatch)
    }

    fn rebuild_future<T: PartialEq + 'static, E: PartialEq + 'static>(
        &mut self,
        id: ProviderId,
        _frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        let provider = self.async_definition::<FutureProvider<T, E>>(id)?;
        let (ref_, inbox) = AsyncRef::new();
        self.start_async(id, inbox, AsyncSource::Future(provider.create(ref_)), true)
    }

    fn rebuild_stream<T: PartialEq + 'static, E: PartialEq + 'static>(
        &mut self,
        id: ProviderId,
        _frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        let provider = self.async_definition::<StreamProvider<T, E>>(id)?;
        let (ref_, inbox) = AsyncRef::new();
        self.start_async(id, inbox, AsyncSource::Stream(provider.create(ref_)), true)
    }

    fn async_notifier_element_mut<N: AsyncNotifier>(
        &mut self,
        id: ProviderId,
    ) -> Result<&mut AsyncNotifierElement<N>, ContainerError> {
        self.pointer_manager
            .get_mut(id)
            .ok_or(ContainerError::MissingState)?
            .async_notifier_element_mut::<N>()
            .ok_or(ContainerError::TypeMismatch)
    }

    fn rebuild_async_notifier<N: AsyncNotifier>(
        &mut self,
        id: ProviderId,
        _frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        let provider = self.async_definition::<AsyncNotifierProvider<N>>(id)?;
        let (ref_, inbox) = AsyncRef::new();
        // build が返す処理は 'static。Notifier 本体は Element に置いたまま再利用できる。
        let element = self.async_notifier_element_mut::<N>(id)?;
        let notifier = element
            .notifier
            .get_or_insert_with(|| provider.create_notifier());
        let source = notifier.build(ref_);
        self.start_async(id, inbox, source, true)
    }

    fn start_async<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        inbox: Inbox,
        source: AsyncSource<T, E>,
        reset_dependencies: bool,
    ) -> Result<(), ContainerError> {
        let generation = self.async_runtime.allocate_generation()?;
        let start_revision = self.async_runtime.current_revision();
        let mut job = AsyncJob::new(generation, start_revision, inbox, source);

        if reset_dependencies {
            // 次の watch より先に flush しても、直前の依存先を再利用できるようにする。
            // item を返した Stream が再 build するときは、実際に watch した依存先を引き継ぐ。
            if let Some(mut previous_job) = self
                .async_runtime
                .take_job(id)
                .filter(|job| !job.has_yielded_item)
            {
                job.restart_dependencies = core::mem::take(&mut previous_job.restart_dependencies);
            }
            job.restart_dependencies
                .extend(self.dependency_graph.dependencies_of(id));
        }

        // 古い Job が使うリソースは、Job 自体を停止してから Scope で解放する。
        self.remove_async_watch_subscriptions(id);
        self.async_runtime.cancel_job(id);
        if reset_dependencies || self.lifecycle.scope_mut(id).is_none() {
            self.lifecycle.end_scope(id);
            self.lifecycle.install_scope(id, LifecycleScope::new());
        }

        // build は watch を一から集め直す。追加操作は既存の watch を引き継ぐ。
        let dependencies = reset_dependencies.then(Default::default);
        self.commit_async_value(id, AsyncValue::<T, E>::Loading, dependencies, generation)?;
        self.async_runtime.install(id, job);
        Ok(())
    }
}

impl ProviderContainer {
    // AsyncRef の要求を処理する間だけ、要求元を親とする同期の呼び出し履歴を作る。
    pub(crate) fn async_read<P>(
        &mut self,
        owner: ProviderId,
        generation: u64,
        provider: &'static P,
        watch: bool,
    ) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.async_read_dependency(
            owner,
            generation,
            provider.id(),
            watch,
            |container, frame| container.read_with_parent(provider, frame),
        )
    }

    /// Registers a replaying state listener without adding a dependency edge.
    /// The reader's job start revision is used so delayed calls still receive
    /// the source states that were published before the watch request ran.
    pub(crate) fn async_register_watch_updates<P>(
        &mut self,
        owner: ProviderId,
        generation: u64,
        provider: &'static P,
        sender: AsyncUpdatesSender<P::State>,
        active: alloc::rc::Weak<core::cell::Cell<bool>>,
    ) -> Result<(), ContainerError>
    where
        P: ReadableProvider,
        P::State: 'static,
    {
        self.check_async_generation(owner, generation)?;
        if owner == provider.id() {
            return Err(ContainerError::CircularDependency(owner));
        }
        let started_at = self.async_runtime.job_start_revision(owner, generation)?;

        self.ensure_initialized(provider, None)?;
        self.check_async_generation(owner, generation)?;

        let current = self
            .pointer_manager
            .get(provider.id())
            .ok_or(ContainerError::MissingState)?
            .typed::<P::State>()
            .ok_or(ContainerError::TypeMismatch)?
            .shared_cached()
            .ok_or(ContainerError::MissingState)?;
        let current_erased: Rc<dyn core::any::Any> = current;
        let states = self
            .async_runtime
            .replay_states(provider.id(), started_at, current_erased)
            .into_iter()
            .map(|(revision, source_generation, state)| {
                let state =
                    Rc::downcast::<P::State>(state).map_err(|_| ContainerError::TypeMismatch)?;
                Ok(AsyncUpdate {
                    revision,
                    generation: source_generation,
                    state,
                })
            })
            .collect::<Result<Vec<_>, ContainerError>>()?;
        for state in states {
            sender.push(state);
        }

        let live_sender = sender.clone();
        let subscription = self.listen_shared(provider, move |_, next, revision| {
            let (revision, source_generation) = revision.unwrap_or((0, 0));
            live_sender.push(AsyncUpdate {
                revision,
                generation: source_generation,
                state: next,
            });
        })?;
        self.async_runtime.own_watch_subscription(
            owner,
            generation,
            subscription,
            active,
            Box::new({
                let close_sender = sender.clone();
                move || close_sender.close()
            }),
        );
        sender.complete_setup();
        Ok(())
    }

    pub(crate) fn remove_async_watch_subscriptions(&mut self, owner: ProviderId) {
        for subscription in self.async_runtime.take_watch_subscriptions(owner) {
            self.unsubscribe(&subscription);
        }
    }

    pub(crate) fn cleanup_inactive_async_watch_subscriptions(&mut self) {
        for subscription in self.async_runtime.take_inactive_watch_subscriptions() {
            self.unsubscribe(&subscription);
        }
    }

    pub(crate) fn finish_async_job(&mut self, id: ProviderId, generation: u64) {
        self.remove_async_watch_subscriptions(id);
        self.async_runtime.finish_job(id, generation);
    }

    pub(crate) fn async_family_read<A, T>(
        &mut self,
        owner: ProviderId,
        generation: u64,
        family: &'static Family<A, T>,
        argument: &A,
        watch: bool,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.check_async_generation(owner, generation)?;
        let dependency = self.mount_family(family, argument)?;
        self.async_read_dependency(owner, generation, dependency, watch, |container, frame| {
            container.ensure_by_id(dependency, Some(frame))?;
            container.cached_state::<T>(dependency).cloned()
        })
    }

    fn async_read_dependency<T>(
        &mut self,
        owner: ProviderId,
        generation: u64,
        dependency: ProviderId,
        watch: bool,
        read: impl FnOnce(&mut Self, &BuildFrame<'_>) -> Result<T, ContainerError>,
    ) -> Result<T, ContainerError> {
        self.check_async_generation(owner, generation)?;
        if owner == dependency || (watch && self.dependency_graph.reaches(dependency, owner)) {
            return Err(ContainerError::CircularDependency(owner));
        }

        let frame = BuildFrame::new(owner, None);
        let value = read(self, &frame)?;

        // 読み取り中の再計算で世代や依存関係が変わる場合がある。
        self.check_async_generation(owner, generation)?;
        if watch {
            if self.dependency_graph.reaches(dependency, owner) {
                return Err(ContainerError::CircularDependency(owner));
            }
            // 次の await で停止している間も、この値の変更で再起動できるようにする。
            self.dependency_graph
                .add_edge(DependencyEdge::new(owner, dependency));
            self.async_runtime.confirm_dependency(owner, dependency);
        }
        Ok(value)
    }

    pub(crate) fn async_scope_mut(
        &mut self,
        id: ProviderId,
        generation: u64,
    ) -> Result<&mut LifecycleScope, ContainerError> {
        self.check_async_generation(id, generation)?;
        self.lifecycle
            .scope_mut(id)
            .ok_or(ContainerError::MissingState)
    }

    fn check_async_generation(
        &self,
        id: ProviderId,
        generation: u64,
    ) -> Result<(), ContainerError> {
        if self.async_runtime.is_current(id, generation) {
            Ok(())
        } else {
            Err(ContainerError::StaleGeneration(id))
        }
    }

    fn validate_async_job(
        &mut self,
        id: ProviderId,
        generation: u64,
    ) -> Result<bool, ContainerError> {
        if !self.async_runtime.is_current(id, generation) {
            return Ok(false);
        }
        // 同じ一巡の中で先に処理した Job が依存先を更新している可能性がある。
        self.ensure_by_id(id, None)?;
        Ok(self.async_runtime.is_current(id, generation))
    }

    // 要求を処理できたら、同じ一巡で Future に応答を渡す。
    fn prepare_async_job(
        &mut self,
        id: ProviderId,
        generation: u64,
    ) -> Result<bool, ContainerError> {
        if !self.validate_async_job(id, generation)? {
            return Ok(false);
        }
        // 要求が Container を使う前に RefCell の可変借用を終了する。
        let Some(job) = self.async_runtime.job(id) else {
            return Ok(false);
        };
        let requests = core::mem::take(&mut *job.inbox.borrow_mut());
        if requests.is_empty() {
            return Ok(true);
        }
        for request in requests {
            request(self, id, generation);
        }
        self.validate_async_job(id, generation)
    }

    /// 再計算を flush し、登録済みの各 Future / Stream を最大 1 回 poll する。
    ///
    /// 初回は呼び出し側が駆動する。要求の処理や Stream の続きがあるときは
    /// 呼び出し側の Waker に次回の poll を依頼する。外部 I/O の待機中は
    /// Future / Stream 自身が wake する。失敗は戻り値の両方の報告を確認する。
    ///
    /// 再生成中は以前の依存先も自動破棄から保護する。watch を再登録すると
    /// 通常の依存として保持される。終了しない Stream は、再登録前の依存先を
    /// 次の再生成や Job の停止まで保持し続けることがある。
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> AsyncPollReport {
        let mut report = AsyncPollReport {
            refresh: self.flush(),
            ..AsyncPollReport::default()
        };
        let mut should_wake = false;

        // flush で開始された Job は、この flush 中に Loading を下流へ伝えた直後。
        // ここで世代を固定し、後続 Job の要求処理などが同じ poll 内で新しく開始した
        // 世代を完了まで進めない。新世代は次回の poll 冒頭の flush で Loading を
        // 下流へ伝えてから poll される。
        let jobs: Vec<_> = self
            .async_runtime
            .job_ids()
            .into_iter()
            .filter_map(|id| self.async_runtime.job(id).map(|job| (id, job.generation)))
            .collect();

        for (id, generation) in jobs {
            // 検証中に再構築されても、Scope の前に旧 Job を解放できるようにする。
            let Some(job) = self.async_runtime.job(id) else {
                should_wake = true;
                continue;
            };
            if job.generation != generation || !self.async_runtime.is_current(id, generation) {
                should_wake = true;
                continue;
            }

            let had_requests = !job.inbox.borrow().is_empty();
            match self.prepare_async_job(id, generation) {
                Ok(true) => {
                    // 要求の処理中に別の Provider が初めて起動した場合も次の一巡が必要。
                    should_wake |= had_requests;
                }
                Ok(false) => {
                    // 再計算で入った新しい Job は次の一巡で処理する。
                    should_wake = true;
                    continue;
                }
                Err(error) => {
                    report.failures.push(RefreshFailure {
                        provider_id: id,
                        error,
                    });
                    continue;
                }
            }

            // prepare_async_job は inbox request を実行し、その過程で provider が
            // 再構築されることがある。snapshot と世代が異なれば、次回の flush に
            // Loading の伝播を任せてから新しい Job を進める。
            if !self.async_runtime.is_current(id, generation)
                || !self
                    .async_runtime
                    .job(id)
                    .is_some_and(|job| job.generation == generation)
            {
                should_wake = true;
                continue;
            }

            let Some(mut job) = self.async_runtime.take_job(id) else {
                should_wake = true;
                continue;
            };
            match job.poll(cx) {
                JobEvent::Pending => {
                    should_wake |= !job.inbox.borrow().is_empty();
                    self.async_runtime.put_back(id, job);
                }
                JobEvent::Value { commit, finished } => {
                    if !self.async_runtime.is_current(id, job.generation) {
                        should_wake = true;
                        continue;
                    }
                    if let Err(error) = commit(self, id) {
                        report.failures.push(RefreshFailure {
                            provider_id: id,
                            error,
                        });
                    } else {
                        // flush で別の Provider が失敗していても、今回の通知先は次に処理する。
                        should_wake |= self.has_pending_refreshes();
                    }
                    if !finished {
                        // Stream の Err も 1 件の値。次回も poll_next を呼ぶ。
                        job.has_yielded_item = true;
                        self.async_runtime.put_back(id, job);
                        should_wake = true;
                    } else {
                        self.finish_async_job(id, generation);
                    }
                }
                JobEvent::Finished => {
                    // Stream 終了後も Element の最後の値を残す。
                    self.finish_async_job(id, generation);
                }
            }
        }

        self.flush_disposals();
        report.live_jobs = self.live_async_jobs();
        let retry_refresh = self.has_pending_refreshes()
            && report.refresh.is_success()
            && report.failures.is_empty();
        if should_wake || retry_refresh {
            cx.waker().wake_by_ref();
        }
        report
    }

    /// 未完了の Future と終了前の Stream の合計。
    pub fn live_async_jobs(&self) -> usize {
        self.async_runtime.live_jobs()
    }
}

impl ProviderContainer {
    /// Notifier に同期的にアクセスする。手動で状態を設定すると実行中の Job は停止する。
    pub fn with_async_notifier<N, R, F>(
        &mut self,
        provider: &'static AsyncNotifierProvider<N>,
        action: F,
    ) -> Result<R, ContainerError>
    where
        N: AsyncNotifier,
        F: FnOnce(
            &mut N,
            &mut AsyncNotifierContext<'_, N::State, N::Error>,
        ) -> Result<R, ContainerError>,
    {
        let id = self.mount_readable(provider);
        self.ensure_at_read_boundary(id)?;
        let mut notifier = self
            .async_notifier_element_mut::<N>(id)?
            .notifier
            .take()
            .ok_or(ContainerError::NotifierUnavailable)?;

        // action が Err を返しても必ず Notifier を戻してから伝播する。
        let result = action(&mut notifier, &mut AsyncNotifierContext::new(self, id));
        self.async_notifier_element_mut::<N>(id)?.notifier = Some(notifier);
        result
    }

    pub(crate) fn commit_async_manual<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        next: AsyncValue<T, E>,
    ) -> Result<(), ContainerError> {
        let generation = self.async_runtime.allocate_generation()?;
        self.remove_async_watch_subscriptions(id);
        self.commit_async_value(id, next, None, generation)?;
        self.async_runtime.stop(id, generation);
        Ok(())
    }

    /// 実行中の処理を新しい操作に置き換える。既存の watch を維持し、
    /// 依存先が変わったときは Notifier の build から再開する。
    pub fn run_async_notifier<N, F>(
        &mut self,
        provider: &'static AsyncNotifierProvider<N>,
        action: F,
    ) -> Result<(), ContainerError>
    where
        N: AsyncNotifier,
        F: FnOnce(&mut N, AsyncRef) -> AsyncSource<N::State, N::Error>,
    {
        let (ref_, inbox) = AsyncRef::new();
        let source =
            self.with_async_notifier(provider, |notifier, _| Ok(action(notifier, ref_)))?;
        self.start_async(provider.id(), inbox, source, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{async_runtime::BoxFuture, provider::Provider};
    use alloc::boxed::Box;
    use core::{
        future::poll_fn,
        pin::Pin,
        sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
        task::{Poll, Waker},
    };
    use futures_core::Stream;

    fn tick(container: &mut ProviderContainer) {
        let report = container.poll_async(&mut Context::from_waker(Waker::noop()));
        assert!(report.refresh.is_success(), "{report:?}");
        assert!(report.failures.is_empty(), "{report:?}");
        assert_eq!(report.live_jobs, container.live_async_jobs());
    }

    fn drive(container: &mut ProviderContainer, ticks: usize) {
        for _ in 0..ticks {
            tick(container);
        }
    }

    #[test]
    fn future_provider_basic() {
        static NUMBER: FutureProvider<u32, ()> =
            FutureProvider::new("number", |_| Box::pin(async { Ok(100) }));
        let mut container = ProviderContainer::new();
        assert_eq!(container.read(&NUMBER), Ok(AsyncValue::Loading));
        assert_eq!(container.live_async_jobs(), 1);
        tick(&mut container);
        assert_eq!(container.read(&NUMBER), Ok(AsyncValue::Data(100)));
        assert_eq!(container.live_async_jobs(), 0);
    }

    #[test]
    fn future_provider_error() {
        static NUMBER: FutureProvider<u32, u32> =
            FutureProvider::new("number", |_| Box::pin(async { Err(404) }));
        let mut container = ProviderContainer::new();
        container.read(&NUMBER).unwrap();
        tick(&mut container);
        assert_eq!(container.read(&NUMBER), Ok(AsyncValue::Error(404)));
        assert_eq!(container.live_async_jobs(), 0);
    }

    async fn yield_once() {
        let mut yielded = false;
        poll_fn(|cx| {
            if yielded {
                Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await
    }

    #[test]
    fn track_dependencies_across_await() {
        static RAW_B: AtomicU32 = AtomicU32::new(20);
        static A: Provider<u32> = Provider::new("a", |_| 10);
        static B: Provider<u32> = Provider::new("b", |_| RAW_B.load(Relaxed));
        static TOTAL: FutureProvider<u32, ContainerError> = FutureProvider::new("total", |r| {
            Box::pin(async move {
                let a = r.watch(&A).await?;
                yield_once().await;
                let b = r.watch(&B).await?;
                Ok(a + b)
            })
        });

        let mut container = ProviderContainer::new();
        container.read(&TOTAL).unwrap();
        tick(&mut container); // A の読み取り要求を送信
        assert_eq!(container.dependency_count(&TOTAL), 0);
        tick(&mut container); // A の応答を受信し、yield_once で停止
        assert_eq!(container.dependency_count(&TOTAL), 1);
        drive(&mut container, 2); // B の要求と応答
        assert_eq!(container.dependency_count(&TOTAL), 2);
        assert_eq!(container.read(&TOTAL), Ok(AsyncValue::Data(30)));

        RAW_B.store(50, Relaxed);
        container.invalidate(&B);
        drive(&mut container, 4);
        assert_eq!(container.read(&TOTAL), Ok(AsyncValue::Data(60)));
    }

    #[test]
    fn cancel_old_future_on_dependency_change() {
        static RAW: AtomicU32 = AtomicU32::new(10);
        static RELEASE: AtomicBool = AtomicBool::new(false);
        static DROPS: AtomicUsize = AtomicUsize::new(0);
        struct DropProbe;
        impl Drop for DropProbe {
            fn drop(&mut self) {
                DROPS.fetch_add(1, Relaxed);
            }
        }

        static SOURCE: Provider<u32> = Provider::new("source", |_| RAW.load(Relaxed));
        static RESULT: FutureProvider<u32, ContainerError> = FutureProvider::new("result", |r| {
            Box::pin(async move {
                let value = r.watch(&SOURCE).await?;
                let _probe = DropProbe;
                poll_fn(|_| {
                    if RELEASE.load(Relaxed) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                Ok(value)
            })
        });

        let mut container = ProviderContainer::new();
        container.read(&RESULT).unwrap();
        drive(&mut container, 2);
        assert_eq!(container.dependency_count(&RESULT), 1);
        assert_eq!(DROPS.load(Relaxed), 0);

        RAW.store(50, Relaxed);
        container.invalidate(&SOURCE);
        drive(&mut container, 2);
        assert_eq!(DROPS.load(Relaxed), 1);
        RELEASE.store(true, Relaxed);
        tick(&mut container);
        assert_eq!(container.read(&RESULT), Ok(AsyncValue::Data(50)));
    }

    #[test]
    fn drops_old_job_before_its_scope_during_poll() {
        static RELEASE: AtomicBool = AtomicBool::new(false);
        static DROP_ORDER: AtomicUsize = AtomicUsize::new(0);
        struct DropProbe;
        impl Drop for DropProbe {
            fn drop(&mut self) {
                assert_eq!(DROP_ORDER.fetch_add(1, Relaxed), 0);
            }
        }

        // ID の順番を固定し、同じ poll で依存先を先に進める。
        static PROVIDERS: [FutureProvider<u32, ContainerError>; 2] = [
            FutureProvider::new("source", |_| {
                Box::pin(poll_fn(|_| {
                    if RELEASE.load(Relaxed) {
                        Poll::Ready(Ok(1))
                    } else {
                        Poll::Pending
                    }
                }))
            }),
            FutureProvider::new("dependent", |r| {
                Box::pin(async move {
                    let _probe = DropProbe;
                    r.on_dispose(|| assert_eq!(DROP_ORDER.fetch_add(1, Relaxed), 1))
                        .await?;
                    r.watch(&PROVIDERS[0]).await?;
                    core::future::pending().await
                })
            }),
        ];

        let mut container = ProviderContainer::new();
        container.read(&PROVIDERS[1]).unwrap();
        drive(&mut container, 3);
        assert_eq!(container.dependency_count(&PROVIDERS[1]), 1);

        RELEASE.store(true, Relaxed);
        tick(&mut container);
        assert_eq!(DROP_ORDER.load(Relaxed), 2);
    }

    #[test]
    fn retains_auto_dispose_dependency_until_async_rebuild_yields() {
        static BUILDS: AtomicUsize = AtomicUsize::new(0);
        static USE_SOURCE: Provider<bool> = Provider::new("use_source", |_| true);
        static SOURCE: FutureProvider<u32, ContainerError> = FutureProvider::new("source", |_| {
            BUILDS.fetch_add(1, Relaxed);
            Box::pin(async { Ok(21) })
        })
        .auto_dispose();
        static DEPENDENT: FutureProvider<u32, ContainerError> =
            FutureProvider::new("dependent", |r| {
                Box::pin(async move {
                    if r.watch(&USE_SOURCE).await? {
                        match r.watch(&SOURCE).await? {
                            AsyncValue::Data(value) => Ok(value * 2),
                            AsyncValue::Loading => Ok(0),
                            AsyncValue::Error(error) => Err(error),
                        }
                    } else {
                        Ok(1)
                    }
                })
            });

        let mut container = ProviderContainer::new();
        let _subscription = container.listen(&DEPENDENT, |_, _| {}).unwrap();
        drive(&mut container, 8);

        assert_eq!(container.read(&DEPENDENT), Ok(AsyncValue::Data(42)));
        assert_eq!(BUILDS.load(Relaxed), 1);
        assert!(container.is_active(&SOURCE));

        container.override_with_value(&USE_SOURCE, false);
        tick(&mut container);
        assert!(container.exists(&SOURCE));
        assert!(!container.is_active(&SOURCE));

        tick(&mut container);
        assert_eq!(container.read(&DEPENDENT), Ok(AsyncValue::Data(1)));
        assert!(!container.exists(&SOURCE));
    }

    #[test]
    fn retains_auto_dispose_dependency_until_stream_watches_after_initial_item() {
        struct InitialItem {
            emitted: bool,
            later: Option<BoxFuture<u32, ContainerError>>,
        }

        impl Stream for InitialItem {
            type Item = Result<u32, ContainerError>;

            fn poll_next(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                if !self.emitted {
                    self.emitted = true;
                    return Poll::Ready(Some(Ok(0)));
                }
                let Some(later) = &mut self.later else {
                    return Poll::Pending;
                };
                match later.as_mut().poll(cx) {
                    Poll::Ready(item) => {
                        self.later = None;
                        Poll::Ready(Some(item))
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
        }

        static BUILDS: AtomicUsize = AtomicUsize::new(0);
        static SOURCE: FutureProvider<u32, ContainerError> = FutureProvider::new("source", |_| {
            BUILDS.fetch_add(1, Relaxed);
            Box::pin(async { Ok(21) })
        })
        .auto_dispose();
        static DEPENDENT: StreamProvider<u32, ContainerError> =
            StreamProvider::new("dependent", |r| {
                Box::pin(InitialItem {
                    emitted: false,
                    later: Some(Box::pin(async move {
                        match r.watch(&SOURCE).await? {
                            AsyncValue::Data(value) => Ok(value * 2),
                            AsyncValue::Loading => Ok(0),
                            AsyncValue::Error(error) => Err(error),
                        }
                    })),
                })
            });

        let mut container = ProviderContainer::new();
        let _subscription = container.listen(&DEPENDENT, |_, _| {}).unwrap();
        drive(&mut container, 12);

        assert_eq!(container.read(&DEPENDENT), Ok(AsyncValue::Data(42)));
        assert_eq!(BUILDS.load(Relaxed), 1);
        assert!(container.is_active(&SOURCE));
        let job = container.async_runtime.job(DEPENDENT.id()).unwrap();
        assert!(job.restart_dependencies.is_empty());
    }

    #[test]
    fn stale_request_cannot_mount_a_dependency_after_restart() {
        static OWNER: FutureProvider<u32, ()> =
            FutureProvider::new("owner", |_| Box::pin(core::future::pending()));
        static UNUSED: Provider<u32> = Provider::new("unused", |_| 1);
        let mut container = ProviderContainer::new();
        container.read(&OWNER).unwrap();
        let previous = container.async_runtime.take_job(OWNER.id()).unwrap();
        container.refresh(&OWNER).unwrap();

        assert_eq!(
            container.async_read(OWNER.id(), previous.generation, &UNUSED, true),
            Err(ContainerError::StaleGeneration(OWNER.id()))
        );
        assert!(!container.exists(&UNUSED));
        assert_eq!(container.dependency_count(&OWNER), 0);
        assert_eq!(container.live_async_jobs(), 1);
    }

    #[test]
    fn stream_provider_updates() {
        struct Numbers(core::ops::RangeInclusive<u32>);
        impl Stream for Numbers {
            type Item = Result<u32, ()>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                Poll::Ready(self.0.next().map(Ok))
            }
        }
        static NUMBERS: StreamProvider<u32, ()> =
            StreamProvider::new("numbers", |_| Box::pin(Numbers(1..=3)));
        let mut container = ProviderContainer::new();
        assert_eq!(container.read(&NUMBERS), Ok(AsyncValue::Loading));
        for value in 1..=3 {
            tick(&mut container);
            assert_eq!(container.read(&NUMBERS), Ok(AsyncValue::Data(value)));
        }
        tick(&mut container);
        assert_eq!(container.live_async_jobs(), 0);
        assert_eq!(container.read(&NUMBERS), Ok(AsyncValue::Data(3)));
    }

    #[test]
    fn async_notifier_provider() {
        struct Counter;
        impl AsyncNotifier for Counter {
            type State = u32;
            type Error = ();
            fn build(&mut self, _: AsyncRef) -> AsyncSource<u32, ()> {
                AsyncSource::Future(Box::pin(async { Ok(10) }))
            }
        }

        impl Counter {
            fn increment(
                &mut self,
                ctx: &mut AsyncNotifierContext<'_, u32, ()>,
            ) -> Result<(), ContainerError> {
                let value = ctx.state()?.value().ok_or(ContainerError::MissingState)?;
                ctx.set_state(AsyncValue::Data(value + 1))
            }
        }

        static COUNTER: AsyncNotifierProvider<Counter> =
            AsyncNotifierProvider::new("counter", || Counter);
        let mut container = ProviderContainer::new();
        assert_eq!(container.read(&COUNTER), Ok(AsyncValue::Loading));
        tick(&mut container);
        assert_eq!(container.read(&COUNTER), Ok(AsyncValue::Data(10)));
        container
            .with_async_notifier(&COUNTER, Counter::increment)
            .unwrap();
        assert_eq!(container.read(&COUNTER), Ok(AsyncValue::Data(11)));
        container
            .run_async_notifier(&COUNTER, |_, _| {
                AsyncSource::Future(Box::pin(async { Ok(100) }))
            })
            .unwrap();
        assert_eq!(container.read(&COUNTER), Ok(AsyncValue::Loading));
        tick(&mut container);
        assert_eq!(container.read(&COUNTER), Ok(AsyncValue::Data(100)));
    }
}
