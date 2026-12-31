use alloc::{boxed::Box, collections::BTreeSet, rc::Rc, vec::Vec};
use core::cell::RefCell;

use crate::{
    provider::base::{ProviderId, ReadableProvider},
    scope::{
        provider_scope::ScopeInner,
        widget_ref::{ScopeReadTarget, WidgetRef},
    },
    subscription::Subscription,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ConsumerId(pub(crate) u64);

/// Trait implemented by stateful device/view consumers (equivalent to Riverpod's `ConsumerWidget`).
///
/// Implement this on device controllers (e.g., PWM motor output, LED status driver, OLED display)
/// so their `build` method runs automatically whenever watched providers change.
pub trait ConsumerWidget: 'static {
    fn build(&mut self, ref_: &mut ConsumerRef<'_>);
}

/// Wrapper produced by [`ProviderScope::consumer`] / [`WidgetRef::consumer`] for closure consumers.
pub struct ClosureConsumer<F>(F);

impl<F> ClosureConsumer<F> {
    pub(crate) fn new(f: F) -> Self {
        Self(f)
    }
}

impl<F> ConsumerWidget for ClosureConsumer<F>
where
    F: FnMut(&mut ConsumerRef<'_>) + 'static,
{
    fn build(&mut self, ref_: &mut ConsumerRef<'_>) {
        (self.0)(ref_);
    }
}

/// Reactive reference passed to [`ConsumerWidget::build`] and `scope.consumer(|ref_| ...)`.
///
/// Tracks `watch`, `watch_with`, `select`, and `listen` calls during `build`, automatically
/// re-running the consumer when watched dependencies change and cleaning up stale subscriptions.
pub struct ConsumerRef<'a> {
    scope: &'a ScopeInner,
    consumer_id: ConsumerId,
    watched_unconditional: BTreeSet<ProviderId>,
    subscriptions: Vec<Subscription>,
}

impl<'a> ConsumerRef<'a> {
    pub(crate) const fn new(scope: &'a ScopeInner, consumer_id: ConsumerId) -> Self {
        Self {
            scope,
            consumer_id,
            watched_unconditional: BTreeSet::new(),
            subscriptions: Vec::new(),
        }
    }

    pub(crate) fn into_subscriptions(self) -> Vec<Subscription> {
        self.subscriptions
    }

    /// Returns a lightweight `Copy` [`WidgetRef`] for imperative reads/actions.
    pub const fn widget_ref(&self) -> WidgetRef<'a> {
        WidgetRef { scope: self.scope }
    }

    fn subscribe_unconditional<P: ReadableProvider>(&mut self, provider: &'static P) {
        if !self.watched_unconditional.insert(provider.id()) {
            return;
        }
        let _busy = self.scope.lock_busy();
        let events = self.scope.events_rc_locked();
        let id = self.consumer_id;
        let sub = self
            .scope
            .borrow_container_raw_mut()
            .listen(provider, move |_prev, _next| {
                events.borrow_mut().dirty_consumers.insert(id);
            });
        self.subscriptions.push(sub);
    }

    /// Reads `provider` and subscribes this consumer to automatically rebuild whenever `provider` changes.
    pub fn watch<P>(&mut self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.watch_with(provider, Clone::clone)
    }

    /// Watches `provider` by reference without requiring `Clone` (ideal for large or `!Clone` states).
    pub fn watch_with<P, R, F>(&mut self, provider: &'static P, f: F) -> R
    where
        P: ReadableProvider,
        F: FnOnce(&P::State) -> R,
    {
        self.subscribe_unconditional(provider);
        let _busy = self.scope.lock_busy();
        let mut container = self.scope.borrow_container_raw_mut();
        f(container.read_ref(provider))
    }

    /// Watches only a projected slice computed from `provider`, rebuilding this consumer only when
    /// `selector(&state)` changes (`PartialEq`).
    pub fn select<P, S, F>(&mut self, provider: &'static P, selector: F) -> S
    where
        P: ReadableProvider,
        S: Clone + PartialEq + 'static,
        F: Fn(&P::State) -> S + 'static,
    {
        let _busy = self.scope.lock_busy();
        let events = self.scope.events_rc_locked();
        let id = self.consumer_id;
        let mut container = self.scope.borrow_container_raw_mut();
        let selected = selector(container.read_ref(provider));
        let cached = selected.clone();
        let sub = container.listen(provider, move |_prev, next| {
            if selector(next) != cached {
                events.borrow_mut().dirty_consumers.insert(id);
            }
        });
        self.subscriptions.push(sub);
        selected
    }

    /// Attaches a side-effect callback scoped to this consumer's current build lifecycle
    /// (automatically unsubscribed on rebuild or when the consumer is dropped).
    pub fn listen<P, F>(&mut self, provider: &'static P, mut callback: F)
    where
        P: ReadableProvider,
        P::State: Clone,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let cb_cell = Rc::new(RefCell::new(move |prev: Option<&P::State>, next: &P::State| {
            callback(prev, next);
        }));
        let _busy = self.scope.lock_busy();
        let events = self.scope.events_rc_locked();
        let sub = self
            .scope
            .borrow_container_raw_mut()
            .listen(provider, move |prev, next| {
                let prev_owned = prev.cloned();
                let next_owned = next.clone();
                let cb_run = Rc::clone(&cb_cell);
                events
                    .borrow_mut()
                    .pending_callbacks
                    .push_back(Box::new(move || {
                        (cb_run.borrow_mut())(prev_owned.as_ref(), &next_owned);
                    }));
            });
        self.subscriptions.push(sub);
    }

    /// Reads `&PROVIDER`, `PROVIDER.notifier()`, or `PROVIDER.future()` without subscribing this consumer.
    pub fn read<T: ScopeReadTarget>(&self, target: T) -> T::Output<'a> {
        self.widget_ref().read(target)
    }

    /// Borrows a provider's cached value without subscribing this consumer and without cloning.
    pub fn with_ref<P, R, F>(&self, provider: &'static P, f: F) -> R
    where
        P: ReadableProvider,
        F: FnOnce(&P::State) -> R,
    {
        self.widget_ref().with_ref(provider, f)
    }
}

pub(crate) trait ErasedConsumer {
    fn rebuild(&mut self, scope: &ScopeInner);
    fn take_subscriptions(&mut self) -> Vec<Subscription>;
}

pub(crate) struct ConsumerNode<W> {
    id: ConsumerId,
    widget: W,
    subscriptions: Vec<Subscription>,
}

impl<W: ConsumerWidget> ConsumerNode<W> {
    pub(crate) const fn new(id: ConsumerId, widget: W) -> Self {
        Self {
            id,
            widget,
            subscriptions: Vec::new(),
        }
    }
}

impl<W: ConsumerWidget> ErasedConsumer for ConsumerNode<W> {
    fn rebuild(&mut self, scope: &ScopeInner) {
        // Keep `old_subs` alive while running `build` so still-watched `auto_dispose` providers
        // never drop to 0 listeners mid-rebuild; unsubscribe stale edges immediately afterward.
        let old_subs = core::mem::take(&mut self.subscriptions);
        let mut cref = ConsumerRef::new(scope, self.id);
        self.widget.build(&mut cref);
        self.subscriptions = cref.into_subscriptions();

        if !old_subs.is_empty() {
            let _busy = scope.lock_busy();
            let mut container = scope.borrow_container_raw_mut();
            for sub in &old_subs {
                container.unsubscribe(sub);
            }
        }
    }

    fn take_subscriptions(&mut self) -> Vec<Subscription> {
        core::mem::take(&mut self.subscriptions)
    }
}

/// Handle to a mounted reactive consumer.
///
/// Dropping this handle automatically unsubscribes all providers watched or listened to by the
/// consumer, cascading `auto_dispose` cleanup without manual `unsubscribe` calls.
pub struct Consumer<'a, W> {
    scope: &'a ScopeInner,
    id: ConsumerId,
    node: Rc<RefCell<ConsumerNode<W>>>,
}

impl<'a, W> Consumer<'a, W> {
    pub(crate) fn new(
        scope: &'a ScopeInner,
        id: ConsumerId,
        node: Rc<RefCell<ConsumerNode<W>>>,
    ) -> Self {
        Self { scope, id, node }
    }

    /// Inspects the mounted `ConsumerWidget` instance (e.g., to read a device's hardware state in tests).
    pub fn with<R, F>(&self, f: F) -> R
    where
        F: FnOnce(&W) -> R,
    {
        let borrow = self.node.borrow();
        f(&borrow.widget)
    }

    /// Mutably accesses the mounted `ConsumerWidget` instance.
    pub fn with_mut<R, F>(&self, f: F) -> R
    where
        F: FnOnce(&mut W) -> R,
    {
        let mut borrow = self.node.borrow_mut();
        f(&mut borrow.widget)
    }
}

impl<W: ConsumerWidget> Consumer<'_, W> {
    /// Forces an immediate rebuild of this consumer.
    pub fn rebuild(&self) {
        self.node.borrow_mut().rebuild(self.scope);
        self.scope.flush();
    }
}

impl<W> Drop for Consumer<'_, W> {
    fn drop(&mut self) {
        self.scope.unmount_consumer(self.id);
    }
}
