use core::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};
use std::{cell::RefCell, rc::Rc};

use statecraft_core::prelude::*;

#[state_provider]
fn battery_mv() -> u16 {
    3700
}

#[state_provider]
fn usb_vbus() -> bool {
    false
}

#[state_provider]
fn max_rpm() -> u16 {
    3000
}

pub struct BuzzerDevice;

#[notifier(provider = BUZZER)]
impl BuzzerDevice {
    fn build(&self) -> u32 {
        0
    }

    pub fn beep(&self, ctx: &mut NotifierContext<Self>) {
        ctx.update(|count| *count += 1);
    }
}

pub struct MotorDevice;

#[notifier(provider = MOTOR)]
impl MotorDevice {
    fn build(&self) -> u16 {
        0
    }

    pub fn set_target_rpm(&self, ctx: &mut NotifierContext<Self>, target: u16) -> u16 {
        let cap = ctx.read(&MAX_RPM);
        let clamped = target.min(cap);
        if target > cap {
            // Cross-notifier call using unified `ctx.read(OTHER.notifier())`!
            ctx.read(BUZZER.notifier()).beep();
        }
        ctx.set(clamped);
        clamped
    }

    pub fn emergency_stop(&self, ctx: &mut NotifierContext<Self>) {
        ctx.set(0);
    }
}

#[provider]
fn safety_interlock(ref_: &mut Ref) -> bool {
    ref_.watch(&USB_VBUS) || ref_.watch(&BATTERY_MV) < 3200
}

#[provider(auto_dispose)]
fn diagnostic_status(ref_: &mut Ref) -> &'static str {
    let rpm = ref_.watch(&MOTOR);
    let locked = ref_.watch(&SAFETY_INTERLOCK);
    if locked {
        "INTERLOCKED"
    } else if rpm >= 2500 {
        "HIGH_RPM"
    } else {
        "NORMAL"
    }
}

/// Hardware device driver implemented as a stateful `Consumer`.
/// Does not know about any global container/scope; only uses `ConsumerRef`.
struct MotorPwmConsumer {
    applied_duty: u16,
    update_count: usize,
}

impl MotorPwmConsumer {
    const fn new() -> Self {
        Self {
            applied_duty: 0,
            update_count: 0,
        }
    }
}

impl Consumer for MotorPwmConsumer {
    fn update(&mut self, ref_: &mut ConsumerRef<'_>) {
        self.update_count += 1;
        let locked = ref_.watch(&SAFETY_INTERLOCK);
        let rpm = ref_.watch(&MOTOR);
        self.applied_duty = if locked { 0 } else { rpm };
    }
}

#[test]
fn consumer_and_closure_consumer_auto_update_and_auto_dispose_on_drop() {
    let scope = ProviderScope::new();
    let ref_ = scope.scope_ref();

    let pwm_consumer: ConsumerHandle<'_, MotorPwmConsumer> = ref_.mount(MotorPwmConsumer::new());
    assert_eq!(pwm_consumer.with(|d| (d.applied_duty, d.update_count)), (0, 1));

    let oled_log = Rc::new(RefCell::new(Vec::new()));
    let oled_log_cb = Rc::clone(&oled_log);
    let diag_consumer = scope.consumer(move |cref| {
        let status = cref.watch(&DIAGNOSTIC_STATUS);
        oled_log_cb.borrow_mut().push(status);
    });

    assert!(scope.exists(&DIAGNOSTIC_STATUS));
    assert_eq!(*oled_log.borrow(), vec!["NORMAL"]);

    // Request 4000 RPM -> clamped to 3000, triggers cross-notifier `BUZZER.notifier().beep()`,
    // updates `MotorPwmConsumer` AND `diag_consumer` automatically!
    let applied = ref_.read(MOTOR.notifier()).set_target_rpm(4000);
    assert_eq!(applied, 3000);
    assert_eq!(ref_.read(&BUZZER), 1);
    assert_eq!(pwm_consumer.with(|d| d.applied_duty), 3000);
    assert_eq!(*oled_log.borrow(), vec!["NORMAL", "HIGH_RPM"]);

    // Plugging in USB triggers safety interlock -> PWM duty immediately drops to 0!
    ref_.set(&USB_VBUS, true);
    assert_eq!(pwm_consumer.with(|d| d.applied_duty), 0);
    assert_eq!(
        *oled_log.borrow(),
        vec!["NORMAL", "HIGH_RPM", "INTERLOCKED"]
    );

    // Dropping `diag_consumer` automatically unsubscribes and auto-disposes `DIAGNOSTIC_STATUS`!
    drop(diag_consumer);
    assert!(!scope.exists(&DIAGNOSTIC_STATUS));
}

mod bare_metal_app {
    use statecraft_core::prelude::*;

    // Private root scope + exported `pub static REF: ScopeRef<'static>` for other files/modules!
    static SCOPE: StaticProviderScope = StaticProviderScope::new();
    pub static REF: ScopeRef<'static> = SCOPE.scope_ref();

    pub fn setup_overrides() {
        SCOPE.override_providers([super::BATTERY_MV.override_with_value(3800)]);
    }
}

mod uart_service_file {
    // Separate module/file imports `REF` directly without holding any `ref_` struct property!
    use super::{BATTERY_MV, MOTOR, bare_metal_app::REF};

    pub struct UartService;

    impl UartService {
        pub fn on_speed_command(&self, rpm: u16) -> u16 {
            REF.read(MOTOR.notifier()).set_target_rpm(rpm)
        }

        pub fn on_battery_packet(&self, mv: u16) {
            REF.set(&BATTERY_MV, mv);
        }
    }
}

#[test]
fn static_scope_ref_can_be_imported_across_modules_and_supports_reentrant_listeners() {
    use bare_metal_app::REF;

    bare_metal_app::setup_overrides();
    let pwm_consumer = REF.mount(MotorPwmConsumer::new());
    let uart = uart_service_file::UartService;

    // Re-entrant listener: when safety interlock activates, immediately stop the motor via imported `REF`!
    let _guard_sub = REF.listen(&SAFETY_INTERLOCK, |_prev, &locked| {
        if locked {
            REF.read(MOTOR.notifier()).emergency_stop();
        }
    });

    assert_eq!(uart.on_speed_command(2000), 2000);
    assert_eq!(pwm_consumer.with(|d| d.applied_duty), 2000);

    // Battery drops to 3000mV (< 3200mV) -> triggers `SAFETY_INTERLOCK` -> listener calls
    // `REF.read(MOTOR.notifier()).emergency_stop()` WITHOUT any `RefCell` borrow panic!
    uart.on_battery_packet(3000);
    assert_eq!(REF.read(&MOTOR), 0);
    assert_eq!(pwm_consumer.with(|d| d.applied_duty), 0);
}

#[test]
fn consumer_diamond_dependency_rebuilds_glitch_free_once_per_mutation() {
    static ROOT: StateProvider<i32> = StateProvider::value("c_root", || 1);
    static LEFT: Provider<i32> = Provider::new("c_left", |r| r.watch(&ROOT) * 10);
    static RIGHT: Provider<i32> = Provider::new("c_right", |r| r.watch(&ROOT) * 100);

    static CONSUMER_RUNS: AtomicUsize = AtomicUsize::new(0);
    CONSUMER_RUNS.store(0, Ordering::SeqCst);

    let scope = ProviderScope::new();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let observed_cb = Rc::clone(&observed);

    let _consumer = scope.consumer(move |cref| {
        CONSUMER_RUNS.fetch_add(1, Ordering::SeqCst);
        let sum = cref.watch(&LEFT) + cref.watch(&RIGHT);
        observed_cb.borrow_mut().push(sum);
    });

    assert_eq!(CONSUMER_RUNS.load(Ordering::SeqCst), 1);
    assert_eq!(*observed.borrow(), vec![110]);

    scope.set(&ROOT, 2);
    assert_eq!(CONSUMER_RUNS.load(Ordering::SeqCst), 2);
    assert_eq!(*observed.borrow(), vec![110, 220]);
}

#[test]
fn scope_ref_reads_future_target_without_blocking_mutations() {
    #[state_provider]
    fn ch() -> u16 {
        4
    }

    #[future_provider]
    fn async_reading(ref_: &mut Ref) -> BoxFuture<Result<u16, &'static str>> {
        let c = ref_.watch(&CH);
        Box::pin(async move { Ok(c * 25) })
    }

    fn noop_waker() -> Waker {
        unsafe fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(core::ptr::null(), &VTABLE)
        }
        unsafe fn wake(_: *const ()) {}
        unsafe fn drop(_: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, drop);
        unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) }
    }

    let scope = ProviderScope::new();
    let ref_ = scope.scope_ref();

    let mut fut = ref_.read(ASYNC_READING.future());
    // While `fut` exists, `ref_` can still inspect or mutate state because borrow is per-poll!
    assert_eq!(ref_.read(&CH), 4);

    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(Ok(100)));
}


#[test]
fn async_and_stream_providers_auto_update_consumers_without_step_async() {
    #[state_provider]
    fn scale_factor() -> u32 {
        10
    }

    #[future_provider]
    fn scaled_offset(ref_: &mut Ref) -> BoxFuture<Result<u32, &'static str>> {
        let scale = ref_.watch(&SCALE_FACTOR);
        Box::pin(async move { Ok(scale * 5) })
    }

    #[stream_provider(auto_dispose)]
    async fn burst_packets(emitter: StreamEmitter<u32>) {
        for pkt in [10, 25, 40] {
            emitter.emit_data(pkt).await;
        }
    }

    let scope = ProviderScope::new();

    // 1. Reading an immediately-ready FutureProvider resolves automatically without `step_async`!
    assert_eq!(scope.read(&SCALED_OFFSET), AsyncValue::Data(50));

    // 2. Mounting a Consumer on a StreamProvider delivers every emitted item (10 -> 25 -> 40)
    //    automatically without calling `step_async`!
    let stream_log = Rc::new(RefCell::new(Vec::new()));
    let stream_log_cb = Rc::clone(&stream_log);
    let stream_consumer = scope.consumer(move |cref| {
        if let Some(&pkt) = cref.watch(&BURST_PACKETS).value() {
            stream_log_cb.borrow_mut().push(pkt);
        }
    });
    assert_eq!(*stream_log.borrow(), vec![10, 25, 40]);

    // 3. Changing upstream `SCALE_FACTOR` automatically rebuilds `SCALED_OFFSET` and updates its Consumer!
    let offset_log = Rc::new(RefCell::new(Vec::new()));
    let offset_log_cb = Rc::clone(&offset_log);
    let _offset_consumer = scope.consumer(move |cref| {
        if let Some(&v) = cref.watch(&SCALED_OFFSET).value() {
            offset_log_cb.borrow_mut().push(v);
        }
    });
    assert_eq!(*offset_log.borrow(), vec![50]);

    scope.set(&SCALE_FACTOR, 20);
    assert_eq!(*offset_log.borrow(), vec![50, 100]);

    drop(stream_consumer);
    assert!(!scope.exists(&BURST_PACKETS));
}

#[test]
fn background_run_loop_sleeps_until_spawn_or_hardware_waker_and_updates_consumers() {
    use core::sync::atomic::AtomicBool;

    static RUNNER_WOKE: AtomicBool = AtomicBool::new(false);
    static RESOLVE_WOKE: AtomicBool = AtomicBool::new(false);

    fn flag_waker(flag: &'static AtomicBool) -> Waker {
        unsafe fn clone(ptr: *const ()) -> RawWaker {
            RawWaker::new(ptr, &VTABLE)
        }
        unsafe fn wake(ptr: *const ()) {
            let atom = unsafe { &*(ptr as *const AtomicBool) };
            atom.store(true, Ordering::SeqCst);
        }
        unsafe fn drop(_: *const ()) {}

        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, drop);
        unsafe { Waker::from_raw(RawWaker::new(flag as *const _ as *const (), &VTABLE)) }
    }

    struct IrqSlot {
        ready_val: Option<u16>,
        waker: Option<Waker>,
    }

    struct IrqFuture(Rc<RefCell<IrqSlot>>);

    impl Future for IrqFuture {
        type Output = Result<u16, &'static str>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut slot = self.0.borrow_mut();
            if let Some(v) = slot.ready_val.take() {
                Poll::Ready(Ok(v))
            } else {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    type SharedIrqSlot = Rc<RefCell<IrqSlot>>;
    std::thread_local! {
        static TL_IRQ: RefCell<Option<SharedIrqSlot>> = const { RefCell::new(None) };
    }

    let irq_slot: SharedIrqSlot = Rc::new(RefCell::new(IrqSlot {
        ready_val: None,
        waker: None,
    }));
    TL_IRQ.with(|s| *s.borrow_mut() = Some(Rc::clone(&irq_slot)));

    static DMA_ADC: FutureProvider<u16, &'static str> = FutureProvider::new("dma_adc", |_ref| {
        let slot = TL_IRQ.with(|s| s.borrow().as_ref().unwrap().clone());
        Box::pin(IrqFuture(slot))
    });

    let scope = ProviderScope::new();
    let ref_ = scope.scope_ref();

    // 1. Start `ref_.run()` (simulating `#[embassy_executor::task] async fn runner() { REF.run().await }`).
    //    With 0 active tasks, it immediately sleeps (`Poll::Pending`).
    let mut runner = ref_.run();
    let runner_waker = flag_waker(&RUNNER_WOKE);
    let mut runner_cx = Context::from_waker(&runner_waker);

    RUNNER_WOKE.store(false, Ordering::SeqCst);
    assert_eq!(Pin::new(&mut runner).poll(&mut runner_cx), Poll::Pending);
    assert!(!RUNNER_WOKE.load(Ordering::SeqCst));

    // 2. Mount a Consumer watching `DMA_ADC` -> spawning `DMA_ADC` AUTOMATICALLY wakes `runner`!
    let display = Rc::new(RefCell::new(Vec::new()));
    let display_cb = Rc::clone(&display);
    let _consumer = ref_.consumer(move |cref| {
        display_cb.borrow_mut().push(cref.watch(&DMA_ADC));
    });
    assert_eq!(*display.borrow(), vec![AsyncValue::Loading]);
    assert!(RUNNER_WOKE.load(Ordering::SeqCst));

    // Also start an independent `ref_.read(DMA_ADC.future())` waiter task alongside `runner`!
    let mut waiter = ref_.read(DMA_ADC.future());
    let waiter_waker = flag_waker(&RESOLVE_WOKE);
    let mut waiter_cx = Context::from_waker(&waiter_waker);
    RESOLVE_WOKE.store(false, Ordering::SeqCst);
    assert_eq!(Pin::new(&mut waiter).poll(&mut waiter_cx), Poll::Pending);

    // 3. Executor polls woken `runner` -> `IrqFuture` is still waiting on DMA, so `runner` sleeps again.
    RUNNER_WOKE.store(false, Ordering::SeqCst);
    assert_eq!(Pin::new(&mut runner).poll(&mut runner_cx), Poll::Pending);
    assert!(!RUNNER_WOKE.load(Ordering::SeqCst));

    // 4. Hardware DMA interrupt completes and wakes the registered waker!
    {
        let mut slot = irq_slot.borrow_mut();
        slot.ready_val = Some(4095);
        slot.waker.take().unwrap().wake();
    }
    assert!(RUNNER_WOKE.load(Ordering::SeqCst));

    // 5. Executor polls `runner` -> commits `Data(4095)`, automatically updates `Consumer` AND wakes `waiter`!
    assert_eq!(Pin::new(&mut runner).poll(&mut runner_cx), Poll::Pending);
    assert_eq!(
        *display.borrow(),
        vec![AsyncValue::Loading, AsyncValue::Data(4095)]
    );
    assert!(RESOLVE_WOKE.load(Ordering::SeqCst));
    assert_eq!(
        Pin::new(&mut waiter).poll(&mut waiter_cx),
        Poll::Ready(Ok(4095))
    );
}
