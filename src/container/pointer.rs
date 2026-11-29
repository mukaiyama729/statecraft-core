use alloc::boxed::Box;

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    element::{
        element::{ElementStatus, ProviderElement},
        erased::ErasedElement,
    },
    provider::base::ProviderId,
    reference::build_context::BuildFrame,
};

pub(crate) type RebuildFn =
    fn(&mut ProviderContainer, ProviderId, &BuildFrame<'_>) -> Result<(), ContainerError>;

pub(crate) struct ProviderPointer {
    element: Box<dyn ErasedElement>,
    rebuild: RebuildFn,
}

impl ProviderPointer {
    pub(crate) fn new<T: 'static>(element: ProviderElement<T>) -> Self {
        Self {
            element: Box::new(element),
            rebuild: ProviderContainer::rebuild_existing::<T>,
        }
    }

    pub(crate) fn provider_id(&self) -> ProviderId {
        self.element.provider_id()
    }

    pub(crate) fn status(&self) -> ElementStatus {
        self.element.status()
    }

    pub(crate) fn invalidate(&mut self) {
        self.element.invalidate();
    }

    pub(crate) fn typed<T: 'static>(&self) -> Option<&ProviderElement<T>> {
        self.element.as_any().downcast_ref::<ProviderElement<T>>()
    }

    pub(crate) fn typed_mut<T: 'static>(&mut self) -> Option<&mut ProviderElement<T>> {
        self.element
            .as_any_mut()
            .downcast_mut::<ProviderElement<T>>()
    }

    pub(crate) fn rebuild_fn(&self) -> RebuildFn {
        self.rebuild
    }
}
