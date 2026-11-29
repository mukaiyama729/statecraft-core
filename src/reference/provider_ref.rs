use alloc::collections::BTreeSet;

use crate::{
    container::provider_container::ContainerError,
    provider::{base::ProviderId, functional::Provider},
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

    // TはStateの一部
    pub fn read<T: Clone + PartialEq + 'static>(
        &mut self,
        provider: &'static Provider<T>,
    ) -> Result<T, ContainerError> {
        self.context
            .container
            .read_with_parent(provider, self.context.frame)
    }

    pub fn watch<T>(&mut self, provider: &'static Provider<T>) -> Result<T, ContainerError>
    where
        T: Clone + PartialEq + 'static,
    {
        // ① Providerの最新の状態を取得
        let value = self.read(provider)?;

        // ② 今回の生成処理の依存先として記録
        self.context.add_dependency(provider.id());

        Ok(value)
    }
    pub(crate) fn into_dependencies(self) -> BTreeSet<ProviderId> {
        self.context.into_dependencies()
    }
}
