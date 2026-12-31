use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};
use core::{
    any::Any,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{
    container::provider_container::ContainerError,
    provider::base::{ProviderId, ReadableProvider},
    subscription::{
        listener::{ErasedListener, Listener},
        subscription::{Subscription, SubscriptionId},
    },
};

type ListenerMap = BTreeMap<SubscriptionId, Box<dyn ErasedListener>>;

static NEXT_STORE_ID: AtomicUsize = AtomicUsize::new(1);

fn alloc_store_id() -> usize {
    #[cfg(target_has_atomic = "ptr")]
    let id = NEXT_STORE_ID.fetch_add(1, Ordering::Relaxed);

    #[cfg(not(target_has_atomic = "ptr"))]
    let id = {
        let cur = NEXT_STORE_ID.load(Ordering::Relaxed);
        NEXT_STORE_ID.store(cur.wrapping_add(1), Ordering::Relaxed);
        cur
    };

    if id == 0 { 1 } else { id }
}

pub(crate) struct SubscriptionStore {
    next_id: u64,
    store_id: usize,
    listeners: BTreeMap<ProviderId, ListenerMap>,
}

impl SubscriptionStore {
    pub(crate) const fn new() -> Self {
        Self {
            next_id: 0u64,
            store_id: 0,
            listeners: BTreeMap::new(),
        }
    }

    pub fn register<P, F>(
        &mut self,
        provider: &'static P,
        mut callback: F,
        initial: Option<&P::State>,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let id = SubscriptionId::new(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(ContainerError::SubscriptionIdExhausted)?;

        if self.store_id == 0 {
            self.store_id = alloc_store_id();
        }

        if let Some(value) = initial {
            callback(None, value);
        }

        let provider_id = provider.id();
        let listener = Listener::<P::State, F>::new(callback);
        self.listeners
            .entry(provider_id)
            .or_default()
            .insert(id, Box::new(listener));
        Ok(Subscription::new(id, provider_id, self.store_id))
    }

    pub fn notify<T: 'static>(
        &mut self,
        provider_id: ProviderId,
        previous: Option<&T>,
        next: &T,
    ) -> Result<(), ContainerError> {
        let Some(listeners) = self.listeners.get_mut(&provider_id) else {
            return Ok(());
        };
        let previous = previous.map(|v| v as &dyn Any);
        let next = next as &dyn Any;
        for listen in listeners.values_mut() {
            listen.notify(previous, next)?;
        }
        Ok(())
    }

    pub(crate) fn listened_provider_ids(&self) -> Vec<ProviderId> {
        self.listeners.keys().copied().collect()
    }

    pub(crate) fn remove(&mut self, subscription: &Subscription) -> bool {
        if !subscription.belongs_to(self.store_id) {
            return false;
        }

        let provider_id = subscription.provider_id();

        let (removed, empty) = {
            let Some(listeners) = self.listeners.get_mut(&provider_id) else {
                return false;
            };

            let removed = listeners.remove(&subscription.id()).is_some();

            (removed, listeners.is_empty())
        };

        if empty {
            self.listeners.remove(&provider_id);
        }

        removed
    }

    pub(crate) fn remove_provider(&mut self, provider_id: ProviderId) {
        self.listeners.remove(&provider_id);
    }

    pub(crate) fn listener_count(&self, provider_id: ProviderId) -> usize {
        self.listeners
            .get(&provider_id)
            .map_or(0, |listeners| listeners.len())
    }

    pub(crate) fn clear(&mut self) {
        self.listeners.clear();
    }
}
