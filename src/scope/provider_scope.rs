use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
};
use core::{
    cell::{Cell, RefCell, RefMut},
    future::Future,
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll},
};

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{ProviderBase, ReadableProvider},
        override_provider::ProviderOverride,
        state::StateProvider,
    },
    scope::{
        consumer::{
            ClosureConsumer, Consumer, ConsumerId, ConsumerNode, ConsumerRef, ConsumerWidget,
            ErasedConsumer,
        },
        widget_ref::{ScopeReadTarget, WidgetRef},
    },
    subscription::{AsyncWatcher, Subscription},
};

const MAX_AUTO_ASYNC_ROUNDS: usize = 32;

pub(crate) struct ScopeEvents {
    pub(crate) dirty_consumers: BTreeSet<ConsumerId>,
    pub(crate) pending_callbacks: VecDeque<Box<dyn FnOnce()>>,
}

impl ScopeEvents {
    const fn new() -> Self {
        Self {
            dirty_consumers: BTreeSet::new(),
            pending_callbacks: VecDeque::new(),
        }
    }
}

pub(crate) struct BusyGuard<'a>(&'a AtomicBool);

impl<'a> BusyGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Self {
        #[cfg(target_has_atomic = "8")]
        let acquired = flag
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok();

        #[cfg(not(target_has_atomic = "8"))]
        let acquired = {
            let was_busy = flag.load(Ordering::Acquire);
            if !was_busy {
                flag.store(true, Ordering::Release);
            }
            !was_busy
        };

        if !acquired {
            panic!(
                "ProviderScope / WidgetRef accessed concurrently (e.g. from an ISR or another thread)"
            );
        }
        Self(flag)
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) struct ScopeInner {
    busy: AtomicBool,
    #[cfg(test)]
    owner_thread: core::sync::atomic::AtomicUsize,
    container: RefCell<ProviderContainer>,
    next_consumer_id: Cell<u64>,
    consumers: RefCell<BTreeMap<ConsumerId, Rc<RefCell<dyn ErasedConsumer>>>>,
    events: RefCell<Option<Rc<RefCell<ScopeEvents>>>>,
    is_flushing: AtomicBool,
}

// SAFETY: `ScopeInner` is designed for single-core / single-thread reactive ownership while
// permitting `static SCOPE` and `pub static REF: WidgetRef<'static> = SCOPE.widget_ref();` on
// bare metal. All internal `RefCell`/`Cell` accesses are serialized by `busy: AtomicBool`
// (preventing UB on accidental ISR preemption), and `owner_thread` enforces single-thread
// affinity under `std` test harnesses.
unsafe impl Sync for ScopeInner {}

impl ScopeInner {
    pub(crate) const fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            #[cfg(test)]
            owner_thread: core::sync::atomic::AtomicUsize::new(0),
            container: RefCell::new(ProviderContainer::new()),
            next_consumer_id: Cell::new(0),
            consumers: RefCell::new(BTreeMap::new()),
            events: RefCell::new(None),
            is_flushing: AtomicBool::new(false),
        }
    }

    pub(crate) fn lock_busy(&self) -> BusyGuard<'_> {
        #[cfg(test)]
        self.assert_single_thread_owner();
        BusyGuard::acquire(&self.busy)
    }

    #[cfg(test)]
    fn assert_single_thread_owner(&self) {
        std::thread_local! {
            static THREAD_TOKEN: u8 = const { 0 };
        }
        let current = THREAD_TOKEN.with(|t| t as *const u8 as usize);
        match self.owner_thread.compare_exchange(
            0,
            current,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {}
            Err(existing) if existing == current => {}
            Err(_) => panic!(
                "ProviderScope / static WidgetRef accessed from multiple threads; each scope belongs to a single thread/core"
            ),
        }
    }

    /// Must only be called while `lock_busy()` is held.
    pub(crate) fn events_rc_locked(&self) -> Rc<RefCell<ScopeEvents>> {
        let mut slot = self.events.borrow_mut();
        Rc::clone(slot.get_or_insert_with(|| Rc::new(RefCell::new(ScopeEvents::new()))))
    }

    /// Must only be called while `lock_busy()` is held.
    pub(crate) fn borrow_container_raw_mut(&self) -> RefMut<'_, ProviderContainer> {
        self.container.borrow_mut()
    }

    pub(crate) fn write_guard(&self) -> ScopeWriteGuard<'_> {
        let busy = self.lock_busy();
        let guard = self.container.borrow_mut();
        ScopeWriteGuard {
            scope: self,
            guard: Some(guard),
            busy: Some(busy),
        }
    }

    pub(crate) fn with_container<R>(&self, f: impl FnOnce(&ProviderContainer) -> R) -> R {
        let _busy = self.lock_busy();
        let borrow = self.container.borrow();
        f(&borrow)
    }

    pub(crate) fn flush(&self) {
        #[cfg(target_has_atomic = "8")]
        let started = self
            .is_flushing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok();

        #[cfg(not(target_has_atomic = "8"))]
        let started = {
            let already = self.is_flushing.load(Ordering::Acquire);
            if !already {
                self.is_flushing.store(true, Ordering::Release);
            }
            !already
        };

        if !started {
            return;
        }

        struct FlushReset<'a>(&'a AtomicBool);
        impl Drop for FlushReset<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _reset = FlushReset(&self.is_flushing);

        let mut auto_async_rounds = 0usize;

        loop {
            let next_cb = {
                let _busy = self.lock_busy();
                self.events
                    .borrow()
                    .as_ref()
                    .and_then(|ev| ev.borrow_mut().pending_callbacks.pop_front())
            };
            if let Some(cb) = next_cb {
                cb();
                continue;
            }

            let next_consumer = {
                let _busy = self.lock_busy();
                let id = self.events.borrow().as_ref().and_then(|ev| {
                    let mut ev = ev.borrow_mut();
                    let next_id = ev.dirty_consumers.iter().next().copied();
                    if let Some(id) = next_id {
                        ev.dirty_consumers.remove(&id);
                    }
                    next_id
                });
                id.and_then(|id| self.consumers.borrow().get(&id).cloned())
            };

            if let Some(consumer) = next_consumer {
                consumer.borrow_mut().rebuild(self);
                continue;
            }

            // When no background `REF.run().await` loop is attached, automatically advance any
            // immediately-ready Future/Stream tasks round-by-round and flush their Consumer updates!
            if auto_async_rounds < MAX_AUTO_ASYNC_ROUNDS {
                let progressed = {
                    let _busy = self.lock_busy();
                    let mut container = self.container.borrow_mut();
                    if !container.has_async_runner() && container.has_active_async_tasks() {
                        container.step_async_round()
                    } else {
                        0
                    }
                };
                if progressed > 0 {
                    auto_async_rounds += 1;
                    continue;
                }
            }

            break;
        }
    }

    pub(crate) fn mount_consumer<W: ConsumerWidget>(&self, widget: W) -> Consumer<'_, W> {
        let (id, node) = {
            let _busy = self.lock_busy();
            let raw_id = self.next_consumer_id.get();
            self.next_consumer_id.set(
                raw_id
                    .checked_add(1)
                    .expect("ProviderScope consumer ID exhausted"),
            );
            let id = ConsumerId(raw_id);
            let node = Rc::new(RefCell::new(ConsumerNode::new(id, widget)));
            let erased: Rc<RefCell<dyn ErasedConsumer>> = node.clone();
            self.consumers.borrow_mut().insert(id, erased);
            (id, node)
        };

        node.borrow_mut().rebuild(self);
        self.flush();

        Consumer::new(self, id, node)
    }

    pub(crate) fn unmount_consumer(&self, id: ConsumerId) {
        let removed = {
            let _busy = self.lock_busy();
            if let Some(events) = self.events.borrow().as_ref() {
                events.borrow_mut().dirty_consumers.remove(&id);
            }
            self.consumers.borrow_mut().remove(&id)
        };

        if let Some(consumer) = removed {
            let subs = consumer.borrow_mut().take_subscriptions();
            if !subs.is_empty() {
                let mut guard = self.write_guard();
                for sub in &subs {
                    guard.unsubscribe(sub);
                }
            }
        }
    }
}

/// Interior-mutability write guard over [`ProviderContainer`] that releases the container
/// borrow and atomic busy guard before flushing listener callbacks and dirty [`Consumer`] rebuilds.
#[doc(hidden)]
pub struct ScopeWriteGuard<'a> {
    scope: &'a ScopeInner,
    guard: Option<RefMut<'a, ProviderContainer>>,
    busy: Option<BusyGuard<'a>>,
}

impl Deref for ScopeWriteGuard<'_> {
    type Target = ProviderContainer;

    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("ScopeWriteGuard active")
    }
}

impl DerefMut for ScopeWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("ScopeWriteGuard active")
    }
}

impl Drop for ScopeWriteGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        drop(self.busy.take());
        self.scope.flush();
    }
}

/// Event-loop `Future` returned by [`WidgetRef::run`] and [`ProviderScope::run`].
///
/// Spawn this once on your async runtime (e.g. an `#[embassy_executor::task]` on bare metal or
/// `tokio::task::spawn_local`) so all `FutureProvider`, `StreamProvider`, `AsyncNotifier`, and
/// `StreamNotifier` updates propagate automatically without manual polling.
///
/// Sleeps at 0% CPU (`Poll::Pending` / MCU `WFI`) whenever idle or awaiting hardware I/O, and
/// automatically wakes via `Waker` whenever a new async/stream provider is spawned or an I/O
/// future becomes ready.
pub struct RunAsync<'a> {
    pub(crate) widget_ref: WidgetRef<'a>,
    pub(crate) attached: bool,
}

impl Future for RunAsync<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let scope = self.widget_ref.scope;
        if !self.attached {
            self.attached = true;
            let _busy = scope.lock_busy();
            scope
                .borrow_container_raw_mut()
                .set_async_runner_active(true);
        }

        let mut rounds = 0usize;
        loop {
            let (progressed, any_stream_continues) = {
                let _busy = scope.lock_busy();
                let mut container = scope.borrow_container_raw_mut();
                container.register_async_runner_waker(cx.waker());
                container.poll_async_round(cx)
            };

            scope.flush();

            if progressed > 0 {
                rounds += 1;
                if rounds >= MAX_AUTO_ASYNC_ROUNDS {
                    let has_more = any_stream_continues
                        || scope.with_container(ProviderContainer::has_newly_spawned_async);
                    if has_more {
                        cx.waker().wake_by_ref();
                    }
                    return Poll::Pending;
                }
                continue;
            }

            let spawned_during_flush = {
                let _busy = scope.lock_busy();
                let mut container = scope.borrow_container_raw_mut();
                container.register_async_runner_waker(cx.waker());
                container.has_newly_spawned_async()
            };

            if spawned_during_flush {
                continue;
            }

            return Poll::Pending;
        }
    }
}

impl Drop for RunAsync<'_> {
    fn drop(&mut self) {
        if self.attached {
            let _busy = self.widget_ref.scope.lock_busy();
            self.widget_ref
                .scope
                .borrow_container_raw_mut()
                .set_async_runner_active(false);
        }
    }
}

/// Riverpod-style root scope that encapsulates a [`ProviderContainer`], issues `const`-constructible
/// [`WidgetRef`] handles, and drives reactive [`Consumer`] nodes.
pub struct ProviderScope {
    inner: ScopeInner,
}

/// Alias for [`ProviderScope`] when placed in a bare-metal `static` variable.
pub type StaticProviderScope = ProviderScope;

impl ProviderScope {
    pub const fn new() -> Self {
        Self {
            inner: ScopeInner::new(),
        }
    }

    /// Creates a scope pre-configured with provider overrides (ideal for mocking hardware in tests).
    pub fn with_overrides<I>(overrides: I) -> Self
    where
        I: IntoIterator<Item = ProviderOverride>,
    {
        let scope = Self::new();
        scope.override_providers(overrides);
        scope
    }

    /// Installs multiple provider overrides on this scope.
    pub fn override_providers<I>(&self, overrides: I)
    where
        I: IntoIterator<Item = ProviderOverride>,
    {
        for item in overrides {
            self.override_provider(item);
        }
    }

    pub fn override_provider(&self, item: ProviderOverride) {
        self.inner.write_guard().override_provider(item);
    }

    /// Returns a lightweight `Copy` [`WidgetRef`] handle (1 pointer).
    ///
    /// Because this is a `const fn`, you can export `WidgetRef<'static>` directly as a `pub static`:
    /// ```ignore
    /// static SCOPE: StaticProviderScope = StaticProviderScope::new();
    /// pub static REF: WidgetRef<'static> = SCOPE.widget_ref();
    /// ```
    pub const fn widget_ref(&self) -> WidgetRef<'_> {
        WidgetRef { scope: &self.inner }
    }

    /// Mounts a closure-based reactive [`Consumer`] whose body automatically re-runs whenever
    /// any `ref_.watch` or `ref_.select` dependency changes, and auto-unsubscribes on drop.
    pub fn consumer<F>(&self, builder: F) -> Consumer<'_, ClosureConsumer<F>>
    where
        F: FnMut(&mut ConsumerRef<'_>) + 'static,
    {
        self.widget_ref().consumer(builder)
    }

    /// Mounts a struct implementing [`ConsumerWidget`] (e.g., a bare-metal device driver owning
    /// HAL peripherals), running `build` immediately and on every watched state change.
    pub fn mount<W: ConsumerWidget>(&self, widget: W) -> Consumer<'_, W> {
        self.widget_ref().mount(widget)
    }

    /// Runs the continuous background async/stream event loop for this scope (for Embassy, Tokio, etc.).
    pub fn run(&self) -> RunAsync<'_> {
        self.widget_ref().run()
    }

    pub fn read<T: ScopeReadTarget>(&self, target: T) -> T::Output<'_> {
        self.widget_ref().read(target)
    }

    pub fn try_read<P>(&self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.widget_ref().try_read(provider)
    }

    pub fn with_ref<P, R, F>(&self, provider: &'static P, f: F) -> R
    where
        P: ReadableProvider,
        F: FnOnce(&P::State) -> R,
    {
        self.widget_ref().with_ref(provider, f)
    }

    pub fn set<T: 'static>(&self, provider: &'static StateProvider<T>, next: T) {
        self.widget_ref().set(provider, next);
    }

    pub fn update<T: 'static, R, F>(&self, provider: &'static StateProvider<T>, updater: F) -> R
    where
        F: FnOnce(&mut T) -> R,
    {
        self.widget_ref().update(provider, updater)
    }

    pub fn listen<P, F>(&self, provider: &'static P, callback: F) -> Subscription
    where
        P: ReadableProvider,
        P::State: Clone,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.widget_ref().listen(provider, callback)
    }

    pub fn listen_with_options<P, F>(
        &self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Subscription
    where
        P: ReadableProvider,
        P::State: Clone,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.widget_ref()
            .listen_with_options(provider, callback, fire_immediately)
    }

    pub fn unsubscribe(&self, subscription: &Subscription) -> bool {
        self.widget_ref().unsubscribe(subscription)
    }

    pub fn watch_async<P>(&self, provider: &'static P) -> AsyncWatcher<P::State>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.widget_ref().watch_async(provider)
    }

    pub fn invalidate<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.widget_ref().invalidate(provider)
    }

    pub fn refresh<P>(&self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.widget_ref().refresh(provider)
    }

    pub fn exists<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.widget_ref().exists(provider)
    }

    pub fn dispose_unused(&self) {
        self.widget_ref().dispose_unused();
    }

    pub fn clear(&self) {
        self.widget_ref().clear();
    }

    pub fn has_active_async_tasks(&self) -> bool {
        self.widget_ref().has_active_async_tasks()
    }

    pub fn active_async_task_count(&self) -> usize {
        self.widget_ref().active_async_task_count()
    }
}

impl Default for ProviderScope {
    fn default() -> Self {
        Self::new()
    }
}
