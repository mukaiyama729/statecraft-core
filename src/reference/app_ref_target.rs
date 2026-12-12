use crate::{
    container::{ContainerError, ProviderContainer},
    notifier::{AsyncNotifierAccess, NotifierAccess},
    provider::{AsyncNotifierSelector, NotifierSelector, ReadableProvider},
};

use super::AppRef;

mod sealed {
    pub trait Sealed {}
}

/// [`AppRef::read`] と [`AppRef::watch`] が受け取る、Provider の参照または `.notifier()`。
pub trait AppRefTarget: sealed::Sealed {
    type Value<'a>;

    #[doc(hidden)]
    fn resolve(self, container: &mut ProviderContainer) -> Result<Self::Value<'_>, ContainerError>;

    #[doc(hidden)]
    fn register_watch(&self, _: &mut AppRef<'_>) -> Result<(), ContainerError> {
        Ok(())
    }
}

impl<P: ReadableProvider> sealed::Sealed for &'static P {}

impl<P> AppRefTarget for &'static P
where
    P: ReadableProvider,
    P::State: Clone,
{
    type Value<'a> = P::State;

    fn resolve(self, container: &mut ProviderContainer) -> Result<Self::Value<'_>, ContainerError> {
        container.read(self)
    }

    fn register_watch(&self, app: &mut AppRef<'_>) -> Result<(), ContainerError> {
        app.watch_state(*self)
    }
}

impl<N: NotifierAccess> sealed::Sealed for NotifierSelector<N> {}

impl<N: NotifierAccess> AppRefTarget for NotifierSelector<N> {
    type Value<'a> = N::Access<'a>;

    fn resolve(self, container: &mut ProviderContainer) -> Result<Self::Value<'_>, ContainerError> {
        container.read_notifier(self.provider)
    }
}

impl<N: AsyncNotifierAccess> sealed::Sealed for AsyncNotifierSelector<N> {}

impl<N: AsyncNotifierAccess> AppRefTarget for AsyncNotifierSelector<N> {
    type Value<'a> = N::Access<'a>;

    fn resolve(self, container: &mut ProviderContainer) -> Result<Self::Value<'_>, ContainerError> {
        container.read_async_notifier(self.provider)
    }
}
