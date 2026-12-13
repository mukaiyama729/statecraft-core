use alloc::{boxed::Box, collections::BTreeSet, rc::Rc, vec::Vec};
use core::any::Any;

use crate::{
    async_runtime::AsyncRuntime,
    container::{pointer::ProviderPointer, pointer_manager::ProviderPointerManager},
    dependency::DependencyGraph,
    element::{
        ProviderElement,
        element::{ElementStatus, UpdateKind},
    },
    lifecycle::{DisposeQueue, LifecycleScope, LifecycleStore, ProviderObserver},
    notifier::{notifier::Notifier, notifier_context::NotifierContext},
    provider::{
        FamilyRegistry, OverrideRegistry, SelectProvider,
        base::{ProviderBase, ProviderId},
        functional::Provider,
        notifier_provider::NotifierProvider,
        readable::ReadableProvider,
    },
    reference::{
        build_context::{BuildContext, BuildFrame},
        provider_ref::Ref,
    },
    schedular::{
        schedular::Scheduler,
        task::{FlushReport, RefreshFailure},
    },
    subscription::{Subscription, SubscriptionStore},
};

#[path = "async_support.rs"]
mod async_support;
#[path = "family_support.rs"]
mod family_support;
#[path = "lifecycle_support.rs"]
mod lifecycle_support;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerError {
    TypeMismatch,
    MissingState,
    CircularDependency(ProviderId),
    SubscriptionIdExhausted,
    NotifierUnavailable,
    AsyncGenerationExhausted,
    AsyncRevisionExhausted,
    StaleGeneration(ProviderId),
    FamilyIdExhausted,
}

pub struct ProviderContainer {
    pointer_manager: ProviderPointerManager,
    subscription_store: SubscriptionStore,
    dependency_graph: DependencyGraph,
    maybe_dirty: BTreeSet<ProviderId>,
    scheduler: Scheduler,
    async_runtime: AsyncRuntime,
    lifecycle: LifecycleStore,
    dispose_queue: DisposeQueue,
    families: FamilyRegistry,
    overrides: OverrideRegistry,
    observers: Vec<Box<dyn ProviderObserver>>,
}

impl ProviderContainer {
    pub const fn new() -> Self {
        Self {
            pointer_manager: ProviderPointerManager::new(),
            subscription_store: SubscriptionStore::new(),
            dependency_graph: DependencyGraph::new(),
            maybe_dirty: BTreeSet::new(),
            scheduler: Scheduler::new(),
            async_runtime: AsyncRuntime::new(),
            lifecycle: LifecycleStore::new(),
            dispose_queue: DisposeQueue::new(),
            families: FamilyRegistry::new(),
            overrides: OverrideRegistry::new(),
            observers: Vec::new(),
        }
    }

    pub fn read_ref<P: ReadableProvider>(
        &mut self,
        provider: &'static P,
    ) -> Result<&P::State, ContainerError> {
        let id = self.mount_readable(provider);
        self.ensure_at_read_boundary(id)?;
        self.cached_state(id)
    }

    pub(crate) fn read_with_parent<P>(
        &mut self,
        provider: &'static P,
        parent: &BuildFrame<'_>,
    ) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.ensure_initialized(provider, Some(parent))?;
        self.cached_state::<P::State>(provider.id()).cloned()
    }

    pub(crate) fn cached_state<T: 'static>(&self, id: ProviderId) -> Result<&T, ContainerError> {
        let pointer = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?;

        let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

        element.read_cached().ok_or(ContainerError::MissingState)
    }

    fn ensure_initialized<P: ReadableProvider>(
        &mut self,
        provider: &'static P,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        let id = self.mount_readable(provider);
        self.ensure_by_id(id, parent)
    }

    fn mount_readable<P: ReadableProvider>(&mut self, provider: &'static P) -> ProviderId {
        let id = provider.id();
        provider.mount(self);
        self.lifecycle.register(id, provider.is_auto_dispose());
        id
    }

    fn ensure_at_read_boundary(&mut self, id: ProviderId) -> Result<(), ContainerError> {
        let may_rebuild =
            self.status_by_id(id)? != ElementStatus::Clean || self.maybe_dirty.contains(&id);
        let result = self.ensure_by_id(id, None);
        if may_rebuild {
            self.reconcile_lifecycle();
        }
        result
    }

    fn status_by_id(&self, id: ProviderId) -> Result<ElementStatus, ContainerError> {
        self.pointer_manager
            .get(id)
            .map(|pointer| pointer.status())
            .ok_or(ContainerError::MissingState)
    }

    // rebuild_existingもrebuild_notifierも必ずこのensure_by_idによって実行される
    fn ensure_by_id(
        &mut self,
        id: ProviderId,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        let result = self.ensure_by_id_inner(id, parent);
        if let Err(error) = result {
            for observer in &mut self.observers {
                observer.did_fail(id, error);
            }
        }
        result
    }

    fn ensure_by_id_inner(
        &mut self,
        id: ProviderId,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        // ① 循環参照を検出
        if parent.is_some_and(|frame| frame.contains(id)) {
            return Err(ContainerError::CircularDependency(id));
        }

        // id は今から最新化する Provider。parent は read / watch を要求した側の履歴。
        let frame = BuildFrame::new(id, parent);

        // ② 依存先が変化した可能性を確認
        if self.status_by_id(id)? == ElementStatus::Clean && self.maybe_dirty.contains(&id) {
            // idがwatchしているproviderIdたち
            let dependencies = self.dependency_graph.dependencies_of(id);

            // 全ての依存先を最新化する
            for dependency in dependencies {
                //再起的にrebuildが走りdirtyのelementは更新される
                self.ensure_by_id(dependency, Some(&frame))?;

                // 自身がDirtyになった場合は、
                // 以降の古い依存先を確認する必要はない
                if self.status_by_id(id)? != ElementStatus::Clean {
                    break;
                }
            }
        }

        // ③ 自身の再計算が必要か確認
        if self.status_by_id(id)? == ElementStatus::Clean {
            self.maybe_dirty.remove(&id);
            return Ok(());
        }

        // ④ 型消去された再計算関数を取得
        // 同期版の rebuild_existing / rebuild_notifier と同様、非同期版も mount 時に登録される。
        let rebuild = {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            // 非同期版の rebuild は Loading と Job の登録までを行う。
            pointer.rebuild_fn()
        };

        // ⑤ Elementへの借用を終了して再計算
        rebuild(self, id, &frame)
    }

    pub fn read<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.read_ref(provider).cloned()
    }

    pub fn invalidate<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        // invalidate: あるproviderが変更され場合に実行する関数
        // providerに対応するProviderElementをdirtyに変更
        // invalidateの実行でproviderに関連するproviderのlistenerをtaskに追加
        self.invalidate_by_id(provider.id())
    }

    fn invalidate_by_id(&mut self, id: ProviderId) -> bool {
        let Some(pointer) = self.pointer_manager.get_mut(id) else {
            return false;
        };
        // provider pointerを用いてinvalidate
        pointer.invalidate();
        // 購読中の Provider と、開始済みの非同期 Provider を再計算の対象にする。
        self.schedule_if_listened(id);
        // 下流では依存先の値が実際に変わるまで再計算を保留する。
        self.mark_descendants_pending(id);
        true
    }

    fn mark_dependents_changed(&mut self, id: ProviderId) {
        let dependents = self.dependency_graph.dependents_of(id);

        for dependent in dependents {
            if let Some(pointer) = self.pointer_manager.get_mut(dependent) {
                pointer.invalidate();
            }
        }

        self.mark_descendants_pending(id);
    }

    fn should_schedule(&self, id: ProviderId) -> bool {
        // Future 完了後にも世代が残るので、購読者がいなくても依存先の変更を追える。
        self.pointer_manager.contains(id)
            && (self.subscription_store.listener_count(id) > 0
                || self.async_runtime.has_generation(id))
    }

    fn schedule_if_listened(&mut self, id: ProviderId) {
        if self.should_schedule(id) {
            self.scheduler.schedule_refresh(id);
        }
    }

    pub fn flush(&mut self) -> FlushReport {
        self.flush_with_budget(usize::MAX)
    }

    pub fn flush_with_budget(&mut self, max_tasks: usize) -> FlushReport {
        self.cleanup_inactive_async_watch_subscriptions();
        let mut report = FlushReport::default();

        // このflush中に失敗したProvider
        let mut failed = BTreeSet::new();

        while report.processed < max_tasks {
            // キューからpopされる
            let Some(task) = self.scheduler.next_refresh() else {
                break;
            };

            let id = task.provider_id;

            report.processed += 1;

            if failed.contains(&id) {
                report.skipped += 1;
                continue;
            }

            if !self.should_schedule(id) {
                report.skipped += 1;
                continue;
            }

            let is_clean = matches!(self.status_by_id(id), Ok(ElementStatus::Clean));

            if is_clean && !self.maybe_dirty.contains(&id) {
                report.skipped += 1;
                continue;
            }

            match self.ensure_by_id(id, None) {
                Ok(()) => {
                    report.completed += 1;

                    self.scheduler.cancel_refresh(id);
                }

                Err(error) => {
                    failed.insert(id);

                    report.failures.push(RefreshFailure {
                        provider_id: id,
                        error,
                    });
                }
            }
        }

        // ⑥ 失敗したタスクは次のflushで再試行
        for id in failed {
            self.schedule_if_listened(id);
        }

        report.disposed = self.flush_disposals();
        report.pending = self.scheduler.pending_count();

        report
    }

    pub fn has_pending_refreshes(&self) -> bool {
        self.scheduler.has_pending()
    }

    pub fn pending_refresh_count(&self) -> usize {
        self.scheduler.pending_count()
    }

    fn mark_descendants_pending(&mut self, id: ProviderId) {
        // idを呼び出しているProviderIdたち
        let descendants = self.dependency_graph.descendants_of(id);
        for &dependent in &descendants {
            self.schedule_if_listened(dependent);
        }
        self.maybe_dirty.extend(descendants);
    }

    pub fn listen<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.listen_with_options(provider, callback, false)
    }

    pub fn listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.ensure_initialized(provider, None)?;
        self.register_listener(provider.id(), callback, fire_immediately)
    }

    pub(crate) fn listen_shared<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<Rc<P::State>>, Rc<P::State>, Option<(u64, u64)>) + 'static,
    {
        self.ensure_initialized(provider, None)?;
        let subscription = self
            .subscription_store
            .register_shared(provider.id(), callback)?;
        self.reconcile_lifecycle();
        Ok(subscription)
    }

    fn register_listener<T, F>(
        &mut self,
        id: ProviderId,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        T: 'static,
        F: FnMut(Option<&T>, &T) + 'static,
    {
        let initial = if fire_immediately {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

            Some(element.read_cached().ok_or(ContainerError::MissingState)?)
        } else {
            None
        };

        let subscription = self.subscription_store.register(id, callback, initial)?;
        self.reconcile_lifecycle();
        Ok(subscription)
    }

    /// 選択値が変化したときだけ購読者に通知する。
    pub fn listen_select<P, U, S, F>(
        &mut self,
        provider: &'static P,
        mut selector: S,
        mut callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        U: PartialEq + 'static,
        S: FnMut(&P::State) -> U + 'static,
        F: FnMut(Option<&U>, &U) + 'static,
    {
        let mut previous = None;
        self.listen_with_options(
            provider,
            move |_, state| {
                let next = selector(state);
                if previous.as_ref() != Some(&next) && (previous.is_some() || fire_immediately) {
                    callback(previous.as_ref(), &next);
                }
                previous = Some(next);
            },
            true,
        )
    }

    /// この Container 内で Provider の factory を差し替える。
    pub fn override_with<T, F>(&mut self, provider: &'static Provider<T>, factory: F)
    where
        T: PartialEq + 'static,
        F: for<'a> Fn(&mut Ref<'a>) -> Result<T, ContainerError> + 'static,
    {
        self.overrides.insert(provider.id(), factory);
        self.invalidate(provider);
    }

    /// この Container 内で Provider が返す値を固定する。
    pub fn override_with_value<T>(&mut self, provider: &'static Provider<T>, value: T)
    where
        T: Clone + PartialEq + 'static,
    {
        self.override_with(provider, move |_| Ok(value.clone()));
    }

    pub fn remove_override<T: 'static>(&mut self, provider: &'static Provider<T>) -> bool {
        let removed = self.overrides.remove(provider.id());
        if removed {
            self.invalidate(provider);
        }
        removed
    }

    pub fn add_observer<O: ProviderObserver>(&mut self, observer: O) {
        self.observers.push(Box::new(observer));
    }

    pub fn clear_observers(&mut self) {
        self.observers.clear();
    }

    pub(crate) fn rebuild_existing<T: 'static>(
        &mut self,
        id: ProviderId,
        frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        // Prepare
        let provider = {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

            if !element.needs_build() {
                self.maybe_dirty.remove(&id);
                return Ok(());
            }

            pointer
                .definition::<Provider<T>>()
                .ok_or(ContainerError::TypeMismatch)?
        };

        self.lifecycle.end_scope(id);
        let override_factory = self.overrides.get::<T>(id);

        // Build
        let (next, dependencies, scope) = {
            let context = BuildContext::new(self, frame);

            let mut ref_ = Ref::new(context);

            let next = match override_factory {
                Some(factory) => factory(&mut ref_)?,
                None => provider.create(&mut ref_)?,
            };

            let (dependencies, scope) = ref_.into_parts();

            (next, dependencies, scope)
        };

        self.commit_build(id, next, dependencies, scope)
    }

    fn commit_build<T: 'static>(
        &mut self,
        id: ProviderId,
        next: T,
        dependencies: BTreeSet<ProviderId>,
        scope: LifecycleScope,
    ) -> Result<(), ContainerError> {
        self.commit_value(id, next, Some(dependencies))?;
        self.lifecycle.install_scope(id, scope);
        Ok(())
    }

    pub(crate) fn commit_value<T: 'static>(
        &mut self,
        id: ProviderId,
        next: T,
        dependencies: Option<BTreeSet<ProviderId>>,
    ) -> Result<(), ContainerError> {
        self.commit_value_inner(id, next, dependencies, None)
    }

    pub(crate) fn commit_async_value<T: 'static>(
        &mut self,
        id: ProviderId,
        next: T,
        dependencies: Option<BTreeSet<ProviderId>>,
        generation: u64,
    ) -> Result<(), ContainerError> {
        self.commit_value_inner(id, next, dependencies, Some(generation))
    }

    fn commit_value_inner<T: 'static>(
        &mut self,
        id: ProviderId,
        next: T,
        dependencies: Option<BTreeSet<ProviderId>>,
        async_generation: Option<u64>,
    ) -> Result<(), ContainerError> {
        // ① 新しい依存関係の循環チェック
        if let Some(dependencies) = &dependencies {
            for &dependency in dependencies {
                if self.dependency_graph.reaches(dependency, id) {
                    return Err(ContainerError::CircularDependency(id));
                }
            }
        }
        if async_generation.is_some() {
            self.async_runtime.ensure_revision_available()?;
        }

        // ② 状態を更新
        let update = {
            let pointer = self
                .pointer_manager
                .get_mut(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer
                .typed_mut::<T>()
                .ok_or(ContainerError::TypeMismatch)?;

            element.set_value(next)
        };

        // ③ buildによる更新の場合のみ依存関係を更新
        if let Some(dependencies) = dependencies {
            self.dependency_graph.replace_dependencies(id, dependencies);
        }

        self.maybe_dirty.remove(&id);

        // 現在の同期処理で最新化済み
        self.scheduler.cancel_refresh(id);

        match update.kind {
            UpdateKind::Changed => self.mark_dependents_changed(id),
            UpdateKind::Initialized => {}
            UpdateKind::Unchanged => return Ok(()),
        }

        let pointer = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?;
        let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;
        let current = element.read_cached().ok_or(ContainerError::MissingState)?;
        let current_shared = element
            .shared_cached()
            .ok_or(ContainerError::MissingState)?;
        let previous = update.previous;
        let previous_value = previous.as_deref();

        let async_revision = if let Some(generation) = async_generation {
            let previous_erased = previous
                .as_ref()
                .map(|state| Rc::clone(state) as Rc<dyn Any>);
            Some(
                self.async_runtime
                    .publish_state(id, generation, previous_erased)?,
            )
        } else {
            None
        };

        let previous_any = previous_value.map(|value| value as &dyn Any);
        for observer in &mut self.observers {
            match update.kind {
                UpdateKind::Initialized => observer.did_add(id, current),
                UpdateKind::Changed => observer.did_update(id, previous_any, current),
                UpdateKind::Unchanged => {}
            }
        }

        if update.kind == UpdateKind::Changed {
            self.subscription_store
                .notify(id, previous, current_shared, async_revision)?;
        }

        Ok(())
    }

    fn take_notifier<N: Notifier>(&mut self, id: ProviderId) -> Result<Option<N>, ContainerError> {
        let pointer = self
            .pointer_manager
            .get_mut(id)
            .ok_or(ContainerError::MissingState)?;

        let element = pointer
            .notifier_element_mut::<N>()
            .ok_or(ContainerError::TypeMismatch)?;

        Ok(element.take_notifier())
    }

    fn restore_notifier<N: Notifier>(
        &mut self,
        id: ProviderId,
        notifier: N,
    ) -> Result<(), ContainerError> {
        let pointer = self
            .pointer_manager
            .get_mut(id)
            .ok_or(ContainerError::MissingState)?;

        let element = pointer
            .notifier_element_mut::<N>()
            .ok_or(ContainerError::TypeMismatch)?;

        element.restore_notifier(notifier);

        Ok(())
    }

    pub(crate) fn rebuild_notifier<N: Notifier>(
        &mut self,
        id: ProviderId,
        frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        // -------------------------
        // ① Prepare
        // -------------------------

        let provider = {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer
                .typed::<N::State>()
                .ok_or(ContainerError::TypeMismatch)?;

            if !element.needs_build() {
                self.maybe_dirty.remove(&id);
                return Ok(());
            }

            pointer
                .definition::<NotifierProvider<N>>()
                .ok_or(ContainerError::TypeMismatch)?
        };

        // -------------------------
        // ② Take or Create
        // -------------------------

        self.lifecycle.end_scope(id);
        let mut notifier = self
            .take_notifier::<N>(id)?
            .unwrap_or_else(|| provider.create_notifier());

        // -------------------------
        // ③ Build
        // -------------------------

        let (result, dependencies, scope) = {
            let context = BuildContext::new(self, frame);

            let mut ref_ = Ref::new(context);

            let result = notifier.build(&mut ref_);

            let (dependencies, scope) = ref_.into_parts();

            (result, dependencies, scope)
        };

        // -------------------------
        // ④ Restore
        // -------------------------

        self.restore_notifier(id, notifier)?;

        // buildのResultをここで確認
        let next = result?;

        // -------------------------
        // ⑤ Commit
        // -------------------------

        self.commit_build(id, next, dependencies, scope)
    }

    pub fn with_notifier<N, R, F>(
        &mut self,
        provider: &'static NotifierProvider<N>,
        action: F,
    ) -> Result<R, ContainerError>
    where
        N: Notifier,
        F: FnOnce(&mut N, &mut NotifierContext<'_, N::State>) -> Result<R, ContainerError>,
    {
        // ① 状態を初期化・最新化
        let id = self.mount_readable(provider);
        self.ensure_at_read_boundary(id)?;

        // ② Notifierを一時的に取り出す
        let mut notifier = self
            .take_notifier::<N>(id)?
            .ok_or(ContainerError::NotifierUnavailable)?;

        // ③ Notifierのメソッドを実行
        let result = {
            let mut context = NotifierContext::<N::State>::new(self, id);

            action(&mut notifier, &mut context)
        };

        // ④ NotifierをElementへ戻す
        self.restore_notifier(id, notifier)?;

        // ⑤ 実行結果を返す
        result
    }

    pub fn unsubscribe(&mut self, subscription: &Subscription) -> bool {
        let id = subscription.provider_id();

        let removed = self.subscription_store.remove(subscription);

        if removed {
            if !self.should_schedule(id) {
                self.scheduler.cancel_refresh(id);
            }
            self.reconcile_lifecycle();
        }

        removed
    }

    pub(crate) fn has_subscription(&self, subscription: &Subscription) -> bool {
        self.subscription_store.contains(subscription)
    }

    /// この Provider が現在 watch している直接の依存先の数。
    pub fn dependency_count<P: ProviderBase>(&self, provider: &'static P) -> usize {
        self.dependency_graph.dependency_count(provider.id())
    }

    pub fn listener_count<P: ProviderBase>(&self, provider: &'static P) -> usize {
        self.subscription_store.listener_count(provider.id())
    }

    pub fn refresh<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.invalidate(provider);

        self.read(provider)
    }

    pub fn refresh_and_flush<P>(
        &mut self,
        provider: &'static P,
    ) -> Result<(P::State, FlushReport), ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        let value = self.refresh(provider)?;

        let report = self.flush();

        Ok((value, report))
    }

    pub fn exists<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.pointer_manager
            .get(provider.id())
            .and_then(|pointer| pointer.typed::<P::State>())
            .is_some_and(|element| element.read_cached().is_some())
    }

    pub fn remove<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        let removed = self.remove_by_id(provider.id());
        if removed {
            self.reconcile_lifecycle();
        }
        removed
    }

    fn remove_by_id(&mut self, id: ProviderId) -> bool {
        if !self.pointer_manager.contains(id) {
            return false;
        }

        // 依存者への変更伝播
        self.mark_dependents_changed(id);

        self.remove_async_watch_subscriptions(id);
        for subscription in self.async_runtime.take_source_watch_subscriptions(id) {
            self.unsubscribe(&subscription);
        }
        self.async_runtime.remove(id);
        self.lifecycle.remove(id);

        // 依存グラフから削除
        self.dependency_graph.remove_node(id);

        // Maybe dirtyから削除
        self.maybe_dirty.remove(&id);

        // Schedulerから削除
        self.scheduler.cancel_refresh(id);
        self.dispose_queue.remove(id);

        // 外部購読者を削除
        self.subscription_store.remove_provider(id);

        self.families.remove_member(id);
        let removed = self.pointer_manager.remove(id).is_some();
        if removed {
            for observer in &mut self.observers {
                observer.did_dispose(id);
            }
        }
        removed
    }

    /// 状態・依存関係・購読をすべて解放する。Override と Observer の登録は維持する。
    pub fn clear(&mut self) {
        let ids = if self.observers.is_empty() {
            Vec::new()
        } else {
            self.lifecycle.ids()
        };
        self.async_runtime.clear();
        self.lifecycle.clear();
        self.dispose_queue.clear();
        self.scheduler.clear();

        self.subscription_store.clear();

        self.dependency_graph.clear();

        self.maybe_dirty.clear();

        self.families.clear();
        self.pointer_manager.clear();

        for id in ids {
            for observer in &mut self.observers {
                observer.did_dispose(id);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.pointer_manager.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn mount_functional<T>(&mut self, provider: &'static Provider<T>)
    where
        T: PartialEq + 'static,
    {
        self.pointer_manager
            .upsert_with(provider.id(), || ProviderPointer::functional(provider));
    }

    pub(crate) fn mount_notifier<N: Notifier>(&mut self, provider: &'static NotifierProvider<N>) {
        self.pointer_manager
            .upsert_with(provider.id(), || ProviderPointer::notifier(provider));
    }

    pub(crate) fn mount_select<P, U>(&mut self, provider: &'static SelectProvider<P, U>)
    where
        P: ReadableProvider,
        P::State: Clone,
        U: PartialEq + 'static,
    {
        self.pointer_manager.upsert_with(provider.id(), || {
            ProviderPointer::from_parts(
                provider,
                ProviderElement::new(provider),
                Self::rebuild_select::<P, U>,
            )
        });
    }

    fn rebuild_select<P, U>(
        &mut self,
        id: ProviderId,
        frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
        U: PartialEq + 'static,
    {
        let provider = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?
            .definition::<SelectProvider<P, U>>()
            .ok_or(ContainerError::TypeMismatch)?;

        self.lifecycle.end_scope(id);
        let mut ref_ = Ref::new(BuildContext::new(self, frame));
        let next = provider.create(&mut ref_)?;
        let (dependencies, scope) = ref_.into_parts();
        self.commit_build(id, next, dependencies, scope)
    }
}

impl Default for ProviderContainer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProviderContainer {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;
