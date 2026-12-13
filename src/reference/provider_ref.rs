use alloc::collections::BTreeSet;

use crate::{
    container::provider_container::ContainerError,
    lifecycle::{KeepAliveLink, LifecycleScope},
    provider::{Family, ProviderId, ReadableProvider},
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

    pub fn read_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        self.context
            .container
            .read_family_with_parent(family, argument, Some(self.context.frame))
            .map(|(_, value)| value)
    }

    pub fn watch_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        let (id, value) = self.context.container.read_family_with_parent(
            family,
            argument,
            Some(self.context.frame),
        )?;
        self.context.add_dependency(id);
        Ok(value)
    }

    /// 現在の build が終了したときに一度だけ実行する。
    pub fn on_dispose(&mut self, callback: impl FnOnce() + 'static) {
        self.context.scope.on_dispose(callback);
    }

    /// この Provider を直接または間接的に利用する最後の購読が外れたときに実行する。
    pub fn on_cancel(&mut self, callback: impl FnMut() + 'static) {
        self.context.scope.on_cancel(callback);
    }

    /// 購読が一度すべて外れた Provider が再び利用されたときに実行する。
    pub fn on_resume(&mut self, callback: impl FnMut() + 'static) {
        self.context.scope.on_resume(callback);
    }

    /// この build を、リンクが閉じるか解放されるまで自動破棄から保護する。
    pub fn keep_alive(&mut self) -> KeepAliveLink {
        self.context.scope.keep_alive()
    }

    pub(crate) fn into_parts(self) -> (BTreeSet<ProviderId>, LifecycleScope) {
        self.context.into_parts()
    }
}
