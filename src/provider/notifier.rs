use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{NotifierReadable, ProviderMeta, ReadableProvider},
        common_macros::{impl_notifier_context_common, impl_provider_common},
        functional::Comparator,
    },
    reference::provider_ref::Ref,
};

/// Trait implemented by domain state controllers (equivalent to Riverpod's `Notifier<T>`).
pub trait Notifier: Send + Sync + 'static + Sized {
    type State: 'static;
    type Handle<'a>;

    fn build(&self, ref_: &mut Ref<'_>) -> Self::State;

    fn make_handle<'a>(ctx: NotifierContext<'a, Self>) -> Self::Handle<'a>;
}

/// Context passed to `Notifier` mutation methods.
pub struct NotifierContext<'a, N: Notifier> {
    container: &'a mut ProviderContainer,
    provider: &'static NotifierProvider<N>,
}

impl_notifier_context_common!(
    NotifierContext,
    trait_bound = Notifier,
    provider_ty = NotifierProvider,
    state_ty = N::State
);

impl<'a, N: Notifier> NotifierContext<'a, N> {
    pub fn try_state(&mut self) -> Result<&N::State, ContainerError> {
        self.container.try_read_ref(self.provider)
    }

    pub fn set(&mut self, next: N::State) {
        self.container.set_provider_state(self.provider, next);
    }

    pub fn try_set(&mut self, next: N::State) -> Result<(), ContainerError> {
        self.container.try_set_provider_state(self.provider, next)
    }

    pub fn update<R, F>(&mut self, updater: F) -> R
    where
        F: FnOnce(&mut N::State) -> R,
    {
        self.container.update_provider_state(self.provider, updater)
    }

    pub fn try_update<R, F>(&mut self, updater: F) -> Result<R, ContainerError>
    where
        F: FnOnce(&mut N::State) -> R,
    {
        self.container
            .try_update_provider_state(self.provider, updater)
    }

    pub fn call<R, F>(&mut self, f: F) -> R
    where
        F: FnOnce(&'static N, &mut Self) -> R,
    {
        let logic = self.provider.logic();
        f(logic, self)
    }
}

pub struct NotifierProvider<N: Notifier> {
    meta: ProviderMeta,
    notifier: N,
    comparator: Comparator<N::State>,
}

impl<N> NotifierProvider<N>
where
    N: Notifier,
    N::State: PartialEq,
{
    pub const fn new(name: &'static str, notifier: N) -> Self {
        Self::new_with_comparator(name, notifier, |prev, next| prev != next)
    }
}

impl<N: Notifier> NotifierProvider<N> {
    pub const fn new_with_comparator(
        name: &'static str,
        notifier: N,
        comparator: Comparator<N::State>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            notifier,
            comparator,
        }
    }

    pub const fn logic(&self) -> &N {
        &self.notifier
    }
}

impl_provider_common!(NotifierProvider<N: Notifier>, state = N::State);

impl<N: Notifier> ReadableProvider for NotifierProvider<N> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        Ok(self.notifier.build(ref_))
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}

impl<N: Notifier> NotifierReadable for NotifierProvider<N> {
    type Handle<'a> = N::Handle<'a>;

    fn create_handle<'a>(&'static self, container: &'a mut ProviderContainer) -> Self::Handle<'a> {
        N::make_handle(NotifierContext::new(container, self))
    }
}
