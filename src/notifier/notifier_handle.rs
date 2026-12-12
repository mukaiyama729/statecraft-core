use crate::{
    container::{ContainerError, ProviderContainer},
    notifier::{Notifier, NotifierContext},
    provider::NotifierProvider,
};

/// [`crate::reference::AppRef::watch`] で返す、利用者定義の操作型を指定する。
pub trait NotifierAccess: Notifier + Sized {
    type Access<'a>;

    fn bind<'a>(handle: NotifierHandle<'a, Self>) -> Self::Access<'a>;
}

/// コンテナを可変に借用し、同期 Notifier の操作を実行する。
pub struct NotifierHandle<'a, N: Notifier> {
    container: &'a mut ProviderContainer,
    provider: &'static NotifierProvider<N>,
}

impl<'a, N: Notifier> NotifierHandle<'a, N> {
    pub(crate) fn new(
        container: &'a mut ProviderContainer,
        provider: &'static NotifierProvider<N>,
    ) -> Self {
        Self {
            container,
            provider,
        }
    }

    /// Notifier 本体と状態を操作し、戻るまでに派生 Provider の再計算を行う。
    pub fn run<R>(
        &mut self,
        action: impl FnOnce(&mut N, &mut NotifierContext<'_, N::State>) -> Result<R, ContainerError>,
    ) -> Result<R, ContainerError> {
        self.container.with_notifier(self.provider, action)
    }

    pub fn set_state(&mut self, next: N::State) -> Result<(), ContainerError> {
        self.run(|_, ctx| ctx.set_state(next))
    }

    pub fn update_state(
        &mut self,
        update: impl FnOnce(&N::State) -> N::State,
    ) -> Result<(), ContainerError> {
        self.run(|_, ctx| ctx.update_state(update))
    }
}
