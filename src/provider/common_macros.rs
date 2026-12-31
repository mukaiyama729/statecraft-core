/// Generates common builder methods (`with_comparator`, `auto_dispose`, `id`,
/// `override_with`, `override_with_value`) and `impl ProviderBase` for a provider struct.
macro_rules! impl_provider_common {
    (
        $ty:ident < $( $param:ident $( : $bound:path )? ),+ > ,
        state = $state_ty:ty
    ) => {
        impl< $( $param $( : $bound )? ),+ > $ty < $( $param ),+ >
        where
            $( $param : 'static ),+
        {
            pub const fn with_comparator(
                mut self,
                comparator: $crate::provider::functional::Comparator<$state_ty>,
            ) -> Self {
                self.comparator = comparator;
                self
            }

            pub const fn auto_dispose(mut self) -> Self {
                self.meta = self.meta.with_auto_dispose(true);
                self
            }

            pub fn id(&'static self) -> $crate::provider::base::ProviderId {
                self.meta.id()
            }

            pub fn override_with<__F>(
                &'static self,
                factory: __F,
            ) -> $crate::provider::override_provider::ProviderOverride
            where
                __F: FnMut(&mut $crate::reference::provider_ref::Ref<'_>) -> $state_ty + 'static,
            {
                $crate::provider::override_provider::ProviderOverride::from_factory(self, factory)
            }

            pub fn override_with_value(
                &'static self,
                value: $state_ty,
            ) -> $crate::provider::override_provider::ProviderOverride
            where
                $state_ty: Clone,
            {
                $crate::provider::override_provider::ProviderOverride::from_factory(
                    self,
                    move |_ref| value.clone(),
                )
            }
        }

        impl< $( $param $( : $bound )? ),+ > $crate::provider::base::ProviderBase
            for $ty < $( $param ),+ >
        where
            $( $param : 'static ),+
        {
            type State = $state_ty;

            fn meta(&'static self) -> &'static $crate::provider::base::ProviderMeta {
                &self.meta
            }
        }
    };
}

/// Generates `.future()` and `override_with_data` for providers whose state is `AsyncValue<Data, Error>`.
macro_rules! impl_async_override_data {
    (
        $ty:ident < $( $param:ident $( : $bound:path )? ),+ > ,
        data = $data_ty:ty ,
        error = $err_ty:ty
    ) => {
        impl< $( $param $( : $bound )? ),+ > $ty < $( $param ),+ >
        where
            $( $param : 'static ),+
        {
            /// Returns a selector for awaiting the resolved `Result<T, E>` via `read(PROVIDER.future()).await`.
            pub const fn future(&'static self) -> $crate::provider::selector::FutureTarget<Self> {
                $crate::provider::selector::FutureTarget(self)
            }

            pub fn override_with_data(
                &'static self,
                data: $data_ty,
            ) -> $crate::provider::override_provider::ProviderOverride
            where
                $data_ty: Clone,
                $err_ty: Clone,
            {
                self.override_with_value($crate::async_support::AsyncValue::Data(data))
            }
        }
    };
}

/// Generates `.logic()`, `.notifier()`, and `impl NotifierReadable` shared across all notifier providers.
macro_rules! impl_notifier_provider_ext {
    (
        $provider_ty:ident < $param:ident : $notifier_trait:path > ,
        ctx_ty = $ctx_ty:ident
    ) => {
        impl<$param: $notifier_trait> $provider_ty<$param> {
            pub const fn logic(&self) -> &$param {
                &self.notifier
            }

            /// Returns a selector for accessing the typed notifier handle via `read(PROVIDER.notifier())`.
            pub const fn notifier(&'static self) -> $crate::provider::selector::NotifierTarget<Self> {
                $crate::provider::selector::NotifierTarget(self)
            }
        }

        impl<$param: $notifier_trait> $crate::provider::base::NotifierReadable for $provider_ty<$param> {
            type Handle<'a> = $param::Handle<'a>;

            fn create_handle<'a>(
                &'static self,
                container: $crate::provider::selector::ContainerBorrow<'a>,
            ) -> Self::Handle<'a> {
                $param::make_handle($ctx_ty::new(container, self))
            }
        }
    };
}

/// Generates shared inspection & container access methods on `*NotifierContext`.
macro_rules! impl_notifier_context_common {
    (
        $ctx_ty:ident ,
        trait_bound = $notifier_trait:path ,
        provider_ty = $provider_ty:ident ,
        state_ty = $state_ty:ty
    ) => {
        impl<'a, N: $notifier_trait> $ctx_ty<'a, N> {
            pub(crate) fn new(
                container: $crate::provider::selector::ContainerBorrow<'a>,
                provider: &'static $provider_ty<N>,
            ) -> Self {
                Self {
                    container,
                    provider,
                }
            }

            pub fn logic(&self) -> &'static N {
                self.provider.logic()
            }

            pub fn provider(&self) -> &'static $provider_ty<N> {
                self.provider
            }

            pub fn container(&self) -> &$crate::container::provider_container::ProviderContainer {
                &self.container
            }

            pub fn container_mut(
                &mut self,
            ) -> &mut $crate::container::provider_container::ProviderContainer {
                &mut self.container
            }

            pub fn state(&mut self) -> &$state_ty {
                self.container.read_ref(self.provider)
            }

            pub fn read<T: $crate::provider::selector::ContainerReadTarget>(
                &mut self,
                target: T,
            ) -> T::Output<'_> {
                self.container.read(target)
            }

            pub fn read_ref<P>(&mut self, other: &'static P) -> &P::State
            where
                P: $crate::provider::base::ReadableProvider,
            {
                self.container.read_ref(other)
            }

            pub fn invalidate_self(&mut self) {
                self.container.invalidate(self.provider);
            }
        }
    };
}

pub(crate) use {
    impl_async_override_data, impl_notifier_context_common, impl_notifier_provider_ext,
    impl_provider_common,
};
