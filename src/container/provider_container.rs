use alloc::{
    boxed::Box,
    collections::{BTreeSet, VecDeque},
    rc::Rc,
    vec::Vec,
};
use core::{
    any::Any,
    cell::RefCell,
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

use crate::{
    async_support::{
        async_value::AsyncValue,
        driver::{AsyncTaskDriver, TaskPollStatus},
        stream::{BoxFuture, BoxStream},
    },
    container::pointer_manager::ProviderPointerManager,
    dependency::{
        edge::{DependencyEdge, EdgeFilter},
        graph::DependencyGraph,
    },
    element::element::{ElementStatus, UpdateKind},
    provider::{
        base::{NotifierReadable, ProviderBase, ProviderId, ReadableProvider},
        override_provider::ProviderOverride,
        state::StateProvider,
    },
    reference::{
        build_context::{BuildContext, BuildFrame},
        provider_ref::Ref,
    },
    subscription::{
        AsyncWatcher, Subscription, subscription_store::SubscriptionStore, watcher::WatcherShared,
    },
};

const MAX_STREAM_ITEMS_PER_POLL: usize = 32;
const MAX_STEP_PASSES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerError {
    TypeMismatch,
    MissingState,
    CircularDependency(ProviderId),
    SubscriptionIdExhausted,
}

pub struct ProviderContainer {
    pointer_manager: ProviderPointerManager,
    dependency_graph: DependencyGraph,
    subscription_store: SubscriptionStore,
    async_driver: AsyncTaskDriver,
    notification_queue: VecDeque<ProviderId>,
    is_flushing: bool,
}

impl ProviderContainer {
    pub const fn new() -> Self {
        Self {
            pointer_manager: ProviderPointerManager::new(),
            dependency_graph: DependencyGraph::new(),
            subscription_store: SubscriptionStore::new(),
            async_driver: AsyncTaskDriver::new(),
            notification_queue: VecDeque::new(),
            is_flushing: false,
        }
    }

    /// Creates a container pre-configured with provider overrides (ideal for mocking sensors/HAL in tests).
    pub fn with_overrides<I>(overrides: I) -> Self
    where
        I: IntoIterator<Item = ProviderOverride>,
    {
        let mut container = Self::new();
        for item in overrides {
            container.override_provider(item);
        }
        container
    }

    /// Installs or replaces a provider override on this container.
    pub fn override_provider(&mut self, item: ProviderOverride) {
        let (id, pointer) = item.into_parts();
        self.async_driver.cancel(id);
        if let Some(mut old) = self.pointer_manager.remove(id) {
            old.dispose_state();
        }
        self.pointer_manager.insert_override(id, pointer);
        let direct_dependents = self.dependency_graph.dependents_of(id);
        if !direct_dependents.is_empty() {
            self.mark_direct_dirty_and_transitive_check(&direct_dependents);
        }
        let _ = self.flush_reactive_updates();
    }

    /// Reads and clones a provider's value, initializing or rebuilding it if needed.
    pub fn read<P>(&mut self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_read(provider).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::read failed for `{}`: {:?}",
                provider.name(),
                err
            )
        })
    }

    /// Borrows a provider's cached value without cloning, initializing or rebuilding it if needed.
    pub fn read_ref<P>(&mut self, provider: &'static P) -> &P::State
    where
        P: ReadableProvider,
    {
        self.try_read_ref(provider).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::read_ref failed for `{}`: {:?}",
                provider.name(),
                err
            )
        })
    }

    pub fn try_read<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_read_ref(provider).map(Clone::clone)
    }

    pub fn try_read_ref<P>(&mut self, provider: &'static P) -> Result<&P::State, ContainerError>
    where
        P: ReadableProvider,
    {
        self.pointer_manager.upsert(provider);
        self.ensure_typed_up_to_date::<P::State>(provider.id(), None)?;
        self.flush_reactive_updates()?;
        self.ensure_typed_up_to_date::<P::State>(provider.id(), None)?;

        let pointer = self
            .pointer_manager
            .get(provider.id())
            .ok_or(ContainerError::MissingState)?;
        let element = pointer
            .typed::<P::State>()
            .ok_or(ContainerError::TypeMismatch)?;
        element.read_cached().ok_or(ContainerError::MissingState)
    }

    /// Sets the value of a `StateProvider`, propagating changes to watched dependents and listeners.
    pub fn set<T: 'static>(&mut self, provider: &'static StateProvider<T>, next: T) {
        self.try_set(provider, next).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::set failed for `{}`: {:?}",
                provider.name(),
                err
            )
        });
    }

    pub fn try_set<T: 'static>(
        &mut self,
        provider: &'static StateProvider<T>,
        next: T,
    ) -> Result<(), ContainerError> {
        self.try_set_provider_state(provider, next)
    }

    /// Mutates a `StateProvider` in place without requiring `Clone`, propagating changes downstream.
    pub fn update<T: 'static, R, F>(
        &mut self,
        provider: &'static StateProvider<T>,
        updater: F,
    ) -> R
    where
        F: FnOnce(&mut T) -> R,
    {
        self.try_update(provider, updater).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::update failed for `{}`: {:?}",
                provider.name(),
                err
            )
        })
    }

    pub fn try_update<T: 'static, R, F>(
        &mut self,
        provider: &'static StateProvider<T>,
        updater: F,
    ) -> Result<R, ContainerError>
    where
        F: FnOnce(&mut T) -> R,
    {
        self.try_update_provider_state(provider, updater)
    }

    /// Returns a typed handle to a `NotifierProvider`, `AsyncNotifierProvider`, or `StreamNotifierProvider`.
    pub fn notifier<P: NotifierReadable>(&mut self, provider: &'static P) -> P::Handle<'_> {
        provider.create_handle(self)
    }

    /// Returns `true` if there are in-flight `Future` or `Stream` tasks managed by this container.
    pub fn has_active_async_tasks(&self) -> bool {
        !self.async_driver.is_empty()
    }

    /// Returns the number of active `Future` / `Stream` tasks currently registered in this container.
    pub fn active_async_task_count(&self) -> usize {
        self.async_driver.len()
    }

    /// Polls all active `FutureProvider`, `AsyncNotifierProvider`, `StreamProvider`, and
    /// `StreamNotifierProvider` tasks once using the given async executor [`Context`].
    ///
    /// Returns the number of state transitions applied.
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> usize {
        let snapshot = self.async_driver.active_ids();
        let mut progressed = 0usize;

        for (id, generation) in snapshot {
            let mut stream_budget = 0usize;
            loop {
                match self.async_driver.poll_one(id, generation, cx) {
                    TaskPollStatus::Pending | TaskPollStatus::StreamEnded => break,
                    TaskPollStatus::ReadyComplete(commit) => {
                        let _ = commit(self);
                        progressed += 1;
                        break;
                    }
                    TaskPollStatus::ReadyContinue(commit) => {
                        let _ = commit(self);
                        progressed += 1;
                        stream_budget += 1;
                        if stream_budget >= MAX_STREAM_ITEMS_PER_POLL {
                            // Yield back to bare-metal executor so sibling tasks never starve.
                            cx.waker().wake_by_ref();
                            break;
                        }
                    }
                }
            }
        }

        progressed
    }

    /// Drives all immediately-ready async/stream tasks synchronously without requiring an external
    /// async runtime (ideal for bare-metal `loop {}` superloops and unit tests).
    ///
    /// Returns the total number of state transitions applied in this tick.
    pub fn step_async(&mut self) -> usize {
        static STEP_WOKE: AtomicBool = AtomicBool::new(false);

        unsafe fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(core::ptr::null(), &VTABLE)
        }
        unsafe fn wake(_: *const ()) {
            STEP_WOKE.store(true, Ordering::SeqCst);
        }
        unsafe fn wake_by_ref(_: *const ()) {
            STEP_WOKE.store(true, Ordering::SeqCst);
        }
        unsafe fn drop(_: *const ()) {}

        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);

        let waker = unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut total = 0usize;

        for _ in 0..MAX_STEP_PASSES {
            STEP_WOKE.store(false, Ordering::SeqCst);
            let n = self.poll_async(&mut cx);
            total += n;
            if n == 0 && !STEP_WOKE.load(Ordering::SeqCst) {
                break;
            }
            if !self.has_active_async_tasks() {
                break;
            }
        }

        total
    }

    /// Returns a `Future` that suspends until at least one active async/stream provider progresses
    /// (or resolves immediately with `0` if no async tasks are active).
    ///
    /// Ideal for Embassy / Tokio driver tasks (`container.drive_once().await`), allowing the MCU
    /// to sleep (`WFI`) while all tasks are `Poll::Pending`.
    pub fn drive_once(&mut self) -> DriveOnce<'_> {
        DriveOnce { container: self }
    }

    /// Awaits the first non-`Loading` result (`Ok(T)` or `Err(E)`) of any async or stream provider,
    /// mirroring Riverpod's `await container.read(myProvider.future)`.
    pub fn resolve<P, T, E>(&mut self, provider: &'static P) -> ResolveFuture<'_, P>
    where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: Clone,
        E: Clone,
    {
        ResolveFuture {
            container: self,
            provider,
        }
    }

    pub(crate) fn register_build_future<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        future: BoxFuture<Result<T, E>>,
    ) {
        self.async_driver.spawn_future(id, future);
    }

    pub(crate) fn register_build_stream<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        stream: BoxStream<Result<T, E>>,
    ) {
        self.async_driver.spawn_stream(id, stream);
    }

    pub(crate) fn cancel_async_task(&mut self, id: ProviderId) -> bool {
        self.async_driver.cancel(id)
    }

    pub(crate) fn commit_existing_state<S: 'static>(
        &mut self,
        id: ProviderId,
        next: S,
    ) -> Result<(), ContainerError> {
        let Some(pointer) = self.pointer_manager.get_mut(id) else {
            return Ok(());
        };
        let element = pointer
            .typed_mut::<S>()
            .ok_or(ContainerError::TypeMismatch)?;

        let already_queued = element.has_pending_notification();
        let kind = element.set_value(next);
        let matching_subs = if kind == UpdateKind::Changed {
            if !already_queued {
                self.notification_queue.push_back(id);
            }
            let next_ref = element.read_cached().ok_or(ContainerError::MissingState)?;
            self.dependency_graph
                .matching_dependents(id, next_ref as &dyn Any)
        } else {
            Vec::new()
        };

        if kind == UpdateKind::Changed {
            self.mark_direct_dirty_and_transitive_check(&matching_subs);
            self.flush_reactive_updates()?;
        }

        Ok(())
    }

    pub(crate) fn set_async_provider_state<P>(
        &mut self,
        provider: &'static P,
        next: P::State,
        cancel_task: bool,
    ) where
        P: ReadableProvider,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        if cancel_task {
            self.async_driver.cancel(id);
        }
        self.commit_existing_state::<P::State>(id, next)
            .unwrap_or_else(|err| {
                panic!(
                    "Failed to update async state for `{}`: {:?}",
                    provider.name(),
                    err
                )
            });
    }

    pub(crate) fn spawn_for_async_provider<P, T, E>(
        &mut self,
        provider: &'static P,
        future: BoxFuture<Result<T, E>>,
        reset_loading: bool,
    ) where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: 'static,
        E: 'static,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        let is_uninit = self
            .pointer_manager
            .get(id)
            .is_some_and(|p| p.status() == ElementStatus::Uninitialized);

        if reset_loading || is_uninit {
            self.set_async_provider_state(provider, AsyncValue::Loading, true);
        } else {
            self.async_driver.cancel(id);
        }
        self.async_driver.spawn_future(id, future);
    }

    pub(crate) fn spawn_stream_for_provider<P, T, E>(
        &mut self,
        provider: &'static P,
        stream: BoxStream<Result<T, E>>,
        reset_loading: bool,
    ) where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: 'static,
        E: 'static,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        let is_uninit = self
            .pointer_manager
            .get(id)
            .is_some_and(|p| p.status() == ElementStatus::Uninitialized);

        if reset_loading || is_uninit {
            self.set_async_provider_state(provider, AsyncValue::Loading, true);
        } else {
            self.async_driver.cancel(id);
        }
        self.async_driver.spawn_stream(id, stream);
    }

    pub(crate) fn set_provider_state<P>(&mut self, provider: &'static P, next: P::State)
    where
        P: ReadableProvider,
    {
        self.try_set_provider_state(provider, next)
            .unwrap_or_else(|err| {
                panic!(
                    "Failed to set state for `{}`: {:?}",
                    provider.name(),
                    err
                )
            });
    }

    pub(crate) fn try_set_provider_state<P>(
        &mut self,
        provider: &'static P,
        next: P::State,
    ) -> Result<(), ContainerError>
    where
        P: ReadableProvider,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        if self
            .pointer_manager
            .get(id)
            .is_some_and(|p| p.status() == ElementStatus::Uninitialized)
        {
            self.ensure_typed_up_to_date::<P::State>(id, None)?;
        }

        self.commit_existing_state::<P::State>(id, next)
    }

    pub(crate) fn update_provider_state<P, R, F>(
        &mut self,
        provider: &'static P,
        updater: F,
    ) -> R
    where
        P: ReadableProvider,
        F: FnOnce(&mut P::State) -> R,
    {
        self.try_update_provider_state(provider, updater)
            .unwrap_or_else(|err| {
                panic!(
                    "Failed to update state for `{}`: {:?}",
                    provider.name(),
                    err
                )
            })
    }

    pub(crate) fn try_update_provider_state<P, R, F>(
        &mut self,
        provider: &'static P,
        updater: F,
    ) -> Result<R, ContainerError>
    where
        P: ReadableProvider,
        F: FnOnce(&mut P::State) -> R,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        self.ensure_typed_up_to_date::<P::State>(id, None)?;

        let (result, matching_subs) = {
            let pointer = self
                .pointer_manager
                .get_mut(id)
                .ok_or(ContainerError::MissingState)?;
            let element = pointer
                .typed_mut::<P::State>()
                .ok_or(ContainerError::TypeMismatch)?;

            let already_queued = element.has_pending_notification();
            let state_mut = element
                .read_cached_mut()
                .ok_or(ContainerError::MissingState)?;
            let result = updater(state_mut);
            element.queue_in_place_change();
            if !already_queued {
                self.notification_queue.push_back(id);
            }
            let next_ref = element.read_cached().ok_or(ContainerError::MissingState)?;
            let subs = self
                .dependency_graph
                .matching_dependents(id, next_ref as &dyn Any);
            (result, subs)
        };

        self.mark_direct_dirty_and_transitive_check(&matching_subs);
        self.flush_reactive_updates()?;
        Ok(result)
    }

    pub(crate) fn read_ref_with_parent<P>(
        &mut self,
        provider: &'static P,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<&P::State, ContainerError>
    where
        P: ReadableProvider,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        self.ensure_typed_up_to_date::<P::State>(id, parent)?;

        let pointer = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?;
        let element = pointer
            .typed::<P::State>()
            .ok_or(ContainerError::TypeMismatch)?;
        element.read_cached().ok_or(ContainerError::MissingState)
    }

    pub(crate) fn record_watch_edge(&mut self, edge: DependencyEdge) {
        self.dependency_graph.add_watch_edge(edge);
    }

    pub(crate) fn record_select_edge(&mut self, edge: DependencyEdge, filter: Box<dyn EdgeFilter>) {
        self.dependency_graph.add_select_edge(edge, filter);
    }

    pub(crate) fn register_on_dispose(&mut self, id: ProviderId, callback: Box<dyn FnOnce()>) {
        if let Some(pointer) = self.pointer_manager.get_mut(id) {
            pointer.register_on_dispose(callback);
        }
    }

    pub(crate) fn set_keep_alive(&mut self, id: ProviderId, keep_alive: bool) {
        if let Some(pointer) = self.pointer_manager.get_mut(id) {
            pointer.set_keep_alive(keep_alive);
        }
    }

    pub(crate) fn ensure_any_up_to_date(
        &mut self,
        id: ProviderId,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        let Some(ensure_fn) = self
            .pointer_manager
            .get(id)
            .map(|pointer| pointer.ensure_up_to_date_fn())
        else {
            return Ok(());
        };
        ensure_fn(self, id, parent)
    }

    pub(crate) fn ensure_typed_up_to_date<T: 'static>(
        &mut self,
        id: ProviderId,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(), ContainerError> {
        if let Some(parent) = parent
            && parent.contains(id)
        {
            return Err(ContainerError::CircularDependency(id));
        }

        let status = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?
            .status();

        match status {
            ElementStatus::Clean => return Ok(()),
            ElementStatus::Check => {
                let deps = self.dependency_graph.dependencies_of(id);
                {
                    let check_frame = BuildFrame::new(id, parent);
                    for dep_id in deps {
                        self.ensure_any_up_to_date(dep_id, Some(&check_frame))?;
                    }
                }

                let after_status = self
                    .pointer_manager
                    .get(id)
                    .ok_or(ContainerError::MissingState)?
                    .status();
                if after_status == ElementStatus::Check {
                    if let Some(pointer) = self.pointer_manager.get_mut(id) {
                        pointer.mark_clean();
                    }
                    return Ok(());
                }
                if after_status == ElementStatus::Clean {
                    return Ok(());
                }
            }
            ElementStatus::Uninitialized | ElementStatus::Dirty => {}
        }

        // ① Prepare rebuild: cancel any previous in-flight async task, run `on_dispose` hooks, clear stale edges.
        self.async_driver.cancel(id);
        let old_deps = self.dependency_graph.clear_dependencies_of(id);
        let mut builder = {
            let pointer = self
                .pointer_manager
                .get_mut(id)
                .ok_or(ContainerError::MissingState)?;
            pointer.run_dispose_callbacks();
            let element = pointer
                .typed_mut::<T>()
                .ok_or(ContainerError::TypeMismatch)?;
            element.take_builder()?
        };

        // ② Build with active `BuildFrame`
        let build_result = {
            let frame = BuildFrame::new(id, parent);
            let context = BuildContext::new(self, &frame);
            let mut ref_ = Ref::new(context);
            builder.call(&mut ref_)
        };

        if let Some(pointer) = self.pointer_manager.get_mut(id)
            && let Some(element) = pointer.typed_mut::<T>()
        {
            element.restore_builder(builder);
        }

        let next = build_result?;

        // ③ Commit value & enqueue downstream dirtying + notification if changed.
        let (kind, matching_subs) = {
            let pointer = self
                .pointer_manager
                .get_mut(id)
                .ok_or(ContainerError::MissingState)?;
            let element = pointer
                .typed_mut::<T>()
                .ok_or(ContainerError::TypeMismatch)?;

            let already_queued = element.has_pending_notification();
            let kind = element.set_value(next);
            if kind == UpdateKind::Changed {
                if !already_queued {
                    self.notification_queue.push_back(id);
                }
                let next_ref = element.read_cached().ok_or(ContainerError::MissingState)?;
                let subs = self
                    .dependency_graph
                    .matching_dependents(id, next_ref as &dyn Any);
                (kind, subs)
            } else {
                (kind, Vec::new())
            }
        };

        if kind == UpdateKind::Changed {
            self.mark_direct_dirty_and_transitive_check(&matching_subs);
        }

        // ④ Cascade auto-dispose on dropped conditional dependencies.
        for old_dep in old_deps {
            if !parent.is_some_and(|p| p.contains(old_dep)) {
                self.try_auto_dispose_cascade(old_dep);
            }
        }

        Ok(())
    }

    fn mark_direct_dirty_and_transitive_check(&mut self, direct_dirty: &[ProviderId]) {
        let mut check_stack = Vec::new();
        for &sub_id in direct_dirty {
            self.async_driver.cancel(sub_id);
            if let Some(pointer) = self.pointer_manager.get_mut(sub_id) {
                pointer.invalidate();
            }
            for transitive in self.dependency_graph.dependents_of(sub_id) {
                check_stack.push(transitive);
            }
        }

        let mut visited = BTreeSet::new();
        while let Some(node_id) = check_stack.pop() {
            if !visited.insert(node_id) {
                continue;
            }
            if let Some(pointer) = self.pointer_manager.get_mut(node_id) {
                pointer.mark_check();
            }
            for next in self.dependency_graph.dependents_of(node_id) {
                check_stack.push(next);
            }
        }
    }

    fn mark_dependents_on_invalidate(&mut self, root_id: ProviderId) {
        let mut check_stack = self.dependency_graph.dependents_of(root_id);
        let mut visited = BTreeSet::new();
        while let Some(node_id) = check_stack.pop() {
            if !visited.insert(node_id) {
                continue;
            }
            if let Some(pointer) = self.pointer_manager.get_mut(node_id) {
                pointer.mark_check();
            }
            for next in self.dependency_graph.dependents_of(node_id) {
                check_stack.push(next);
            }
        }
    }

    fn flush_reactive_updates(&mut self) -> Result<(), ContainerError> {
        if self.is_flushing {
            return Ok(());
        }
        self.is_flushing = true;

        let result = (|| -> Result<(), ContainerError> {
            loop {
                let listened = self.subscription_store.listened_provider_ids();
                let mut needs_rebuild = Vec::new();
                for id in listened {
                    if let Some(pointer) = self.pointer_manager.get(id)
                        && matches!(
                            pointer.status(),
                            ElementStatus::Dirty | ElementStatus::Check
                        )
                    {
                        needs_rebuild.push(id);
                    }
                }

                if !needs_rebuild.is_empty() {
                    for id in needs_rebuild {
                        self.ensure_any_up_to_date(id, None)?;
                    }
                    continue;
                }

                let Some(notif_id) = self.notification_queue.pop_front() else {
                    break;
                };

                if let Some(pointer) = self.pointer_manager.get_mut(notif_id) {
                    pointer.flush_notification(&mut self.subscription_store)?;
                }
            }
            Ok(())
        })();

        self.is_flushing = false;
        result
    }

    fn try_auto_dispose_cascade(&mut self, start_id: ProviderId) {
        let mut queue = VecDeque::new();
        queue.push_back(start_id);

        while let Some(id) = queue.pop_front() {
            let should_dispose = self.pointer_manager.get(id).is_some_and(|pointer| {
                pointer.is_auto_dispose()
                    && !pointer.is_keep_alive()
                    && self.subscription_store.listener_count(id) == 0
                    && !self.dependency_graph.has_dependents(id)
            });

            if !should_dispose {
                continue;
            }

            self.async_driver.cancel(id);
            let upstream_deps = self.dependency_graph.remove_node(id);
            let is_override = self
                .pointer_manager
                .get(id)
                .is_some_and(|pointer| pointer.is_override());

            if is_override {
                if let Some(pointer) = self.pointer_manager.get_mut(id) {
                    pointer.dispose_state();
                }
            } else if let Some(mut pointer) = self.pointer_manager.remove(id) {
                pointer.dispose_state();
            }

            for dep in upstream_deps {
                queue.push_back(dep);
            }
        }
    }

    /// Disposes all currently unused `auto_dispose` providers (0 listeners, 0 dependents, not `keep_alive`).
    pub fn dispose_unused(&mut self) {
        let all_ids = self.pointer_manager.ids();
        for id in all_ids {
            self.try_auto_dispose_cascade(id);
        }
    }

    pub fn invalidate<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        let id = provider.id();
        self.async_driver.cancel(id);
        let existed = match self.pointer_manager.get_mut(id) {
            Some(pointer) => {
                pointer.invalidate();
                true
            }
            None => false,
        };

        if existed {
            self.mark_dependents_on_invalidate(id);
            let _ = self.flush_reactive_updates();
        }
        existed
    }

    pub fn listen<P, F>(&mut self, provider: &'static P, callback: F) -> Subscription
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen(provider, callback).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::listen failed for `{}`: {:?}",
                provider.name(),
                err
            )
        })
    }

    pub fn try_listen<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen_with_options(provider, callback, false)
    }

    pub fn listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Subscription
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen_with_options(provider, callback, fire_immediately)
            .unwrap_or_else(|err| {
                panic!(
                    "ProviderContainer::listen_with_options failed for `{}`: {:?}",
                    provider.name(),
                    err
                )
            })
    }

    pub fn try_listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        self.ensure_typed_up_to_date::<P::State>(id, None)?;
        self.flush_reactive_updates()?;

        let initial = if fire_immediately {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;
            let element = pointer
                .typed::<P::State>()
                .ok_or(ContainerError::TypeMismatch)?;
            Some(element.read_cached().ok_or(ContainerError::MissingState)?)
        } else {
            None
        };

        self.subscription_store.register(provider, callback, initial)
    }

    /// Creates an async-friendly `AsyncWatcher` (`Future` + non-blocking `try_next`) for bare-metal executors.
    pub fn watch_async<P>(&mut self, provider: &'static P) -> AsyncWatcher<P::State>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        let shared = Rc::new(RefCell::new(WatcherShared::new()));
        let shared_cb = Rc::clone(&shared);
        let sub = self.listen(provider, move |_prev, next| {
            shared_cb.borrow_mut().push(next.clone());
        });
        AsyncWatcher::new(sub, shared)
    }

    pub fn unsubscribe(&mut self, subscription: &Subscription) -> bool {
        let removed = self.subscription_store.remove(subscription);
        if removed {
            self.try_auto_dispose_cascade(subscription.provider_id());
        }
        removed
    }

    pub fn listener_count<P: ProviderBase>(&self, provider: &'static P) -> usize {
        self.subscription_store.listener_count(provider.id())
    }

    pub fn refresh<P>(&mut self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.invalidate(provider);
        self.read(provider)
    }

    pub fn try_refresh<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.invalidate(provider);
        self.try_read(provider)
    }

    pub fn exists<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.pointer_manager
            .get(provider.id())
            .is_some_and(|p| p.status() != ElementStatus::Uninitialized)
    }

    pub fn remove<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        let id = provider.id();
        self.async_driver.cancel(id);
        self.subscription_store.remove_provider(id);
        let old_deps = self.dependency_graph.remove_node(id);
        let removed = if let Some(mut pointer) = self.pointer_manager.remove(id) {
            pointer.dispose_state();
            true
        } else {
            false
        };
        for dep in old_deps {
            self.try_auto_dispose_cascade(dep);
        }
        removed
    }

    pub fn clear(&mut self) {
        self.async_driver.clear();
        self.notification_queue.clear();
        self.subscription_store.clear();
        self.dependency_graph.clear();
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

/// Future returned by [`ProviderContainer::drive_once`].
pub struct DriveOnce<'a> {
    container: &'a mut ProviderContainer,
}

impl Future for DriveOnce<'_> {
    type Output = usize;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.container.has_active_async_tasks() {
            return Poll::Ready(0);
        }
        let n = self.container.poll_async(cx);
        if n > 0 || !self.container.has_active_async_tasks() {
            Poll::Ready(n)
        } else {
            Poll::Pending
        }
    }
}

/// Future returned by [`ProviderContainer::resolve`], resolving to `Result<T, E>` once the
/// target async/stream provider leaves `AsyncValue::Loading`.
pub struct ResolveFuture<'a, P: 'static> {
    container: &'a mut ProviderContainer,
    provider: &'static P,
}

impl<P, T, E> Future for ResolveFuture<'_, P>
where
    P: ReadableProvider<State = AsyncValue<T, E>>,
    T: Clone,
    E: Clone,
{
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        match this.container.read_ref(this.provider) {
            AsyncValue::Data(v) => return Poll::Ready(Ok(v.clone())),
            AsyncValue::Error(e) => return Poll::Ready(Err(e.clone())),
            AsyncValue::Loading => {}
        }

        let _ = this.container.poll_async(cx);

        match this.container.read_ref(this.provider) {
            AsyncValue::Data(v) => Poll::Ready(Ok(v.clone())),
            AsyncValue::Error(e) => Poll::Ready(Err(e.clone())),
            AsyncValue::Loading => Poll::Pending,
        }
    }
}
