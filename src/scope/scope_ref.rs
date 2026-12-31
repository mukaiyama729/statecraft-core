use alloc::{boxed::Box, rc::Rc};
use core::cell::RefCell;

use crate::{
    async_support::AsyncValue,
    container::{
        async_ops::ResolveFuture,
        provider_container::{ContainerError, ProviderContainer},
    },
    provider::{
        base::{NotifierReadable, ProviderBase, ReadableProvider},
        selector::{ContainerBorrow, FutureTarget, NotifierTarget},
        state::StateProvider,
    },
    scope::{
        consumer::{ClosureConsumer, Consumer, ConsumerHandle, ConsumerRef},
        provider_scope::{RunAsync, ScopeInner},
    },
    subscription::{AsyncWatcher, Subscription},
};

/// Lightweight `Copy` handle (1 pointer) to a [`ProviderScope`](crate::scope::ProviderScope).
///
/// Can be exported as `pub static REF: ScopeRef<'static> = SCOPE.scope_ref();` and imported
/// directly across modules on bare metal, or created locally per test via `scope.scope_ref()`.
#[derive(Clone, Copy)]
pub struct ScopeRef<'a> {
    pub(crate) scope: &'a ScopeInner,
}

impl<'a> ScopeRef<'a> {
    pub(crate) fn with_container_mut<R>(
        self,
        f: impl FnOnce(&mut ProviderContainer) -> R,
    ) -> R {
        let mut guard = self.scope.write_guard();
        f(&mut guard)
    }

    /// Runs the continuous background async/stream event loop (spawn once on Embassy, Tokio, etc.).
    pub fn run(self) -> RunAsync<'a> {
        RunAsync {
            scope_ref: self,
            attached: false,
        }
    }

    /// Reads a provider's value (`&PROVIDER`), notifier handle (`PROVIDER.notifier()`),
    /// or resolution future (`PROVIDER.future()`).
    pub fn read<T: ScopeReadTarget>(self, target: T) -> T::Output<'a> {
        target.read_from_scope(self)
    }

    pub fn try_read<P>(self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        let (res, recheck) = self.with_container_mut(|c| {
            let r = c.try_read(provider);
            let recheck = r.is_ok() && !c.has_async_runner() && c.has_active_async_tasks();
            (r, recheck)
        });
        if recheck {
            self.with_container_mut(|c| c.try_read(provider))
        } else {
            res
        }
    }

    /// Borrows a provider's cached value without cloning (supports `!Clone` complex states).
    pub fn with_ref<P, R, F>(self, provider: &'static P, f: F) -> R
    where
        P: ReadableProvider,
        F: FnOnce(&P::State) -> R,
    {
        // Ensure initialization (and any synchronous auto-flush) settles before borrowing `&P::State`.
        let needs_settle = {
            let mut guard = self.scope.write_guard();
            let _ = guard.read_ref(provider);
            !guard.has_async_runner() && guard.has_active_async_tasks()
        };
        let _ = needs_settle;

        let mut guard = self.scope.write_guard();
        f(guard.read_ref(provider))
    }

    pub fn set<T: 'static>(self, provider: &'static StateProvider<T>, next: T) {
        self.with_container_mut(|c| c.set(provider, next));
    }

    pub fn update<T: 'static, R, F>(self, provider: &'static StateProvider<T>, updater: F) -> R
    where
        F: FnOnce(&mut T) -> R,
    {
        self.with_container_mut(|c| c.update(provider, updater))
    }

    /// Registers a change listener that executes after the container borrow is released,
    /// allowing re-entrant `REF.read(...)` or notifier calls inside the callback.
    pub fn listen<P, F>(self, provider: &'static P, callback: F) -> Subscription
    where
        P: ReadableProvider,
        P::State: Clone,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.listen_with_options(provider, callback, false)
    }

    pub fn listen_with_options<P, F>(
        self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Subscription
    where
        P: ReadableProvider,
        P::State: Clone,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let cb_cell = Rc::new(RefCell::new(callback));
        let cb_for_sub = Rc::clone(&cb_cell);

        let (sub, initial) = {
            let _busy = self.scope.lock_busy();
            let events = self.scope.events_rc_locked();
            let mut container = self.scope.borrow_container_raw_mut();
            let init_val = if fire_immediately {
                Some(container.read(provider))
            } else {
                None
            };
            let sub = container.listen(provider, move |prev, next| {
                let prev_owned = prev.cloned();
                let next_owned = next.clone();
                let cb_run = Rc::clone(&cb_for_sub);
                events
                    .borrow_mut()
                    .pending_callbacks
                    .push_back(Box::new(move || {
                        (cb_run.borrow_mut())(prev_owned.as_ref(), &next_owned);
                    }));
            });
            (sub, init_val)
        };

        if let Some(init_val) = initial {
            (cb_cell.borrow_mut())(None, &init_val);
        }
        self.scope.flush();
        sub
    }

    pub fn unsubscribe(self, subscription: &Subscription) -> bool {
        self.with_container_mut(|c| c.unsubscribe(subscription))
    }

    pub fn watch_async<P>(self, provider: &'static P) -> AsyncWatcher<P::State>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.with_container_mut(|c| c.watch_async(provider))
    }

    /// Mounts a closure-based reactive [`Consumer`] tied to this scope.
    pub fn consumer<F>(self, f: F) -> ConsumerHandle<'a, ClosureConsumer<F>>
    where
        F: FnMut(&mut ConsumerRef<'_>) + 'static,
    {
        self.scope.mount_consumer(ClosureConsumer::new(f))
    }

    /// Mounts a struct implementing [`Consumer`] tied to this scope.
    pub fn mount<C: Consumer>(self, consumer: C) -> ConsumerHandle<'a, C> {
        self.scope.mount_consumer(consumer)
    }

    pub fn invalidate<P: ProviderBase>(self, provider: &'static P) -> bool {
        self.with_container_mut(|c| c.invalidate(provider))
    }

    pub fn refresh<P>(self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.invalidate(provider);
        self.read(provider)
    }

    pub fn exists<P: ProviderBase>(self, provider: &'static P) -> bool {
        self.scope.with_container(|c| c.exists(provider))
    }

    pub fn dispose_unused(self) {
        self.with_container_mut(ProviderContainer::dispose_unused);
    }

    pub fn clear(self) {
        self.with_container_mut(ProviderContainer::clear);
    }

    pub fn has_active_async_tasks(self) -> bool {
        self.scope.with_container(ProviderContainer::has_active_async_tasks)
    }

    pub fn active_async_task_count(self) -> usize {
        self.scope
            .with_container(ProviderContainer::active_async_task_count)
    }
}

/// Target accepted by [`ScopeRef::read`], [`ProviderScope::read`](crate::scope::ProviderScope::read), and [`ConsumerRef::read`]:
/// - `&PROVIDER` -> `P::State`
/// - `PROVIDER.notifier()` -> typed notifier handle
/// - `PROVIDER.future()` -> [`ResolveFuture`] resolving to `Result<T, E>`
pub trait ScopeReadTarget {
    type Output<'a>;

    fn read_from_scope(self, scope_ref: ScopeRef<'_>) -> Self::Output<'_>;
}

impl<P> ScopeReadTarget for &'static P
where
    P: ReadableProvider,
    P::State: Clone,
{
    type Output<'a> = P::State;

    fn read_from_scope(self, scope_ref: ScopeRef<'_>) -> P::State {
        let (val, recheck) = scope_ref.with_container_mut(|c| {
            let v = c.read(self);
            let recheck = !c.has_async_runner() && c.has_active_async_tasks();
            (v, recheck)
        });
        if recheck {
            scope_ref.with_container_mut(|c| c.read(self))
        } else {
            val
        }
    }
}

impl<P: NotifierReadable> ScopeReadTarget for NotifierTarget<P> {
    type Output<'a> = P::Handle<'a>;

    fn read_from_scope(self, scope_ref: ScopeRef<'_>) -> P::Handle<'_> {
        self.0
            .create_handle(ContainerBorrow::Scoped(scope_ref.scope.write_guard()))
    }
}

impl<P, T, E> ScopeReadTarget for FutureTarget<P>
where
    P: ReadableProvider<State = AsyncValue<T, E>>,
    T: Clone,
    E: Clone,
{
    type Output<'a> = ResolveFuture<'a, P>;

    fn read_from_scope(self, scope_ref: ScopeRef<'_>) -> ResolveFuture<'_, P> {
        ResolveFuture::new_scoped(scope_ref, self.0)
    }
}
