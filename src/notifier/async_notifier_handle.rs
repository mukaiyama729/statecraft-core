use crate::{
    async_runtime::{AsyncRef, AsyncSource, AsyncValue},
    container::{ContainerError, ProviderContainer},
    notifier::{AsyncNotifier, AsyncNotifierContext},
    provider::{AsyncNotifierProvider, ProviderBase},
};

/// [`crate::reference::AppRef`] で返す、利用者定義の操作型を指定する。
pub trait AsyncNotifierAccess: AsyncNotifier + Sized {
    type Access<'a>;

    fn bind<'a>(handle: AsyncNotifierHandle<'a, Self>) -> Self::Access<'a>;
}

/// コンテナを可変に借用し、AsyncNotifier の操作を実行する。
pub struct AsyncNotifierHandle<'a, N: AsyncNotifier> {
    container: &'a mut ProviderContainer,
    provider: &'static AsyncNotifierProvider<N>,
}

impl<'a, N: AsyncNotifier> AsyncNotifierHandle<'a, N> {
    pub(crate) fn new(
        container: &'a mut ProviderContainer,
        provider: &'static AsyncNotifierProvider<N>,
    ) -> Self {
        Self {
            container,
            provider,
        }
    }

    /// Notifier 本体と状態を同期的に操作し、派生 Provider の再計算を行う。
    pub fn run<R>(
        &mut self,
        action: impl FnOnce(
            &mut N,
            &mut AsyncNotifierContext<'_, N::State, N::Error>,
        ) -> Result<R, ContainerError>,
    ) -> Result<R, ContainerError> {
        let result = self.container.with_async_notifier(self.provider, action);
        self.container.refresh_dependents(self.provider.id());
        result
    }

    /// 状態を更新し、実行中の非同期処理を停止する。
    pub fn set_state(
        &mut self,
        next: AsyncValue<N::State, N::Error>,
    ) -> Result<(), ContainerError> {
        self.run(|_, ctx| ctx.set_state(next))
    }

    /// 現在の状態から次の値を作り、[`Self::set_state`] と同様に更新する。
    pub fn update_state(
        &mut self,
        update: impl FnOnce(&AsyncValue<N::State, N::Error>) -> AsyncValue<N::State, N::Error>,
    ) -> Result<(), ContainerError> {
        self.run(|_, ctx| ctx.update_state(update))
    }

    /// 実行中の処理を置き換えて Loading を反映する。処理は次の非同期 poll から進む。
    pub fn start(
        &mut self,
        action: impl FnOnce(&mut N, AsyncRef) -> AsyncSource<N::State, N::Error>,
    ) -> Result<(), ContainerError> {
        self.container.run_async_notifier(self.provider, action)?;
        self.container.refresh_dependents(self.provider.id());
        Ok(())
    }
}
