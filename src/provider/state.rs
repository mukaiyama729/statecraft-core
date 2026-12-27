use crate::{
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        functional::{Comparator, ProviderFactory},
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

enum StateInit<T> {
    WithRef(ProviderFactory<T>),
    Value(fn() -> T),
}

/// Riverpod-like mutable primitive state provider.
///
/// Can be watched by derived `Provider`s via `ref_.watch(&STATE)` and mutated via
/// `container.set(&STATE, value)` or `container.update(&STATE, |v| ...)`.
pub struct StateProvider<T: 'static> {
    meta: ProviderMeta,
    init: StateInit<T>,
    comparator: Comparator<T>,
}

impl<T: PartialEq + 'static> StateProvider<T> {
    pub const fn new(name: &'static str, init: ProviderFactory<T>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            init: StateInit::WithRef(init),
            comparator: |prev, next| prev != next,
        }
    }

    pub const fn value(name: &'static str, init: fn() -> T) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            init: StateInit::Value(init),
            comparator: |prev, next| prev != next,
        }
    }
}

impl<T: 'static> StateProvider<T> {
    pub const fn new_with_comparator(
        name: &'static str,
        init: ProviderFactory<T>,
        comparator: Comparator<T>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            init: StateInit::WithRef(init),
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

impl<T: 'static> ProviderBase for StateProvider<T> {
    type State = T;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<T: 'static> ReadableProvider for StateProvider<T> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        match &self.init {
            StateInit::WithRef(init) => Ok(init(ref_)),
            StateInit::Value(init) => Ok(init()),
        }
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}
