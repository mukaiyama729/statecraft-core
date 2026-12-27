use crate::{
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderMeta, ReadableProvider},
        common_macros::impl_provider_common,
    },
    reference::provider_ref::Ref,
};

pub type ProviderFactory<T> = for<'a> fn(&mut Ref<'a>) -> T;
pub type TryProviderFactory<T> = for<'a> fn(&mut Ref<'a>) -> Result<T, ContainerError>;
pub type Comparator<T> = fn(&T, &T) -> bool;

enum Factory<T> {
    Infallible(ProviderFactory<T>),
    Fallible(TryProviderFactory<T>),
}

pub struct Provider<T: 'static> {
    meta: ProviderMeta,
    factory: Factory<T>,
    comparator: Comparator<T>,
}

impl<T: PartialEq + 'static> Provider<T> {
    pub const fn new(name: &'static str, factory: ProviderFactory<T>) -> Self {
        Self::new_with_comparator(name, factory, |prev, next| prev != next)
    }

    pub const fn try_new(name: &'static str, factory: TryProviderFactory<T>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory: Factory::Fallible(factory),
            comparator: |prev, next| prev != next,
        }
    }
}

impl<T: 'static> Provider<T> {
    pub const fn new_with_comparator(
        name: &'static str,
        factory: ProviderFactory<T>,
        comparator: Comparator<T>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory: Factory::Infallible(factory),
            comparator,
        }
    }
}

impl_provider_common!(Provider<T>, state = T);

impl<T: 'static> ReadableProvider for Provider<T> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        match &self.factory {
            Factory::Infallible(factory) => Ok(factory(ref_)),
            Factory::Fallible(factory) => factory(ref_),
        }
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}
