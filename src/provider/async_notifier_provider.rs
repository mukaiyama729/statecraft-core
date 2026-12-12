use crate::{
    async_runtime::AsyncValue,
    container::provider_container::ProviderContainer,
    notifier::{AsyncNotifier, AsyncNotifierAccess},
};

use super::{ProviderBase, ProviderMeta, ReadableProvider, readable::sealed::Sealed};

/// Container ごとに Notifier を生成し、再計算時にも同じインスタンスを使う。
pub struct AsyncNotifierProvider<N: AsyncNotifier> {
    meta: ProviderMeta,
    factory: fn() -> N,
}

/// [`crate::reference::AppRef`] で AsyncNotifier の操作型を取得するための指定子。
pub struct AsyncNotifierSelector<N: AsyncNotifierAccess> {
    pub(crate) provider: &'static AsyncNotifierProvider<N>,
}

impl<N: AsyncNotifier> AsyncNotifierProvider<N> {
    pub const fn new(name: &'static str, factory: fn() -> N) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    /// 自動破棄の設定を記録する。現時点では購読解除後も実行を継続する。
    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create_notifier(&self) -> N {
        (self.factory)()
    }
}

impl<N: AsyncNotifierAccess> AsyncNotifierProvider<N> {
    pub fn notifier(&'static self) -> AsyncNotifierSelector<N> {
        AsyncNotifierSelector { provider: self }
    }
}

impl<N: AsyncNotifier> ProviderBase for AsyncNotifierProvider<N> {
    type State = AsyncValue<N::State, N::Error>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<N: AsyncNotifier> Sealed for AsyncNotifierProvider<N> {}

impl<N: AsyncNotifier> ReadableProvider for AsyncNotifierProvider<N> {
    fn mount(&'static self, container: &mut ProviderContainer) {
        container.mount_async_notifier(self);
    }
}
