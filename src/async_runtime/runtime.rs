use alloc::{collections::BTreeMap, vec::Vec};

use crate::{
    container::provider_container::ContainerError,
    provider::ProviderId,
    schedular::task::{FlushReport, RefreshFailure},
};

use super::{AsyncJob, Inbox};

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
    // Runtime Driver が新規 Job を同じ起床内に処理し切れなかったことを検知する。
    new_job_pending: bool,
}

impl AsyncRuntime {
    pub(crate) const fn new() -> Self {
        Self {
            next_generation: 0,
            generations: BTreeMap::new(),
            jobs: BTreeMap::new(),
            new_job_pending: false,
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
        // 同じ Provider の古い Future / Stream は置き換え時に Drop される。
        self.jobs.insert(id, job);
        self.new_job_pending = true;
    }

    pub(crate) fn take_new_job_pending(&mut self) -> bool {
        core::mem::take(&mut self.new_job_pending)
    }

    pub(crate) fn job_info(&self, id: ProviderId) -> Option<(u64, Inbox)> {
        let job = self.jobs.get(&id)?;
        Some((job.generation, job.inbox.clone()))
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
        self.generations.insert(id, generation);
    }

    pub(crate) fn remove(&mut self, id: ProviderId) {
        self.jobs.remove(&id);
        self.generations.remove(&id);
    }

    pub(crate) fn live_jobs(&self) -> usize {
        self.jobs.len()
    }

    pub(crate) fn clear(&mut self) {
        self.jobs.clear();
        self.generations.clear();
        self.new_job_pending = false;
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
        runtime.install(id, AsyncJob::new(first, inbox, source));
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
