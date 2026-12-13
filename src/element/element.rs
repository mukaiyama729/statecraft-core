use alloc::rc::Rc;

use crate::provider::{ProviderBase, ProviderId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementStatus {
    Uninitialized,
    Clean,
    Dirty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    Initialized,
    Changed,
    Unchanged,
}

pub struct Update<T> {
    pub kind: UpdateKind,
    pub previous: Option<T>,
}

// 状態管理を担う。
// Providerはあくまで状態を提供するもの
pub struct ProviderElement<T: 'static> {
    provider_id: ProviderId,
    value: Option<Rc<T>>,
    dirty: bool,
    should_notify: fn(&T, &T) -> bool,
}

impl<T: PartialEq + 'static> ProviderElement<T> {
    pub fn new<P>(provider: &'static P) -> Self
    where
        P: ProviderBase<State = T>,
    {
        Self::with_comparator::<P>(provider, |previous, next| previous != next)
    }
}

impl<T: 'static> ProviderElement<T> {
    pub fn with_comparator<P>(provider: &'static P, should_notify: fn(&T, &T) -> bool) -> Self
    where
        P: ProviderBase<State = T>,
    {
        Self::from_id(provider.id(), should_notify)
    }

    pub(crate) fn from_id(id: ProviderId, should_notify: fn(&T, &T) -> bool) -> Self {
        Self {
            provider_id: id,
            value: None,
            dirty: false,
            should_notify,
        }
    }

    pub fn provider_id(&self) -> ProviderId {
        self.provider_id
    }

    pub fn status(&self) -> ElementStatus {
        if self.value.is_none() {
            ElementStatus::Uninitialized
        } else if self.dirty {
            ElementStatus::Dirty
        } else {
            ElementStatus::Clean
        }
    }

    pub fn read_cached(&self) -> Option<&T> {
        self.value.as_deref()
    }

    pub(crate) fn shared_cached(&self) -> Option<Rc<T>> {
        self.value.clone()
    }

    pub(crate) fn set_value(&mut self, next: T) -> Update<Rc<T>> {
        let next = Rc::new(next);
        let kind = match self.value.as_ref() {
            None => UpdateKind::Initialized,

            Some(previous) => {
                if (self.should_notify)(previous, next.as_ref()) {
                    UpdateKind::Changed
                } else {
                    UpdateKind::Unchanged
                }
            }
        };

        let previous = self.value.replace(next);

        self.dirty = false;

        Update { kind, previous }
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    // ProviderElement(状態の実態)を更新する必要がある -> Providerを返却
    pub(crate) fn needs_build(&self) -> bool {
        self.status() != ElementStatus::Clean
    }
}
