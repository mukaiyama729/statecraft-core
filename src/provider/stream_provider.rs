use crate::{
    async_runtime::{AsyncRef, AsyncValue, BoxStream},
    container::provider_container::ProviderContainer,
};

use super::{ProviderBase, ProviderMeta, ReadableProvider, readable::sealed::Sealed};

/// 再計算ごとに新しい Stream を生成する。
pub type StreamFactory<T, E> = fn(AsyncRef) -> BoxStream<T, E>;

/// Stream の最新のイベントを保存する。Error の後も購読を続ける。
///
/// 終了後は最後の状態を保持し、イベントが一度もなければ Loading のままになる。
pub struct StreamProvider<T: 'static, E: 'static> {
    meta: ProviderMeta,
    factory: StreamFactory<T, E>,
}

impl<T: 'static, E: 'static> StreamProvider<T, E> {
    pub const fn new(name: &'static str, factory: StreamFactory<T, E>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            factory,
        }
    }

    /// 利用されなくなったら、次の flush 境界で Stream を停止し状態を解放する。
    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub(crate) fn create(&self, ref_: AsyncRef) -> BoxStream<T, E> {
        (self.factory)(ref_)
    }
}

impl<T: 'static, E: 'static> ProviderBase for StreamProvider<T, E> {
    type State = AsyncValue<T, E>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<T: 'static, E: 'static> Sealed for StreamProvider<T, E> {}

impl<T: Clone + PartialEq + 'static, E: Clone + PartialEq + 'static> ReadableProvider
    for StreamProvider<T, E>
{
    fn mount(&'static self, container: &mut ProviderContainer) {
        container.mount_stream(self);
    }
}
