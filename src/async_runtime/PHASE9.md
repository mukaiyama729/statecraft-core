# Async providers

`FutureProvider`, `StreamProvider`, and `AsyncNotifierProvider` store their
current value as `AsyncValue`. Reading one mounts it and starts its asynchronous
job; the job is polled later by `ProviderContainer::poll_async` or by the
feature-gated Embassy runtime.

An `AsyncRef` lets a job request reads, watches, and lifecycle operations
without borrowing the container across an `await`. Requests are processed by
the container owner, and watched dependencies are tracked so a job can restart
when its inputs change.

`AsyncPollReport` describes refresh failures and the number of live jobs after
one poll. `poll_async_with_budget` limits the number of scheduled provider
refreshes performed in a poll; callers should continue polling when its waker
is notified.
