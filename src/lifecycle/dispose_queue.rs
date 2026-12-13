use alloc::collections::BTreeSet;

use crate::provider::ProviderId;

pub(crate) struct DisposeQueue {
    pending: BTreeSet<ProviderId>,
}

impl DisposeQueue {
    pub(crate) const fn new() -> Self {
        Self {
            pending: BTreeSet::new(),
        }
    }

    pub(crate) fn replace(&mut self, pending: BTreeSet<ProviderId>) {
        self.pending = pending;
    }

    pub(crate) fn pop(&mut self) -> Option<ProviderId> {
        self.pending.pop_first()
    }

    pub(crate) fn remove(&mut self, id: ProviderId) {
        self.pending.remove(&id);
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
    }
}
