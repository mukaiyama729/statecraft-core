use alloc::{boxed::Box, vec::Vec};

use crate::{
    container::provider_container::ContainerError,
    provider::base::{ProviderId, ReadableProvider},
    reference::provider_ref::Ref,
    subscription::subscription_store::SubscriptionStore,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementStatus {
    Uninitialized,
    Clean,
    /// An upstream ancestor changed or was invalidated; verify direct dependencies before rebuilding.
    Check,
    /// Directly invalidated or a direct dependency changed; must rebuild.
    Dirty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    Initialized,
    Changed,
    Unchanged,
}

#[allow(dead_code)]
pub struct Update<T> {
    pub kind: UpdateKind,
    pub previous: Option<T>,
}

pub(crate) trait ElementSpec<T: 'static>: Send + Sync {
    fn create(&'static self, ref_: &mut Ref<'_>) -> Result<T, ContainerError>;
    fn should_notify(&'static self, previous: &T, next: &T) -> bool;
}

impl<P> ElementSpec<P::State> for P
where
    P: ReadableProvider,
{
    fn create(&'static self, ref_: &mut Ref<'_>) -> Result<P::State, ContainerError> {
        self.create_state(ref_)
    }

    fn should_notify(&'static self, previous: &P::State, next: &P::State) -> bool {
        ReadableProvider::should_notify(self, previous, next)
    }
}

type OverrideFactory<T> = Box<dyn FnMut(&mut Ref<'_>) -> Result<T, ContainerError>>;

enum ElementSource<T: 'static> {
    Static(&'static dyn ElementSpec<T>),
    Override {
        spec: &'static dyn ElementSpec<T>,
        factory: Option<OverrideFactory<T>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirtyFlag {
    Clean,
    Check,
    Dirty,
}

pub struct ProviderElement<T: 'static> {
    id: ProviderId,
    auto_dispose: bool,
    keep_alive: bool,
    source: ElementSource<T>,
    value: Option<T>,
    dirty_flag: DirtyFlag,
    // `Some(prev)` means a listener notification is queued for this element.
    pending_previous: Option<Option<T>>,
    dispose_callbacks: Vec<Box<dyn FnOnce()>>,
}

impl<T: 'static> ProviderElement<T> {
    pub fn from_provider<P>(provider: &'static P) -> Self
    where
        P: ReadableProvider<State = T>,
    {
        Self {
            id: provider.id(),
            auto_dispose: provider.is_auto_dispose(),
            keep_alive: false,
            source: ElementSource::Static(provider),
            value: None,
            dirty_flag: DirtyFlag::Clean,
            pending_previous: None,
            dispose_callbacks: Vec::new(),
        }
    }

    pub(crate) fn new_override<P>(provider: &'static P, factory: OverrideFactory<T>) -> Self
    where
        P: ReadableProvider<State = T>,
    {
        Self {
            id: provider.id(),
            auto_dispose: provider.is_auto_dispose(),
            keep_alive: false,
            source: ElementSource::Override {
                spec: provider,
                factory: Some(factory),
            },
            value: None,
            dirty_flag: DirtyFlag::Clean,
            pending_previous: None,
            dispose_callbacks: Vec::new(),
        }
    }

    pub fn is_auto_dispose(&self) -> bool {
        self.auto_dispose
    }

    pub fn is_keep_alive(&self) -> bool {
        self.keep_alive
    }

    pub fn set_keep_alive(&mut self, keep_alive: bool) {
        self.keep_alive = keep_alive;
    }

    pub fn is_override(&self) -> bool {
        matches!(self.source, ElementSource::Override { .. })
    }

    pub fn status(&self) -> ElementStatus {
        if self.value.is_none() {
            ElementStatus::Uninitialized
        } else {
            match self.dirty_flag {
                DirtyFlag::Clean => ElementStatus::Clean,
                DirtyFlag::Check => ElementStatus::Check,
                DirtyFlag::Dirty => ElementStatus::Dirty,
            }
        }
    }

    pub fn read_cached(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub fn read_cached_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    pub fn should_notify(&self, previous: &T, next: &T) -> bool {
        match &self.source {
            ElementSource::Static(spec) => spec.should_notify(previous, next),
            ElementSource::Override { spec, .. } => spec.should_notify(previous, next),
        }
    }

    /// Extracts a callable builder temporarily so `ProviderContainer` isn't borrowed during `build`.
    pub(crate) fn take_builder(&mut self) -> Result<TakenBuilder<T>, ContainerError> {
        match &mut self.source {
            ElementSource::Static(spec) => Ok(TakenBuilder::Static(*spec)),
            ElementSource::Override { factory, .. } => {
                let f = factory.take().ok_or(ContainerError::MissingState)?;
                Ok(TakenBuilder::Override(f))
            }
        }
    }

    pub(crate) fn restore_builder(&mut self, builder: TakenBuilder<T>) {
        if let (
            ElementSource::Override { factory, .. },
            TakenBuilder::Override(f),
        ) = (&mut self.source, builder)
        {
            *factory = Some(f);
        }
    }

    pub(crate) fn register_on_dispose(&mut self, callback: Box<dyn FnOnce()>) {
        self.dispose_callbacks.push(callback);
    }

    pub(crate) fn run_dispose_callbacks(&mut self) {
        self.keep_alive = false;
        // Run in reverse registration order (LIFO), matching standard RAII / Riverpod conventions.
        while let Some(cb) = self.dispose_callbacks.pop() {
            cb();
        }
    }

    pub(crate) fn set_value(&mut self, next: T) -> UpdateKind {
        let kind = match self.value.as_ref() {
            None => UpdateKind::Initialized,
            Some(previous) => {
                if self.should_notify(previous, &next) {
                    UpdateKind::Changed
                } else {
                    UpdateKind::Unchanged
                }
            }
        };

        let previous = self.value.replace(next);
        self.dirty_flag = DirtyFlag::Clean;

        if kind == UpdateKind::Changed {
            // Preserve the original `previous` if multiple updates occur before flush.
            if self.pending_previous.is_none() {
                self.pending_previous = Some(previous);
            }
        }

        kind
    }

    pub(crate) fn queue_in_place_change(&mut self) {
        self.dirty_flag = DirtyFlag::Clean;
        if self.pending_previous.is_none() {
            self.pending_previous = Some(None);
        }
    }

    pub fn invalidate(&mut self) {
        if self.value.is_some() {
            self.dirty_flag = DirtyFlag::Dirty;
        }
    }

    pub fn mark_check(&mut self) {
        if self.value.is_some() && self.dirty_flag == DirtyFlag::Clean {
            self.dirty_flag = DirtyFlag::Check;
        }
    }

    pub fn mark_clean(&mut self) {
        if self.value.is_some() {
            self.dirty_flag = DirtyFlag::Clean;
        }
    }

    pub fn has_pending_notification(&self) -> bool {
        self.pending_previous.is_some()
    }

    pub(crate) fn flush_notification(
        &mut self,
        store: &mut SubscriptionStore,
    ) -> Result<(), ContainerError> {
        let Some(previous) = self.pending_previous.take() else {
            return Ok(());
        };
        let Some(current) = self.value.as_ref() else {
            return Ok(());
        };
        store.notify(self.id, previous.as_ref(), current)
    }

    /// Resets the element's state and invokes `on_dispose` hooks.
    pub(crate) fn dispose_state(&mut self) {
        self.run_dispose_callbacks();
        self.value = None;
        self.pending_previous = None;
        self.dirty_flag = DirtyFlag::Clean;
    }
}

impl<T: 'static> Drop for ProviderElement<T> {
    fn drop(&mut self) {
        self.run_dispose_callbacks();
    }
}

pub(crate) enum TakenBuilder<T: 'static> {
    Static(&'static dyn ElementSpec<T>),
    Override(OverrideFactory<T>),
}

impl<T: 'static> TakenBuilder<T> {
    pub(crate) fn call(&mut self, ref_: &mut Ref<'_>) -> Result<T, ContainerError> {
        match self {
            TakenBuilder::Static(spec) => spec.create(ref_),
            TakenBuilder::Override(f) => f(ref_),
        }
    }
}
