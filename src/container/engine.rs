use alloc::{
    boxed::Box,
    collections::{BTreeSet, VecDeque},
    vec::Vec,
};
use core::any::Any;

use crate::{
    container::{error::ContainerError, provider_container::ProviderContainer},
    dependency::edge::{DependencyEdge, EdgeFilter},
    element::element::{ElementStatus, UpdateKind},
    provider::base::{ProviderId, ReadableProvider},
    reference::{
        build_context::{BuildContext, BuildFrame},
        provider_ref::Ref,
    },
};

impl ProviderContainer {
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

    pub(super) fn mark_direct_dirty_and_transitive_check(&mut self, direct_dirty: &[ProviderId]) {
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

    pub(super) fn mark_dependents_on_invalidate(&mut self, root_id: ProviderId) {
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

    pub(super) fn flush_reactive_updates(&mut self) -> Result<(), ContainerError> {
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

    pub(super) fn try_auto_dispose_cascade(&mut self, start_id: ProviderId) {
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
}
