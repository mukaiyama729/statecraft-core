use crate::provider::base::ProviderId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriptionId(u64);

impl SubscriptionId {
    pub(crate) const fn new(id: u64) -> Self {
        Self(id)
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subscription {
    id: SubscriptionId,
    provider_id: ProviderId,
    store_id: usize,
}

impl Subscription {
    pub(crate) const fn new(id: SubscriptionId, provider_id: ProviderId, store_id: usize) -> Self {
        Self {
            id,
            provider_id,
            store_id,
        }
    }

    pub fn id(&self) -> SubscriptionId {
        self.id
    }

    pub fn provider_id(&self) -> ProviderId {
        self.provider_id
    }

    pub(crate) const fn belongs_to(&self, store_id: usize) -> bool {
        store_id != 0 && self.store_id == store_id
    }
}
