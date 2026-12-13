use alloc::collections::BTreeSet;
use core::ops::Bound::{Excluded, Unbounded};

use crate::provider::base::ProviderId;

use super::task::RefreshTask;

pub(crate) struct RefreshQueue {
    pending: BTreeSet<ProviderId>,
    last_served: Option<ProviderId>,
}

impl RefreshQueue {
    pub(crate) const fn new() -> Self {
        Self {
            pending: BTreeSet::new(),
            last_served: None,
        }
    }

    pub(crate) fn push(&mut self, task: RefreshTask) -> bool {
        self.pending.insert(task.provider_id)
    }

    pub(crate) fn pop(&mut self) -> Option<RefreshTask> {
        let id = match self.last_served {
            Some(last_served) => self
                .pending
                .range((Excluded(last_served), Unbounded))
                .next()
                .copied()
                .or_else(|| self.pending.iter().next().copied()),
            None => self.pending.iter().next().copied(),
        }?;

        self.pending.remove(&id);
        self.last_served = Some(id);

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
        self.last_served = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pop_rotates_fairly_and_clear_resets_cursor() {
        let a = ProviderId::Static(1);
        let b = ProviderId::Static(2);
        let c = ProviderId::Static(3);
        let mut queue = RefreshQueue::new();

        assert!(queue.push(RefreshTask::new(a)));
        assert!(queue.push(RefreshTask::new(b)));
        assert_eq!(queue.pop().unwrap().provider_id, a);

        // Re-queuing a low ID after a failed refresh does not put it ahead of B.
        assert!(queue.push(RefreshTask::new(a)));
        assert!(!queue.push(RefreshTask::new(a)));
        assert_eq!(queue.pop().unwrap().provider_id, b);

        // With B as the cursor, a non-reset queue would choose C before A.
        queue.clear();
        assert!(queue.push(RefreshTask::new(a)));
        assert!(queue.push(RefreshTask::new(c)));
        assert_eq!(queue.pop().unwrap().provider_id, a);
    }
}
