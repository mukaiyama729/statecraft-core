use alloc::collections::BTreeSet;

use crate::{
    container::pointer_manager::ProviderPointerManager,
    dependency::DependencyGraph,
    element::element::{ElementStatus, UpdateKind},
    provider::{
        base::{ProviderBase, ProviderId},
        functional::Provider,
    },
    reference::{
        build_context::{BuildContext, BuildFrame},
        provider_ref::Ref,
    },
    schedular::{
        schedular::Scheduler,
        task::{FlushReport, RefreshFailure},
    },
    subscription::{Subscription, subscription_store::SubscriptionStore},
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerError {
    TypeMismatch,
    MissingState,
    CircularDependency(ProviderId),
    SubscriptionIdExhausted,
}

pub struct ProviderContainer {
    pointer_manager: ProviderPointerManager,
    subscription_store: SubscriptionStore,
    dependency_graph: DependencyGraph,
    maybe_dirty: BTreeSet<ProviderId>,
    scheduler: Scheduler,
}

impl ProviderContainer {
    pub const fn new() -> Self {
        Self {
            pointer_manager: ProviderPointerManager::new(),
            subscription_store: SubscriptionStore::new(),
            dependency_graph: DependencyGraph::new(),
            maybe_dirty: BTreeSet::new(),
            scheduler: Scheduler::new(),
        }
    }

    pub fn read_ref<T: PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
    ) -> Result<&T, ContainerError> {
        self.read_ref_with_parent(provider, None)
    }

    pub(crate) fn read_with_parent<T: Clone + PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
        parent: &BuildFrame<'_>,
    ) -> Result<T, ContainerError> {
        self.read_ref_with_parent(provider, Some(parent))
            .map(Clone::clone)
    }

    fn read_ref_with_parent<T: PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<&T, ContainerError> {
        self.ensure_initialized(provider, parent)?;

        let pointer = self
            .pointer_manager
            .get(provider.id())
            .ok_or(ContainerError::MissingState)?;

        let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

        element.read_cached().ok_or(ContainerError::MissingState)
    }

    fn ensure_initialized<T: PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        // Elementが存在しなければ登録する
        self.pointer_manager.upsert(provider);

        // ここから先はProviderIdのみで処理する
        self.ensure_by_id(provider.id(), parent)
    }

    fn status_by_id(&self, id: ProviderId) -> Result<ElementStatus, ContainerError> {
        self.pointer_manager
            .get(id)
            .map(|pointer| pointer.status())
            .ok_or(ContainerError::MissingState)
    }

    fn ensure_by_id(
        &mut self,
        id: ProviderId,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        // ① 循環参照を検出
        if let Some(parent) = parent {
            if parent.contains(id) {
                return Err(ContainerError::CircularDependency(id));
            }
        }

        let frame = BuildFrame::new(id, parent);

        // ② 依存先が変化した可能性を確認
        if self.status_by_id(id)? == ElementStatus::Clean && self.maybe_dirty.contains(&id) {
            let dependencies = self.dependency_graph.dependencies_of(id);

            // 全ての依存先を最新化する
            for dependency in dependencies {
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
        let rebuild = {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            pointer.rebuild_fn()
        };

        // ⑤ Elementへの借用を終了して再計算
        rebuild(self, id, &frame)
    }

    pub fn read<T: Clone + PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
    ) -> Result<T, ContainerError> {
        self.read_ref(provider).map(Clone::clone)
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
        // 単純にproviderの変化を検知するlistenerが存在するなら、
        // refresh taskをschedularにpushして追加
        self.schedule_if_listened(id);
        // providerIdを参照しているproviderがあるなら
        // それらのproviderでlistenerのあるものをschedularに追加 +
        // providerを参照しているものを全てmaybe dirtyに追加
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

    fn schedule_if_listened(&mut self, id: ProviderId) {
        if self.pointer_manager.contains(id) && self.subscription_store.listener_count(id) > 0 {
            self.scheduler.schedule_refresh(id);
        }
    }

    pub fn flush(&mut self) -> FlushReport {
        self.flush_with_budget(usize::MAX)
    }

    pub fn flush_with_budget(&mut self, max_tasks: usize) -> FlushReport {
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

            if !self.pointer_manager.contains(id) || self.subscription_store.listener_count(id) == 0
            {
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

    pub fn listen<T, F>(
        &mut self,
        provider: &'static Provider<T>,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        T: PartialEq + 'static,
        F: FnMut(Option<&T>, &T) + 'static,
    {
        self.listen_with_options(provider, callback, false)
    }

    pub fn listen_with_options<T, F>(
        &mut self,
        provider: &'static Provider<T>,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        T: PartialEq + 'static,
        F: FnMut(Option<&T>, &T) + 'static,
    {
        // Providerが未初期化なら生成する
        self.ensure_initialized(provider, None)?;

        let initial = if fire_immediately {
            let pointer = self
                .pointer_manager
                .get(provider.id())
                .ok_or(ContainerError::MissingState)?;

            let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

            Some(element.read_cached().ok_or(ContainerError::MissingState)?)
        } else {
            None
        };

        self.subscription_store
            .register(provider, callback, initial)
    }

    pub(crate) fn rebuild_existing<T: 'static>(
        &mut self,
        id: ProviderId,
        frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError> {
        // -------------------------
        // ① Prepare
        // -------------------------

        let build_provider = {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

            element.prepare_build()
        };

        let Some(provider) = build_provider else {
            self.maybe_dirty.remove(&id);

            return Ok(());
        };

        // -------------------------
        // ② Build
        // -------------------------

        let (next, dependencies) = {
            // この自伝ではBuildContextのDependenciesはからのまま
            let context = BuildContext::new(self, frame);

            let mut ref_ = Ref::new(context);

            // 新しい状態を生成
            // ここでfactoryが実行される。factory内にref.watchがあると
            // このproviderに対応するrefのcontextが更新される
            let next = provider.create(&mut ref_)?;

            // 今回のbuild中にwatchされた依存先
            let dependencies = ref_.into_dependencies();

            (next, dependencies)
        };

        // -------------------------
        // ③ Validate
        // ちゃんとグラフで繋がり、ref.watchによってちゃんと接続できるか
        // ②でdependenciesを追加する処理が追加されたらコメントアウトを消す
        // -------------------------

        for &dependency in &dependencies {
            if self.dependency_graph.reaches(dependency, id) {
                return Err(ContainerError::CircularDependency(id));
            }
        }

        // -------------------------
        // ④ Commit
        // -------------------------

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

        // 状態の生成に成功した場合だけグラフを更新
        self.dependency_graph.replace_dependencies(id, dependencies);

        self.maybe_dirty.remove(&id);

        // -------------------------
        // ⑤ Propagate
        // -------------------------

        if update.kind == UpdateKind::Changed {
            // 内部の依存関係へ変更を伝播
            self.mark_dependents_changed(id);

            // -------------------------
            // ⑥ Notify
            // -------------------------

            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;

            let element = pointer.typed::<T>().ok_or(ContainerError::TypeMismatch)?;

            let current = element.read_cached().ok_or(ContainerError::MissingState)?;

            // 外部の購読者へ変更通知
            self.subscription_store
                .notify(id, update.previous.as_ref(), current)?;
        }

        Ok(())
    }

    pub fn unsubscribe(&mut self, subscription: &Subscription) -> bool {
        let id = subscription.provider_id();

        let removed = self.subscription_store.remove(subscription);

        if removed && self.subscription_store.listener_count(id) == 0 {
            self.scheduler.cancel_refresh(id);
        }

        removed
    }

    pub fn listener_count<P: ProviderBase>(&self, provider: &'static P) -> usize {
        self.subscription_store.listener_count(provider.id())
    }

    pub fn refresh<T: Clone + PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
    ) -> Result<T, ContainerError> {
        self.invalidate(provider);

        self.read(provider)
    }

    pub fn exists<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.pointer_manager.contains(provider.id())
    }

    pub fn remove<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        let id = provider.id();

        if !self.pointer_manager.contains(id) {
            return false;
        }

        // 依存者への変更伝播
        self.mark_dependents_changed(id);

        // 依存グラフから削除
        self.dependency_graph.remove_node(id);

        // Maybe dirtyから削除
        self.maybe_dirty.remove(&id);

        // Schedulerから削除
        self.scheduler.cancel_refresh(id);

        // 外部購読者を削除
        self.subscription_store.remove_provider(id);

        // Elementを削除
        self.pointer_manager.remove(id).is_some()
    }

    pub fn clear(&mut self) {
        self.scheduler.clear();

        self.subscription_store.clear();

        self.dependency_graph.clear();

        self.maybe_dirty.clear();

        self.pointer_manager.clear();
    }

    pub fn len(&self) -> usize {
        self.pointer_manager.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for ProviderContainer {
    fn default() -> Self {
        Self::new()
    }
}
