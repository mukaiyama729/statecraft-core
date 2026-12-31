use alloc::rc::Rc;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

use crate::subscription::subscription::Subscription;

pub(crate) struct WatcherShared<T> {
    latest: Option<T>,
    waker: Option<Waker>,
}

impl<T> WatcherShared<T> {
    pub(crate) const fn new() -> Self {
        Self {
            latest: None,
            waker: None,
        }
    }

    pub(crate) fn push(&mut self, next: T) {
        self.latest = Some(next);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Lightweight `#![no_std]` reactive watcher compatible with bare-metal async executors (e.g. Embassy)
/// as well as non-blocking superloops (`try_next`).
///
/// Holds no borrow on `ProviderContainer`, allowing `watcher.next().await` while other tasks
/// or callbacks mutate the container on the same core.
pub struct AsyncWatcher<T> {
    subscription: Subscription,
    shared: Rc<RefCell<WatcherShared<T>>>,
}

impl<T> AsyncWatcher<T> {
    pub(crate) fn new(
        subscription: Subscription,
        shared: Rc<RefCell<WatcherShared<T>>>,
    ) -> Self {
        Self {
            subscription,
            shared,
        }
    }

    pub fn subscription(&self) -> &Subscription {
        &self.subscription
    }

    /// Non-blocking poll returning the most recent unread change, if any.
    pub fn try_next(&mut self) -> Option<T> {
        self.shared.borrow_mut().latest.take()
    }

    /// Returns a `Future` that resolves the next time the watched provider changes.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> NextValue<'_, T> {
        NextValue { watcher: self }
    }
}

pub struct NextValue<'a, T> {
    watcher: &'a mut AsyncWatcher<T>,
}

impl<T> Future for NextValue<'_, T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut shared = self.watcher.shared.borrow_mut();
        if let Some(value) = shared.latest.take() {
            Poll::Ready(value)
        } else {
            shared.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}
