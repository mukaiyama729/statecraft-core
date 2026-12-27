use alloc::rc::Rc;
use core::cell::RefCell;

use crate::{
    container::{error::ContainerError, provider_container::ProviderContainer},
    provider::base::{ProviderBase, ReadableProvider},
    subscription::{AsyncWatcher, Subscription, watcher::WatcherShared},
};

impl ProviderContainer {
    pub fn listen<P, F>(&mut self, provider: &'static P, callback: F) -> Subscription
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen(provider, callback).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::listen failed for `{}`: {:?}",
                provider.name(),
                err
            )
        })
    }

    pub fn try_listen<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen_with_options(provider, callback, false)
    }

    pub fn listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Subscription
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        self.try_listen_with_options(provider, callback, fire_immediately)
            .unwrap_or_else(|err| {
                panic!(
                    "ProviderContainer::listen_with_options failed for `{}`: {:?}",
                    provider.name(),
                    err
                )
            })
    }

    pub fn try_listen_with_options<P, F>(
        &mut self,
        provider: &'static P,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        P: ReadableProvider,
        F: FnMut(Option<&P::State>, &P::State) + 'static,
    {
        let id = provider.id();
        self.pointer_manager.upsert(provider);
        self.ensure_typed_up_to_date::<P::State>(id, None)?;
        self.flush_reactive_updates()?;

        let initial = if fire_immediately {
            let pointer = self
                .pointer_manager
                .get(id)
                .ok_or(ContainerError::MissingState)?;
            let element = pointer
                .typed::<P::State>()
                .ok_or(ContainerError::TypeMismatch)?;
            Some(element.read_cached().ok_or(ContainerError::MissingState)?)
        } else {
            None
        };

        self.subscription_store.register(provider, callback, initial)
    }

    /// Creates an async-friendly `AsyncWatcher` (`Future` + non-blocking `try_next`) for bare-metal executors.
    pub fn watch_async<P>(&mut self, provider: &'static P) -> AsyncWatcher<P::State>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        let shared = Rc::new(RefCell::new(WatcherShared::new()));
        let shared_cb = Rc::clone(&shared);
        let sub = self.listen(provider, move |_prev, next| {
            shared_cb.borrow_mut().push(next.clone());
        });
        AsyncWatcher::new(sub, shared)
    }

    pub fn unsubscribe(&mut self, subscription: &Subscription) -> bool {
        let removed = self.subscription_store.remove(subscription);
        if removed {
            self.try_auto_dispose_cascade(subscription.provider_id());
        }
        removed
    }

    pub fn listener_count<P: ProviderBase>(&self, provider: &'static P) -> usize {
        self.subscription_store.listener_count(provider.id())
    }
}
