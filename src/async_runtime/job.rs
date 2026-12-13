use alloc::{boxed::Box, collections::BTreeSet};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use futures_core::Stream;

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::ProviderId,
};

use super::{AsyncValue, Inbox};

/// 結果を一度返す処理。Job が所有するので Container を借用しない。
pub type BoxFuture<T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + 'static>>;
/// 結果を順に返す処理。エラーも一つのイベントとして扱う。
pub type BoxStream<T, E> = Pin<Box<dyn Stream<Item = Result<T, E>> + 'static>>;

/// 非同期 Notifier の build や操作から開始する処理。
pub enum AsyncSource<T, E> {
    Future(BoxFuture<T, E>),
    Stream(BoxStream<T, E>),
}

// 型付きの結果を保持し、Container が世代を確認してから一度だけ実行する。
pub(crate) type CommitFn =
    Box<dyn FnOnce(&mut ProviderContainer, ProviderId) -> Result<(), ContainerError>>;

pub(crate) enum JobEvent {
    Pending,
    Value { commit: CommitFn, finished: bool },
    Finished,
}

pub(crate) struct AsyncJob {
    pub(crate) generation: u64,
    pub(crate) start_revision: u64,
    pub(crate) inbox: Inbox,
    // 再 build 中に watch が再登録されるまで、以前の依存先を自動破棄から保護する。
    pub(crate) restart_dependencies: BTreeSet<ProviderId>,
    pub(crate) has_yielded_item: bool,
    poller: Box<dyn FnMut(&mut Context<'_>) -> JobEvent>,
}

impl AsyncJob {
    pub(crate) fn new<T: 'static, E: 'static>(
        generation: u64,
        start_revision: u64,
        inbox: Inbox,
        mut source: AsyncSource<T, E>,
    ) -> Self {
        // 各 Provider 固有の T と E をクロージャの中に閉じ込める。
        let poller = Box::new(move |cx: &mut Context<'_>| {
            let (result, finished) = match &mut source {
                AsyncSource::Future(future) => match future.as_mut().poll(cx) {
                    Poll::Pending => return JobEvent::Pending,
                    Poll::Ready(result) => (result, true),
                },
                AsyncSource::Stream(stream) => match stream.as_mut().poll_next(cx) {
                    Poll::Pending => return JobEvent::Pending,
                    Poll::Ready(Some(result)) => (result, false),
                    // 最後の値を保持する。空の Stream なら Loading のまま。
                    Poll::Ready(None) => return JobEvent::Finished,
                },
            };

            JobEvent::Value {
                // watch で登録済みの依存関係は結果の反映後にも残す。
                commit: Box::new(move |container, id| {
                    container.commit_async_value(id, AsyncValue::from(result), None, generation)
                }),
                finished,
            }
        });
        Self {
            generation,
            start_revision,
            inbox,
            restart_dependencies: BTreeSet::new(),
            has_yielded_item: false,
            poller,
        }
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> JobEvent {
        (self.poller)(cx)
    }
}
