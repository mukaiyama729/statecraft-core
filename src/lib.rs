#![no_std]
//! Riverpod-inspired reactive container implemented in no_std + alloc.
//!
//! One task owns a ProviderContainer. Share it across cores using message passing.
//! Do not treat ProviderContainer as Sync.
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod async_runtime;
pub mod container;
mod dependency;
pub(crate) mod element;
pub mod lifecycle;
pub mod notifier;
pub mod provider;
pub mod reference;
#[cfg(feature = "embassy")]
pub mod runtime;
mod schedular;
pub mod subscription;

/// 再計算の実行結果と失敗した Provider。
pub mod scheduler {
    pub use crate::schedular::task::{FlushReport, RefreshFailure};
}
