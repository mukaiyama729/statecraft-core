use crate::{
    element::element::ProviderElement,
    notifier::notifier::Notifier,
    provider::{functional::Provider, notifier_provider::NotifierProvider},
};

// stateとしてProviderElementを保持しstateのvalueが実際の管理state
pub(crate) struct NotifierElement<N: Notifier> {
    state: ProviderElement<N::State>,
    notifier: Option<N>,
}

impl<N: Notifier> NotifierElement<N> {
    pub(crate) fn new(provider: &'static NotifierProvider<N>) -> Self {
        Self {
            state: ProviderElement::<N::State>::with_comparator(provider, N::update_should_notify),
            notifier: None,
        }
    }

    pub(crate) fn state_element(&self) -> &ProviderElement<N::State> {
        &self.state
    }

    pub(crate) fn state_element_mut(&mut self) -> &mut ProviderElement<N::State> {
        &mut self.state
    }

    pub(crate) fn take_notifier(&mut self) -> Option<N> {
        // Optionのtakeはlet mut x = Option<T>でx.take()をするとxはNoneになる
        // take()でOption<T>を渡す
        self.notifier.take()
    }

    pub(crate) fn restore_notifier(&mut self, notifier: N) {
        debug_assert!(self.notifier.is_none());

        self.notifier = Some(notifier);
    }
}
