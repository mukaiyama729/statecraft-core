use core::{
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
};

const MAX_STREAM_ITEMS_PER_POLL: usize = 32;
const MAX_STEP_PASSES: usize = 64;

impl ProviderContainer {
    /// Returns `true` if there are in-flight `Future` or `Stream` tasks managed by this container.
    pub fn has_active_async_tasks(&self) -> bool {
        !self.async_driver.is_empty()
    }

    /// Returns the number of active `Future` / `Stream` tasks currently registered in this container.
    pub fn active_async_task_count(&self) -> usize {
        self.async_driver.len()
    }

    /// Polls all active `FutureProvider`, `AsyncNotifierProvider`, `StreamProvider`, and
    /// `StreamNotifierProvider` tasks once using the given async executor [`Context`].
    ///
    /// Returns the number of state transitions applied.
    pub fn poll_async(&mut self, cx: &mut Context<'_>) -> usize {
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
                            // Yield back to bare-metal executor so sibling tasks never starve.
                            cx.waker().wake_by_ref();
                            break;
                        }
                    }
                }
            }
        }

        progressed
    }

    /// Drives all immediately-ready async/stream tasks synchronously without requiring an external
    /// async runtime (ideal for bare-metal `loop {}` superloops and unit tests).
    pub fn step_async(&mut self) -> usize {
        static STEP_WOKE: AtomicBool = AtomicBool::new(false);

        unsafe fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(core::ptr::null(), &VTABLE)
        }
        unsafe fn wake(_: *const ()) {
            STEP_WOKE.store(true, Ordering::SeqCst);
        }
        unsafe fn wake_by_ref(_: *const ()) {
            STEP_WOKE.store(true, Ordering::SeqCst);
        }
        unsafe fn drop(_: *const ()) {}

        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);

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

    /// Returns a `Future` that suspends until at least one active async/stream provider progresses
    /// (or resolves immediately with `0` if no async tasks are active).
    pub fn drive_once(&mut self) -> DriveOnce<'_> {
        DriveOnce { container: self }
    }

    /// Awaits the first non-`Loading` result (`Ok(T)` or `Err(E)`) of any async or stream provider,
    /// mirroring Riverpod's `await container.read(myProvider.future)`.
    pub fn resolve<P, T, E>(&mut self, provider: &'static P) -> ResolveFuture<'_, P>
    where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: Clone,
        E: Clone,
    {
        ResolveFuture {
            container: self,
            provider,
        }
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

/// Future returned by [`ProviderContainer::resolve`], resolving to `Result<T, E>` once the
/// target async/stream provider leaves `AsyncValue::Loading`.
pub struct ResolveFuture<'a, P: 'static> {
    container: &'a mut ProviderContainer,
    provider: &'static P,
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
        match this.container.read_ref(this.provider) {
            AsyncValue::Data(v) => return Poll::Ready(Ok(v.clone())),
            AsyncValue::Error(e) => return Poll::Ready(Err(e.clone())),
            AsyncValue::Loading => {}
        }

        let _ = this.container.poll_async(cx);

        match this.container.read_ref(this.provider) {
            AsyncValue::Data(v) => Poll::Ready(Ok(v.clone())),
            AsyncValue::Error(e) => Poll::Ready(Err(e.clone())),
            AsyncValue::Loading => Poll::Pending,
        }
    }
}
