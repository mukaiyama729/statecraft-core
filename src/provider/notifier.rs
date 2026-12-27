use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::{
        base::{NotifierReadable, ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        functional::Comparator,
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

/// Trait implemented by domain state controllers (equivalent to Riverpod's `Notifier<T>`).
///
/// Use `#[notifier]` on an `impl` block to automatically implement `Notifier` and generate
/// a typed method-forwarding handle for `container.notifier(&MY_NOTIFIER).my_action(...)`.
pub trait Notifier: Send + Sync + 'static + Sized {
    type State: 'static;
    type Handle<'a>;

    fn build(&self, ref_: &mut Ref<'_>) -> Self::State;

    fn make_handle<'a>(ctx: NotifierContext<'a, Self>) -> Self::Handle<'a>;
}

/// Context passed to `Notifier` mutation methods, giving access to the notifier's own state
/// as well as other providers in the `ProviderContainer`.
pub struct NotifierContext<'a, N: Notifier> {
    container: &'a mut ProviderContainer,
    provider: &'static NotifierProvider<N>,
}

impl<'a, N: Notifier> NotifierContext<'a, N> {
    pub(crate) fn new(
        container: &'a mut ProviderContainer,
        provider: &'static NotifierProvider<N>,
    ) -> Self {
        Self {
            container,
            provider,
        }
    }

    pub fn logic(&self) -> &'static N {
        self.provider.logic()
    }

    pub fn provider(&self) -> &'static NotifierProvider<N> {
        self.provider
    }

    pub fn container(&self) -> &ProviderContainer {
        self.container
    }

    pub fn container_mut(&mut self) -> &mut ProviderContainer {
        self.container
    }

    pub fn state(&mut self) -> &N::State {
        self.container.read_ref(self.provider)
    }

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
        self.container
            .update_provider_state(self.provider, updater)
    }

    pub fn try_update<R, F>(&mut self, updater: F) -> Result<R, ContainerError>
    where
        F: FnOnce(&mut N::State) -> R,
    {
        self.container
            .try_update_provider_state(self.provider, updater)
    }

    pub fn read<P>(&mut self, other: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.container.read(other)
    }

    pub fn read_ref<P>(&mut self, other: &'static P) -> &P::State
    where
        P: ReadableProvider,
    {
        self.container.read_ref(other)
    }

    pub fn invalidate_self(&mut self) {
        self.container.invalidate(self.provider);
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
        Self {
            meta: ProviderMeta::new(name),
            notifier,
            comparator: |prev, next| prev != next,
        }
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

    pub const fn with_comparator(mut self, comparator: Comparator<N::State>) -> Self {
        self.comparator = comparator;
        self
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub const fn logic(&self) -> &N {
        &self.notifier
    }

    pub fn id(&'static self) -> ProviderId {
        self.meta.id()
    }

    pub fn override_with<F>(&'static self, factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> N::State + 'static,
    {
        ProviderOverride::from_factory(self, factory)
    }

    pub fn override_with_value(&'static self, value: N::State) -> ProviderOverride
    where
        N::State: Clone,
    {
        ProviderOverride::from_factory(self, move |_ref| value.clone())
    }
}

impl<N: Notifier> ProviderBase for NotifierProvider<N> {
    type State = N::State;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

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
