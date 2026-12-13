#![no_std]
#![doc = "Embassy task integration for driving a `statecraft-core` provider scope."]

use core::{
    future::poll_fn,
    task::{Context, Poll},
};

use embassy_sync::{
    blocking_mutex::raw::{NoopRawMutex, RawMutex},
    channel::Channel,
};
use statecraft_core::{ConsumerError, ConsumerRef, ProviderScope, async_runtime::AsyncPollReport};

/// A command queue consumed by [`ScopeDriver`].
pub type CommandChannel<M, Command, const N: usize> = Channel<M, Command, N>;

/// A command queue protected for tasks on one Embassy executor.
///
/// Use this with storage such as `StaticCell` when a `'static` channel reference
/// is needed. `NoopRawMutex` must not be used to share the channel with an
/// interrupt, another executor, or another core.
pub type LocalCommandChannel<Command, const N: usize> = CommandChannel<NoopRawMutex, Command, N>;

/// Owns a provider scope and the consumer used to build its reactive watch set.
///
/// Drive this value from one Embassy task. The task polls asynchronous providers
/// and handles at most one queued command per poll, yielding back to Embassy
/// between commands so a busy input queue cannot monopolize the executor.
pub struct ScopeDriver {
    scope: ProviderScope,
    consumer: statecraft_core::Consumer,
}

impl ScopeDriver {
    /// Creates an empty provider scope and its consumer.
    pub fn new() -> Self {
        let mut scope = ProviderScope::new();
        let consumer = scope.consumer();
        Self { scope, consumer }
    }

    /// Builds the consumer's provider watch set.
    pub fn build_consumer<R>(
        &mut self,
        build: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        self.scope.build_consumer(&mut self.consumer, build)
    }

    /// Uses the consumer ref for a command without changing its watch set.
    pub fn with_consumer<R>(
        &mut self,
        action: impl FnOnce(&mut ConsumerRef<'_>) -> Result<R, ConsumerError>,
    ) -> Result<R, ConsumerError> {
        self.scope.with_consumer(&mut self.consumer, action)
    }

    /// Whether a watched provider changed since the last consumer build.
    pub fn is_consumer_dirty(&self) -> bool {
        self.consumer.is_dirty()
    }

    /// Provides read-only access to the owned provider scope.
    pub fn scope(&self) -> &ProviderScope {
        &self.scope
    }

    /// Provides mutable access to the owned provider scope.
    pub fn scope_mut(&mut self) -> &mut ProviderScope {
        &mut self.scope
    }

    /// Runs the scope driver indefinitely.
    ///
    /// Each poll first advances asynchronous providers, then checks the command
    /// queue. A command is handled synchronously; the driver wakes itself so
    /// changes made by that command are flushed on the next Embassy poll.
    ///
    /// `on_report` is called after every scope poll and receives whether the
    /// consumer currently needs rebuilding. It should enqueue UI or application
    /// work rather than rebuilding the consumer re-entrantly.
    pub async fn run<M, Command, const N: usize, HandleCommand, HandleReport>(
        mut self,
        inbox: &'static CommandChannel<M, Command, N>,
        mut handle_command: HandleCommand,
        mut on_report: HandleReport,
    ) where
        M: RawMutex,
        HandleCommand: FnMut(&mut Self, Command),
        HandleReport: FnMut(AsyncPollReport, bool),
    {
        loop {
            poll_fn(|cx: &mut Context<'_>| -> Poll<()> {
                let report = self.scope.poll_async(cx);
                let consumer_dirty = self.consumer.is_dirty();
                on_report(report, consumer_dirty);

                if let Poll::Ready(command) = inbox.poll_receive(cx) {
                    handle_command(&mut self, command);
                    // Return control to Embassy after one command. The next poll
                    // processes provider refreshes caused by the command.
                    cx.waker().wake_by_ref();
                }

                Poll::Pending
            })
            .await;
        }
    }
}

impl Default for ScopeDriver {
    fn default() -> Self {
        Self::new()
    }
}
