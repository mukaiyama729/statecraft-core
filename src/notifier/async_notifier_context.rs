use core::marker::PhantomData;

use crate::{
    async_runtime::AsyncValue,
    container::provider_container::{ContainerError, ProviderContainer},
    provider::ProviderId,
};

/// [`ProviderContainer::with_async_notifier`] の操作中に現在の状態を読み書きする。
pub struct AsyncNotifierContext<'a, T: 'static, E: 'static> {
    container: &'a mut ProviderContainer,
    provider_id: ProviderId,
    marker: PhantomData<fn() -> AsyncValue<T, E>>,
}

impl<'a, T: 'static, E: 'static> AsyncNotifierContext<'a, T, E> {
    pub(crate) fn new(container: &'a mut ProviderContainer, provider_id: ProviderId) -> Self {
        Self {
            container,
            provider_id,
            marker: PhantomData,
        }
    }

    /// 進行中の非同期処理を待たずに現在の状態を参照する。
    pub fn state(&self) -> Result<&AsyncValue<T, E>, ContainerError> {
        self.container.cached_state(self.provider_id)
    }

    /// 手動で値を確定する。既存の依存関係を保持し、実行中の処理を停止する。
    pub fn set_state(&mut self, next: AsyncValue<T, E>) -> Result<(), ContainerError> {
        self.container.commit_async_manual(self.provider_id, next)
    }

    /// 現在の状態から次の値を作り、[`Self::set_state`] で確定する。
    pub fn update_state(
        &mut self,
        update: impl FnOnce(&AsyncValue<T, E>) -> AsyncValue<T, E>,
    ) -> Result<(), ContainerError> {
        let next = update(self.state()?);
        self.set_state(next)
    }
}
