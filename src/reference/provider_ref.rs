use alloc::collections::BTreeSet;

use crate::{
    container::provider_container::ContainerError,
    provider::{base::ProviderId, functional::Provider, readable::ReadableProvider},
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

    pub fn read<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        self.context
            .container
            .read_with_parent(provider, self.context.frame)
    }

    pub fn watch<P>(&mut self, provider: &'static P) -> Result<P::State, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone,
    {
        let value = self.read(provider)?;

        self.context.add_dependency(provider.id());

        Ok(value)
    }

    pub(crate) fn into_dependencies(self) -> BTreeSet<ProviderId> {
        self.context.into_dependencies()
    }
}
