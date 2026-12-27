use alloc::{collections::BTreeMap, vec::Vec};

use crate::{
    container::pointer::ProviderPointer,
    element::element::ProviderElement,
    provider::base::{ProviderId, ReadableProvider},
};

pub(crate) struct ProviderPointerManager {
    pointers: BTreeMap<ProviderId, ProviderPointer>,
}

impl ProviderPointerManager {
    pub(crate) const fn new() -> Self {
        Self {
            pointers: BTreeMap::new(),
        }
    }

    pub(crate) fn get(&self, id: ProviderId) -> Option<&ProviderPointer> {
        self.pointers.get(&id)
    }

    pub(crate) fn get_mut(&mut self, id: ProviderId) -> Option<&mut ProviderPointer> {
        self.pointers.get_mut(&id)
    }

    pub(crate) fn upsert<P: ReadableProvider>(&mut self, provider: &'static P) -> &mut ProviderPointer {
        self.pointers.entry(provider.id()).or_insert_with(|| {
            let element = ProviderElement::from_provider(provider);
            ProviderPointer::new(element)
        })
    }

    pub(crate) fn insert_override(&mut self, id: ProviderId, pointer: ProviderPointer) {
        self.pointers.insert(id, pointer);
    }

    pub(crate) fn ids(&self) -> Vec<ProviderId> {
        self.pointers.keys().copied().collect()
    }

    pub(crate) fn remove(&mut self, id: ProviderId) -> Option<ProviderPointer> {
        self.pointers.remove(&id)
    }

    pub(crate) fn clear(&mut self) {
        self.pointers.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.pointers.len()
    }
}
