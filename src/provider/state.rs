use crate::{
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderMeta, ReadableProvider},
        common_macros::impl_provider_common,
        functional::{Comparator, ProviderFactory},
    },
    reference::provider_ref::Ref,
};

enum StateInit<T> {
    WithRef(ProviderFactory<T>),
    Value(fn() -> T),
}

/// Riverpod-like mutable primitive state provider.
pub struct StateProvider<T: 'static> {
    meta: ProviderMeta,
    init: StateInit<T>,
    comparator: Comparator<T>,
}

impl<T: PartialEq + 'static> StateProvider<T> {
    pub const fn new(name: &'static str, init: ProviderFactory<T>) -> Self {
        Self::new_with_comparator(name, init, |prev, next| prev != next)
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
}

impl_provider_common!(StateProvider<T>, state = T);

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
