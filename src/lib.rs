#![no_std]
//! Riverpod-inspired reactive state management container implemented in `#![no_std]` + `alloc`.
//!
//! One task owns a [`ProviderContainer`]. Share state across cores or tasks using message passing
//! or [`AsyncWatcher`]. Do not treat `ProviderContainer` as `Sync`.
extern crate alloc;
extern crate self as statecraft_core;
#[cfg(test)]
extern crate std;

pub mod async_support;
pub mod container;
pub(crate) mod dependency;
pub(crate) mod element;
pub mod provider;
pub mod reference;
pub mod subscription;

pub use async_support::{
    AsyncValue, BoxFuture, BoxStream, EmitYield, PollStream, StreamEmitter, async_stream,
    iter_stream, poll_fn_stream, stream_from_parts,
};
pub use container::provider_container::{
    ContainerError, DriveOnce, ProviderContainer, ResolveFuture,
};
pub use provider::{
    AsyncNotifier, AsyncNotifierContext, AsyncNotifierProvider, Comparator, EmitterStreamFactory,
    FutureProvider, FutureProviderFactory, Notifier, NotifierContext, NotifierProvider,
    NotifierReadable, Provider, ProviderBase, ProviderId, ProviderMeta, ProviderOverride,
    ReadableProvider, StateProvider, StreamNotifier, StreamNotifierContext,
    StreamNotifierProvider, StreamProvider, StreamProviderFactory,
};
pub use reference::provider_ref::Ref;
pub use subscription::{AsyncWatcher, NextValue, Subscription, SubscriptionId};

#[cfg(feature = "macros")]
pub use statecraft_macros::{
    async_notifier, future_provider, notifier, provider, state_provider, stream_notifier,
    stream_provider,
};

pub mod prelude {
    pub use crate::{
        AsyncNotifier, AsyncNotifierContext, AsyncNotifierProvider, AsyncValue, AsyncWatcher,
        BoxFuture, BoxStream, ContainerError, FutureProvider, Notifier, NotifierContext,
        NotifierProvider, NotifierReadable, PollStream, Provider, ProviderBase, ProviderContainer,
        ProviderId, ProviderOverride, ReadableProvider, Ref, StateProvider, StreamEmitter,
        StreamNotifier, StreamNotifierContext, StreamNotifierProvider, StreamProvider,
        Subscription, async_stream, iter_stream, poll_fn_stream,
    };
    #[cfg(feature = "macros")]
    pub use statecraft_macros::{
        async_notifier, future_provider, notifier, provider, state_provider, stream_notifier,
        stream_provider,
    };
}
