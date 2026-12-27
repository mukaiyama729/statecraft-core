use crate::{
    async_support::{async_value::AsyncValue, stream::BoxFuture},
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderMeta, ReadableProvider},
        common_macros::{impl_async_override_data, impl_provider_common},
        functional::Comparator,
    },
    reference::provider_ref::Ref,
};

pub type FutureProviderFactory<T, E> = for<'a> fn(&mut Ref<'a>) -> BoxFuture<Result<T, E>>;

/// Asynchronous one-shot derived provider whose state is [`AsyncValue<T, E>`].
pub struct FutureProvider<T: 'static, E: 'static = &'static str> {
    meta: ProviderMeta,
    factory: FutureProviderFactory<T, E>,
    comparator: Comparator<AsyncValue<T, E>>,
}

impl<T: PartialEq + 'static, E: PartialEq + 'static> FutureProvider<T, E> {
    pub const fn new(name: &'static str, factory: FutureProviderFactory<T, E>) -> Self {
        Self::new_with_comparator(name, factory, |prev, next| prev != next)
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
}

impl_provider_common!(FutureProvider<T, E>, state = AsyncValue<T, E>);
impl_async_override_data!(FutureProvider<T, E>, data = T, error = E);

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
