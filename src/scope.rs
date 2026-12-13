use alloc::{rc::Rc, vec::Vec};
use core::task::Context;

use crate::{
    async_runtime::AsyncPollReport, container::provider_container::ProviderContainer,
    scheduler::FlushReport,
};

use crate::{
    consumer::{Consumer, ConsumerError, ConsumerState},
    reference::consumer_ref::ConsumerRef,
};

/// Owns provider state and the runtime that updates it.
///
/// Provider definitions can be shared between scopes, while each scope keeps
/// its own values, subscriptions, and asynchronous jobs.
pub struct ProviderScope {
    pub(crate) container: ProviderContainer,
    owner: Rc<()>,
    consumers: Vec<Rc<ConsumerState>>,
}

impl ProviderScope {
    pub fn new() -> Self {
        Self {
            container: ProviderContainer::new(),
            owner: Rc::new(()),
            consumers: Vec::new(),
        }
    }

    /// Creates a consumer whose subscriptions belong to this scope.
    pub fn consumer(&mut self) -> Consumer {
        self.cleanup_consumers();

        let state = Rc::new(ConsumerState::new(Rc::downgrade(&self.owner)));
        self.consumers.push(Rc::clone(&state));
        Consumer::new(state)
    }

    /// Builds a consumer with a short-lived ref and updates its watch set.
    pub fn build_consumer<R>(
        &mut self,
        consumer: &mut Consumer,
        build: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        consumer.build(self, build)
    }

    /// Gives a consumer a short-lived ref without changing its build watch set.
    pub fn with_consumer<R>(
        &mut self,
        consumer: &mut Consumer,
        action: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        consumer.with_ref(self, action)
    }

    /// Processes provider refreshes queued by changed dependencies.
    pub fn flush(&mut self) -> FlushReport {
        self.cleanup_consumers();
        self.container.flush()
    }

    /// Whether provider refreshes remain queued for the next flush.
    pub fn has_pending_refreshes(&self) -> bool {
        self.container.has_pending_refreshes()
    }

    /// Number of provider refreshes currently queued.
    pub fn pending_refresh_count(&self) -> usize {
        self.container.pending_refresh_count()
    }

    /// Number of running asynchronous jobs.
    pub fn live_async_jobs(&self) -> usize {
        self.container.live_async_jobs()
    }

    /// Drops all provider state while retaining the scope and its configuration.
    pub fn clear(&mut self) {
        self.cleanup_consumers();
        self.container.clear();
        for consumer in &self.consumers {
            consumer.reset_after_scope_clear();
        }
    }

    /// Number of direct dependencies currently recorded for a provider.
    pub fn dependency_count<P: crate::provider::ProviderBase>(
        &self,
        provider: &'static P,
    ) -> usize {
        self.container.dependency_count(provider)
    }

    /// Whether this scope currently contains any provider state.
    pub fn is_empty(&self) -> bool {
        self.container.is_empty()
    }

    /// Processes queued refreshes and advances asynchronous providers once.
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> AsyncPollReport {
        self.cleanup_consumers();
        self.container.poll_async(cx)
    }

    pub(crate) fn owns(&self, owner: &alloc::rc::Weak<()>) -> bool {
        owner
            .upgrade()
            .is_some_and(|owner| Rc::ptr_eq(&owner, &self.owner))
    }

    pub(crate) fn cleanup_consumers(&mut self) {
        let mut index = 0;
        while index < self.consumers.len() {
            if self.consumers[index].is_alive() {
                index += 1;
                continue;
            }

            let state = self.consumers.remove(index);
            let subscriptions = state.take_subscriptions();
            for subscription in subscriptions.into_values() {
                self.container.unsubscribe(&subscription);
            }
        }
    }
}

impl Default for ProviderScope {
    fn default() -> Self {
        Self::new()
    }
}
