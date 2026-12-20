use alloc::{collections::BTreeSet, vec::Vec};

use crate::provider::{ProviderBase, ProviderId};

use super::ProviderContainer;

impl ProviderContainer {
    fn dependency_closure(
        &self,
        roots: impl IntoIterator<Item = ProviderId>,
        include_restart_dependencies: bool,
    ) -> BTreeSet<ProviderId> {
        let mut visited = BTreeSet::new();
        let mut stack: Vec<_> = roots.into_iter().collect();
        while let Some(id) = stack.pop() {
            if self.pointer_manager.contains(id) && visited.insert(id) {
                stack.extend(self.dependency_graph.dependencies_of(id));
                if include_restart_dependencies {
                    stack.extend(
                        self.async_runtime
                            .job(id)
                            .into_iter()
                            .flat_map(|job| job.restart_dependencies.iter().copied()),
                    );
                }
            }
        }
        visited
    }

    fn active_providers(&self, ids: &[ProviderId]) -> BTreeSet<ProviderId> {
        self.dependency_closure(
            ids.iter()
                .copied()
                .filter(|id| self.subscription_store.listener_count(*id) > 0),
            false,
        )
    }

    pub(super) fn reconcile_lifecycle(&mut self) {
        let ids = self.lifecycle.ids();
        let active = self.active_providers(&ids);
        for &id in &ids {
            self.lifecycle.set_active(id, active.contains(&id));
        }

        // cancel / resume が KeepAliveLink を手放す場合もあるため、遷移後に確認する。
        let retained = self.dependency_closure(
            ids.iter().copied().filter(|id| {
                active.contains(id)
                    || !self.lifecycle.is_auto_dispose(*id)
                    || self.lifecycle.is_kept_alive(*id)
            }),
            true,
        );
        self.dispose_queue.replace(
            ids.into_iter()
                .filter(|id| self.lifecycle.is_auto_dispose(*id) && !retained.contains(id))
                .collect(),
        );
    }

    /// 現在の依存関係と購読から保持条件を再評価し、不要な Element を破棄する。
    pub fn flush_disposals(&mut self) -> usize {
        self.reconcile_lifecycle();
        let mut disposed = 0;
        while let Some(id) = self.dispose_queue.pop() {
            if self.remove_by_id(id) {
                disposed += 1;
            }
        }
        disposed
    }

    /// Provider に直接の購読者がいるか、購読中の Provider から watch されているか。
    pub fn is_active<P: ProviderBase>(&self, provider: &'static P) -> bool {
        self.active_providers(&self.lifecycle.ids())
            .contains(&provider.id())
    }

    /// 保持条件を再評価し、次の flush で破棄できる Element の数を返す。
    pub fn pending_disposal_count(&mut self) -> usize {
        self.reconcile_lifecycle();
        self.dispose_queue.len()
    }
}
