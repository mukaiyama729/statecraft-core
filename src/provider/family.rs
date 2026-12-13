use alloc::{boxed::Box, collections::BTreeMap};
use core::any::Any;

use crate::{container::ContainerError, reference::Ref};

use super::{ProviderBase, ProviderId, ProviderMeta};

pub type FamilyFactory<A, T> = for<'a> fn(&mut Ref<'a>, &A) -> Result<T, ContainerError>;

/// Creates and caches separate provider state for each argument in a container.
pub struct Family<A: 'static, T: 'static> {
    meta: ProviderMeta,
    factory: FamilyFactory<A, T>,
}

impl<A: 'static, T: 'static> Family<A, T> {
    pub const fn new(name: &'static str, factory: FamilyFactory<A, T>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create(&self, ref_: &mut Ref<'_>, argument: &A) -> Result<T, ContainerError> {
        (self.factory)(ref_, argument)
    }
}

impl<A: 'static, T: 'static> ProviderBase for Family<A, T> {
    type State = T;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

trait ErasedFamilyKeys {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn remove_member(&mut self, id: ProviderId);
    fn is_empty(&self) -> bool;
}

impl<A: Ord + 'static> ErasedFamilyKeys for BTreeMap<A, ProviderId> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn remove_member(&mut self, id: ProviderId) {
        self.retain(|_, member| *member != id);
    }

    fn is_empty(&self) -> bool {
        self.is_empty()
    }
}

pub(crate) struct FamilyRegistry {
    next_id: u64,
    families: BTreeMap<ProviderId, Box<dyn ErasedFamilyKeys>>,
}

impl FamilyRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            next_id: 0,
            families: BTreeMap::new(),
        }
    }

    pub(crate) fn lookup<A: Ord + 'static>(
        &self,
        family_id: ProviderId,
        argument: &A,
    ) -> Option<ProviderId> {
        self.families
            .get(&family_id)?
            .as_any()
            .downcast_ref::<BTreeMap<A, ProviderId>>()?
            .get(argument)
            .copied()
    }

    pub(crate) fn id_for<A>(
        &mut self,
        family_id: ProviderId,
        argument: &A,
    ) -> Result<ProviderId, ContainerError>
    where
        A: Ord + Clone + 'static,
    {
        if let Some(id) = self.lookup(family_id, argument) {
            return Ok(id);
        }

        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or(ContainerError::FamilyIdExhausted)?;

        let keys = self
            .families
            .entry(family_id)
            .or_insert_with(|| Box::new(BTreeMap::<A, ProviderId>::new()))
            .as_any_mut()
            .downcast_mut::<BTreeMap<A, ProviderId>>()
            .ok_or(ContainerError::TypeMismatch)?;

        let id = ProviderId::Family(next_id);
        keys.insert(argument.clone(), id);
        self.next_id = next_id;
        Ok(id)
    }

    pub(crate) fn remove_member(&mut self, id: ProviderId) {
        if matches!(id, ProviderId::Family(_)) {
            self.families.retain(|_, keys| {
                keys.remove_member(id);
                !keys.is_empty()
            });
        }
    }

    pub(crate) fn clear(&mut self) {
        // Keep issuing fresh member IDs when the container is reused.
        self.families.clear();
    }
}
