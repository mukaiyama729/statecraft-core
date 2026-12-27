use crate::{
    async_support::{async_value::AsyncValue, stream::BoxFuture},
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        functional::Comparator,
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

pub type FutureProviderFactory<T, E> = for<'a> fn(&mut Ref<'a>) -> BoxFuture<Result<T, E>>;

/// Asynchronous one-shot derived provider whose state is [`AsyncValue<T, E>`].
///
/// Rebuilds (and automatically cancels any in-flight `Future`) whenever watched dependencies change.
pub struct FutureProvider<T: 'static, E: 'static = &'static str> {
    meta: ProviderMeta,
    factory: FutureProviderFactory<T, E>,
    comparator: Comparator<AsyncValue<T, E>>,
}

impl<T: PartialEq + 'static, E: PartialEq + 'static> FutureProvider<T, E> {
    pub const fn new(name: &'static str, factory: FutureProviderFactory<T, E>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
            comparator: |prev, next| prev != next,
        }
    }
}

impl<T: 'static, E: 'static> FutureProvider<T, E> {
    pub const fn new_with_comparator(
        name: &'static str,
        factory: FutureProviderFactory<T, E>,
        comparator: Comparator<AsyncValue<T, E>>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
            comparator,
        }
    }

    pub const fn with_comparator(mut self, comparator: Comparator<AsyncValue<T, E>>) -> Self {
        self.comparator = comparator;
        self
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub fn id(&'static self) -> ProviderId {
        self.meta.id()
    }

    pub fn override_with<F>(&'static self, factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> AsyncValue<T, E> + 'static,
    {
        ProviderOverride::from_factory(self, factory)
    }

    pub fn override_with_value(&'static self, value: AsyncValue<T, E>) -> ProviderOverride
    where
        T: Clone,
        E: Clone,
    {
        ProviderOverride::from_factory(self, move |_ref| value.clone())
    }

    pub fn override_with_data(&'static self, data: T) -> ProviderOverride
    where
        T: Clone,
        E: Clone,
    {
        self.override_with_value(AsyncValue::Data(data))
    }
}

impl<T: 'static, E: 'static> ProviderBase for FutureProvider<T, E> {
    type State = AsyncValue<T, E>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<T: 'static, E: 'static> ReadableProvider for FutureProvider<T, E> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        let future = (self.factory)(ref_);
        ref_.spawn_future::<T, E>(future);
        Ok(AsyncValue::Loading)
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}
