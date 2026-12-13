#![no_std]
//! Riverpod-inspired reactive container implemented in no_std + alloc.
//!
//! A ProviderScope owns provider state and its runtime. Share it across cores
//! using message passing; it is not a Sync handle.
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod async_runtime;
pub mod consumer;
pub mod container;
mod dependency;
pub(crate) mod element;
pub mod lifecycle;
pub mod notifier;
pub mod provider;
pub mod reference;
mod schedular;
pub mod scope;
pub mod subscription;

pub use consumer::{Consumer, ConsumerError};
pub use reference::consumer_ref::ConsumerRef;
pub use scope::ProviderScope;

/// 再計算の実行結果と失敗した Provider。
pub mod scheduler {
    pub use crate::schedular::task::{FlushReport, RefreshFailure};
}
