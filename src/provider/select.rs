use crate::{
    container::{ContainerError, ProviderContainer},
    reference::Ref,
};

use super::{ProviderBase, ProviderMeta, ReadableProvider, readable::sealed::Sealed};

/// Caches a selected value and propagates changes when that value differs.
pub struct SelectProvider<P: ReadableProvider, U: 'static> {
    meta: ProviderMeta,
    source: &'static P,
    selector: fn(&P::State) -> U,
}

impl<P: ReadableProvider, U: 'static> SelectProvider<P, U> {
    pub const fn new(name: &'static str, source: &'static P, selector: fn(&P::State) -> U) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            source,
            selector,
        }
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create(&self, ref_: &mut Ref<'_>) -> Result<U, ContainerError>
    where
        P::State: Clone,
    {
        let value = ref_.watch(self.source)?;
        Ok((self.selector)(&value))
    }
}

impl<P: ReadableProvider, U: 'static> ProviderBase for SelectProvider<P, U> {
    type State = U;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<P: ReadableProvider, U: 'static> Sealed for SelectProvider<P, U> {}

impl<P, U> ReadableProvider for SelectProvider<P, U>
where
    P: ReadableProvider,
    P::State: Clone,
    U: PartialEq + 'static,
{
    fn mount(&'static self, container: &mut ProviderContainer) {
        container.mount_select(self);
    }
}
