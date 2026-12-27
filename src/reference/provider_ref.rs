use alloc::boxed::Box;

use crate::{
    async_support::stream::{BoxFuture, BoxStream},
    container::provider_container::ContainerError,
    dependency::edge::{DependencyEdge, make_select_filter},
    provider::base::{ProviderId, ReadableProvider},
    reference::build_context::BuildContext,
};

pub struct Ref<'a> {
    context: BuildContext<'a>,
}

impl<'a> Ref<'a> {
    pub(crate) fn new(context: BuildContext<'a>) -> Self {
        Self { context }
    }

    pub fn provider_id(&self) -> ProviderId {
        self.context.frame.owner()
    }

    /// Watches `provider`, subscribing the current provider to automatically rebuild whenever
    /// `provider`'s value changes.
    pub fn watch<P>(&mut self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_watch(provider)
            .unwrap_or_else(|err| panic!("Ref::watch failed for `{}`: {:?}", provider.name(), err))
    }

    /// Watches `provider` by reference without cloning its state.
    pub fn watch_ref<P>(&mut self, provider: &'static P) -> &P::State
    where
        P: ReadableProvider,
    {
        self.try_watch_ref(provider).unwrap_or_else(|err| {
            panic!("Ref::watch_ref failed for `{}`: {:?}", provider.name(), err)
        })
    }

    pub fn try_watch<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_watch_ref(provider).map(Clone::clone)
    }

    pub fn try_watch_ref<P>(&mut self, provider: &'static P) -> Result<&P::State, ContainerError>
    where
        P: ReadableProvider,
    {
        let edge = DependencyEdge::new(self.provider_id(), provider.id());
        self.context.container.record_watch_edge(edge);
        self.context
            .container
            .read_ref_with_parent(provider, Some(self.context.frame))
    }

    /// Watches only a projected slice/value computed from `provider`.
    /// The current provider will only rebuild when `selector(&state)` changes (`PartialEq`).
    pub fn select<P, S, F>(&mut self, provider: &'static P, selector: F) -> S
    where
        P: ReadableProvider,
        S: Clone + PartialEq + 'static,
        F: Fn(&P::State) -> S + 'static,
    {
        self.try_select(provider, selector).unwrap_or_else(|err| {
            panic!("Ref::select failed for `{}`: {:?}", provider.name(), err)
        })
    }

    pub fn try_select<P, S, F>(
        &mut self,
        provider: &'static P,
        selector: F,
    ) -> Result<S, ContainerError>
    where
        P: ReadableProvider,
        S: Clone + PartialEq + 'static,
        F: Fn(&P::State) -> S + 'static,
    {
        let selected = {
            let state = self
                .context
                .container
                .read_ref_with_parent(provider, Some(self.context.frame))?;
            selector(state)
        };
        let edge = DependencyEdge::new(self.provider_id(), provider.id());
        let filter = make_select_filter::<P::State, S, F>(selector, selected.clone());
        self.context.container.record_select_edge(edge, filter);
        Ok(selected)
    }

    /// Reads `provider` once without subscribing the current provider to changes.
    pub fn read<P>(&mut self, provider: &'static P) -> P::State
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_read(provider)
            .unwrap_or_else(|err| panic!("Ref::read failed for `{}`: {:?}", provider.name(), err))
    }

    /// Reads `provider` by reference without subscribing to changes and without cloning.
    pub fn read_ref<P>(&mut self, provider: &'static P) -> &P::State
    where
        P: ReadableProvider,
    {
        self.try_read_ref(provider).unwrap_or_else(|err| {
            panic!("Ref::read_ref failed for `{}`: {:?}", provider.name(), err)
        })
    }

    pub fn try_read<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.try_read_ref(provider).map(Clone::clone)
    }

    pub fn try_read_ref<P>(&mut self, provider: &'static P) -> Result<&P::State, ContainerError>
    where
        P: ReadableProvider,
    {
        self.context
            .container
            .read_ref_with_parent(provider, Some(self.context.frame))
    }

    /// Registers a cleanup callback invoked right before the current provider is rebuilt or disposed.
    pub fn on_dispose<F>(&mut self, callback: F)
    where
        F: FnOnce() + 'static,
    {
        let owner = self.provider_id();
        self.context
            .container
            .register_on_dispose(owner, Box::new(callback));
    }

    /// Prevents an `auto_dispose` provider from being disposed when its listener/dependent count drops to zero.
    /// Resets if the provider is rebuilt or explicitly invalidated.
    pub fn keep_alive(&mut self) {
        let owner = self.provider_id();
        self.context.container.set_keep_alive(owner, true);
    }

    pub(crate) fn spawn_future<T: 'static, E: 'static>(
        &mut self,
        future: BoxFuture<Result<T, E>>,
    ) {
        let owner = self.provider_id();
        self.context.container.register_build_future(owner, future);
    }

    pub(crate) fn spawn_stream<T: 'static, E: 'static>(
        &mut self,
        stream: BoxStream<Result<T, E>>,
    ) {
        let owner = self.provider_id();
        self.context.container.register_build_stream(owner, stream);
    }
}
