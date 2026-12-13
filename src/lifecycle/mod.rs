//! Provider の生存期間、リソース解放、状態イベントを扱う。

mod dispose_queue;
mod keep_alive;
mod observer;
mod scope;
#[path = "lifecycle.rs"]
mod store;

pub(crate) use dispose_queue::DisposeQueue;
pub use keep_alive::KeepAliveLink;
pub use observer::ProviderObserver;
pub(crate) use scope::LifecycleScope;
pub(crate) use store::LifecycleStore;
