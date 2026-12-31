use core::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};
use std::{cell::RefCell, rc::Rc};

use statecraft_core::prelude::*;

static DRIVER_WOKE: AtomicBool = AtomicBool::new(false);

fn test_waker() -> Waker {
    unsafe fn clone(_: *const ()) -> RawWaker {
        RawWaker::new(core::ptr::null(), &VTABLE)
    }
    unsafe fn wake(_: *const ()) {
        DRIVER_WOKE.store(true, Ordering::SeqCst);
    }
    unsafe fn wake_by_ref(_: *const ()) {
        DRIVER_WOKE.store(true, Ordering::SeqCst);
    }
    unsafe fn drop(_: *const ()) {}

    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);
    unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) }
}

// --- 1. FutureProvider + cancellation on dependency rebuild ---

static DROPPED_FUTURES: AtomicUsize = AtomicUsize::new(0);

struct DropCounter;
impl Drop for DropCounter {
    fn drop(&mut self) {
        DROPPED_FUTURES.fetch_add(1, Ordering::SeqCst);
    }
}

struct GateState<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

struct GatedFuture<T> {
    gate: Rc<RefCell<GateState<T>>>,
    _drop_guard: DropCounter,
}

impl<T> Future for GatedFuture<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut g = self.gate.borrow_mut();
        if let Some(val) = g.value.take() {
            Poll::Ready(val)
        } else {
            g.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

#[state_provider]
fn sensor_channel() -> u8 {
    1
}

#[future_provider]
fn calibrated_sensor(ref_: &mut Ref) -> BoxFuture<Result<u16, &'static str>> {
    let ch = ref_.watch(&SENSOR_CHANNEL);
    Box::pin(async move {
        if ch == 0 {
            Err("invalid channel 0")
        } else {
            Ok(u16::from(ch) * 100)
        }
    })
}

#[provider]
fn formatted_sensor(ref_: &mut Ref) -> &'static str {
    ref_.watch_ref(&CALIBRATED_SENSOR).when(
        |&val| if val >= 200 { "HIGH" } else { "NORMAL" },
        |_err| "FAULT",
        || "LOADING",
    )
}

#[test]
fn future_provider_propagates_loading_data_and_error_to_derived_providers() {
    let mut container = ProviderContainer::new();

    // Initially Loading before driving async tasks.
    assert_eq!(container.read(&CALIBRATED_SENSOR), AsyncValue::Loading);
    assert_eq!(container.read(&FORMATTED_SENSOR), "LOADING");
    assert!(container.has_active_async_tasks());

    // Step async driver once -> resolves channel 1 (100 -> "NORMAL").
    assert_eq!(container.step_async(), 1);
    assert!(!container.has_active_async_tasks());
    assert_eq!(container.read(&CALIBRATED_SENSOR), AsyncValue::Data(100));
    assert_eq!(container.read(&FORMATTED_SENSOR), "NORMAL");

    // Changing upstream `SENSOR_CHANNEL` resets to Loading and spawns new future.
    container.set(&SENSOR_CHANNEL, 3);
    assert_eq!(container.read(&FORMATTED_SENSOR), "LOADING");
    container.step_async();
    assert_eq!(container.read(&CALIBRATED_SENSOR), AsyncValue::Data(300));
    assert_eq!(container.read(&FORMATTED_SENSOR), "HIGH");

    // Fault case: channel 0 -> Error("invalid channel 0") -> "FAULT".
    container.set(&SENSOR_CHANNEL, 0);
    let waker = test_waker();
    let mut cx = Context::from_waker(&waker);
    {
        let mut resolve_fut = container.read(CALIBRATED_SENSOR.future());
        assert_eq!(
            Pin::new(&mut resolve_fut).poll(&mut cx),
            Poll::Ready(Err("invalid channel 0"))
        );
    }
    assert_eq!(container.read(&FORMATTED_SENSOR), "FAULT");
}

#[test]
fn gated_future_suspends_drive_once_and_cancels_cleanly_on_invalidate() {
    DROPPED_FUTURES.store(0, Ordering::SeqCst);
    DRIVER_WOKE.store(false, Ordering::SeqCst);

    type TestGate = Rc<RefCell<GateState<Result<u32, &'static str>>>>;
    let gate: TestGate = Rc::new(RefCell::new(GateState {
        value: None,
        waker: None,
    }));

    std::thread_local! {
        static TL_GATE: RefCell<Option<TestGate>> = const { RefCell::new(None) };
    }
    TL_GATE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&gate)));

    static HARDWARE_INIT: FutureProvider<u32, &'static str> =
        FutureProvider::new("hardware_init", |_ref| {
            let g = TL_GATE.with(|slot| slot.borrow().as_ref().unwrap().clone());
            Box::pin(GatedFuture {
                gate: g,
                _drop_guard: DropCounter,
            })
        })
        .auto_dispose();

    let mut container = ProviderContainer::new();
    let sub = container.listen(&HARDWARE_INIT, |_, _| {});
    assert_eq!(container.read(&HARDWARE_INIT), AsyncValue::Loading);

    let waker = test_waker();
    let mut cx = Context::from_waker(&waker);

    // `drive_once()` returns Pending because hardware has not responded yet (MCU can sleep in WFI).
    {
        let mut drive = container.drive_once();
        assert_eq!(Pin::new(&mut drive).poll(&mut cx), Poll::Pending);
    }
    assert!(!DRIVER_WOKE.load(Ordering::SeqCst));

    // Simulate hardware interrupt completing the measurement and waking the executor!
    {
        let mut g = gate.borrow_mut();
        g.value = Some(Ok(4095));
        g.waker.take().unwrap().wake();
    }
    assert!(DRIVER_WOKE.load(Ordering::SeqCst));

    // Next `drive_once()` poll completes and updates state to Data(4095)!
    {
        let mut drive = container.drive_once();
        assert_eq!(Pin::new(&mut drive).poll(&mut cx), Poll::Ready(1));
    }
    assert_eq!(container.read(&HARDWARE_INIT), AsyncValue::Data(4095));
    assert_eq!(DROPPED_FUTURES.load(Ordering::SeqCst), 1);

    // Refresh starts a second in-flight future; unsubscribing auto-disposes and immediately cancels/drops it!
    let _ = container.refresh(&HARDWARE_INIT);
    assert_eq!(container.active_async_task_count(), 1);
    container.unsubscribe(&sub);
    assert_eq!(container.active_async_task_count(), 0);
    assert_eq!(DROPPED_FUTURES.load(Ordering::SeqCst), 2);
}

// --- 2. AsyncNotifierProvider (`#[async_notifier]`) ---

pub struct ImuCalibration {
    pub base_bias: i16,
}

#[async_notifier]
impl ImuCalibration {
    async fn build(&self) -> Result<i16, &'static str> {
        Ok(self.base_bias + 5)
    }

    pub fn recalibrate(&self, ctx: &mut AsyncNotifierContext<Self>, delta: i16) {
        let base = self.base_bias;
        ctx.reload_with(async move {
            if delta.abs() > 1000 {
                Err("calibration out of range")
            } else {
                Ok(base + delta)
            }
        });
    }

    pub fn force_offset(&self, ctx: &mut AsyncNotifierContext<Self>, manual: i16) {
        ctx.set_data(manual);
    }
}

static IMU_CALIB: AsyncNotifierProvider<ImuCalibration> =
    AsyncNotifierProvider::new("imu_calib", ImuCalibration { base_bias: 10 });

#[test]
fn async_notifier_supports_async_build_reload_and_immediate_mutations() {
    let mut container = ProviderContainer::new();
    let history = Rc::new(RefCell::new(Vec::new()));
    let history_cb = Rc::clone(&history);

    container.listen_with_options(
        &IMU_CALIB,
        move |_prev, next| history_cb.borrow_mut().push(next.clone()),
        true,
    );

    container.step_async();
    assert_eq!(container.read(&IMU_CALIB), AsyncValue::Data(15));

    // Async recalibration transitions Data(15) -> Loading -> Data(30)
    container.read(IMU_CALIB.notifier()).recalibrate(20);
    assert_eq!(container.read(&IMU_CALIB), AsyncValue::Loading);
    container.step_async();
    assert_eq!(container.read(&IMU_CALIB), AsyncValue::Data(30));

    // Out-of-range recalibration transitions to Error
    container.read(IMU_CALIB.notifier()).recalibrate(5000);
    container.step_async();
    assert_eq!(
        container.read(&IMU_CALIB),
        AsyncValue::Error("calibration out of range")
    );

    // Immediate override via action method
    container.read(IMU_CALIB.notifier()).force_offset(0);
    assert_eq!(container.read(&IMU_CALIB), AsyncValue::Data(0));

    assert_eq!(
        *history.borrow(),
        vec![
            AsyncValue::Loading,
            AsyncValue::Data(15),
            AsyncValue::Loading,
            AsyncValue::Data(30),
            AsyncValue::Loading,
            AsyncValue::Error("calibration out of range"),
            AsyncValue::Data(0),
        ]
    );
}

// --- 3. StreamProvider (`#[stream_provider]`) ---

#[stream_provider(auto_dispose)]
async fn encoder_ticks(emitter: StreamEmitter<u32>) {
    for tick in [10, 25, 40] {
        emitter.emit_data(tick).await;
    }
}

#[stream_provider(auto_dispose)]
async fn infinite_heartbeat(emitter: StreamEmitter<u64>) {
    let mut seq = 1u64;
    loop {
        emitter.emit_data(seq).await;
        seq += 1;
    }
}

#[test]
fn stream_provider_delivers_all_emitted_items_and_cancels_infinite_streams_on_dispose() {
    let mut container = ProviderContainer::new();
    let received = Rc::new(RefCell::new(Vec::new()));
    let received_cb = Rc::clone(&received);

    let sub = container.listen(&ENCODER_TICKS, move |_prev, next| {
        if let Some(&v) = next.value() {
            received_cb.borrow_mut().push(v);
        }
    });

    container.step_async();
    assert_eq!(*received.borrow(), vec![10, 25, 40]);
    assert!(!container.has_active_async_tasks());
    container.unsubscribe(&sub);

    // Infinite stream respects per-poll budget without hanging, and stops immediately on unsubscribe!
    let hb_sub = container.listen(&INFINITE_HEARTBEAT, |_, _| {});
    assert_eq!(container.active_async_task_count(), 1);

    let waker = test_waker();
    let mut cx = Context::from_waker(&waker);
    let progressed = container.poll_async(&mut cx);
    assert!(progressed > 0);
    assert!(container.read(&INFINITE_HEARTBEAT).has_value());

    // Unsubscribing from auto_dispose stream immediately drops the infinite stream task!
    container.unsubscribe(&hb_sub);
    assert_eq!(container.active_async_task_count(), 0);
    assert!(!container.exists(&INFINITE_HEARTBEAT));
}

// --- 4. StreamNotifierProvider / Async Stream Notifier (`#[stream_notifier]`) ---

pub struct UartTelemetryNotifier;

#[stream_notifier(provider = UART_TELEMETRY)]
impl UartTelemetryNotifier {
    async fn build(&self, emitter: StreamEmitter<u16>) {
        emitter.emit_data(100).await;
        emitter.emit_data(110).await;
    }

    pub fn inject_packet(&self, ctx: &mut StreamNotifierContext<Self>, packet: u16) {
        ctx.set_data(packet);
    }

    pub fn pause(&self, ctx: &mut StreamNotifierContext<Self>) {
        ctx.stop_stream();
    }

    pub fn switch_baud_stream(&self, ctx: &mut StreamNotifierContext<Self>, base: u16) {
        ctx.replace_with_emitter(true, move |emitter| async move {
            emitter.emit_data(base + 1).await;
            emitter.emit_data(base + 2).await;
        });
    }
}

#[test]
fn stream_notifier_combines_continuous_stream_with_imperative_controls() {
    let mut container = ProviderContainer::new();
    let values = Rc::new(RefCell::new(Vec::new()));
    let values_cb = Rc::clone(&values);

    let _sub = container.listen(&UART_TELEMETRY, move |_prev, next| {
        values_cb.borrow_mut().push(next.clone());
    });

    // Step initial stream -> receives 100, 110.
    container.step_async();
    assert_eq!(container.read(&UART_TELEMETRY), AsyncValue::Data(110));

    // Imperatively inject a packet.
    container.read(UART_TELEMETRY.notifier()).inject_packet(999);
    assert_eq!(container.read(&UART_TELEMETRY), AsyncValue::Data(999));

    // Dynamically switch to a new stream at runtime (`Loading` -> `501` -> `502`).
    container
        .read(UART_TELEMETRY.notifier())
        .switch_baud_stream(500);
    assert_eq!(container.read(&UART_TELEMETRY), AsyncValue::Loading);
    assert_eq!(container.active_async_task_count(), 1);

    // Pause before stepping: cancels the stream while keeping state as-is!
    container.read(UART_TELEMETRY.notifier()).pause();
    assert_eq!(container.active_async_task_count(), 0);
    assert_eq!(container.step_async(), 0);

    // Switch again and let it run to completion!
    container
        .read(UART_TELEMETRY.notifier())
        .switch_baud_stream(500);
    container.step_async();
    assert_eq!(container.read(&UART_TELEMETRY), AsyncValue::Data(502));

    assert_eq!(
        *values.borrow(),
        vec![
            AsyncValue::Data(100),
            AsyncValue::Data(110),
            AsyncValue::Data(999),
            AsyncValue::Loading,
            AsyncValue::Data(501),
            AsyncValue::Data(502),
        ]
    );
}
