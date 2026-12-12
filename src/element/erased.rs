use core::any::Any;

use crate::{
    element::notifier_element::NotifierElement, notifier::notifier::Notifier,
    provider::base::ProviderId,
};

use super::element::{ElementStatus, ProviderElement};

// as_any は Element 全体、state_any は共通の読み書きに使う ProviderElement を返す。
pub trait ErasedElement {
    fn provider_id(&self) -> ProviderId;

    fn status(&self) -> ElementStatus;

    fn invalidate(&mut self);

    fn as_any(&self) -> &dyn Any;

    fn as_any_mut(&mut self) -> &mut dyn Any;

    fn state_any(&self) -> &dyn Any;

    fn state_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: 'static> ErasedElement for ProviderElement<T> {
    fn provider_id(&self) -> ProviderId {
        ProviderElement::provider_id(self)
    }

    fn status(&self) -> ElementStatus {
        ProviderElement::status(self)
    }

    fn invalidate(&mut self) {
        ProviderElement::invalidate(self);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn state_any(&self) -> &dyn Any {
        self.as_any()
    }

    fn state_any_mut(&mut self) -> &mut dyn Any {
        self.as_any_mut()
    }
}

impl<N: Notifier> ErasedElement for NotifierElement<N> {
    fn provider_id(&self) -> ProviderId {
        self.state_element().provider_id()
    }

    fn status(&self) -> ElementStatus {
        self.state_element().status()
    }

    fn invalidate(&mut self) {
        self.state_element_mut().invalidate();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn state_any(&self) -> &dyn Any {
        self.state_element()
    }

    fn state_any_mut(&mut self) -> &mut dyn Any {
        self.state_element_mut()
    }
}
