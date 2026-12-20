use core::sync::atomic::{AtomicBool, Ordering};

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};

use super::{command::Command, handle::StateHandle, runtime_ref::RuntimeRef};

/// Cross-task command bus for one container runtime.
///
/// The command channel may be shared across cores when the firmware provides a
/// multicore-safe critical-section implementation. The container itself stays
/// owned by the task running [`StateBus::run`].
pub struct StateBus<const N: usize> {
    pub(super) commands: Channel<CriticalSectionRawMutex, Command, N>,
    pub(super) maintenance: Signal<CriticalSectionRawMutex, ()>,
    started: AtomicBool,
}

impl<const N: usize> StateBus<N> {
    pub const fn new() -> Self {
        assert!(N > 0);

        Self {
            commands: Channel::new(),
            maintenance: Signal::new(),
            started: AtomicBool::new(false),
        }
    }

    pub fn handle(&'static self) -> StateHandle<N> {
        StateHandle::new(self)
    }

    /// Obtain a runtime reference for reading, watching, and invalidating providers.
    pub fn ref_(&'static self) -> RuntimeRef<N> {
        self.handle()
    }

    pub(super) fn claim(&self) {
        assert!(
            !self.started.swap(true, Ordering::AcqRel),
            "StateBus already has a runtime"
        );
    }
}

impl<const N: usize> Default for StateBus<N> {
    fn default() -> Self {
        Self::new()
    }
}
