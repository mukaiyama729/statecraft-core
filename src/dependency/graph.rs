use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use core::any::Any;

use crate::{
    dependency::edge::{DependencyEdge, EdgeCondition, EdgeFilter},
    provider::base::ProviderId,
};

pub(crate) struct DependencyGraph {
    // subscriber -> (dependency -> condition)
    dependencies: BTreeMap<ProviderId, BTreeMap<ProviderId, EdgeCondition>>,

    // dependency -> set of subscribers
    dependents: BTreeMap<ProviderId, BTreeSet<ProviderId>>,
}

impl DependencyGraph {
    pub(crate) const fn new() -> Self {
        Self {
            dependencies: BTreeMap::new(),
            dependents: BTreeMap::new(),
        }
    }

    pub(crate) fn add_watch_edge(&mut self, edge: DependencyEdge) {
        self.dependencies
            .entry(edge.subscriber)
            .or_default()
            .insert(edge.dependency, EdgeCondition::Unconditional);

        self.dependents
            .entry(edge.dependency)
            .or_default()
            .insert(edge.subscriber);
    }

    pub(crate) fn add_select_edge(&mut self, edge: DependencyEdge, filter: Box<dyn EdgeFilter>) {
        let entry = self
            .dependencies
            .entry(edge.subscriber)
            .or_default()
            .entry(edge.dependency)
            .or_insert_with(|| EdgeCondition::Filtered(Vec::new()));

        entry.add_filter(filter);

        self.dependents
            .entry(edge.dependency)
            .or_default()
            .insert(edge.subscriber);
    }

    pub(crate) fn dependencies_of(&self, id: ProviderId) -> Vec<ProviderId> {
        self.dependencies
            .get(&id)
            .map(|deps| deps.keys().copied().collect())
            .unwrap_or_default()
    }

    pub(crate) fn dependents_of(&self, id: ProviderId) -> Vec<ProviderId> {
        self.dependents
            .get(&id)
            .map(|subs| subs.iter().copied().collect())
            .unwrap_or_default()
    }

    pub(crate) fn has_dependents(&self, id: ProviderId) -> bool {
        self.dependents
            .get(&id)
            .is_some_and(|subs| !subs.is_empty())
    }

    /// Evaluates edge conditions for `dependency` given its newly committed value,
    /// returning only direct subscribers whose condition triggered.
    pub(crate) fn matching_dependents(
        &self,
        dependency: ProviderId,
        next_value: &dyn Any,
    ) -> Vec<ProviderId> {
        let Some(subscribers) = self.dependents.get(&dependency) else {
            return Vec::new();
        };

        let mut matched = Vec::new();
        for &sub in subscribers {
            let triggered = self
                .dependencies
                .get(&sub)
                .and_then(|deps| deps.get(&dependency))
                .is_none_or(|cond| cond.should_dirty(next_value));

            if triggered {
                matched.push(sub);
            }
        }
        matched
    }

    /// Clears all outgoing dependencies of `subscriber` right before rebuilding it.
    /// Returns the old dependencies so callers can check cascading `auto_dispose`.
    pub(crate) fn clear_dependencies_of(&mut self, subscriber: ProviderId) -> Vec<ProviderId> {
        let Some(old_deps) = self.dependencies.remove(&subscriber) else {
            return Vec::new();
        };

        let mut removed = Vec::with_capacity(old_deps.len());
        for (dep, _) in old_deps {
            if let Some(subs) = self.dependents.get_mut(&dep) {
                subs.remove(&subscriber);
                if subs.is_empty() {
                    self.dependents.remove(&dep);
                }
            }
            removed.push(dep);
        }
        removed
    }

    /// Completely removes `id` from the graph (both outgoing dependencies and incoming dependents).
    /// Returns former outgoing dependencies so callers can check cascading `auto_dispose`.
    pub(crate) fn remove_node(&mut self, id: ProviderId) -> Vec<ProviderId> {
        let old_deps = self.clear_dependencies_of(id);
        if let Some(subs) = self.dependents.remove(&id) {
            for sub in subs {
                if let Some(sub_deps) = self.dependencies.get_mut(&sub) {
                    sub_deps.remove(&id);
                }
            }
        }
        old_deps
    }

    pub(crate) fn clear(&mut self) {
        self.dependencies.clear();
        self.dependents.clear();
    }
}
