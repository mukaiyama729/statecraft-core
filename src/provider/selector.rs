use core::ops::{Deref, DerefMut};

use crate::{
    async_support::AsyncValue,
    container::{async_ops::ResolveFuture, provider_container::ProviderContainer},
    provider::base::{NotifierReadable, ReadableProvider},
};

/// Selector returned by `NOTIFIER_PROVIDER.notifier()`, allowing
/// `read(MOTOR.notifier()).set_target_rpm(...)` just like Riverpod's `read(motorProvider.notifier)`.
pub struct NotifierTarget<P: 'static>(pub(crate) &'static P);

impl<P: 'static> Clone for NotifierTarget<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P: 'static> Copy for NotifierTarget<P> {}

/// Selector returned by `ASYNC_PROVIDER.future()`, allowing
/// `read(SENSOR.future()).await` just like Riverpod's `await read(sensorProvider.future)`.
pub struct FutureTarget<P: 'static>(pub(crate) &'static P);

impl<P: 'static> Clone for FutureTarget<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P: 'static> Copy for FutureTarget<P> {}

/// Internal mutable access to a [`ProviderContainer`], abstracting direct `&mut ProviderContainer`
/// borrows and scoped interior-mutability guards (`ProviderScope` / `WidgetRef`).
#[doc(hidden)]
pub enum ContainerBorrow<'a> {
    Direct(&'a mut ProviderContainer),
    Scoped(crate::scope::provider_scope::ScopeWriteGuard<'a>),
}

impl Deref for ContainerBorrow<'_> {
    type Target = ProviderContainer;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Direct(container) => container,
            Self::Scoped(guard) => guard,
        }
    }
}

impl DerefMut for ContainerBorrow<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Direct(container) => container,
            Self::Scoped(guard) => guard,
        }
    }
}

/// Target accepted by [`ProviderContainer::read`] and `*NotifierContext::read`:
/// - `&PROVIDER` -> `P::State`
/// - `PROVIDER.notifier()` -> typed notifier handle
/// - `PROVIDER.future()` -> [`ResolveFuture`] resolving to `Result<T, E>`
pub trait ContainerReadTarget {
    type Output<'a>;

    fn read_from_container(self, container: &mut ProviderContainer) -> Self::Output<'_>;
}

impl<P> ContainerReadTarget for &'static P
where
    P: ReadableProvider,
    P::State: Clone,
{
    type Output<'a> = P::State;

    fn read_from_container(self, container: &mut ProviderContainer) -> P::State {
        container.try_read(self).unwrap_or_else(|err| {
            panic!(
                "ProviderContainer::read failed for `{}`: {:?}",
                self.name(),
                err
            )
        })
    }
}

impl<P: NotifierReadable> ContainerReadTarget for NotifierTarget<P> {
    type Output<'a> = P::Handle<'a>;

    fn read_from_container(self, container: &mut ProviderContainer) -> P::Handle<'_> {
        self.0.create_handle(ContainerBorrow::Direct(container))
    }
}

impl<P, T, E> ContainerReadTarget for FutureTarget<P>
where
    P: ReadableProvider<State = AsyncValue<T, E>>,
    T: Clone,
    E: Clone,
{
    type Output<'a> = ResolveFuture<'a, P>;

    fn read_from_container(self, container: &mut ProviderContainer) -> ResolveFuture<'_, P> {
        ResolveFuture::new_container(container, self.0)
    }
}
