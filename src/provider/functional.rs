use crate::{
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        override_provider::ProviderOverride,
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
        Self {
            meta: ProviderMeta::new(name),
            factory: Factory::Infallible(factory),
            comparator: |prev, next| prev != next,
        }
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

    pub const fn with_comparator(mut self, comparator: Comparator<T>) -> Self {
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
        F: FnMut(&mut Ref<'_>) -> T + 'static,
    {
        ProviderOverride::from_factory(self, factory)
    }

    pub fn override_with_value(&'static self, value: T) -> ProviderOverride
    where
        T: Clone,
    {
        ProviderOverride::from_factory(self, move |_ref| value.clone())
    }
}

impl<T: 'static> ProviderBase for Provider<T> {
    type State = T;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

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
