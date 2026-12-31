use alloc::rc::Rc;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

use crate::{
    async_support::{
        async_value::AsyncValue,
        driver::TaskPollStatus,
        stream::{BoxFuture, BoxStream},
    },
    container::provider_container::ProviderContainer,
    element::element::ElementStatus,
    provider::base::{ProviderId, ReadableProvider},
    subscription::Subscription,
};

const MAX_STREAM_ITEMS_PER_POLL: usize = 32;
const MAX_STEP_PASSES: usize = 64;

fn noop_waker() -> Waker {
    unsafe fn clone(_: *const ()) -> RawWaker {
        RawWaker::new(core::ptr::null(), &VTABLE)
    }
    unsafe fn wake(_: *const ()) {}
    unsafe fn drop(_: *const ()) {}

    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, drop);
    unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) }
}

impl ProviderContainer {
    /// Returns `true` if there are in-flight `Future` or `Stream` tasks managed by this container.
    pub fn has_active_async_tasks(&self) -> bool {
        !self.async_driver.is_empty()
    }

    /// Returns the number of active `Future` / `Stream` tasks currently registered in this container.
    pub fn active_async_task_count(&self) -> usize {
        self.async_driver.len()
    }

    pub(crate) fn set_async_runner_active(&mut self, active: bool) {
        self.async_driver.set_runner_active(active);
    }

    pub(crate) fn has_async_runner(&self) -> bool {
        self.async_driver.has_runner()
    }

    pub(crate) fn register_async_runner_waker(&mut self, waker: &Waker) {
        self.async_driver.register_runner_waker(waker);
    }

    pub(crate) fn has_newly_spawned_async(&self) -> bool {
        self.async_driver.has_newly_spawned()
    }

    /// Polls at most 1 transition per active async/stream provider in fair round-robin order.
    ///
    /// Returns `(transitions_applied, any_stream_yielded_and_continues)`.
    pub(crate) fn poll_async_round(&mut self, cx: &mut Context<'_>) -> (usize, bool) {
        self.async_driver.clear_newly_spawned();
        let snapshot = self.async_driver.active_ids();
        let mut progressed = 0usize;
        let mut any_stream_continues = false;

        for (id, generation) in snapshot {
            match self.async_driver.poll_one(id, generation, cx) {
                TaskPollStatus::Pending | TaskPollStatus::StreamEnded => {}
                TaskPollStatus::ReadyComplete(commit) => {
                    let _ = commit(self);
                    progressed += 1;
                }
                TaskPollStatus::ReadyContinue(commit) => {
                    let _ = commit(self);
                    progressed += 1;
                    any_stream_continues = true;
                }
            }
        }

        (progressed, any_stream_continues)
    }

    /// Runs a single non-blocking round of immediately-ready async/stream tasks.
    pub(crate) fn step_async_round(&mut self) -> usize {
        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        self.poll_async_round(&mut cx).0
    }

    /// Polls all active async/stream tasks once using the given async executor [`Context`].
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> usize {
        self.async_driver.clear_newly_spawned();
        let snapshot = self.async_driver.active_ids();
        let mut progressed = 0usize;

        for (id, generation) in snapshot {
            let mut stream_budget = 0usize;
            loop {
                match self.async_driver.poll_one(id, generation, cx) {
                    TaskPollStatus::Pending | TaskPollStatus::StreamEnded => break,
                    TaskPollStatus::ReadyComplete(commit) => {
                        let _ = commit(self);
                        progressed += 1;
                        break;
                    }
                    TaskPollStatus::ReadyContinue(commit) => {
                        let _ = commit(self);
                        progressed += 1;
                        stream_budget += 1;
                        if stream_budget >= MAX_STREAM_ITEMS_PER_POLL {
                            cx.waker().wake_by_ref();
                            break;
                        }
                    }
                }
            }
        }

        progressed
    }

    /// Drives all immediately-ready async/stream tasks synchronously on a low-level [`ProviderContainer`].
    pub fn step_async(&mut self) -> usize {
        static STEP_WOKE: AtomicBool = AtomicBool::new(false);

        unsafe fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(core::ptr::null(), &VTABLE)
        }
        unsafe fn wake(_: *const ()) {
            STEP_WOKE.store(true, Ordering::SeqCst);
        }
        unsafe fn drop(_: *const ()) {}

        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, drop);

        let waker = unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut total = 0usize;

        for _ in 0..MAX_STEP_PASSES {
            STEP_WOKE.store(false, Ordering::SeqCst);
            let n = self.poll_async(&mut cx);
            total += n;
            if n == 0 && !STEP_WOKE.load(Ordering::SeqCst) {
                break;
            }
            if !self.has_active_async_tasks() {
                break;
            }
        }

        total
    }

    /// Returns a `Future` on a low-level [`ProviderContainer`] that suspends until at least one
    /// active async/stream provider progresses.
    pub fn drive_once(&mut self) -> DriveOnce<'_> {
        DriveOnce { container: self }
    }

    pub(crate) fn register_build_future<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        future: BoxFuture<Result<T, E>>,
    ) {
        self.async_driver.spawn_future(id, future);
    }

    pub(crate) fn register_build_stream<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        stream: BoxStream<Result<T, E>>,
    ) {
        self.async_driver.spawn_stream(id, stream);
    }

    pub(crate) fn cancel_async_task(&mut self, id: ProviderId) -> bool {
        self.async_driver.cancel(id)
    }

    pub(crate) fn set_async_provider_state<P>(
        &mut self,
        provider: &'static P,
        next: P::State,
        cancel_task: bool,
    ) where
        P: ReadableProvider,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        if cancel_task {
            self.async_driver.cancel(id);
        }
        self.commit_existing_state::<P::State>(id, next)
            .unwrap_or_else(|err| {
                panic!(
                    "Failed to update async state for `{}`: {:?}",
                    provider.name(),
                    err
                )
            });
    }

    fn prepare_async_spawn<P, T, E>(&mut self, provider: &'static P, reset_loading: bool) -> ProviderId
    where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: 'static,
        E: 'static,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        let is_uninit = self
            .pointer_manager
            .get(id)
            .is_some_and(|p| p.status() == ElementStatus::Uninitialized);

        if reset_loading || is_uninit {
            self.set_async_provider_state(provider, AsyncValue::Loading, true);
        } else {
            self.async_driver.cancel(id);
        }
        id
    }

    pub(crate) fn spawn_for_async_provider<P, T, E>(
        &mut self,
        provider: &'static P,
        future: BoxFuture<Result<T, E>>,
        reset_loading: bool,
    ) where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: 'static,
        E: 'static,
    {
        let id = self.prepare_async_spawn(provider, reset_loading);
        self.async_driver.spawn_future(id, future);
    }

    pub(crate) fn spawn_stream_for_provider<P, T, E>(
        &mut self,
        provider: &'static P,
        stream: BoxStream<Result<T, E>>,
        reset_loading: bool,
    ) where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: 'static,
        E: 'static,
    {
        let id = self.prepare_async_spawn(provider, reset_loading);
        self.async_driver.spawn_stream(id, stream);
    }
}

/// Future returned by [`ProviderContainer::drive_once`].
pub struct DriveOnce<'a> {
    container: &'a mut ProviderContainer,
}

impl Future for DriveOnce<'_> {
    type Output = usize;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.container.has_active_async_tasks() {
            return Poll::Ready(0);
        }
        let n = self.container.poll_async(cx);
        if n > 0 || !self.container.has_active_async_tasks() {
            Poll::Ready(n)
        } else {
            Poll::Pending
        }
    }
}

pub(crate) enum FutureDriver<'a> {
    Container(&'a mut ProviderContainer),
    Scoped {
        widget_ref: crate::scope::widget_ref::WidgetRef<'a>,
        subscription: Option<Subscription>,
        waker_slot: Rc<RefCell<Option<Waker>>>,
    },
}

/// Future returned by `read(PROVIDER.future())`, resolving to `Result<T, E>` once the
/// target async/stream provider leaves `AsyncValue::Loading`.
pub struct ResolveFuture<'a, P: 'static> {
    pub(crate) driver: FutureDriver<'a>,
    pub(crate) provider: &'static P,
}

impl<'a, P: 'static> ResolveFuture<'a, P> {
    pub(crate) fn new_container(
        container: &'a mut ProviderContainer,
        provider: &'static P,
    ) -> Self {
        Self {
            driver: FutureDriver::Container(container),
            provider,
        }
    }

    pub(crate) fn new_scoped(
        widget_ref: crate::scope::widget_ref::WidgetRef<'a>,
        provider: &'static P,
    ) -> Self {
        Self {
            driver: FutureDriver::Scoped {
                widget_ref,
                subscription: None,
                waker_slot: Rc::new(RefCell::new(None)),
            },
            provider,
        }
    }
}

impl<P, T, E> Future for ResolveFuture<'_, P>
where
    P: ReadableProvider<State = AsyncValue<T, E>>,
    T: Clone,
    E: Clone,
{
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let provider = this.provider;

        match &mut this.driver {
            FutureDriver::Container(container) => {
                match container.read_ref(provider) {
                    AsyncValue::Data(v) => return Poll::Ready(Ok(v.clone())),
                    AsyncValue::Error(e) => return Poll::Ready(Err(e.clone())),
                    AsyncValue::Loading => {}
                }
                let _ = container.poll_async(cx);
                match container.read_ref(provider) {
                    AsyncValue::Data(v) => Poll::Ready(Ok(v.clone())),
                    AsyncValue::Error(e) => Poll::Ready(Err(e.clone())),
                    AsyncValue::Loading => Poll::Pending,
                }
            }
            FutureDriver::Scoped {
                widget_ref,
                subscription,
                waker_slot,
            } => {
                *waker_slot.borrow_mut() = Some(cx.waker().clone());

                let outcome = widget_ref.with_container_mut(|container| {
                    match container.read_ref(provider) {
                        AsyncValue::Data(v) => return Poll::Ready(Ok(v.clone())),
                        AsyncValue::Error(e) => return Poll::Ready(Err(e.clone())),
                        AsyncValue::Loading => {}
                    }

                    if subscription.is_none() {
                        let slot = Rc::clone(waker_slot);
                        let sub = container.listen(provider, move |_prev, next| {
                            if !next.is_loading()
                                && let Some(w) = slot.borrow_mut().take()
                            {
                                w.wake();
                            }
                        });
                        *subscription = Some(sub);
                    }

                    if !container.has_async_runner() {
                        let _ = container.poll_async_round(cx);
                        match container.read_ref(provider) {
                            AsyncValue::Data(v) => return Poll::Ready(Ok(v.clone())),
                            AsyncValue::Error(e) => return Poll::Ready(Err(e.clone())),
                            AsyncValue::Loading => {}
                        }
                    }

                    Poll::Pending
                });

                if outcome.is_ready()
                    && let Some(sub) = subscription.take()
                {
                    widget_ref.unsubscribe(&sub);
                }
                outcome
            }
        }
    }
}

impl<P: 'static> Drop for ResolveFuture<'_, P> {
    fn drop(&mut self) {
        if let FutureDriver::Scoped {
            widget_ref,
            subscription,
            ..
        } = &mut self.driver
            && let Some(sub) = subscription.take()
        {
            widget_ref.unsubscribe(&sub);
        }
    }
}
