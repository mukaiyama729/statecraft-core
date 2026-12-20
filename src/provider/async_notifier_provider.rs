use crate::{
    async_runtime::AsyncValue, container::provider_container::ProviderContainer,
    notifier::AsyncNotifier,
};

use super::{ProviderBase, ProviderMeta, ReadableProvider, readable::sealed::Sealed};

/// Container ごとに Notifier を生成し、再計算時にも同じインスタンスを使う。
pub struct AsyncNotifierProvider<N: AsyncNotifier> {
    meta: ProviderMeta,
    factory: fn() -> N,
}

impl<N: AsyncNotifier> AsyncNotifierProvider<N> {
    pub const fn new(name: &'static str, factory: fn() -> N) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    /// 利用されなくなったら、次の flush 境界で処理を停止し Notifier と状態を解放する。
    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create_notifier(&self) -> N {
        (self.factory)()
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
