use alloc::boxed::Box;
use core::future::Future;

use crate::{
    async_support::{async_value::AsyncValue, stream::BoxFuture},
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{NotifierReadable, ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        functional::Comparator,
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

/// Asynchronous domain controller equivalent to Riverpod's `AsyncNotifier<T>`.
///
/// Use `#[async_notifier]` on an `impl` block to automatically implement `AsyncNotifier`
/// and generate a typed handle for `container.notifier(&MY_ASYNC_NOTIFIER).action(...)`.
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

impl<'a, N: AsyncNotifier> AsyncNotifierContext<'a, N> {
    pub(crate) fn new(
        container: &'a mut ProviderContainer,
        provider: &'static AsyncNotifierProvider<N>,
    ) -> Self {
        Self {
            container,
            provider,
        }
    }

    pub fn logic(&self) -> &'static N {
        self.provider.logic()
    }

    pub fn provider(&self) -> &'static AsyncNotifierProvider<N> {
        self.provider
    }

    pub fn container(&self) -> &ProviderContainer {
        self.container
    }

    pub fn container_mut(&mut self) -> &mut ProviderContainer {
        self.container
    }

    pub fn state(&mut self) -> &AsyncValue<N::Data, N::Error> {
        self.container.read_ref(self.provider)
    }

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

    /// Spawns an async mutation for this notifier (cancelling any previous in-flight task)
    /// without resetting current state to `Loading` first.
    /// When the future completes, state transitions to `AsyncValue::Data` or `AsyncValue::Error`.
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

    /// Transitions state to `AsyncValue::Loading` and spawns `future` (equivalent to Riverpod's
    /// `state = const AsyncLoading(); state = await AsyncValue.guard(() => ...)`).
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

    pub fn read<P>(&mut self, other: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.container.read(other)
    }

    pub fn read_ref<P>(&mut self, other: &'static P) -> &P::State
    where
        P: ReadableProvider,
    {
        self.container.read_ref(other)
    }

    pub fn invalidate_self(&mut self) {
        self.container.invalidate(self.provider);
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
        Self {
            meta: ProviderMeta::new(name),
            notifier,
            comparator: |prev, next| prev != next,
        }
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

    pub const fn with_comparator(
        mut self,
        comparator: Comparator<AsyncValue<N::Data, N::Error>>,
    ) -> Self {
        self.comparator = comparator;
        self
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub const fn logic(&self) -> &N {
        &self.notifier
    }

    pub fn id(&'static self) -> ProviderId {
        self.meta.id()
    }

    pub fn override_with<F>(&'static self, factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> AsyncValue<N::Data, N::Error> + 'static,
    {
        ProviderOverride::from_factory(self, factory)
    }

    pub fn override_with_value(&'static self, value: AsyncValue<N::Data, N::Error>) -> ProviderOverride
    where
        N::Data: Clone,
        N::Error: Clone,
    {
        ProviderOverride::from_factory(self, move |_ref| value.clone())
    }

    pub fn override_with_data(&'static self, data: N::Data) -> ProviderOverride
    where
        N::Data: Clone,
        N::Error: Clone,
    {
        self.override_with_value(AsyncValue::Data(data))
    }
}

impl<N: AsyncNotifier> ProviderBase for AsyncNotifierProvider<N> {
    type State = AsyncValue<N::Data, N::Error>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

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
