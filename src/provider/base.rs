use core::cell::UnsafeCell;

use crate::{
    container::provider_container::ContainerError,
    reference::provider_ref::Ref,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderId(usize);

impl ProviderId {
    pub(crate) const fn from_raw(raw: usize) -> Self {
        Self(raw)
    }

    pub fn as_usize(self) -> usize {
        self.0
    }
}

pub struct ProviderMeta {
    name: &'static str,
    auto_dispose: bool,
    // Disables `Freeze`, which:
    // 1. Rejects accidental `const P: Provider<T>` rvalue promotion at compile time (enforces `static`).
    // 2. Prevents LLVM `unnamed_addr` / LTO ICF from merging distinct static providers into one address.
    _unique_addr: UnsafeCell<u8>,
}

// SAFETY: `_unique_addr` is never mutated after static initialization; it exists solely for address identity.
unsafe impl Sync for ProviderMeta {}

impl ProviderMeta {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            auto_dispose: false,
            _unique_addr: UnsafeCell::new(0),
        }
    }

    pub const fn with_auto_dispose(mut self, enabled: bool) -> Self {
        self.auto_dispose = enabled;
        self
    }

    pub fn id(&'static self) -> ProviderId {
        ProviderId::from_raw(self as *const Self as usize)
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn is_auto_dispose(&self) -> bool {
        self.auto_dispose
    }
}

pub trait ProviderBase: Send + Sync + 'static {
    type State: 'static;

    fn meta(&'static self) -> &'static ProviderMeta;

    fn id(&'static self) -> ProviderId {
        self.meta().id()
    }

    fn name(&'static self) -> &'static str {
        self.meta().name()
    }

    fn is_auto_dispose(&'static self) -> bool {
        self.meta().is_auto_dispose()
    }
}

pub trait ReadableProvider: ProviderBase {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError>;

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool;
}

/// Implemented by `NotifierProvider`, `AsyncNotifierProvider`, and `StreamNotifierProvider`
/// so `container.notifier(&PROVIDER)` works uniformly across synchronous, async, and stream notifiers.
pub trait NotifierReadable: ReadableProvider {
    type Handle<'a>;

    fn create_handle<'a>(
        &'static self,
        container: &'a mut crate::container::provider_container::ProviderContainer,
    ) -> Self::Handle<'a>;
}
