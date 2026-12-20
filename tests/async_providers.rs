use std::{
    cell::RefCell,
    pin::Pin,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    task::{Context, Poll, Waker},
};

use futures_core::Stream;
use statecraft_core::{
    async_runtime::{
        AsyncRef, AsyncSource,
        AsyncValue::{Data, Error, Loading, Refreshing, Reloading},
    },
    container::{ContainerError, ProviderContainer},
    notifier::AsyncNotifier,
    provider::{AsyncNotifierProvider, FutureProvider, Provider, StreamProvider},
};

fn tick(container: &mut ProviderContainer) {
    let report = container.poll_async(&mut Context::from_waker(Waker::noop()));
    assert!(
        report.refresh.is_success() && report.failures.is_empty(),
        "{report:?}"
    );
}

struct Events(std::vec::IntoIter<Result<u32, u32>>);

impl Stream for Events {
    type Item = Result<u32, u32>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.next())
    }
}

static EVENTS: StreamProvider<u32, u32> = StreamProvider::new("events", |_| {
    Box::pin(Events(vec![Ok(1), Ok(1), Err(404), Ok(2)].into_iter()))
});

#[test]
fn stream_skips_duplicate_notifications_and_recovers_from_error() -> Result<(), ContainerError> {
    let mut container = ProviderContainer::new();
    let received = Rc::new(RefCell::new(Vec::new()));
    let log = received.clone();
    container.listen(&EVENTS, move |_, value| {
        log.borrow_mut().push(value.clone())
    })?;
    for _ in 0..5 {
        tick(&mut container);
    }
    assert_eq!(*received.borrow(), [Data(1), Error(404), Data(2)]);
    assert_eq!(container.live_async_jobs(), 0);
    assert_eq!(container.read(&EVENTS)?, Data(2));
    Ok(())
}

#[test]
fn empty_stream_finishes_in_loading() -> Result<(), ContainerError> {
    static EMPTY: StreamProvider<u32, u32> =
        StreamProvider::new("empty", |_| Box::pin(Events(Vec::new().into_iter())));
    let mut container = ProviderContainer::new();
    container.read(&EMPTY)?;
    tick(&mut container);
    assert_eq!(container.read(&EMPTY)?, Loading);
    assert_eq!(container.live_async_jobs(), 0);
    Ok(())
}

struct Counter {
    builds: u32,
}

static BASE: Provider<u32> = Provider::new("base", |_| 10);
static COUNTER: AsyncNotifierProvider<Counter> =
    AsyncNotifierProvider::new("counter", || Counter { builds: 0 });

impl AsyncNotifier for Counter {
    type State = u32;
    type Error = ContainerError;

    fn build(&mut self, r: AsyncRef) -> AsyncSource<u32, ContainerError> {
        self.builds += 1;
        let builds = self.builds;
        AsyncSource::Future(Box::pin(async move { Ok(r.watch(&BASE).await? + builds) }))
    }
}

#[test]
fn operation_extends_watches_and_change_rebuilds_same_notifier() -> Result<(), ContainerError> {
    static RAW: AtomicU32 = AtomicU32::new(100);
    static EXTRA: Provider<u32> = Provider::new("extra", |_| RAW.load(Relaxed));
    let mut container = ProviderContainer::new();
    container.read(&COUNTER)?;
    tick(&mut container);
    tick(&mut container);
    assert_eq!(container.read(&COUNTER)?, Data(11));

    container.run_async_notifier(&COUNTER, |_, r| {
        AsyncSource::Future(Box::pin(async move { r.watch(&EXTRA).await }))
    })?;
    assert_eq!(container.dependency_count(&COUNTER), 1);
    tick(&mut container);
    tick(&mut container);
    assert_eq!(container.read(&COUNTER)?, Data(100));
    assert_eq!(container.dependency_count(&COUNTER), 2);

    // 追加操作の依存先が変わると、同じ Counter の build が 2 回目を実行する。
    RAW.store(200, Relaxed);
    container.invalidate(&EXTRA);
    tick(&mut container);
    tick(&mut container);
    assert_eq!(container.read(&COUNTER)?, Data(12));
    assert_eq!(container.dependency_count(&COUNTER), 1);
    Ok(())
}

#[test]
fn manual_update_cancels_build_and_unsubscribe_keeps_refresh() -> Result<(), ContainerError> {
    let mut container = ProviderContainer::new();
    let sub = container.listen(&COUNTER, |_, _| {})?;
    tick(&mut container); // BASE の応答待ち
    container.with_async_notifier(&COUNTER, |_, ctx| ctx.update_state(|_| Data(99)))?;
    assert_eq!(container.live_async_jobs(), 0);
    tick(&mut container);
    assert_eq!(container.read(&COUNTER)?, Data(99));

    container.invalidate(&COUNTER);
    assert!(container.unsubscribe(&sub));
    assert!(container.has_pending_refreshes());
    tick(&mut container);
    tick(&mut container);
    assert_eq!(container.read(&COUNTER)?, Data(12));
    Ok(())
}

#[test]
fn remove_and_clear_cancel_live_jobs_and_pending_refreshes() -> Result<(), ContainerError> {
    static WAIT: FutureProvider<u32, ()> =
        FutureProvider::new("wait", |_| Box::pin(std::future::pending()));
    let mut container = ProviderContainer::new();
    container.read(&EVENTS)?;
    container.read(&WAIT)?;
    tick(&mut container);
    assert_eq!(container.live_async_jobs(), 2);

    container.invalidate(&EVENTS);
    assert!(container.remove(&EVENTS));
    assert!(!container.has_pending_refreshes());
    assert_eq!(container.live_async_jobs(), 1);
    container.invalidate(&WAIT);
    container.clear();
    tick(&mut container);
    assert!(container.is_empty());
    assert_eq!(container.live_async_jobs(), 0);
    assert!(!container.has_pending_refreshes());
    Ok(())
}

#[test]
fn switching_branch_drops_the_old_watch() -> Result<(), ContainerError> {
    static MODE: AtomicU32 = AtomicU32::new(0);
    static SELECT: Provider<u32> = Provider::new("select", |_| MODE.load(Relaxed));
    static LEFT: Provider<u32> = Provider::new("left", |_| 10);
    static RIGHT: Provider<u32> = Provider::new("right", |_| 20);
    static CHOICE: FutureProvider<u32, ContainerError> = FutureProvider::new("choice", |r| {
        Box::pin(async move {
            let source = if r.watch(&SELECT).await? == 0 {
                &LEFT
            } else {
                &RIGHT
            };
            r.watch(source).await
        })
    });

    let mut container = ProviderContainer::new();
    container.read(&CHOICE)?;
    for _ in 0..3 {
        tick(&mut container);
    }
    assert_eq!(container.read(&CHOICE)?, Data(10));

    MODE.store(1, Relaxed);
    container.invalidate(&SELECT);
    tick(&mut container);
    assert_eq!(container.dependency_count(&CHOICE), 0);
    tick(&mut container);
    tick(&mut container);
    assert_eq!(container.read(&CHOICE)?, Data(20));
    assert_eq!(container.dependency_count(&CHOICE), 2);
    container.invalidate(&LEFT);
    assert!(!container.has_pending_refreshes());
    container.invalidate(&RIGHT);
    assert!(container.has_pending_refreshes());
    Ok(())
}

#[test]
fn async_watch_rejects_a_cycle_through_a_cached_provider() -> Result<(), ContainerError> {
    use statecraft_core::provider::ProviderBase;

    static OWNER: FutureProvider<bool, ContainerError> =
        FutureProvider::new("owner", |r| Box::pin(async move { r.watch(&CHILD).await }));
    static CHILD: Provider<bool> = Provider::try_new("child", |r| Ok(r.watch(&OWNER)?.has_value()));

    let mut container = ProviderContainer::new();
    assert!(!container.read(&CHILD)?);
    tick(&mut container);
    tick(&mut container);
    assert_eq!(
        container.read(&OWNER)?,
        Error(ContainerError::CircularDependency(OWNER.id()))
    );
    assert_eq!(container.dependency_count(&OWNER), 0);
    assert_eq!(container.live_async_jobs(), 0);
    Ok(())
}

#[test]
fn read_ref_supports_cloneable_data_and_errors() -> Result<(), ContainerError> {
    #[derive(Debug, Clone, PartialEq)]
    struct Sample(u32);
    static SAMPLE: FutureProvider<Sample, Sample> =
        FutureProvider::new("sample", |_| Box::pin(async { Ok(Sample(1)) }));
    let mut container = ProviderContainer::new();
    assert_eq!(container.read_ref(&SAMPLE)?, &Loading);
    tick(&mut container);
    assert_eq!(container.read_ref(&SAMPLE)?, &Data(Sample(1)));
    Ok(())
}

#[test]
fn future_invalidation_preserves_previous_result_as_refreshing() -> Result<(), ContainerError> {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    static SOURCE: FutureProvider<u32, u32> = FutureProvider::new("refreshing", |_| {
        let value = CALLS.fetch_add(1, Relaxed) + 1;
        Box::pin(async move { if value == 3 { Err(500) } else { Ok(value * 10) } })
    });

    let mut container = ProviderContainer::new();
    assert_eq!(container.read(&SOURCE)?, Loading);
    tick(&mut container);
    assert_eq!(container.read(&SOURCE)?, Data(10));

    assert!(container.invalidate(&SOURCE));
    assert_eq!(container.read(&SOURCE)?, Refreshing(Ok(10)));
    tick(&mut container);
    assert_eq!(container.read(&SOURCE)?, Data(20));

    assert!(container.invalidate(&SOURCE));
    assert_eq!(container.read(&SOURCE)?, Refreshing(Ok(20)));
    tick(&mut container);
    assert_eq!(container.read(&SOURCE)?, Error(500));
    Ok(())
}

#[test]
fn dependency_change_reloads_an_async_provider() -> Result<(), ContainerError> {
    static RAW: AtomicU32 = AtomicU32::new(1);
    static INPUT: Provider<u32> = Provider::new("reload_input", |_| RAW.load(Relaxed));
    static DERIVED: FutureProvider<u32, ContainerError> = FutureProvider::new("reloading", |r| {
        Box::pin(async move { Ok(r.watch(&INPUT).await? * 10) })
    });

    let mut container = ProviderContainer::new();
    assert_eq!(container.read(&DERIVED)?, Loading);
    for _ in 0..3 {
        tick(&mut container);
    }
    assert_eq!(container.read(&DERIVED)?, Data(10));

    RAW.store(2, Relaxed);
    assert!(container.invalidate(&INPUT));
    assert_eq!(container.read(&DERIVED)?, Reloading(Ok(10)));
    for _ in 0..3 {
        tick(&mut container);
    }
    assert_eq!(container.read(&DERIVED)?, Data(20));
    Ok(())
}

#[test]
fn watch_data_waits_for_the_current_dependency_and_restarts_on_change() -> Result<(), ContainerError>
{
    static CALLS: AtomicU32 = AtomicU32::new(0);
    static SOURCE: FutureProvider<u32, ContainerError> =
        FutureProvider::new("future_source", |_| {
            let value = CALLS.fetch_add(1, Relaxed) + 1;
            Box::pin(async move { Ok(value) })
        });
    static DERIVED: FutureProvider<u32, ContainerError> =
        FutureProvider::new("future_derived", |r| {
            Box::pin(async move {
                let value = r.watch_data(&SOURCE).await??;
                Ok(value * 10)
            })
        });

    let mut container = ProviderContainer::new();
    assert_eq!(container.read(&DERIVED)?, Loading);
    for _ in 0..8 {
        tick(&mut container);
    }
    assert_eq!(container.read(&DERIVED)?, Data(10));

    assert!(container.invalidate(&SOURCE));
    assert_eq!(container.read(&DERIVED)?, Reloading(Ok(10)));
    for _ in 0..8 {
        tick(&mut container);
    }
    assert_eq!(container.read(&DERIVED)?, Data(20));
    Ok(())
}

#[test]
fn stream_notifier_uses_its_own_notification_rule() -> Result<(), ContainerError> {
    use statecraft_core::{async_runtime::AsyncValue, provider::StreamNotifierProvider};

    struct Sensor;
    impl AsyncNotifier for Sensor {
        type State = u32;
        type Error = u32;

        fn build(&mut self, _: AsyncRef) -> AsyncSource<u32, u32> {
            AsyncSource::Stream(Box::pin(Events(vec![Ok(1), Ok(2)].into_iter())))
        }

        fn update_should_notify(previous: &AsyncValue<u32, u32>, _: &AsyncValue<u32, u32>) -> bool {
            previous.is_loading()
        }
    }
    static SENSOR: StreamNotifierProvider<Sensor> =
        StreamNotifierProvider::new("sensor", || Sensor);

    let mut container = ProviderContainer::new();
    let received = Rc::new(RefCell::new(Vec::new()));
    let log = received.clone();
    container.listen(&SENSOR, move |_, next| log.borrow_mut().push(next.clone()))?;
    for _ in 0..3 {
        tick(&mut container);
    }
    // 通知を抑制しても状態の保存は行う。
    assert_eq!(*received.borrow(), [Data(1)]);
    assert_eq!(container.read(&SENSOR)?, Data(2));
    assert_eq!(container.live_async_jobs(), 0);
    Ok(())
}
