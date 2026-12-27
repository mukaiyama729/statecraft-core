use alloc::collections::VecDeque;

use crate::{
    async_support::driver::AsyncTaskDriver,
    container::pointer_manager::ProviderPointerManager,
    dependency::graph::DependencyGraph,
    element::element::ElementStatus,
    provider::{
        base::{NotifierReadable, ProviderBase, ProviderId, ReadableProvider},
        override_provider::ProviderOverride,
        state::StateProvider,
    },
    subscription::subscription_store::SubscriptionStore,
};

// Re-export for backwards compatibility with `container::provider_container::*` imports.
pub use super::{
    async_ops::{DriveOnce, ResolveFuture},
    error::ContainerError,
};

pub struct ProviderContainer {
    pub(super) pointer_manager: ProviderPointerManager,
    pub(super) dependency_graph: DependencyGraph,
    pub(super) subscription_store: SubscriptionStore,
    pub(super) async_driver: AsyncTaskDriver,
    pub(super) notification_queue: VecDeque<ProviderId>,
    pub(super) is_flushing: bool,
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
