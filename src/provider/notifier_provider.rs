use crate::{
    container::provider_container::ProviderContainer,
    notifier::{Notifier, NotifierAccess},
    provider::{
        base::{ProviderBase, ProviderMeta},
        readable::{ReadableProvider, sealed::Sealed},
    },
};

pub type NotifierFactory<N> = fn() -> N;

// Notifierを提供する
pub struct NotifierProvider<N: Notifier> {
    meta: ProviderMeta,
    factory: NotifierFactory<N>,
}

/// [`crate::reference::AppRef::watch`] で Notifier の操作型を取得するための指定子。
pub struct NotifierSelector<N: NotifierAccess> {
    pub(crate) provider: &'static NotifierProvider<N>,
}

impl<N: Notifier> NotifierProvider<N> {
    pub const fn new(name: &'static str, factory: NotifierFactory<N>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create_notifier(&self) -> N {
        (self.factory)()
    }
}

impl<N: NotifierAccess> NotifierProvider<N> {
    pub fn notifier(&'static self) -> NotifierSelector<N> {
        NotifierSelector { provider: self }
    }
}

impl<N: Notifier> ProviderBase for NotifierProvider<N> {
    type State = N::State;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<N: Notifier> Sealed for NotifierProvider<N> {}

impl<N: Notifier> ReadableProvider for NotifierProvider<N> {
    fn mount(&'static self, container: &mut ProviderContainer) {
        container.mount_notifier(self);
    }
}
