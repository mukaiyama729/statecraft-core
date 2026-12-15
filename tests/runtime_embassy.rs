#![cfg(feature = "embassy")]

use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use futures_core::Stream;
use std::sync::atomic::{AtomicUsize, Ordering};

use statecraft_core::{
    async_runtime::AsyncValue,
    container::{ContainerError, ProviderContainer},
    notifier::{Notifier, NotifierContext},
    provider::{FutureProvider, NotifierProvider, Provider, StreamProvider},
    reference::Ref,
    runtime::{Consumer, RuntimeConfig, StateBus, StateHandle},
};

static BUS: StateBus<2> = StateBus::new();

struct Counter;

impl Notifier for Counter {
    type State = u32;

    fn build(&mut self, _: &mut Ref<'_>) -> Result<u32, ContainerError> {
        Ok(0)
    }
}

impl Counter {
    fn increment(&mut self, ctx: &mut NotifierContext<'_, u32>) -> Result<(), ContainerError> {
        ctx.update_state(|state| state.saturating_add(1))
    }
}

static COUNTER: NotifierProvider<Counter> = NotifierProvider::new("runtime-counter", || Counter);
static DOUBLE: Provider<u32> = Provider::try_new("runtime-double", |r| Ok(r.watch(&COUNTER)? * 2));
static QUADRUPLE: Provider<u32> =
    Provider::try_new("runtime-quadruple", |r| Ok(r.watch(&DOUBLE)? * 2));

static SOURCE: FutureProvider<u32, ()> =
    FutureProvider::new("runtime-source", |_| Box::pin(async { Ok(7) }));
static SNAPSHOT: FutureProvider<bool, ContainerError> =
    FutureProvider::new("runtime-snapshot", |r| {
        Box::pin(async move { Ok(r.read(&SOURCE).await?.is_loading()) })
    });

static REQUEST_COUNT: AtomicUsize = AtomicUsize::new(0);
static RELEASE_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static CONTROLLED_SOURCE: FutureProvider<u32, ()> =
    FutureProvider::new("runtime-controlled-source", |_| {
        let request = REQUEST_COUNT.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            RELEASE_REQUEST.wait().await;
            if request == 3 {
                Err(())
            } else {
                Ok(request as u32 * 10)
            }
        })
    });
static CONTROLLED_DERIVED: Provider<AsyncValue<u32, ()>> =
    Provider::try_new("runtime-controlled-derived", |r| {
        Ok(r.watch(&CONTROLLED_SOURCE)?.map(|value| value * 2))
    });
static CONTROLLED_VIEW: Consumer<AsyncValue<u32, ()>> =
    Consumer::new("runtime-controlled-view", |r| r.watch(&CONTROLLED_DERIVED));

struct OneItemStream(bool);

impl Stream for OneItemStream {
    type Item = Result<u32, ContainerError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.0 {
            Poll::Ready(None)
        } else {
            self.0 = true;
            Poll::Ready(Some(Ok(23)))
        }
    }
}

static EVENTS: StreamProvider<u32, ContainerError> =
    StreamProvider::new("runtime-events", |_| Box::pin(OneItemStream(false)));

static DISPOSED: AtomicUsize = AtomicUsize::new(0);
static EPHEMERAL: Provider<u32> = Provider::try_new("runtime-ephemeral", |r| {
    r.on_dispose(|| {
        DISPOSED.fetch_add(1, Ordering::SeqCst);
    });
    Ok(9)
})
.auto_dispose();

fn drive_until_ready<R, F>(mut runtime: Pin<&mut R>, future: F) -> F::Output
where
    R: Future,
    F: Future,
{
    let mut future = core::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());

    for _ in 0..128 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }

        let _ = runtime.as_mut().poll(&mut cx);

        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }

    panic!("client future did not complete while the runtime was polled");
}

fn poll_runtime<R>(mut runtime: Pin<&mut R>, polls: usize)
where
    R: Future,
{
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..polls {
        let _ = runtime.as_mut().poll(&mut cx);
    }
}

fn drive_until_render_count<R, C, V>(
    mut runtime: Pin<&mut R>,
    mut consumer: Pin<&mut C>,
    rendered: &std::rc::Rc<std::cell::RefCell<Vec<V>>>,
    count: usize,
) -> Vec<V>
where
    R: Future,
    C: Future<Output = Result<(), ContainerError>>,
    V: Clone,
{
    let mut cx = Context::from_waker(Waker::noop());

    for _ in 0..128 {
        if let Poll::Ready(result) = consumer.as_mut().poll(&mut cx) {
            panic!("consumer stopped unexpectedly: {result:?}");
        }

        let _ = runtime.as_mut().poll(&mut cx);

        if let Poll::Ready(result) = consumer.as_mut().poll(&mut cx) {
            panic!("consumer stopped unexpectedly: {result:?}");
        }

        let current = rendered.borrow().clone();
        if current.len() >= count {
            return current;
        }
    }

    panic!("consumer did not render {count} states while the runtime was polled");
}

async fn increment(state: StateHandle<2>) -> Result<(), ContainerError> {
    state
        .with_notifier(&COUNTER, |notifier, ctx| notifier.increment(ctx))
        .await?;
    Ok(())
}

fn drive_three<R, F>(mut runtime: Pin<&mut R>, first: F, second: F, third: F) -> [F::Output; 3]
where
    R: Future,
    F: Future,
{
    let mut first = core::pin::pin!(first);
    let mut second = core::pin::pin!(second);
    let mut third = core::pin::pin!(third);
    let mut results = [None, None, None];
    let mut cx = Context::from_waker(Waker::noop());

    for _ in 0..128 {
        if results[0].is_none() {
            results[0] = match first.as_mut().poll(&mut cx) {
                Poll::Ready(value) => Some(value),
                Poll::Pending => None,
            };
        }
        if results[1].is_none() {
            results[1] = match second.as_mut().poll(&mut cx) {
                Poll::Ready(value) => Some(value),
                Poll::Pending => None,
            };
        }
        if results[2].is_none() {
            results[2] = match third.as_mut().poll(&mut cx) {
                Poll::Ready(value) => Some(value),
                Poll::Pending => None,
            };
        }

        let _ = runtime.as_mut().poll(&mut cx);

        if results.iter().all(Option::is_some) {
            return results.map(Option::unwrap);
        }
    }

    panic!("concurrent client commands did not complete while runtime was polled");
}

#[test]
fn embassy_actor_updates_subscribers_and_drives_async_jobs() {
    embassy_time::MockDriver::get().reset();
    DISPOSED.store(0, Ordering::SeqCst);

    let state = BUS.handle();
    let mut runtime = core::pin::pin!(BUS.run_with_config(
        ProviderContainer::new(),
        RuntimeConfig {
            command_budget: 1,
            refresh_budget: 16,
            maintenance_ms: 1_000_000,
        },
        |_| {},
    ));

    let mut subscription = drive_until_ready(runtime.as_mut(), state.subscribe(&QUADRUPLE))
        .expect("subscribe should be processed by the actor");
    assert_eq!(
        drive_until_ready(runtime.as_mut(), subscription.changed()),
        0
    );

    drive_until_ready(runtime.as_mut(), increment(state)).expect("increment command succeeds");
    assert_eq!(
        drive_until_ready(runtime.as_mut(), subscription.changed()),
        4
    );

    // Queue more requests than the channel can hold before polling the actor.
    // With command_budget=1 this checks backpressure and that all requests execute.
    let results = drive_three(
        runtime.as_mut(),
        increment(state),
        increment(state),
        increment(state),
    );
    assert!(results.into_iter().all(|result| result.is_ok()));
    assert_eq!(
        drive_until_ready(runtime.as_mut(), state.read(&COUNTER)),
        Ok(4)
    );
    assert_eq!(subscription.try_changed(), Some(16));

    // SNAPSHOT's Future uses AsyncRef::read to mount SOURCE while it is polling.
    // The runtime must wake itself to process that newly installed job.
    assert_eq!(
        drive_until_ready(runtime.as_mut(), state.read(&SNAPSHOT)),
        Ok(AsyncValue::Loading),
    );
    poll_runtime(runtime.as_mut(), 8);
    assert_eq!(
        drive_until_ready(runtime.as_mut(), state.read(&SNAPSHOT)),
        Ok(AsyncValue::Data(true)),
    );
    assert_eq!(
        drive_until_ready(runtime.as_mut(), state.read(&SOURCE)),
        Ok(AsyncValue::Data(7)),
    );

    let mut stream_subscription = drive_until_ready(runtime.as_mut(), state.subscribe(&EVENTS))
        .expect("stream subscribe succeeds");
    assert_eq!(
        drive_until_ready(runtime.as_mut(), stream_subscription.changed()),
        AsyncValue::Data(23),
    );
    poll_runtime(runtime.as_mut(), 2);

    // Drop releases the RAII lease; maintenance wakes the actor so AutoDispose
    // runs without a client-side flush or unsubscribe call.
    let mut ephemeral = drive_until_ready(runtime.as_mut(), state.subscribe(&EPHEMERAL))
        .expect("ephemeral subscribe succeeds");
    assert_eq!(drive_until_ready(runtime.as_mut(), ephemeral.changed()), 9);
    drop(ephemeral);
    poll_runtime(runtime.as_mut(), 2);
    assert_eq!(DISPOSED.load(Ordering::SeqCst), 1);

    // Consumer observes an indirect dependency chain. Only the final view is
    // subscribed, so SOURCE -> DERIVED -> VIEW must propagate through the actor.
    REQUEST_COUNT.store(0, Ordering::SeqCst);
    let runtime_ref = BUS.ref_();
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let render_log = rendered.clone();
    let mut consumer = core::pin::pin!(CONTROLLED_VIEW.run(runtime_ref, move |state| {
        render_log.borrow_mut().push(state);
    }));

    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 1);
    assert_eq!(states[0], AsyncValue::Loading);

    // `read_future` waits for the current generation while the Consumer remains
    // subscribed to the derived view; neither task flushes or polls the container.
    let read_result = {
        let mut read_future = core::pin::pin!(runtime_ref.read_future(&CONTROLLED_SOURCE));
        let mut cx = Context::from_waker(Waker::noop());
        let mut result = None;

        for round in 0..128 {
            assert!(matches!(consumer.as_mut().poll(&mut cx), Poll::Pending));
            assert!(matches!(read_future.as_mut().poll(&mut cx), Poll::Pending));

            let _ = runtime.as_mut().poll(&mut cx);

            if let Poll::Ready(output) = read_future.as_mut().poll(&mut cx) {
                result = Some(output);
                break;
            }

            if round == 1 {
                // The read has consumed the initial Loading state and is now
                // waiting for the FutureProvider's result.
                RELEASE_REQUEST.signal(());
            }
        }

        result.expect("read_future did not finish after the provider was released")
    };
    assert_eq!(read_result, Ok(Ok(10)));

    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 2);
    assert_eq!(states[1], AsyncValue::Data(20));

    assert_eq!(
        drive_until_ready(runtime.as_mut(), runtime_ref.invalidate(&CONTROLLED_SOURCE)),
        Ok(true),
    );
    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 3);
    assert_eq!(states[2], AsyncValue::Refreshing(Ok(20)));

    RELEASE_REQUEST.signal(());
    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 4);
    assert_eq!(states[3], AsyncValue::Data(40));

    assert_eq!(
        drive_until_ready(runtime.as_mut(), runtime_ref.invalidate(&CONTROLLED_SOURCE)),
        Ok(true),
    );
    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 5);
    assert_eq!(states[4], AsyncValue::Refreshing(Ok(40)));

    RELEASE_REQUEST.signal(());
    let states = drive_until_render_count(runtime.as_mut(), consumer.as_mut(), &rendered, 6);
    assert_eq!(states[5], AsyncValue::Error(()));
}
