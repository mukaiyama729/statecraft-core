use alloc::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    rc::{Rc, Weak},
    vec::Vec,
};
use core::{any::Any, cell::Cell};

use crate::{
    container::provider_container::ContainerError,
    provider::ProviderId,
    schedular::task::{FlushReport, RefreshFailure},
    subscription::Subscription,
};

use super::AsyncJob;

/// `ProviderContainer::poll_async` を一巡した結果。
#[derive(Debug, Default)]
pub struct AsyncPollReport {
    /// Job を進める前に行った Scheduler の処理結果。
    pub refresh: FlushReport,
    /// Job の検証や状態更新の失敗。処理自体の Err は AsyncValue::Error に入る。
    pub failures: Vec<RefreshFailure>,
    /// 次回以降も poll が必要な Job の数。
    pub live_jobs: usize,
}

pub(crate) struct AsyncRuntime {
    next_generation: u64,
    // 完了後も依存先の変更で再起動できるよう、現世代は Job と別に保持する。
    generations: BTreeMap<ProviderId, u64>,
    jobs: BTreeMap<ProviderId, AsyncJob>,
    revision: u64,
    state_revisions: BTreeMap<ProviderId, (u64, u64)>,
    history: BTreeMap<ProviderId, VecDeque<AsyncStateSnapshot>>,
    job_starts: BTreeMap<ProviderId, u64>,
    watch_subscriptions: BTreeMap<ProviderId, Vec<OwnedWatchSubscription>>,
}

struct AsyncStateSnapshot {
    revision: u64,
    generation: u64,
    state: Rc<dyn Any>,
}

struct OwnedWatchSubscription {
    subscription: Subscription,
    active: Weak<Cell<bool>>,
    close: Box<dyn Fn()>,
}

impl AsyncRuntime {
    pub(crate) const fn new() -> Self {
        Self {
            next_generation: 0,
            generations: BTreeMap::new(),
            jobs: BTreeMap::new(),
            revision: 0,
            state_revisions: BTreeMap::new(),
            history: BTreeMap::new(),
            job_starts: BTreeMap::new(),
            watch_subscriptions: BTreeMap::new(),
        }
    }

    pub(crate) fn allocate_generation(&mut self) -> Result<u64, ContainerError> {
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .ok_or(ContainerError::AsyncGenerationExhausted)?;
        Ok(self.next_generation)
    }

    pub(crate) fn install(&mut self, id: ProviderId, job: AsyncJob) {
        self.generations.insert(id, job.generation);
        self.job_starts.insert(id, job.start_revision);
        // 同じ Provider の古い Future / Stream は置き換え時に Drop される。
        self.jobs.insert(id, job);
        self.prune_history();
    }

    pub(crate) fn current_revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn ensure_revision_available(&self) -> Result<(), ContainerError> {
        self.revision
            .checked_add(1)
            .map(|_| ())
            .ok_or(ContainerError::AsyncRevisionExhausted)
    }

    pub(crate) fn job_start_revision(
        &self,
        id: ProviderId,
        generation: u64,
    ) -> Result<u64, ContainerError> {
        if !self.is_current(id, generation) {
            return Err(ContainerError::StaleGeneration(id));
        }
        self.job_starts
            .get(&id)
            .copied()
            .ok_or(ContainerError::StaleGeneration(id))
    }

    /// Records one published async state and retains the state it replaced.
    /// The previous value is needed to replay transitions to jobs which only
    /// reach `watch_updates` after the source has already moved on.
    pub(crate) fn publish_state(
        &mut self,
        id: ProviderId,
        generation: u64,
        previous: Option<Rc<dyn Any>>,
    ) -> Result<(u64, u64), ContainerError> {
        let next_revision = self
            .revision
            .checked_add(1)
            .ok_or(ContainerError::AsyncRevisionExhausted)?;

        if let Some(previous) = previous {
            let (revision, previous_generation) = self
                .state_revisions
                .get(&id)
                .copied()
                .unwrap_or((self.revision, generation));
            self.history
                .entry(id)
                .or_default()
                .push_back(AsyncStateSnapshot {
                    revision,
                    generation: previous_generation,
                    state: previous,
                });
        }

        self.revision = next_revision;
        self.state_revisions.insert(id, (next_revision, generation));
        self.prune_history();
        Ok((next_revision, generation))
    }

    pub(crate) fn replay_states(
        &self,
        id: ProviderId,
        started_at: u64,
        current: Rc<dyn Any>,
    ) -> Vec<(u64, u64, Rc<dyn Any>)> {
        let mut states = Vec::new();
        let (current_revision, current_generation) =
            self.state_revisions.get(&id).copied().unwrap_or((0, 0));
        let history = self.history.get(&id);

        if current_revision <= started_at {
            // The current value did not change after this job began.
            states.push((current_revision, current_generation, current));
            return states;
        }

        if let Some(history) = history {
            if let Some(snapshot) = history
                .iter()
                .filter(|snapshot| snapshot.revision <= started_at)
                .max_by_key(|snapshot| snapshot.revision)
            {
                states.push((
                    snapshot.revision,
                    snapshot.generation,
                    Rc::clone(&snapshot.state),
                ));
            }

            states.extend(
                history
                    .iter()
                    .filter(|snapshot| snapshot.revision > started_at)
                    .map(|snapshot| {
                        (
                            snapshot.revision,
                            snapshot.generation,
                            Rc::clone(&snapshot.state),
                        )
                    }),
            );
        }

        states.push((current_revision, current_generation, current));
        states
    }

    pub(crate) fn own_watch_subscription(
        &mut self,
        owner: ProviderId,
        generation: u64,
        subscription: Subscription,
        active: Weak<Cell<bool>>,
        close: Box<dyn Fn()>,
    ) {
        debug_assert!(self.is_current(owner, generation));
        self.watch_subscriptions
            .entry(owner)
            .or_default()
            .push(OwnedWatchSubscription {
                subscription,
                active,
                close,
            });
    }

    pub(crate) fn take_watch_subscriptions(&mut self, owner: ProviderId) -> Vec<Subscription> {
        self.watch_subscriptions
            .remove(&owner)
            .unwrap_or_default()
            .into_iter()
            .map(|watch| {
                (watch.close)();
                watch.subscription
            })
            .collect()
    }

    pub(crate) fn take_source_watch_subscriptions(
        &mut self,
        source: ProviderId,
    ) -> Vec<Subscription> {
        let mut removed = Vec::new();
        for watches in self.watch_subscriptions.values_mut() {
            let mut retained = Vec::new();
            for watch in core::mem::take(watches) {
                if watch.subscription.provider_id() == source {
                    (watch.close)();
                    removed.push(watch.subscription);
                } else {
                    retained.push(watch);
                }
            }
            *watches = retained;
        }
        self.watch_subscriptions
            .retain(|_, watches| !watches.is_empty());
        removed
    }

    pub(crate) fn take_inactive_watch_subscriptions(&mut self) -> Vec<Subscription> {
        let mut inactive = Vec::new();
        let mut retained = BTreeMap::new();

        for (owner, watches) in core::mem::take(&mut self.watch_subscriptions) {
            let mut active = Vec::new();
            for watch in watches {
                if watch.active.upgrade().is_some_and(|flag| flag.get()) {
                    active.push(watch);
                } else {
                    inactive.push(watch.subscription);
                }
            }
            if !active.is_empty() {
                retained.insert(owner, active);
            }
        }

        self.watch_subscriptions = retained;
        inactive
    }

    pub(crate) fn finish_job(&mut self, id: ProviderId, generation: u64) {
        if self.is_current(id, generation) {
            self.job_starts.remove(&id);
            self.prune_history();
        }
    }

    pub(crate) fn cancel_job(&mut self, id: ProviderId) {
        self.jobs.remove(&id);
        self.job_starts.remove(&id);
        self.prune_history();
    }

    fn prune_history(&mut self) {
        let Some(oldest_start) = self.job_starts.values().copied().min() else {
            self.history.clear();
            return;
        };

        for history in self.history.values_mut() {
            let baseline_index = history
                .iter()
                .rposition(|snapshot| snapshot.revision <= oldest_start);
            if let Some(index) = baseline_index {
                for _ in 0..index {
                    history.pop_front();
                }
            }
        }
        self.history.retain(|_, history| !history.is_empty());
    }

    pub(crate) fn is_current(&self, id: ProviderId, generation: u64) -> bool {
        self.generations.get(&id).copied() == Some(generation)
    }

    pub(crate) fn has_generation(&self, id: ProviderId) -> bool {
        self.generations.contains_key(&id)
    }

    pub(crate) fn job_ids(&self) -> Vec<ProviderId> {
        self.jobs.keys().copied().collect()
    }

    pub(crate) fn job(&self, id: ProviderId) -> Option<&AsyncJob> {
        self.jobs.get(&id)
    }

    pub(crate) fn confirm_dependency(&mut self, id: ProviderId, dependency: ProviderId) {
        if let Some(job) = self.jobs.get_mut(&id) {
            job.restart_dependencies.remove(&dependency);
        }
    }

    pub(crate) fn take_job(&mut self, id: ProviderId) -> Option<AsyncJob> {
        self.jobs.remove(&id)
    }

    pub(crate) fn put_back(&mut self, id: ProviderId, job: AsyncJob) {
        // 要求の処理中に再構築された場合は新しい Job を優先する。
        if self.is_current(id, job.generation) {
            self.jobs.entry(id).or_insert(job);
        }
    }

    /// 手動更新で実行中の処理を止める。Provider は再構築の対象に残る。
    pub(crate) fn stop(&mut self, id: ProviderId, generation: u64) {
        self.jobs.remove(&id);
        self.job_starts.remove(&id);
        self.generations.insert(id, generation);
        self.prune_history();
    }

    pub(crate) fn remove(&mut self, id: ProviderId) {
        self.cancel_job(id);
        self.generations.remove(&id);
        self.state_revisions.remove(&id);
        self.history.remove(&id);
        self.prune_history();
    }

    pub(crate) fn live_jobs(&self) -> usize {
        self.jobs.len()
    }

    pub(crate) fn clear(&mut self) {
        self.jobs.clear();
        self.generations.clear();
        self.state_revisions.clear();
        self.history.clear();
        self.job_starts.clear();
        for watch in self.watch_subscriptions.values().flatten() {
            (watch.close)();
        }
        self.watch_subscriptions.clear();
        // 同じ Provider が再登録されても世代番号を再利用しない。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        async_runtime::{AsyncRef, AsyncSource},
        provider::base::ProviderMeta,
    };
    use alloc::boxed::Box;

    #[test]
    fn stopped_job_cannot_return_to_runtime() {
        static META: ProviderMeta = ProviderMeta::new("test");
        let id = META.id();
        let mut runtime = AsyncRuntime::new();
        let first = runtime.allocate_generation().unwrap();
        let (_, inbox) = AsyncRef::new();
        let source = AsyncSource::Future(Box::pin(async { Ok::<_, ()>(1) }));
        let started_at = runtime.current_revision();
        runtime.install(id, AsyncJob::new(first, started_at, inbox, source));
        let job = runtime.take_job(id).unwrap();

        let second = runtime.allocate_generation().unwrap();
        runtime.stop(id, second);
        runtime.put_back(id, job);
        assert_eq!(runtime.live_jobs(), 0);
        assert!(runtime.is_current(id, second));
        assert!(!runtime.is_current(id, first));

        runtime.clear();
        assert!(!runtime.has_generation(id));
        assert!(runtime.allocate_generation().unwrap() > second);
    }

    #[test]
    fn generation_exhaustion_never_wraps() {
        let mut runtime = AsyncRuntime::new();
        runtime.next_generation = u64::MAX;
        assert_eq!(
            runtime.allocate_generation(),
            Err(ContainerError::AsyncGenerationExhausted)
        );
        assert_eq!(runtime.next_generation, u64::MAX);
    }
}
