use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

use crate::{dependency::edge::DependencyEdge, provider::base::ProviderId};

pub(crate) struct DependencyGraph {
    // keyが依存するvalue
    dependencies: BTreeMap<ProviderId, BTreeSet<ProviderId>>,

    // keyに依存するvalue
    dependents: BTreeMap<ProviderId, BTreeSet<ProviderId>>,
}

impl DependencyGraph {
    pub(crate) const fn new() -> Self {
        Self {
            dependencies: BTreeMap::new(),
            dependents: BTreeMap::new(),
        }
    }

    // idが依存する(がwatchする)provider_idたちの取得
    pub(crate) fn dependencies_of(&self, id: ProviderId) -> Vec<ProviderId> {
        self.dependencies
            .get(&id)
            .map(|value| value.iter().cloned().collect())
            .unwrap_or_default()
    }

    // idに依存する(をwatchしている)provider_idたちの取得
    pub(crate) fn dependents_of(&self, id: ProviderId) -> Vec<ProviderId> {
        self.dependents
            .get(&id)
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn dependency_count(&self, id: ProviderId) -> usize {
        self.dependencies.get(&id).map_or(0, BTreeSet::len)
    }

    pub(crate) fn add_edge(&mut self, edge: DependencyEdge) {
        self.dependencies
            .entry(edge.subscriber)
            .or_default()
            .insert(edge.dependency);

        self.dependents
            .entry(edge.dependency)
            .or_default()
            .insert(edge.subscriber);
    }

    fn remove_edge(&mut self, edge: DependencyEdge) {
        // edgeはCopyトレイトが実装されている
        Self::remove_link(&mut self.dependencies, edge.subscriber, edge.dependency);

        Self::remove_link(&mut self.dependents, edge.dependency, edge.subscriber);
    }

    fn remove_link(
        map: &mut BTreeMap<ProviderId, BTreeSet<ProviderId>>,
        key: ProviderId,
        value: ProviderId,
    ) {
        let empty = match map.get_mut(&key) {
            Some(ids) => {
                ids.remove(&value);
                ids.is_empty()
            }

            None => false,
        };

        if empty {
            map.remove(&key);
        }
    }

    pub(crate) fn replace_dependencies(
        &mut self,
        subscriber: ProviderId,
        next: BTreeSet<ProviderId>,
    ) {
        let previous = self
            .dependencies
            .get(&subscriber)
            .cloned()
            .unwrap_or_default();

        // 不要になった依存関係を削除
        for &dependency in previous.difference(&next) {
            self.remove_edge(DependencyEdge::new(subscriber, dependency));
        }
        for &dependency in next.difference(&previous) {
            self.add_edge(DependencyEdge::new(subscriber, dependency));
        }
    }

    pub(crate) fn reaches(&self, start: ProviderId, target: ProviderId) -> bool {
        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();

        stack.push(start);

        while let Some(current) = stack.pop() {
            if current == target {
                return true;
            }

            if !visited.insert(current) {
                continue;
            }

            if let Some(dependencies) = self.dependencies.get(&current) {
                stack.extend(dependencies.iter().copied());
            }
        }

        false
    }

    pub(crate) fn descendants_of(&self, id: ProviderId) -> BTreeSet<ProviderId> {
        let mut visited = BTreeSet::new();

        let mut stack = self.dependents_of(id);

        while let Some(current) = stack.pop() {
            if current == id {
                continue;
            }

            if !visited.insert(current) {
                continue;
            }

            if let Some(dependents) = self.dependents.get(&current) {
                stack.extend(dependents.iter().copied());
            }
        }

        visited
    }

    pub(crate) fn remove_node(&mut self, id: ProviderId) {
        for dependency in self.dependencies_of(id) {
            self.remove_edge(DependencyEdge::new(id, dependency));
        }

        for dependent in self.dependents_of(id) {
            self.remove_edge(DependencyEdge::new(dependent, id));
        }
    }

    pub(crate) fn clear(&mut self) {
        self.dependencies.clear();
        self.dependents.clear();
    }
}
