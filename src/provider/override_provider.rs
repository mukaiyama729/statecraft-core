use alloc::boxed::Box;

use crate::{
    container::pointer::ProviderPointer,
    element::element::ProviderElement,
    provider::base::{ProviderId, ReadableProvider},
    reference::provider_ref::Ref,
};

/// Encapsulates a testing or DI override for any `ReadableProvider`.
pub struct ProviderOverride {
    id: ProviderId,
    pointer: ProviderPointer,
}

impl ProviderOverride {
    pub(crate) fn from_factory<P, F>(provider: &'static P, mut factory: F) -> Self
    where
        P: ReadableProvider,
        F: FnMut(&mut Ref<'_>) -> P::State + 'static,
    {
        let element = ProviderElement::new_override(provider, Box::new(move |ref_| Ok(factory(ref_))));
        Self {
            id: provider.id(),
            pointer: ProviderPointer::new(element),
        }
    }

    pub fn provider_id(&self) -> ProviderId {
        self.id
    }

    pub(crate) fn into_parts(self) -> (ProviderId, ProviderPointer) {
        (self.id, self.pointer)
    }
}
