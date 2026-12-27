use alloc::boxed::Box;
use core::future::Future;

use crate::{
    async_support::{
        async_value::AsyncValue,
        stream::{BoxStream, StreamEmitter, async_stream},
    },
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{NotifierReadable, ProviderMeta, ReadableProvider},
        common_macros::{
            impl_async_override_data, impl_notifier_context_common, impl_provider_common,
        },
        functional::Comparator,
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

/// Stream-backed domain controller equivalent to Riverpod's `StreamNotifier<T>`.
pub trait StreamNotifier: Send + Sync + 'static + Sized {
    type Data: 'static;
    type Error: 'static;
    type Handle<'a>;

    fn build(&'static self, ref_: &mut Ref<'_>) -> BoxStream<Result<Self::Data, Self::Error>>;

    fn make_handle<'a>(ctx: StreamNotifierContext<'a, Self>) -> Self::Handle<'a>;
}

/// Context passed to `StreamNotifier` action methods.
pub struct StreamNotifierContext<'a, N: StreamNotifier> {
    container: &'a mut ProviderContainer,
    provider: &'static StreamNotifierProvider<N>,
}

impl_notifier_context_common!(
    StreamNotifierContext,
    trait_bound = StreamNotifier,
    provider_ty = StreamNotifierProvider,
    state_ty = AsyncValue<N::Data, N::Error>
);

impl<'a, N: StreamNotifier> StreamNotifierContext<'a, N> {
    /// Updates the current `AsyncValue` WITHOUT cancelling the active background stream.
    pub fn emit_immediate(&mut self, next: AsyncValue<N::Data, N::Error>) {
        self.container
            .set_async_provider_state(self.provider, next, false);
    }

    /// Sets state and cancels any currently running stream/task for this notifier.
    pub fn set(&mut self, next: AsyncValue<N::Data, N::Error>) {
        self.container
            .set_async_provider_state(self.provider, next, true);
    }

    pub fn set_loading(&mut self) {
        self.set(AsyncValue::Loading);
    }

    pub fn set_data(&mut self, value: N::Data) {
        self.emit_immediate(AsyncValue::Data(value));
    }

    pub fn set_error(&mut self, err: N::Error) {
        self.emit_immediate(AsyncValue::Error(err));
    }

    /// Cancels the active background stream while preserving the latest `AsyncValue` in cache.
    pub fn stop_stream(&mut self) -> bool {
        self.container.cancel_async_task(self.provider.id())
    }

    /// Replaces the active background stream.
    pub fn replace_stream(
        &mut self,
        stream: BoxStream<Result<N::Data, N::Error>>,
        reset_loading: bool,
    ) {
        self.container
            .spawn_stream_for_provider::<StreamNotifierProvider<N>, N::Data, N::Error>(
                self.provider,
                stream,
                reset_loading,
            );
    }

    /// Replaces the active background stream using an `async` emitter closure.
    pub fn replace_with_emitter<F, Fut>(&mut self, reset_loading: bool, producer_fn: F)
    where
        F: FnOnce(StreamEmitter<N::Data, N::Error>) -> Fut,
        Fut: Future<Output = ()> + 'static,
    {
        self.replace_stream(async_stream(producer_fn), reset_loading);
    }

    /// Cancels the current stream and runs a one-shot async future to produce the next state.
    pub fn spawn_once<Fut>(&mut self, future: Fut, reset_loading: bool)
    where
        Fut: Future<Output = Result<N::Data, N::Error>> + 'static,
    {
        self.container
            .spawn_for_async_provider::<StreamNotifierProvider<N>, N::Data, N::Error>(
                self.provider,
                Box::pin(future),
                reset_loading,
            );
    }
}

pub struct StreamNotifierProvider<N: StreamNotifier> {
    meta: ProviderMeta,
    notifier: N,
    comparator: Comparator<AsyncValue<N::Data, N::Error>>,
}

impl<N> StreamNotifierProvider<N>
where
    N: StreamNotifier,
    N::Data: PartialEq,
    N::Error: PartialEq,
{
    pub const fn new(name: &'static str, notifier: N) -> Self {
        Self::new_with_comparator(name, notifier, |prev, next| prev != next)
    }
}

impl<N: StreamNotifier> StreamNotifierProvider<N> {
    pub const fn new_with_comparator(
        name: &'static str,
        notifier: N,
        comparator: Comparator<AsyncValue<N::Data, N::Error>>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            notifier,
            comparator,
        }
    }

    pub const fn logic(&self) -> &N {
        &self.notifier
    }

    pub fn override_with_stream<F>(&'static self, mut stream_factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> BoxStream<Result<N::Data, N::Error>> + 'static,
    {
        ProviderOverride::from_factory(self, move |ref_| {
            let stream = stream_factory(ref_);
            ref_.spawn_stream::<N::Data, N::Error>(stream);
            AsyncValue::Loading
        })
    }
}

impl_provider_common!(
    StreamNotifierProvider<N: StreamNotifier>,
    state = AsyncValue<N::Data, N::Error>
);
impl_async_override_data!(
    StreamNotifierProvider<N: StreamNotifier>,
    data = N::Data,
    error = N::Error
);

impl<N: StreamNotifier> ReadableProvider for StreamNotifierProvider<N> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        let stream = self.notifier.build(ref_);
        ref_.spawn_stream::<N::Data, N::Error>(stream);
        Ok(AsyncValue::Loading)
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}

impl<N: StreamNotifier> NotifierReadable for StreamNotifierProvider<N> {
    type Handle<'a> = N::Handle<'a>;

    fn create_handle<'a>(&'static self, container: &'a mut ProviderContainer) -> Self::Handle<'a> {
        N::make_handle(StreamNotifierContext::new(container, self))
    }
}
