use alloc::rc::Rc;

use crate::{
    async_runtime::{AsyncRef, AsyncSource},
    consumer::{ConsumerError, ConsumerState},
    container::provider_container::{ContainerError, ProviderContainer},
    notifier::{AsyncNotifier, AsyncNotifierContext, Notifier, NotifierContext},
    provider::{AsyncNotifierProvider, NotifierProvider, ProviderBase, ReadableProvider},
    subscription::Subscription,
};

use crate::provider::Family;

/// A short-lived capability for reading and watching providers from a
/// [`Consumer`](crate::consumer::Consumer).
///
/// The ref is created by a consumer build or event callback and cannot be
/// constructed or retained independently of that callback.
pub struct ConsumerRef<'a> {
    container: &'a mut ProviderContainer,
    consumer: Rc<ConsumerState>,
    can_watch: bool,
}

impl<'a> ConsumerRef<'a> {
    pub(crate) fn new(
        container: &'a mut ProviderContainer,
        consumer: Rc<ConsumerState>,
        can_watch: bool,
    ) -> Self {
        Self {
            container,
            consumer,
            can_watch,
        }
    }

    /// Reads the current state without subscribing the consumer to changes.
    pub fn read<P>(&mut self, provider: &'static P) -> Result<P::State, ConsumerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.container.read(provider).map_err(ConsumerError::from)
    }

    /// Borrows the cached state for the duration of this ref operation.
    pub fn read_ref<P>(&mut self, provider: &'static P) -> Result<&P::State, ConsumerError>
    where
        P: ReadableProvider,
    {
        self.container
            .read_ref(provider)
            .map_err(ConsumerError::from)
    }

    /// Reads a provider and marks this consumer dirty when the provider changes.
    ///
    /// Call this during [`Consumer::build`](crate::consumer::Consumer::build).
    /// An event callback receives a read-only-to-subscription ref, so it cannot
    /// accidentally replace the consumer's build dependencies.
    pub fn watch<P>(&mut self, provider: &'static P) -> Result<P::State, ConsumerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        if !self.can_watch {
            return Err(ConsumerError::WatchOutsideBuild);
        }

        let id = provider.id();
        let value = self.container.read(provider).map_err(ConsumerError::from)?;

        let has_active_subscription = self
            .consumer
            .subscription(id)
            .is_some_and(|subscription| self.container.has_subscription(&subscription));
        if !has_active_subscription {
            self.consumer.remove_subscription(id);
            let consumer = Rc::downgrade(&self.consumer);
            let subscription = self
                .container
                .listen(provider, move |_, _| {
                    if let Some(consumer) = consumer.upgrade() {
                        consumer.mark_dirty();
                    }
                })
                .map_err(ConsumerError::from)?;
            self.consumer.add_subscription(id, subscription);
        }

        self.consumer.record_watch(id)?;
        Ok(value)
    }

    /// Reads and watches one member of a provider family.
    pub fn watch_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ConsumerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        if !self.can_watch {
            return Err(ConsumerError::WatchOutsideBuild);
        }

        let consumer = Rc::downgrade(&self.consumer);
        let subscription = self
            .container
            .listen_family(
                family,
                argument,
                move |_, _| {
                    if let Some(consumer) = consumer.upgrade() {
                        consumer.mark_dirty();
                    }
                },
                false,
            )
            .map_err(ConsumerError::from)?;
        let id = subscription.provider_id();
        let has_active_subscription = self
            .consumer
            .subscription(id)
            .is_some_and(|owned| self.container.has_subscription(&owned));
        if has_active_subscription {
            self.container.unsubscribe(&subscription);
        } else {
            self.consumer.remove_subscription(id);
            self.consumer.add_subscription(id, subscription);
        }

        self.consumer.record_watch(id)?;
        self.container
            .read_family(family, argument)
            .map_err(ConsumerError::from)
    }

    /// Reads one member of a provider family without subscribing.
    pub fn read_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ConsumerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.container
            .read_family(family, argument)
            .map_err(ConsumerError::from)
    }

    /// Listens for changes for the lifetime of this consumer or until
    /// [`Self::unlisten`] is called.
    pub fn listen<P, F>(
        &mut self,
        provider: &'static P,
        listener: F,
    ) -> Result<Subscription, ConsumerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.listen_with_options(provider, listener, false)
    }

    /// Registers a consumer-owned listener, optionally invoking it immediately.
    pub fn listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        listener: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ConsumerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let subscription = self
            .container
            .listen_with_options(provider, listener, fire_immediately)
            .map_err(ConsumerError::from)?;
        self.consumer.add_listen_subscription(subscription.clone());
        Ok(subscription)
    }

    /// Listens for changes to one family member.
    pub fn listen_family<A, T, F>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
        listener: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ConsumerError>
    where
        A: Ord + Clone + 'static,
        T: PartialEq + 'static,
        F: FnMut(Option<&T>, &T) + 'static,
    {
        let subscription = self
            .container
            .listen_family(family, argument, listener, fire_immediately)
            .map_err(ConsumerError::from)?;
        self.consumer.add_listen_subscription(subscription.clone());
        Ok(subscription)
    }

    /// Removes a listener owned by this consumer. A handle from another
    /// consumer is ignored.
    pub fn unlisten(&mut self, subscription: &Subscription) -> bool {
        let Some(owned) = self.consumer.remove_listen_subscription(subscription.id()) else {
            return false;
        };
        self.container.unsubscribe(&owned)
    }

    /// Runs an operation on a synchronous Notifier and its state context.
    pub fn with_notifier<N, R, F>(
        &mut self,
        provider: &'static NotifierProvider<N>,
        action: F,
    ) -> Result<R, ConsumerError>
    where
        N: Notifier,
        F: FnOnce(&mut N, &mut NotifierContext<'_, N::State>) -> Result<R, ContainerError>,
    {
        self.container
            .with_notifier(provider, action)
            .map_err(ConsumerError::from)
    }

    /// Runs a synchronous operation on an AsyncNotifier and its current state.
    pub fn with_async_notifier<N, R, F>(
        &mut self,
        provider: &'static AsyncNotifierProvider<N>,
        action: F,
    ) -> Result<R, ConsumerError>
    where
        N: AsyncNotifier,
        F: FnOnce(
            &mut N,
            &mut AsyncNotifierContext<'_, N::State, N::Error>,
        ) -> Result<R, ContainerError>,
    {
        self.container
            .with_async_notifier(provider, action)
            .map_err(ConsumerError::from)
    }

    /// Replaces an AsyncNotifier's running operation with a new one.
    pub fn run_async_notifier<N, F>(
        &mut self,
        provider: &'static AsyncNotifierProvider<N>,
        action: F,
    ) -> Result<(), ConsumerError>
    where
        N: AsyncNotifier,
        F: FnOnce(&mut N, AsyncRef) -> AsyncSource<N::State, N::Error>,
    {
        self.container
            .run_async_notifier(provider, action)
            .map_err(ConsumerError::from)
    }

    /// Checks whether the provider has initialized state in this scope.
    pub fn exists<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.container.exists(provider)
    }

    /// Marks a provider for recomputation.
    pub fn invalidate<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        self.container.invalidate(provider)
    }

    /// Invalidates one initialized member of a provider family.
    pub fn invalidate_family<A, T>(&mut self, family: &'static Family<A, T>, argument: &A) -> bool
    where
        A: Ord + 'static,
        T: 'static,
    {
        self.container.invalidate_family(family, argument)
    }

    /// Invalidates and immediately reads a provider's refreshed state.
    pub fn refresh<P>(&mut self, provider: &'static P) -> Result<P::State, ConsumerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.container
            .refresh(provider)
            .map_err(ConsumerError::from)
    }

    /// Invalidates and immediately reads one provider family member.
    pub fn refresh_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ConsumerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.container.invalidate_family(family, argument);
        self.container
            .read_family(family, argument)
            .map_err(ConsumerError::from)
    }

    /// Removes a provider's state and its registered subscriptions.
    pub fn remove<P: ProviderBase>(&mut self, provider: &'static P) -> bool {
        self.container.remove(provider)
    }

    /// Removes one provider family member and its registered subscriptions.
    pub fn remove_family<A, T>(&mut self, family: &'static Family<A, T>, argument: &A) -> bool
    where
        A: Ord + 'static,
        T: 'static,
    {
        self.container.remove_family(family, argument)
    }
}
