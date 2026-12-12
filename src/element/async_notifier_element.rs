use core::any::Any;

use crate::{
    async_runtime::AsyncValue,
    notifier::AsyncNotifier,
    provider::{AsyncNotifierProvider, ProviderId},
};

use super::{ProviderElement, element::ElementStatus, erased::ErasedElement};

/// 状態と Notifier は処理の完了後も残る。実行中の Future / Stream は Runtime が持つ。
pub(crate) struct AsyncNotifierElement<N: AsyncNotifier> {
    state: ProviderElement<AsyncValue<N::State, N::Error>>,
    // Container と同時に操作するときだけ take で取り出し、操作後に戻す。
    pub(crate) notifier: Option<N>,
}

impl<N: AsyncNotifier> AsyncNotifierElement<N> {
    pub(crate) fn new(provider: &'static AsyncNotifierProvider<N>) -> Self {
        Self {
            state: ProviderElement::with_comparator(provider, N::update_should_notify),
            notifier: None,
        }
    }
}

impl<N: AsyncNotifier> ErasedElement for AsyncNotifierElement<N> {
    fn provider_id(&self) -> ProviderId {
        self.state.provider_id()
    }

    fn status(&self) -> ElementStatus {
        self.state.status()
    }

    fn invalidate(&mut self) {
        self.state.invalidate();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    // read / commit_value は同期版と同じ ProviderElement にアクセスする。
    fn state_any(&self) -> &dyn Any {
        &self.state
    }

    fn state_any_mut(&mut self) -> &mut dyn Any {
        &mut self.state
    }
}
