use crate::{
    async_runtime::{AsyncRef, AsyncValue, BoxFuture},
    container::provider_container::ProviderContainer,
};

use super::{ProviderBase, ProviderMeta, ReadableProvider, readable::sealed::Sealed};

/// 再計算ごとに新しい Future を生成する。
pub type FutureFactory<T, E> = fn(AsyncRef) -> BoxFuture<T, E>;

/// 初回の読み取りでは Loading を返し、Future の完了時に Data または Error を保存する。
pub struct FutureProvider<T: 'static, E: 'static> {
    meta: ProviderMeta,
    factory: FutureFactory<T, E>,
}

impl<T: 'static, E: 'static> FutureProvider<T, E> {
    pub const fn new(name: &'static str, factory: FutureFactory<T, E>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    /// 利用されなくなったら、次の flush 境界で Future を停止し状態を解放する。
    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create(&self, ref_: AsyncRef) -> BoxFuture<T, E> {
        (self.factory)(ref_)
    }
}

impl<T: 'static, E: 'static> ProviderBase for FutureProvider<T, E> {
    type State = AsyncValue<T, E>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<T: 'static, E: 'static> Sealed for FutureProvider<T, E> {}

impl<T: Clone + PartialEq + 'static, E: Clone + PartialEq + 'static> ReadableProvider
    for FutureProvider<T, E>
{
    fn mount(&'static self, container: &mut ProviderContainer) {
        container.mount_future(self);
    }
}
