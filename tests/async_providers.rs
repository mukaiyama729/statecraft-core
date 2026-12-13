use std::{
    cell::RefCell,
    pin::Pin,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    task::{Context, Poll, Waker},
};

use futures_core::Stream;
use statecraft_core::{
    ConsumerError, ProviderScope,
    async_runtime::{
        AsyncRef, AsyncSource,
        AsyncValue::{Data, Error, Loading},
    },
    container::ContainerError,
    notifier::AsyncNotifier,
    provider::{AsyncNotifierProvider, FutureProvider, Provider, ProviderBase, StreamProvider},
};

fn tick(scope: &mut ProviderScope) {
    let report = scope.poll_async(&mut Context::from_waker(Waker::noop()));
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
fn stream_skips_duplicate_notifications_and_recovers_from_error() -> Result<(), ConsumerError> {
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    let received = Rc::new(RefCell::new(Vec::new()));
    let log = received.clone();
    consumer.with_ref(&mut scope, |ref_| {
        ref_.listen(&EVENTS, move |_, value| {
            log.borrow_mut().push(value.clone())
        })
    })?;
    for _ in 0..5 {
        tick(&mut scope);
    }
    assert_eq!(*received.borrow(), [Data(1), Error(404), Data(2)]);
    assert_eq!(scope.live_async_jobs(), 0);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&EVENTS))?,
        Data(2)
    );
    Ok(())
}

#[test]
fn empty_stream_finishes_in_loading() -> Result<(), ConsumerError> {
    static EMPTY: StreamProvider<u32, u32> =
        StreamProvider::new("empty", |_| Box::pin(Events(Vec::new().into_iter())));
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.read(&EMPTY))?;
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&EMPTY))?,
        Loading
    );
    assert_eq!(scope.live_async_jobs(), 0);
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
fn operation_extends_watches_and_change_rebuilds_same_notifier() -> Result<(), ConsumerError> {
    static RAW: AtomicU32 = AtomicU32::new(100);
    static EXTRA: Provider<u32> = Provider::new("extra", |_| RAW.load(Relaxed));
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?;
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?,
        Data(11)
    );

    consumer.with_ref(&mut scope, |ref_| {
        ref_.run_async_notifier(&COUNTER, |_, r| {
            AsyncSource::Future(Box::pin(async move { r.watch(&EXTRA).await }))
        })
    })?;
    assert_eq!(scope.dependency_count(&COUNTER), 1);
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?,
        Data(100)
    );
    assert_eq!(scope.dependency_count(&COUNTER), 2);

    // 追加操作の依存先が変わると、同じ Counter の build が 2 回目を実行する。
    RAW.store(200, Relaxed);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&EXTRA)))?);
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?,
        Data(12)
    );
    assert_eq!(scope.dependency_count(&COUNTER), 1);
    Ok(())
}

#[test]
fn manual_update_cancels_build_and_unsubscribe_keeps_refresh() -> Result<(), ConsumerError> {
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    let sub = consumer.with_ref(&mut scope, |ref_| ref_.listen(&COUNTER, |_, _| {}))?;
    tick(&mut scope); // BASE の応答待ち
    consumer.with_ref(&mut scope, |ref_| {
        ref_.with_async_notifier(&COUNTER, |_, ctx| ctx.update_state(|_| Data(99)))
    })?;
    assert_eq!(scope.live_async_jobs(), 0);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?,
        Data(99)
    );

    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&COUNTER)))?);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.unlisten(&sub)))?);
    assert!(scope.has_pending_refreshes());
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&COUNTER))?,
        Data(12)
    );
    Ok(())
}

#[test]
fn remove_and_clear_cancel_live_jobs_and_pending_refreshes() -> Result<(), ConsumerError> {
    static WAIT: FutureProvider<u32, ()> =
        FutureProvider::new("wait", |_| Box::pin(std::future::pending()));
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.read(&EVENTS))?;
    consumer.with_ref(&mut scope, |ref_| ref_.read(&WAIT))?;
    tick(&mut scope);
    assert_eq!(scope.live_async_jobs(), 2);

    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&EVENTS)))?);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.remove(&EVENTS)))?);
    assert!(!scope.has_pending_refreshes());
    assert_eq!(scope.live_async_jobs(), 1);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&WAIT)))?);
    scope.clear();
    tick(&mut scope);
    assert!(scope.is_empty());
    assert_eq!(scope.live_async_jobs(), 0);
    assert!(!scope.has_pending_refreshes());
    Ok(())
}

#[test]
fn switching_branch_drops_the_old_watch() -> Result<(), ConsumerError> {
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

    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.read(&CHOICE))?;
    for _ in 0..3 {
        tick(&mut scope);
    }
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&CHOICE))?,
        Data(10)
    );

    MODE.store(1, Relaxed);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&SELECT)))?);
    tick(&mut scope);
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&CHOICE))?,
        Data(20)
    );
    assert_eq!(scope.dependency_count(&CHOICE), 2);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&LEFT)))?);
    assert!(!scope.has_pending_refreshes());
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&RIGHT)))?);
    assert!(scope.has_pending_refreshes());
    Ok(())
}

#[test]
fn async_watch_rejects_a_cycle_through_a_cached_provider() -> Result<(), ConsumerError> {
    static OWNER: FutureProvider<bool, ContainerError> =
        FutureProvider::new("owner", |r| Box::pin(async move { r.watch(&CHILD).await }));
    static CHILD: Provider<bool> = Provider::try_new("child", |r| Ok(r.watch(&OWNER)?.has_value()));

    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    assert!(!consumer.with_ref(&mut scope, |ref_| ref_.read(&CHILD))?);
    tick(&mut scope);
    tick(&mut scope);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&OWNER))?,
        Error(ContainerError::CircularDependency(OWNER.id()))
    );
    assert_eq!(scope.dependency_count(&OWNER), 0);
    assert_eq!(scope.live_async_jobs(), 0);
    Ok(())
}

#[test]
fn read_ref_supports_non_clone_data_and_errors() -> Result<(), ConsumerError> {
    #[derive(Debug, PartialEq)]
    struct Sample(u32);
    static SAMPLE: FutureProvider<Sample, Sample> =
        FutureProvider::new("sample", |_| Box::pin(async { Ok(Sample(1)) }));
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| {
        assert_eq!(ref_.read_ref(&SAMPLE)?, &Loading);
        Ok(())
    })?;
    tick(&mut scope);
    consumer.with_ref(&mut scope, |ref_| {
        assert_eq!(ref_.read_ref(&SAMPLE)?, &Data(Sample(1)));
        Ok(())
    })?;
    Ok(())
}

#[test]
fn stream_notifier_uses_its_own_notification_rule() -> Result<(), ConsumerError> {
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

    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    let received = Rc::new(RefCell::new(Vec::new()));
    let log = received.clone();
    consumer.with_ref(&mut scope, |ref_| {
        ref_.listen(&SENSOR, move |_, next| log.borrow_mut().push(next.clone()))
    })?;
    for _ in 0..3 {
        tick(&mut scope);
    }
    // 通知を抑制しても状態の保存は行う。
    assert_eq!(*received.borrow(), [Data(1)]);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&SENSOR))?,
        Data(2)
    );
    assert_eq!(scope.live_async_jobs(), 0);
    Ok(())
}
