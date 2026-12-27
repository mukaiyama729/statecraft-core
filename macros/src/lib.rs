extern crate proc_macro;

mod ast;
mod attrs;
mod expand_notifier;
mod expand_provider;
mod token_utils;

use proc_macro::TokenStream;

use crate::{
    expand_notifier::{NotifierMacroKind, expand_any_notifier},
    expand_provider::{
        SyncProviderKind, expand_future_provider, expand_stream_provider, expand_sync_provider,
    },
    token_utils::compile_error,
};

/// Defines a static derived [`Provider`](statecraft_core::Provider) from a plain function.
///
/// Options: `#[provider]`, `#[provider(auto_dispose)]`, `#[provider(name = CUSTOM_NAME)]`.
#[proc_macro_attribute]
pub fn provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_sync_provider(attr, item, SyncProviderKind::Functional)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static mutable [`StateProvider`](statecraft_core::StateProvider) from an initializer function.
///
/// Options: `#[state_provider]`, `#[state_provider(auto_dispose)]`, `#[state_provider(name = CUSTOM_NAME)]`.
#[proc_macro_attribute]
pub fn state_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_sync_provider(attr, item, SyncProviderKind::State)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static [`FutureProvider`](statecraft_core::FutureProvider) whose state is `AsyncValue<T, E>`.
///
/// Supports either:
/// - `async fn foo() -> Result<T, E>` (or infallible `async fn foo() -> T`)
/// - `fn foo(ref_: &mut Ref) -> BoxFuture<Result<T, E>>` (when watching dependencies via `ref_`)
#[proc_macro_attribute]
pub fn future_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_future_provider(attr, item).unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static [`StreamProvider`](statecraft_core::StreamProvider) whose state is `AsyncValue<T, E>`.
///
/// Supports:
/// - `async fn foo(emitter: StreamEmitter<T, E>)` (or `StreamEmitter<T>` with default `&'static str` error)
/// - `fn foo(ref_: &mut Ref, emitter: StreamEmitter<T, E>) -> BoxFuture<()>`
/// - `fn foo(ref_: &mut Ref) -> BoxStream<Result<T, E>>`
#[proc_macro_attribute]
pub fn stream_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_stream_provider(attr, item).unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`Notifier`](statecraft_core::Notifier) and generates a typed handle struct.
#[proc_macro_attribute]
pub fn notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Sync)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`AsyncNotifier`](statecraft_core::AsyncNotifier) and generates a typed handle struct.
#[proc_macro_attribute]
pub fn async_notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Async)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`StreamNotifier`](statecraft_core::StreamNotifier) and generates a typed handle struct.
#[proc_macro_attribute]
pub fn stream_notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Stream)
        .unwrap_or_else(|err| compile_error(&err))
}
