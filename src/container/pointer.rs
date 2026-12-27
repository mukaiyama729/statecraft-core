use alloc::boxed::Box;

use crate::{
    container::provider_container::ContainerError,
    element::{
        element::{ElementStatus, ProviderElement},
        erased::{EnsureUpToDateFn, ErasedElement},
    },
    subscription::subscription_store::SubscriptionStore,
};

pub(crate) struct ProviderPointer {
    element: Box<dyn ErasedElement>,
}

impl ProviderPointer {
    pub(crate) fn new<T: 'static>(element: ProviderElement<T>) -> Self {
        Self {
            element: Box::new(element),
        }
    }

    pub(crate) fn status(&self) -> ElementStatus {
        self.element.status()
    }

    pub(crate) fn is_auto_dispose(&self) -> bool {
        self.element.is_auto_dispose()
    }

    pub(crate) fn is_keep_alive(&self) -> bool {
        self.element.is_keep_alive()
    }

    pub(crate) fn set_keep_alive(&mut self, keep_alive: bool) {
        self.element.set_keep_alive(keep_alive);
    }

    pub(crate) fn is_override(&self) -> bool {
        self.element.is_override()
    }

    pub(crate) fn invalidate(&mut self) {
        self.element.invalidate();
    }

    pub(crate) fn mark_check(&mut self) {
        self.element.mark_check();
    }

    pub(crate) fn mark_clean(&mut self) {
        self.element.mark_clean();
    }

    pub(crate) fn register_on_dispose(&mut self, callback: Box<dyn FnOnce()>) {
        self.element.register_on_dispose(callback);
    }

    pub(crate) fn run_dispose_callbacks(&mut self) {
        self.element.run_dispose_callbacks();
    }

    pub(crate) fn dispose_state(&mut self) {
        self.element.dispose_state();
    }

    pub(crate) fn flush_notification(
        &mut self,
        store: &mut SubscriptionStore,
    ) -> Result<(), ContainerError> {
        self.element.flush_notification(store)
    }

    pub(crate) fn ensure_up_to_date_fn(&self) -> EnsureUpToDateFn {
        self.element.ensure_up_to_date_fn()
    }

    pub(crate) fn typed<T: 'static>(&self) -> Option<&ProviderElement<T>> {
        self.element.as_any().downcast_ref::<ProviderElement<T>>()
    }

    pub(crate) fn typed_mut<T: 'static>(&mut self) -> Option<&mut ProviderElement<T>> {
        self.element
            .as_any_mut()
            .downcast_mut::<ProviderElement<T>>()
    }
}
