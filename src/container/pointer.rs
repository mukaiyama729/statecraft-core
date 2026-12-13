use core::any::Any;

use alloc::boxed::Box;

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    element::{
        AsyncNotifierElement,
        element::{ElementStatus, ProviderElement},
        erased::ErasedElement,
        notifier_element::NotifierElement,
    },
    notifier::{AsyncNotifier, Notifier},
    provider::{NotifierProvider, Provider, ProviderBase, ProviderId},
    reference::build_context::BuildFrame,
};

pub(crate) type RebuildFn =
    fn(&mut ProviderContainer, ProviderId, &BuildFrame<'_>) -> Result<(), ContainerError>;

pub(crate) struct ProviderPointer {
    // ライフタイムはスタティックだけど、方はAnyトレイトを実装し
    // 実行時に決まるダイナミックな型
    definition: &'static dyn Any,
    element: Box<dyn ErasedElement>,
    rebuild: RebuildFn,
    argument: Option<Box<dyn Any>>,
}

impl ProviderPointer {
    /// mount 時に定義・状態の格納先・再計算関数を組み合わせて型を消去する。
    pub(crate) fn from_parts<P, E>(definition: &'static P, element: E, rebuild: RebuildFn) -> Self
    where
        P: ProviderBase,
        E: ErasedElement + 'static,
    {
        Self {
            definition,
            element: Box::new(element),
            rebuild,
            argument: None,
        }
    }

    pub(crate) fn functional<T: 'static + PartialEq>(provider: &'static Provider<T>) -> Self {
        Self::from_parts(
            provider,
            ProviderElement::new(provider),
            ProviderContainer::rebuild_existing::<T>,
        )
    }

    pub(crate) fn notifier<N: Notifier>(provider: &'static NotifierProvider<N>) -> Self {
        Self::from_parts(
            provider,
            NotifierElement::new(provider),
            ProviderContainer::rebuild_notifier::<N>,
        )
    }

    pub(crate) fn with_argument<A: 'static>(mut self, argument: A) -> Self {
        self.argument = Some(Box::new(argument));
        self
    }

    pub(crate) fn argument<A: 'static>(&self) -> Option<&A> {
        self.argument.as_ref()?.downcast_ref::<A>()
    }

    pub(crate) fn provider_id(&self) -> ProviderId {
        self.element.provider_id()
    }

    pub(crate) fn status(&self) -> ElementStatus {
        self.element.status()
    }

    pub(crate) fn invalidate(&mut self) {
        self.element.invalidate();
    }

    pub(crate) fn typed<T: 'static>(&self) -> Option<&ProviderElement<T>> {
        self.element
            .state_any()
            .downcast_ref::<ProviderElement<T>>()
    }

    pub(crate) fn typed_mut<T: 'static>(&mut self) -> Option<&mut ProviderElement<T>> {
        self.element
            .state_any_mut()
            .downcast_mut::<ProviderElement<T>>()
    }

    pub(crate) fn rebuild_fn(&self) -> RebuildFn {
        self.rebuild
    }

    pub(crate) fn definition<P: 'static>(&self) -> Option<&'static P> {
        let definition: &'static dyn Any = self.definition;

        definition.downcast_ref::<P>()
    }

    pub(crate) fn notifier_element_mut<N: Notifier>(&mut self) -> Option<&mut NotifierElement<N>> {
        self.element
            .as_any_mut()
            .downcast_mut::<NotifierElement<N>>()
    }

    pub(crate) fn async_notifier_element_mut<N: AsyncNotifier>(
        &mut self,
    ) -> Option<&mut AsyncNotifierElement<N>> {
        self.element
            .as_any_mut()
            .downcast_mut::<AsyncNotifierElement<N>>()
    }
}
