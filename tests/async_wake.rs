//! 外部 Executor の代わりに wake 回数を観測し、次の poll が必要になる境界を検証する。
use core::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    task::{Context, Waker},
};
use std::{sync::Arc, task::Wake};

use statecraft_core::{
    ConsumerError, ProviderScope,
    async_runtime::AsyncValue,
    container::ContainerError,
    provider::{FutureProvider, Provider},
};

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Relaxed);
    }
}

#[test]
fn failed_refresh_does_not_block_other_listeners() -> Result<(), ConsumerError> {
    static FAIL: AtomicBool = AtomicBool::new(false);
    static UNSTABLE: Provider<()> = Provider::try_new("unstable", |_| {
        if FAIL.load(Relaxed) {
            Err(ContainerError::MissingState)
        } else {
            Ok(())
        }
    });
    static NUMBER: FutureProvider<u32, ()> =
        FutureProvider::new("number", |_| Box::pin(async { Ok(42) }));
    static READY: Provider<bool> =
        Provider::try_new("ready", |r| Ok(r.watch(&NUMBER)?.has_value()));

    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.listen(&UNSTABLE, |_, _| {}))?;
    let notified = Arc::new(AtomicBool::new(false));
    let flag = notified.clone();
    consumer.with_ref(&mut scope, |ref_| {
        ref_.listen(&READY, move |_, ready| flag.store(*ready, Relaxed))
    })?;
    FAIL.store(true, Relaxed);
    assert!(consumer.with_ref(&mut scope, |ref_| Ok(ref_.invalidate(&UNSTABLE)))?);

    let wakes = Arc::new(WakeCount::default());
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    // UNSTABLE が失敗した後に NUMBER が完了し、READY が予約される。
    let report = scope.poll_async(&mut cx);
    assert_eq!(report.refresh.failures.len(), 1);
    assert_eq!(wakes.0.load(Relaxed), 1);
    assert!(!notified.load(Relaxed));

    // READY の通知が終わり、失敗の再試行だけが残れば自発的な wake を止める。
    let report = scope.poll_async(&mut cx);
    assert_eq!(report.refresh.failures.len(), 1);
    assert!(notified.load(Relaxed));
    assert_eq!(wakes.0.load(Relaxed), 1);
    Ok(())
}

#[test]
fn request_can_start_another_future_and_observe_loading() -> Result<(), ConsumerError> {
    static SOURCE: FutureProvider<u32, ()> =
        FutureProvider::new("source", |_| Box::pin(async { Ok(7) }));
    static SNAPSHOT: FutureProvider<bool, ContainerError> = FutureProvider::new("snapshot", |r| {
        Box::pin(async move { Ok(r.read(&SOURCE).await?.is_loading()) })
    });

    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| ref_.read(&SNAPSHOT))?;
    let wakes = Arc::new(WakeCount::default());
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    scope.poll_async(&mut cx); // 読み取り要求が届く
    assert_eq!(wakes.0.load(Relaxed), 1);
    scope.poll_async(&mut cx); // SOURCE が初めて起動する
    assert_eq!(wakes.0.load(Relaxed), 2);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&SNAPSHOT))?,
        AsyncValue::Data(true)
    );
    assert_eq!(scope.dependency_count(&SNAPSHOT), 0);
    scope.poll_async(&mut cx);
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&SOURCE))?,
        AsyncValue::Data(7)
    );
    assert_eq!(wakes.0.load(Relaxed), 2);
    assert!(!scope.has_pending_refreshes());
    Ok(())
}
