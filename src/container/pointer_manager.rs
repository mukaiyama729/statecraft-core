use alloc::collections::BTreeMap;

use crate::{container::pointer::ProviderPointer, provider::ProviderId};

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

    // ここでstaticなProviderインスタンスを以下のように保存
    // provider_id: ProviderPointer
    // ProviderPointerはProviderElementをヒープ上におくための入れ物
    pub(crate) fn upsert_with<F>(&mut self, id: ProviderId, factory: F) -> &mut ProviderPointer
    where
        F: FnOnce() -> ProviderPointer,
    {
        let pointer = self.pointers.entry(id).or_insert_with(factory);
        // 型を消去した後も、Job のキーと状態の保存先が同じ Provider を指すことを確認する。
        debug_assert_eq!(id, pointer.provider_id());
        pointer
    }

    pub(crate) fn contains(&self, id: ProviderId) -> bool {
        self.pointers.contains_key(&id)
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
