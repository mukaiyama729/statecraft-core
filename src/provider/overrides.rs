use alloc::{boxed::Box, collections::BTreeMap, rc::Rc};
use core::any::Any;

use crate::{container::ContainerError, reference::Ref};

use super::ProviderId;

type OverrideFactory<T> = Rc<dyn for<'a> Fn(&mut Ref<'a>) -> Result<T, ContainerError>>;

pub(crate) struct OverrideRegistry {
    factories: BTreeMap<ProviderId, Box<dyn Any>>,
}

impl OverrideRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            factories: BTreeMap::new(),
        }
    }

    pub(crate) fn insert<T, F>(&mut self, id: ProviderId, factory: F)
    where
        T: 'static,
        F: for<'a> Fn(&mut Ref<'a>) -> Result<T, ContainerError> + 'static,
    {
        let factory: OverrideFactory<T> = Rc::new(factory);
        self.factories.insert(id, Box::new(factory));
    }

    pub(crate) fn get<T: 'static>(&self, id: ProviderId) -> Option<OverrideFactory<T>> {
        self.factories
            .get(&id)?
            .downcast_ref::<OverrideFactory<T>>()
            .cloned()
    }

    pub(crate) fn remove(&mut self, id: ProviderId) -> bool {
        self.factories.remove(&id).is_some()
    }
}
