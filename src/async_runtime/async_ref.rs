use alloc::{boxed::Box, collections::VecDeque, rc::Rc};
use core::{cell::RefCell, future::poll_fn, task::Poll};

use crate::{
    async_runtime::{AsyncUpdates, AsyncUpdatesSender},
    container::provider_container::{ContainerError, ProviderContainer},
    lifecycle::KeepAliveLink,
    provider::{Family, ProviderId, ReadableProvider},
};

// 返す状態の型はクロージャの中だけで扱う。異なる型の要求も同じ受信箱に入る。
pub(crate) type Request = Box<dyn FnOnce(&mut ProviderContainer, ProviderId, u64)>;
pub(crate) type Inbox = Rc<RefCell<VecDeque<Request>>>;

struct PendingUpdatesRequest<T> {
    sender: Option<AsyncUpdatesSender<T>>,
}

impl<T> PendingUpdatesRequest<T> {
    fn new(sender: AsyncUpdatesSender<T>) -> Self {
        Self {
            sender: Some(sender),
        }
    }

    fn disarm(&mut self) {
        self.sender = None;
    }
}

impl<T> Drop for PendingUpdatesRequest<T> {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            sender.close();
        }
    }
}

/// 非同期 Provider が `await` をまたいで状態や Lifecycle にアクセスする窓口。
///
/// Container への借用を持たず、生成元の Future または Stream の中で使う。
/// 非同期 Provider を読み取ると、その時点の `AsyncValue` が返る。
/// 取得処理が完了していなければ `Loading` も返り得る。
pub struct AsyncRef {
    inbox: Inbox,
}

impl AsyncRef {
    pub(crate) fn new() -> (Self, Inbox) {
        let inbox = Rc::new(RefCell::new(VecDeque::new()));
        (
            Self {
                inbox: Rc::clone(&inbox),
            },
            inbox,
        )
    }

    /// 現在の状態を一度だけ読み取る。
    pub async fn read<P>(&self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.request(provider, false).await
    }

    /// 読み取りに成功した時点で依存関係を登録する。
    /// 以降、処理の途中でも依存先が変わると再構築の対象になる。
    pub async fn watch<P>(&self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.request(provider, true).await
    }

    /// Queues a subscription to every state transition since this async job
    /// began, then to future transitions. Unlike [`Self::watch`], this does not
    /// restart the current job when the source changes. The returned stream is
    /// pending until the runtime processes the request.
    ///
    /// The scope retains history for all async providers while any async job is
    /// alive, because the upstream may not be known until this method is reached.
    /// A long-running job can therefore retain an unbounded number of snapshots.
    /// Use this with asynchronous providers; synchronous providers do not have
    /// async transition revisions or replay history.
    pub fn watch_updates<P>(&self, provider: &'static P) -> AsyncUpdates<P::State>
    where
        P: ReadableProvider,
        P::State: 'static,
    {
        let updates = AsyncUpdates::pending();
        let sender = updates.sender();
        let request_sender = sender.clone();
        let active = updates.active();
        let request_active = active.clone();
        let mut registration = PendingUpdatesRequest::new(sender);
        self.inbox
            .borrow_mut()
            .push_back(Box::new(move |container, owner, generation| {
                let Some(flag) = request_active.upgrade() else {
                    return;
                };
                if !flag.get() {
                    return;
                }

                if let Err(error) = container.async_register_watch_updates(
                    owner,
                    generation,
                    provider,
                    request_sender.clone(),
                    active,
                ) {
                    request_sender.fail(error);
                }
                registration.disarm();
            }));
        updates
    }

    /// 指定した引数の Family メンバーの状態を一度だけ読み取る。
    pub async fn read_family<A, T>(
        &self,
        family: &'static Family<A, T>,
        argument: A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.request_op(move |container, owner, generation| {
            container.async_family_read(owner, generation, family, &argument, false)
        })
        .await
    }

    /// 指定した引数の Family メンバーの状態を読み取り、依存関係を登録する。
    pub async fn watch_family<A, T>(
        &self,
        family: &'static Family<A, T>,
        argument: A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.request_op(move |container, owner, generation| {
            container.async_family_read(owner, generation, family, &argument, true)
        })
        .await
    }

    /// 要求が処理された時点から、この build の終了時のコールバックを有効にする。
    pub async fn on_dispose(
        &self,
        callback: impl FnOnce() + 'static,
    ) -> Result<(), ContainerError> {
        self.request_op(move |container, id, generation| {
            container
                .async_scope_mut(id, generation)?
                .on_dispose(callback);
            Ok(())
        })
        .await
    }

    /// Active から Inactive に遷移したときのコールバックを登録する。
    pub async fn on_cancel(&self, callback: impl FnMut() + 'static) -> Result<(), ContainerError> {
        self.request_op(move |container, id, generation| {
            container
                .async_scope_mut(id, generation)?
                .on_cancel(callback);
            Ok(())
        })
        .await
    }

    /// 一度 Inactive になった Provider が再び Active になったときのコールバックを登録する。
    pub async fn on_resume(&self, callback: impl FnMut() + 'static) -> Result<(), ContainerError> {
        self.request_op(move |container, id, generation| {
            container
                .async_scope_mut(id, generation)?
                .on_resume(callback);
            Ok(())
        })
        .await
    }

    /// この build の自動破棄を一時的に防ぐハンドルを取得する。
    pub async fn keep_alive(&self) -> Result<KeepAliveLink, ContainerError> {
        self.request_op(|container, id, generation| {
            Ok(container.async_scope_mut(id, generation)?.keep_alive())
        })
        .await
    }

    async fn request<P>(
        &self,
        provider: &'static P,
        watch: bool,
    ) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.request_op(move |container, owner, generation| {
            container.async_read(owner, generation, provider, watch)
        })
        .await
    }

    async fn request_op<R: 'static>(
        &self,
        operation: impl FnOnce(&mut ProviderContainer, ProviderId, u64) -> Result<R, ContainerError>
        + 'static,
    ) -> Result<R, ContainerError> {
        let response = Rc::new(RefCell::new(None));
        let sender = Rc::downgrade(&response);
        self.inbox
            .borrow_mut()
            .push_back(Box::new(move |container, owner, generation| {
                // 待ち手が破棄された場合、要求の副作用を残さない。
                if let Some(sender) = sender.upgrade() {
                    *sender.borrow_mut() = Some(operation(container, owner, generation));
                }
            }));

        // poll_async が応答を書き込んだ直後に同じ Job を再度 poll する。
        // RefCell の借用は各 poll の中で終わり、待機中には持ち越さない。
        poll_fn(move |_| match response.borrow_mut().take() {
            Some(result) => Poll::Ready(result),
            None => Poll::Pending,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{FutureProvider, Provider};
    use core::{
        future::Future,
        pin::pin,
        task::{Context, Waker},
    };

    #[test]
    fn cancelled_watch_does_not_mount_dependency() {
        static UNUSED: Provider<u32> = Provider::new("unused", |_| 1);
        static OWNER: FutureProvider<(), ContainerError> = FutureProvider::new("owner", |r| {
            Box::pin(async move {
                // watch を一度だけ poll して、応答を受け取る前に破棄する。
                {
                    let mut watch = pin!(r.watch(&UNUSED));
                    poll_fn(|cx| {
                        assert!(watch.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                }
                core::future::pending().await
            })
        });

        let mut container = ProviderContainer::new();
        let mut cx = Context::from_waker(Waker::noop());
        container.read(&OWNER).unwrap();
        container.poll_async(&mut cx);
        container.poll_async(&mut cx);
        assert_eq!(container.live_async_jobs(), 1);
        assert!(!container.exists(&UNUSED));
    }
}
