use alloc::{
    collections::VecDeque,
    rc::{Rc, Weak},
};
use core::{
    cell::{Cell, RefCell},
    future::poll_fn,
    ops::Deref,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use futures_core::Stream;

use crate::container::ContainerError;

struct UpdatesInner<T> {
    queue: RefCell<VecDeque<Result<AsyncUpdate<T>, ContainerError>>>,
    waker: RefCell<Option<Waker>>,
    active: Rc<Cell<bool>>,
    setup_complete: Cell<bool>,
    terminated: Cell<bool>,
}

/// Ordered provider-state updates captured by an [`AsyncRef`](super::AsyncRef) watch.
///
/// The stream first replays state transitions retained since its owner job began,
/// then continues with live updates. A long-running owner can retain an unbounded
/// history when its upstream provider is not known before the job starts. This
/// history and its revisions are provided for asynchronous providers.
pub struct AsyncUpdates<T> {
    inner: Rc<UpdatesInner<T>>,
}

/// One state snapshot and its position in the scope-wide async event sequence.
pub struct AsyncUpdate<T> {
    pub revision: u64,
    pub generation: u64,
    pub state: Rc<T>,
}

impl<T> Deref for AsyncUpdate<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.state.as_ref()
    }
}

impl<T> AsyncUpdates<T> {
    pub(crate) fn pending() -> Self {
        Self {
            inner: Rc::new(UpdatesInner {
                queue: RefCell::new(VecDeque::new()),
                waker: RefCell::new(None),
                active: Rc::new(Cell::new(true)),
                setup_complete: Cell::new(false),
                terminated: Cell::new(false),
            }),
        }
    }

    pub(crate) fn sender(&self) -> AsyncUpdatesSender<T> {
        AsyncUpdatesSender(Rc::downgrade(&self.inner))
    }

    pub(crate) fn active(&self) -> Weak<Cell<bool>> {
        Rc::downgrade(&self.inner.active)
    }

    /// Whether the runtime has processed the queued history registration.
    pub fn is_registered(&self) -> bool {
        self.inner.setup_complete.get()
    }

    /// Waits for the next retained or live state. The returned `Rc` keeps that
    /// exact snapshot alive even when the provider moves to another state.
    pub async fn next(&mut self) -> Option<Result<AsyncUpdate<T>, ContainerError>> {
        poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
    }
}

impl<T> Unpin for AsyncUpdates<T> {}

impl<T> Stream for AsyncUpdates<T> {
    type Item = Result<AsyncUpdate<T>, ContainerError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(value) = self.inner.queue.borrow_mut().pop_front() {
            return Poll::Ready(Some(value));
        }

        if !self.inner.active.get() || self.inner.terminated.get() {
            return Poll::Ready(None);
        }

        *self.inner.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl<T> Drop for AsyncUpdates<T> {
    fn drop(&mut self) {
        self.inner.active.set(false);
    }
}

pub(crate) struct AsyncUpdatesSender<T>(Weak<UpdatesInner<T>>);

impl<T> Clone for AsyncUpdatesSender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> AsyncUpdatesSender<T> {
    pub(crate) fn push(&self, value: AsyncUpdate<T>) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        if !inner.active.get() {
            return;
        }

        inner.queue.borrow_mut().push_back(Ok(value));
        Self::wake(&inner);
    }

    pub(crate) fn complete_setup(&self) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        inner.setup_complete.set(true);
        Self::wake(&inner);
    }

    pub(crate) fn fail(&self, error: ContainerError) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        inner.queue.borrow_mut().push_back(Err(error));
        inner.setup_complete.set(true);
        inner.terminated.set(true);
        Self::wake(&inner);
    }

    pub(crate) fn close(&self) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        inner.active.set(false);
        inner.setup_complete.set(true);
        inner.terminated.set(true);
        Self::wake(&inner);
    }

    fn wake(inner: &UpdatesInner<T>) {
        let waker = { inner.waker.borrow_mut().take() };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}
