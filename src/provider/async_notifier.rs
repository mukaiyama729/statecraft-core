use alloc::boxed::Box;
use core::future::Future;

use crate::{
    async_support::{async_value::AsyncValue, stream::BoxFuture},
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{NotifierReadable, ProviderMeta, ReadableProvider},
        common_macros::{
            impl_async_override_data, impl_notifier_context_common, impl_provider_common,
        },
        functional::Comparator,
    },
    reference::provider_ref::Ref,
};

/// Asynchronous domain controller equivalent to Riverpod's `AsyncNotifier<T>`.
pub trait AsyncNotifier: Send + Sync + 'static + Sized {
    type Data: 'static;
    type Error: 'static;
    type Handle<'a>;

    fn build(&'static self, ref_: &mut Ref<'_>) -> BoxFuture<Result<Self::Data, Self::Error>>;

    fn make_handle<'a>(ctx: AsyncNotifierContext<'a, Self>) -> Self::Handle<'a>;
}

/// Context passed to `AsyncNotifier` action methods.
pub struct AsyncNotifierContext<'a, N: AsyncNotifier> {
    container: &'a mut ProviderContainer,
    provider: &'static AsyncNotifierProvider<N>,
}

impl_notifier_context_common!(
    AsyncNotifierContext,
    trait_bound = AsyncNotifier,
    provider_ty = AsyncNotifierProvider,
    state_ty = AsyncValue<N::Data, N::Error>
);

impl<'a, N: AsyncNotifier> AsyncNotifierContext<'a, N> {
    pub fn set(&mut self, next: AsyncValue<N::Data, N::Error>) {
        self.container
            .set_async_provider_state(self.provider, next, true);
    }

    pub fn set_loading(&mut self) {
        self.set(AsyncValue::Loading);
    }

    pub fn set_data(&mut self, value: N::Data) {
        self.set(AsyncValue::Data(value));
    }

    pub fn set_error(&mut self, err: N::Error) {
        self.set(AsyncValue::Error(err));
    }

    /// Spawns an async mutation without resetting current state to `Loading` first.
    pub fn spawn<Fut>(&mut self, future: Fut)
    where
        Fut: Future<Output = Result<N::Data, N::Error>> + 'static,
    {
        self.container
            .spawn_for_async_provider::<AsyncNotifierProvider<N>, N::Data, N::Error>(
                self.provider,
                Box::pin(future),
                false,
            );
    }

    /// Transitions state to `AsyncValue::Loading` and spawns `future`.
    pub fn reload_with<Fut>(&mut self, future: Fut)
    where
        Fut: Future<Output = Result<N::Data, N::Error>> + 'static,
    {
        self.container
            .spawn_for_async_provider::<AsyncNotifierProvider<N>, N::Data, N::Error>(
                self.provider,
                Box::pin(future),
                true,
            );
    }
}

pub struct AsyncNotifierProvider<N: AsyncNotifier> {
    meta: ProviderMeta,
    notifier: N,
    comparator: Comparator<AsyncValue<N::Data, N::Error>>,
}

impl<N> AsyncNotifierProvider<N>
where
    N: AsyncNotifier,
    N::Data: PartialEq,
    N::Error: PartialEq,
{
    pub const fn new(name: &'static str, notifier: N) -> Self {
        Self::new_with_comparator(name, notifier, |prev, next| prev != next)
    }
}

impl<N: AsyncNotifier> AsyncNotifierProvider<N> {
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
}

impl_provider_common!(
    AsyncNotifierProvider<N: AsyncNotifier>,
    state = AsyncValue<N::Data, N::Error>
);
impl_async_override_data!(
    AsyncNotifierProvider<N: AsyncNotifier>,
    data = N::Data,
    error = N::Error
);

impl<N: AsyncNotifier> ReadableProvider for AsyncNotifierProvider<N> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        let future = self.notifier.build(ref_);
        ref_.spawn_future::<N::Data, N::Error>(future);
        Ok(AsyncValue::Loading)
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}

impl<N: AsyncNotifier> NotifierReadable for AsyncNotifierProvider<N> {
    type Handle<'a> = N::Handle<'a>;

    fn create_handle<'a>(&'static self, container: &'a mut ProviderContainer) -> Self::Handle<'a> {
        N::make_handle(AsyncNotifierContext::new(container, self))
    }
}
