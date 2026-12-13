use alloc::sync::Arc;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};

use super::bus::StateBus;

/// Latest-value subscription whose drop schedules unsubscription on the actor.
pub struct StateSubscription<T, const N: usize> {
    pub(super) slot: Arc<Signal<CriticalSectionRawMutex, T>>,
    pub(super) lease: Option<Arc<()>>,
    bus: &'static StateBus<N>,
}

impl<T, const N: usize> StateSubscription<T, N> {
    pub(super) fn new(bus: &'static StateBus<N>) -> Self {
        Self {
            slot: Arc::new(Signal::new()),
            lease: Some(Arc::new(())),
            bus,
        }
    }

    /// Wait for the newest state update. Intermediate updates may be coalesced.
    pub async fn changed(&mut self) -> T {
        self.slot.wait().await
    }

    /// Take a pending latest-value update without waiting.
    pub fn try_changed(&mut self) -> Option<T> {
        self.slot.try_take()
    }

    /// Schedule unsubscription and release this handle.
    pub fn close(self) {
        drop(self);
    }
}

impl<T, const N: usize> Drop for StateSubscription<T, N> {
    fn drop(&mut self) {
        drop(self.lease.take());
        self.bus.maintenance.signal(());
    }
}
