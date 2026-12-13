use alloc::{sync::Weak, vec::Vec};

use crate::{container::ProviderContainer, subscription::Subscription};

struct TrackedSubscription {
    subscription: Subscription,
    lease: Weak<()>,
}

/// The runtime task exclusively owns the actor and its non-Send container.
pub(super) struct Actor {
    pub(super) container: ProviderContainer,
    subscriptions: Vec<TrackedSubscription>,
}

impl Actor {
    pub(super) fn new(container: ProviderContainer) -> Self {
        Self {
            container,
            subscriptions: Vec::new(),
        }
    }

    pub(super) fn track(&mut self, subscription: Subscription, lease: Weak<()>) {
        self.subscriptions.push(TrackedSubscription {
            subscription,
            lease,
        });
    }

    pub(super) fn reap_subscriptions(&mut self) {
        let container = &mut self.container;
        self.subscriptions.retain(|entry| {
            if entry.lease.upgrade().is_none() {
                container.unsubscribe(&entry.subscription);
                false
            } else {
                true
            }
        });
    }
}
