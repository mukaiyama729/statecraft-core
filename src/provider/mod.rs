mod async_notifier_provider;
pub mod base;
pub mod functional;
mod future_provider;
pub mod notifier_provider;
pub mod readable;
mod stream_provider;

/// Stream を返す Notifier 向けの別名。Future を返すこともできる。
pub use async_notifier_provider::AsyncNotifierProvider as StreamNotifierProvider;
pub use async_notifier_provider::{AsyncNotifierProvider, AsyncNotifierSelector};
pub use base::{ProviderBase, ProviderId, ProviderMeta};
pub use functional::Provider;
pub use future_provider::{FutureFactory, FutureProvider};
pub use notifier_provider::{NotifierProvider, NotifierSelector};
pub use readable::ReadableProvider;
pub use stream_provider::{StreamFactory, StreamProvider};
