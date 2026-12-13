use alloc::{collections::BTreeMap, vec::Vec};

use crate::provider::ProviderId;

use super::LifecycleScope;

struct LifecycleRecord {
    auto_dispose: bool,
    active: bool,
    ever_active: bool,
    scope: Option<LifecycleScope>,
}

pub(crate) struct LifecycleStore {
    records: BTreeMap<ProviderId, LifecycleRecord>,
}

impl LifecycleStore {
    pub(crate) const fn new() -> Self {
        Self {
            records: BTreeMap::new(),
        }
    }

    pub(crate) fn register(&mut self, id: ProviderId, auto_dispose: bool) {
        self.records.entry(id).or_insert(LifecycleRecord {
            auto_dispose,
            active: false,
            ever_active: false,
            scope: None,
        });
    }

    pub(crate) fn install_scope(&mut self, id: ProviderId, scope: LifecycleScope) {
        self.records
            .get_mut(&id)
            .expect("LifecycleRecord must be mounted")
            .scope = Some(scope);
    }

    pub(crate) fn end_scope(&mut self, id: ProviderId) {
        if let Some(record) = self.records.get_mut(&id) {
            drop(record.scope.take());
        }
    }

    pub(crate) fn scope_mut(&mut self, id: ProviderId) -> Option<&mut LifecycleScope> {
        self.records.get_mut(&id)?.scope.as_mut()
    }

    pub(crate) fn set_active(&mut self, id: ProviderId, active: bool) {
        let Some(record) = self.records.get_mut(&id) else {
            return;
        };
        if record.active == active {
            return;
        }
        record.active = active;

        if let Some(scope) = &mut record.scope {
            if !active {
                scope.cancel();
            } else if record.ever_active {
                scope.resume();
            }
        }
        record.ever_active |= active;
    }

    pub(crate) fn is_auto_dispose(&self, id: ProviderId) -> bool {
        self.records
            .get(&id)
            .is_some_and(|record| record.auto_dispose)
    }

    pub(crate) fn is_kept_alive(&self, id: ProviderId) -> bool {
        self.records
            .get(&id)
            .and_then(|record| record.scope.as_ref())
            .is_some_and(LifecycleScope::is_kept_alive)
    }

    pub(crate) fn ids(&self) -> Vec<ProviderId> {
        self.records.keys().copied().collect()
    }

    pub(crate) fn remove(&mut self, id: ProviderId) {
        self.records.remove(&id);
    }

    pub(crate) fn clear(&mut self) {
        self.records.clear();
    }
}
