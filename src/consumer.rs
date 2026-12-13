use alloc::{
    collections::{BTreeMap, BTreeSet},
    rc::{Rc, Weak},
    vec::Vec,
};
use core::cell::{Cell, RefCell};

use crate::{
    container::provider_container::ContainerError,
    provider::ProviderId,
    scope::ProviderScope,
    subscription::{Subscription, SubscriptionId},
};

use crate::reference::consumer_ref::ConsumerRef;

/// An error returned while using a [`Consumer`] or [`ConsumerRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumerError {
    Container(ContainerError),
    ScopeMismatch,
    Disposed,
    WatchOutsideBuild,
}

impl From<ContainerError> for ConsumerError {
    fn from(error: ContainerError) -> Self {
        Self::Container(error)
    }
}

pub(crate) struct ConsumerState {
    owner: Weak<()>,
    alive: Cell<bool>,
    dirty: Cell<bool>,
    subscriptions: RefCell<BTreeMap<ProviderId, Subscription>>,
    listen_subscriptions: RefCell<BTreeMap<SubscriptionId, Subscription>>,
    next_watches: RefCell<Option<BTreeSet<ProviderId>>>,
    build_listens: RefCell<BTreeSet<SubscriptionId>>,
    next_listens: RefCell<Option<BTreeSet<SubscriptionId>>>,
}

impl ConsumerState {
    pub(crate) fn new(owner: Weak<()>) -> Self {
        Self {
            owner,
            alive: Cell::new(true),
            dirty: Cell::new(true),
            subscriptions: RefCell::new(BTreeMap::new()),
            listen_subscriptions: RefCell::new(BTreeMap::new()),
            next_watches: RefCell::new(None),
            build_listens: RefCell::new(BTreeSet::new()),
            next_listens: RefCell::new(None),
        }
    }

    pub(crate) fn owner(&self) -> &Weak<()> {
        &self.owner
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.get()
    }

    pub(crate) fn mark_dirty(&self) {
        if self.is_alive() {
            self.dirty.set(true);
        }
    }

    pub(crate) fn subscription(&self, id: ProviderId) -> Option<Subscription> {
        self.subscriptions.borrow().get(&id).cloned()
    }

    pub(crate) fn remove_subscription(&self, id: ProviderId) -> Option<Subscription> {
        self.subscriptions.borrow_mut().remove(&id)
    }

    pub(crate) fn add_subscription(&self, id: ProviderId, subscription: Subscription) {
        self.subscriptions
            .borrow_mut()
            .entry(id)
            .or_insert(subscription);
    }

    pub(crate) fn add_listen_subscription(&self, subscription: Subscription) {
        let id = subscription.id();
        self.listen_subscriptions
            .borrow_mut()
            .insert(id, subscription);
        if let Some(next) = self.next_listens.borrow_mut().as_mut() {
            next.insert(id);
        }
    }

    pub(crate) fn remove_listen_subscription(&self, id: SubscriptionId) -> Option<Subscription> {
        self.build_listens.borrow_mut().remove(&id);
        if let Some(next) = self.next_listens.borrow_mut().as_mut() {
            next.remove(&id);
        }
        self.listen_subscriptions.borrow_mut().remove(&id)
    }

    pub(crate) fn record_watch(&self, id: ProviderId) -> Result<(), ConsumerError> {
        self.next_watches
            .borrow_mut()
            .as_mut()
            .ok_or(ConsumerError::WatchOutsideBuild)?
            .insert(id);
        Ok(())
    }

    pub(crate) fn take_subscriptions(&self) -> BTreeMap<SubscriptionId, Subscription> {
        let watches = core::mem::take(&mut *self.subscriptions.borrow_mut());
        let listens = core::mem::take(&mut *self.listen_subscriptions.borrow_mut());
        let mut subscriptions = BTreeMap::new();
        for (_, subscription) in watches {
            subscriptions.insert(subscription.id(), subscription);
        }
        subscriptions.extend(listens);
        subscriptions
    }

    pub(crate) fn reset_after_scope_clear(&self) {
        self.subscriptions.borrow_mut().clear();
        self.listen_subscriptions.borrow_mut().clear();
        self.build_listens.borrow_mut().clear();
        *self.next_watches.borrow_mut() = None;
        *self.next_listens.borrow_mut() = None;
        self.dirty.set(true);
    }

    pub(crate) fn begin_build(&self) -> Vec<Subscription> {
        *self.next_watches.borrow_mut() = Some(BTreeSet::new());
        *self.next_listens.borrow_mut() = Some(BTreeSet::new());

        let previous = core::mem::take(&mut *self.build_listens.borrow_mut());
        previous
            .into_iter()
            .filter_map(|id| self.listen_subscriptions.borrow_mut().remove(&id))
            .collect()
    }

    pub(crate) fn finish_build(&self) -> Vec<Subscription> {
        let next_watches = self.next_watches.borrow_mut().take().unwrap_or_default();
        let stale_watches: Vec<_> = self
            .subscriptions
            .borrow()
            .keys()
            .filter(|id| !next_watches.contains(id))
            .copied()
            .collect();
        let mut stale = Vec::new();
        for id in stale_watches {
            if let Some(subscription) = self.subscriptions.borrow_mut().remove(&id) {
                stale.push(subscription);
            }
        }

        let next_listens = self.next_listens.borrow_mut().take().unwrap_or_default();
        let previous =
            core::mem::replace(&mut *self.build_listens.borrow_mut(), next_listens.clone());
        for id in previous.difference(&next_listens).copied() {
            if let Some(subscription) = self.listen_subscriptions.borrow_mut().remove(&id) {
                stale.push(subscription);
            }
        }
        stale
    }
}

/// A mounted consumer. Its provider watches are replaced by each call to
/// [`Consumer::build`], and are removed when the consumer is disposed.
pub struct Consumer {
    state: Rc<ConsumerState>,
}

impl Consumer {
    pub(crate) fn new(state: Rc<ConsumerState>) -> Self {
        Self { state }
    }

    /// Whether a watched provider changed since the last build began.
    pub fn is_dirty(&self) -> bool {
        self.state.dirty.get()
    }

    /// Reads and watches providers for one consumer build.
    ///
    /// Watches from the previous build that are not used this time are
    /// unsubscribed after the callback returns.
    pub fn build<R>(
        &mut self,
        scope: &mut ProviderScope,
        build: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        scope.cleanup_consumers();
        self.check_scope(scope)?;

        self.state.dirty.set(false);
        for subscription in self.state.begin_build() {
            scope.container.unsubscribe(&subscription);
        }

        let result = {
            let mut ref_ = ConsumerRef::new(&mut scope.container, Rc::clone(&self.state), true);
            build(&mut ref_)
        };

        for subscription in self.state.finish_build() {
            scope.container.unsubscribe(&subscription);
        }

        result
    }

    /// Gives an event handler a short-lived ref without changing its build
    /// watch set. `watch` is intentionally unavailable in this phase.
    pub fn with_ref<R>(
        &mut self,
        scope: &mut ProviderScope,
        action: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        scope.cleanup_consumers();
        self.check_scope(scope)?;

        let mut ref_ = ConsumerRef::new(&mut scope.container, Rc::clone(&self.state), false);
        action(&mut ref_)
    }

    /// Disposes this consumer and removes its subscriptions from the scope.
    pub fn dispose(&mut self, scope: &mut ProviderScope) -> Result<(), ConsumerError> {
        self.check_scope(scope)?;
        self.state.alive.set(false);
        scope.cleanup_consumers();
        Ok(())
    }

    fn check_scope(&self, scope: &ProviderScope) -> Result<(), ConsumerError> {
        if !scope.owns(self.state.owner()) {
            return Err(ConsumerError::ScopeMismatch);
        }
        if !self.state.is_alive() {
            return Err(ConsumerError::Disposed);
        }
        Ok(())
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        // A Consumer cannot access its ProviderScope from Drop. The scope owns
        // the shared state and removes these subscriptions on its next
        // `flush`, `poll_async`, or consumer operation.
        self.state.alive.set(false);
    }
}
