use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};
use core::task::{Context, Poll};

use crate::{
    async_support::{
        async_value::AsyncValue,
        stream::{BoxFuture, BoxStream},
    },
    container::provider_container::{ContainerError, ProviderContainer},
    provider::base::ProviderId,
};

pub(crate) type CommitReadyFn =
    Box<dyn FnOnce(&mut ProviderContainer) -> Result<(), ContainerError>>;

pub(crate) enum TaskPollStatus {
    Pending,
    /// Future completed with a value to commit; remove the task before committing.
    ReadyComplete(CommitReadyFn),
    /// Stream yielded an item to commit and remains active for subsequent items.
    ReadyContinue(CommitReadyFn),
    /// Stream terminated (`None`) with no additional item.
    StreamEnded,
}

pub(crate) trait ErasedAsyncTask {
    fn poll_step(&mut self, cx: &mut Context<'_>) -> TaskPollStatus;
}

struct FutureTask<T: 'static, E: 'static> {
    id: ProviderId,
    future: BoxFuture<Result<T, E>>,
}

impl<T: 'static, E: 'static> ErasedAsyncTask for FutureTask<T, E> {
    fn poll_step(&mut self, cx: &mut Context<'_>) -> TaskPollStatus {
        match self.future.as_mut().poll(cx) {
            Poll::Pending => TaskPollStatus::Pending,
            Poll::Ready(result) => {
                let id = self.id;
                let next_val = AsyncValue::from(result);
                TaskPollStatus::ReadyComplete(Box::new(move |container| {
                    container.commit_existing_state::<AsyncValue<T, E>>(id, next_val)
                }))
            }
        }
    }
}

struct StreamTask<T: 'static, E: 'static> {
    id: ProviderId,
    stream: BoxStream<Result<T, E>>,
}

impl<T: 'static, E: 'static> ErasedAsyncTask for StreamTask<T, E> {
    fn poll_step(&mut self, cx: &mut Context<'_>) -> TaskPollStatus {
        match self.stream.as_mut().poll_next(cx) {
            Poll::Pending => TaskPollStatus::Pending,
            Poll::Ready(Some(result)) => {
                let id = self.id;
                let next_val = AsyncValue::from(result);
                TaskPollStatus::ReadyContinue(Box::new(move |container| {
                    container.commit_existing_state::<AsyncValue<T, E>>(id, next_val)
                }))
            }
            Poll::Ready(None) => TaskPollStatus::StreamEnded,
        }
    }
}

struct TaskEntry {
    generation: u64,
    task: Box<dyn ErasedAsyncTask>,
}

/// Embedded single-threaded async task driver owned by `ProviderContainer`.
///
/// Tracks in-flight `Future`s and `PollStream`s per `ProviderId` with generation counters
/// so invalidated, rebuilt, or disposed providers immediately cancel stale async work.
pub(crate) struct AsyncTaskDriver {
    next_generation: u64,
    tasks: BTreeMap<ProviderId, TaskEntry>,
}

impl AsyncTaskDriver {
    pub(crate) const fn new() -> Self {
        Self {
            next_generation: 1,
            tasks: BTreeMap::new(),
        }
    }

    pub(crate) fn spawn_future<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        future: BoxFuture<Result<T, E>>,
    ) {
        let generation = self.alloc_generation();
        self.tasks.insert(
            id,
            TaskEntry {
                generation,
                task: Box::new(FutureTask { id, future }),
            },
        );
    }

    pub(crate) fn spawn_stream<T: 'static, E: 'static>(
        &mut self,
        id: ProviderId,
        stream: BoxStream<Result<T, E>>,
    ) {
        let generation = self.alloc_generation();
        self.tasks.insert(
            id,
            TaskEntry {
                generation,
                task: Box::new(StreamTask { id, stream }),
            },
        );
    }

    pub(crate) fn cancel(&mut self, id: ProviderId) -> bool {
        self.tasks.remove(&id).is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.tasks.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.tasks.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub(crate) fn active_ids(&self) -> Vec<(ProviderId, u64)> {
        self.tasks
            .iter()
            .map(|(&id, entry)| (id, entry.generation))
            .collect()
    }

    pub(crate) fn poll_one(
        &mut self,
        id: ProviderId,
        expected_gen: u64,
        cx: &mut Context<'_>,
    ) -> TaskPollStatus {
        let Some(entry) = self.tasks.get_mut(&id) else {
            return TaskPollStatus::Pending;
        };
        if entry.generation != expected_gen {
            return TaskPollStatus::Pending;
        }

        let status = entry.task.poll_step(cx);
        if matches!(
            status,
            TaskPollStatus::ReadyComplete(_) | TaskPollStatus::StreamEnded
        ) {
            self.tasks.remove(&id);
        }
        status
    }

    fn alloc_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        g
    }
}
