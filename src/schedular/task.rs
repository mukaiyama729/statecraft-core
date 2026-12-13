use alloc::vec::Vec;

use crate::{container::provider_container::ContainerError, provider::base::ProviderId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RefreshTask {
    pub(crate) provider_id: ProviderId,
}

impl RefreshTask {
    pub(crate) const fn new(provider_id: ProviderId) -> Self {
        Self { provider_id }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshFailure {
    pub provider_id: ProviderId,
    pub error: ContainerError,
}

#[derive(Debug, Default)]
pub struct FlushReport {
    pub processed: usize,
    pub completed: usize,
    pub skipped: usize,
    pub failures: Vec<RefreshFailure>,
    pub pending: usize,
    /// この flush 境界で自動破棄した Provider の数。
    pub disposed: usize,
}

impl FlushReport {
    pub fn is_success(&self) -> bool {
        self.failures.is_empty()
    }
}
