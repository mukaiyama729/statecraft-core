use alloc::sync::Arc;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};

use crate::container::ContainerError;

pub(super) type Response<T> = Arc<Signal<CriticalSectionRawMutex, Result<T, ContainerError>>>;
