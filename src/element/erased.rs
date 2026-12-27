use alloc::boxed::Box;
use core::any::Any;

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::base::ProviderId,
    reference::build_context::BuildFrame,
    subscription::subscription_store::SubscriptionStore,
};

use super::element::{ElementStatus, ProviderElement};

pub(crate) type EnsureUpToDateFn = for<'a> fn(
    &mut ProviderContainer,
    ProviderId,
    Option<&'a BuildFrame<'a>>,
) -> Result<(), ContainerError>;

pub(crate) trait ErasedElement {
    fn status(&self) -> ElementStatus;

    fn is_auto_dispose(&self) -> bool;

    fn is_keep_alive(&self) -> bool;

    fn set_keep_alive(&mut self, keep_alive: bool);

    fn is_override(&self) -> bool;

    fn invalidate(&mut self);

    fn mark_check(&mut self);

    fn mark_clean(&mut self);

    fn register_on_dispose(&mut self, callback: Box<dyn FnOnce()>);

    fn run_dispose_callbacks(&mut self);

    fn dispose_state(&mut self);

    fn flush_notification(&mut self, store: &mut SubscriptionStore) -> Result<(), ContainerError>;

    fn ensure_up_to_date_fn(&self) -> EnsureUpToDateFn;

    fn as_any(&self) -> &dyn Any;

    fn as_any_mut(&mut self) -> &mut dyn Any;
}

fn ensure_element_up_to_date<T: 'static>(
    container: &mut ProviderContainer,
    id: ProviderId,
    parent: Option<&BuildFrame<'_>>,
) -> Result<(), ContainerError> {
    container.ensure_typed_up_to_date::<T>(id, parent)
}

impl<T: 'static> ErasedElement for ProviderElement<T> {
    fn status(&self) -> ElementStatus {
        ProviderElement::status(self)
    }

    fn is_auto_dispose(&self) -> bool {
        ProviderElement::is_auto_dispose(self)
    }

    fn is_keep_alive(&self) -> bool {
        ProviderElement::is_keep_alive(self)
    }

    fn set_keep_alive(&mut self, keep_alive: bool) {
        ProviderElement::set_keep_alive(self, keep_alive);
    }

    fn is_override(&self) -> bool {
        ProviderElement::is_override(self)
    }

    fn invalidate(&mut self) {
        ProviderElement::invalidate(self);
    }

    fn mark_check(&mut self) {
        ProviderElement::mark_check(self);
    }

    fn mark_clean(&mut self) {
        ProviderElement::mark_clean(self);
    }

    fn register_on_dispose(&mut self, callback: Box<dyn FnOnce()>) {
        ProviderElement::register_on_dispose(self, callback);
    }

    fn run_dispose_callbacks(&mut self) {
        ProviderElement::run_dispose_callbacks(self);
    }

    fn dispose_state(&mut self) {
        ProviderElement::dispose_state(self);
    }

    fn flush_notification(&mut self, store: &mut SubscriptionStore) -> Result<(), ContainerError> {
        ProviderElement::flush_notification(self, store)
    }

    fn ensure_up_to_date_fn(&self) -> EnsureUpToDateFn {
        ensure_element_up_to_date::<T>
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
