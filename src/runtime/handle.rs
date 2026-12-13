use alloc::{boxed::Box, sync::Arc};

use embassy_sync::signal::Signal;

use crate::{
    async_runtime::{AsyncRef, AsyncSource},
    container::{ContainerError, RefreshPolicy},
    notifier::{AsyncNotifier, AsyncNotifierContext, Notifier, NotifierContext},
    provider::{
        AsyncNotifierProvider, Family, NotifierProvider, Provider, ProviderBase, ReadableProvider,
    },
};

use super::{actor::Actor, bus::StateBus, response::Response, subscription::StateSubscription};

/// A Send + Sync request handle. It never accesses the container directly.
#[derive(Clone, Copy)]
pub struct StateHandle<const N: usize> {
    pub(super) bus: &'static StateBus<N>,
}

impl<const N: usize> StateHandle<N> {
    pub(super) const fn new(bus: &'static StateBus<N>) -> Self {
        Self { bus }
    }

    async fn call<R, F>(&self, operation: F) -> Result<R, ContainerError>
    where
        R: Send + 'static,
        F: FnOnce(&mut Actor) -> Result<R, ContainerError> + Send + 'static,
    {
        let response: Response<R> = Arc::new(Signal::new());
        let sender = Arc::clone(&response);

        self.bus
            .commands
            .send(Box::new(move |actor| {
                sender.signal(operation(actor));
            }))
            .await;

        response.wait().await
    }

    /// Read a provider, ensuring its current dependency chain at the read boundary.
    pub async fn read<P>(&self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone + Send,
    {
        self.call(move |actor| actor.container.read(provider)).await
    }

    /// Mark a provider stale. Observed dependents are refreshed by the runtime.
    pub async fn invalidate<P>(&self, provider: &'static P) -> Result<bool, ContainerError>
    where
        P: ProviderBase,
    {
        self.call(move |actor| Ok(actor.container.invalidate(provider)))
            .await
    }

    /// Invalidate and synchronously rebuild one readable provider on the actor.
    pub async fn refresh<P>(&self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone + Send,
    {
        self.call(move |actor| actor.container.refresh(provider))
            .await
    }

    /// Run a synchronous Notifier action on the container-owning task.
    pub async fn with_notifier<M, R, F>(
        &self,
        provider: &'static NotifierProvider<M>,
        action: F,
    ) -> Result<R, ContainerError>
    where
        M: Notifier,
        R: Send + 'static,
        F: FnOnce(&mut M, &mut NotifierContext<'_, M::State>) -> Result<R, ContainerError>
            + Send
            + 'static,
    {
        self.call(move |actor| actor.container.with_notifier(provider, action))
            .await
    }

    /// Set the policy used when scheduling invalidated mounted providers.
    pub async fn set_refresh_policy(&self, policy: RefreshPolicy) -> Result<(), ContainerError> {
        self.call(move |actor| {
            actor.container.set_refresh_policy(policy);
            Ok(())
        })
        .await
    }

    /// Install a value override for a functional provider.
    pub async fn override_with_value<T>(
        &self,
        provider: &'static Provider<T>,
        value: T,
    ) -> Result<(), ContainerError>
    where
        T: Clone + PartialEq + Send + 'static,
    {
        self.call(move |actor| {
            actor.container.override_with_value(provider, value);
            Ok(())
        })
        .await
    }

    pub async fn remove_override<T>(
        &self,
        provider: &'static Provider<T>,
    ) -> Result<bool, ContainerError>
    where
        T: 'static,
    {
        self.call(move |actor| Ok(actor.container.remove_override(provider)))
            .await
    }

    pub async fn with_async_notifier<M, R, F>(
        &self,
        provider: &'static AsyncNotifierProvider<M>,
        action: F,
    ) -> Result<R, ContainerError>
    where
        M: AsyncNotifier,
        R: Send + 'static,
        F: FnOnce(
                &mut M,
                &mut AsyncNotifierContext<'_, M::State, M::Error>,
            ) -> Result<R, ContainerError>
            + Send
            + 'static,
    {
        self.call(move |actor| actor.container.with_async_notifier(provider, action))
            .await
    }

    /// Start or replace an AsyncNotifier job. This waits for the start request,
    /// not for the resulting future or stream to finish.
    pub async fn run_async_notifier<M, F>(
        &self,
        provider: &'static AsyncNotifierProvider<M>,
        action: F,
    ) -> Result<(), ContainerError>
    where
        M: AsyncNotifier,
        F: FnOnce(&mut M, AsyncRef) -> AsyncSource<M::State, M::Error> + Send + 'static,
    {
        self.call(move |actor| actor.container.run_async_notifier(provider, action))
            .await
    }

    pub async fn read_family<A, T>(
        &self,
        family: &'static Family<A, T>,
        argument: A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + Send + 'static,
        T: Clone + PartialEq + Send + 'static,
    {
        self.call(move |actor| actor.container.read_family(family, &argument))
            .await
    }

    pub async fn invalidate_family<A, T>(
        &self,
        family: &'static Family<A, T>,
        argument: A,
    ) -> Result<bool, ContainerError>
    where
        A: Ord + Send + 'static,
        T: 'static,
    {
        self.call(move |actor| Ok(actor.container.invalidate_family(family, &argument)))
            .await
    }

    pub async fn subscribe<P>(
        &self,
        provider: &'static P,
    ) -> Result<StateSubscription<P::State, N>, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone + Send,
    {
        let subscription = StateSubscription::new(self.bus);
        let weak_slot = Arc::downgrade(&subscription.slot);
        let weak_lease = Arc::downgrade(subscription.lease.as_ref().expect("active lease"));

        self.call(move |actor| {
            let inner = actor.container.listen_with_options(
                provider,
                move |_, next| {
                    if let Some(slot) = weak_slot.upgrade() {
                        slot.signal(next.clone());
                    }
                },
                true,
            )?;

            actor.track(inner, weak_lease);
            Ok(())
        })
        .await?;

        Ok(subscription)
    }

    pub async fn subscribe_family<A, T>(
        &self,
        family: &'static Family<A, T>,
        argument: A,
    ) -> Result<StateSubscription<T, N>, ContainerError>
    where
        A: Ord + Clone + Send + 'static,
        T: Clone + PartialEq + Send + 'static,
    {
        let subscription = StateSubscription::new(self.bus);
        let weak_slot = Arc::downgrade(&subscription.slot);
        let weak_lease = Arc::downgrade(subscription.lease.as_ref().expect("active lease"));

        self.call(move |actor| {
            let inner = actor.container.listen_family(
                family,
                &argument,
                move |_, next| {
                    if let Some(slot) = weak_slot.upgrade() {
                        slot.signal(next.clone());
                    }
                },
                true,
            )?;

            actor.track(inner, weak_lease);
            Ok(())
        })
        .await?;

        Ok(subscription)
    }
}
