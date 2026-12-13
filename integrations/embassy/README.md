# statecraft-core Embassy integration

This `no_std` crate runs a `ProviderScope` from an Embassy task. `ScopeDriver`
owns one scope and one consumer, polls asynchronous providers with Embassy's
task context, and handles application commands from an Embassy `Channel`.
Applications do not call `poll_async` themselves.

## Run the examples

From the repository root:

```sh
cargo run --example battery
cargo run --example async_updates
```

- [`examples/battery.rs`](../../examples/battery.rs) sends a battery command
  through a channel, updates a synchronous Notifier, and shows its derived
  provider and consumer rebuilding automatically.
- [`examples/async_updates.rs`](../../examples/async_updates.rs) waits until
  `FutureProvider`s finish before allowing dependent providers to call
  `watch_updates`. It shows the retained `Loading → Data` and
  `Loading → Error` transitions delivered to downstream providers.

Both examples use Embassy's `platform-std` executor so they can run on a host.
The library crate and the integration crate themselves remain `no_std`.

## Driver behavior

Create a `ScopeDriver`, declare the providers used by the consumer with
`build_consumer`, then move the driver into one Embassy task and call `run`.
The command handler is synchronous and processes at most one command per poll.
After handling a command, the driver wakes itself so provider changes are
flushed while giving other Embassy tasks an opportunity to run.

After each scope poll, the report callback receives the `AsyncPollReport` and
whether the consumer is dirty. Use that flag to enqueue a rebuild command or
notify the task that owns rendering. Rebuild through the command handler so the
driver remains the sole owner of its scope and consumer. The report callback
should not mutate the scope re-entrantly.

`ProviderScope` uses `Rc`, so `ScopeDriver` is not `Send`. Spawn it with the
regular Embassy `Spawner` on the executor that will own it. The command channel
can use `NoopRawMutex` when it is accessed only by tasks on one executor; use a
storage method such as `StaticCell` to obtain a `'static` channel reference. Do
not access a `NoopRawMutex` channel from an interrupt, another executor, or
another core. The host examples use `CriticalSectionRawMutex` for their static
channels.

For a Cortex-M compile check of the no_std library:

```sh
cargo check --manifest-path integrations/embassy/Cargo.toml \
  --target thumbv8m.main-none-eabihf --lib
```

This crate provides only the provider polling bridge. The application selects
the Embassy executor, HAL, critical-section implementation, allocator required
by `statecraft-core`'s `alloc` usage, timers, and hardware I/O for its target.
