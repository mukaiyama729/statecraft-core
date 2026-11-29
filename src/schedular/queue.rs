use alloc::collections::BTreeSet;

use crate::provider::base::ProviderId;

use super::task::RefreshTask;

pub(crate) struct RefreshQueue {
    pending: BTreeSet<ProviderId>,
}

impl RefreshQueue {
    pub(crate) const fn new() -> Self {
        Self {
            pending: BTreeSet::new(),
        }
    }

    pub(crate) fn push(&mut self, task: RefreshTask) -> bool {
        self.pending.insert(task.provider_id)
    }

    pub(crate) fn pop(&mut self) -> Option<RefreshTask> {
        let id = self.pending.iter().next().copied()?;

        self.pending.remove(&id);

        Some(RefreshTask::new(id))
    }

    pub(crate) fn remove(&mut self, id: ProviderId) -> bool {
        self.pending.remove(&id)
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
    }
}
