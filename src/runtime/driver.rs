use core::{
    convert::Infallible,
    future::{Future, poll_fn},
    task::{Context, Poll},
};

use embassy_time::Timer;

use crate::{async_runtime::AsyncPollReport, container::ProviderContainer};

use super::{actor::Actor, bus::StateBus};

/// Limits per runtime poll and the interval for auxiliary lifecycle checks.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeConfig {
    /// Maximum number of queued commands to execute in one poll.
    pub command_budget: usize,
    /// Maximum number of scheduled provider refreshes per poll.
    pub refresh_budget: usize,
    /// Interval for lifecycle checks and retry opportunities, in milliseconds.
    pub maintenance_ms: u64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            command_budget: 8,
            refresh_budget: 16,
            maintenance_ms: 100,
        }
    }
}

impl<const N: usize> StateBus<N> {
    /// Run the provider container actor forever with default budgets.
    pub async fn run(&'static self, container: ProviderContainer) -> ! {
        self.run_with_config(container, RuntimeConfig::default(), |_| {})
            .await
    }

    /// Run the provider container actor forever, reporting each async poll.
    pub async fn run_with_config<F>(
        &'static self,
        container: ProviderContainer,
        config: RuntimeConfig,
        mut on_report: F,
    ) -> !
    where
        F: FnMut(&AsyncPollReport),
    {
        assert!(config.command_budget > 0);
        assert!(config.refresh_budget > 0);
        assert!(config.maintenance_ms > 0);
        self.claim();

        let mut actor = Actor::new(container);
        let mut maintenance_timer = core::pin::pin!(Timer::after_millis(config.maintenance_ms));

        loop {
            poll_fn(|cx: &mut Context<'_>| {
                let mut should_poll_again = false;

                // Drop cannot await; the signal asks the actor to reap leases.
                {
                    let mut wait = core::pin::pin!(self.maintenance.wait());
                    if wait.as_mut().poll(cx).is_ready() {
                        should_poll_again = true;
                    }
                }

                // Timer work is auxiliary. Commands and async job wakers drive
                // ordinary updates without waiting for this interval.
                if maintenance_timer.as_mut().poll(cx).is_ready() {
                    maintenance_timer.set(Timer::after_millis(config.maintenance_ms));
                    should_poll_again = true;
                }

                actor.reap_subscriptions();

                for _ in 0..config.command_budget {
                    match self.commands.poll_receive(cx) {
                        Poll::Ready(command) => {
                            command(&mut actor);
                        }
                        Poll::Pending => break,
                    }
                }
                if !self.commands.is_empty() {
                    // There may be more work after this batch.
                    should_poll_again = true;
                }

                actor.reap_subscriptions();

                let report = actor
                    .container
                    .poll_async_with_budget(cx, config.refresh_budget);
                on_report(&report);

                if should_poll_again {
                    cx.waker().wake_by_ref();
                }

                Poll::<Infallible>::Pending
            })
            .await;
        }
    }
}
