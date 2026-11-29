use crate::provider::base::ProviderId;

use super::queue::RefreshQueue;
use super::task::RefreshTask;

pub(crate) struct Scheduler {
    refresh_queue: RefreshQueue,
}

impl Scheduler {
    pub(crate) const fn new() -> Self {
        Self {
            refresh_queue: RefreshQueue::new(),
        }
    }

    pub(crate) fn schedule_refresh(&mut self, id: ProviderId) -> bool {
        self.refresh_queue.push(RefreshTask::new(id))
    }

    pub(crate) fn next_refresh(&mut self) -> Option<RefreshTask> {
        self.refresh_queue.pop()
    }

    pub(crate) fn cancel_refresh(&mut self, id: ProviderId) -> bool {
        self.refresh_queue.remove(id)
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.refresh_queue.len()
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.refresh_queue.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.refresh_queue.clear();
    }
}
