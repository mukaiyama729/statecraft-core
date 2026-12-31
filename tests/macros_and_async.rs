use core::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

use statecraft_core::prelude::*;

#[state_provider]
fn usb_connected() -> bool {
    false
}

#[state_provider]
fn max_rpm() -> u16 {
    3000
}

pub struct MotorController;

#[notifier(provider = MOTOR)]
impl MotorController {
    fn build(&self) -> u16 {
        0
    }

    pub fn set_target_rpm(&self, ctx: &mut NotifierContext<Self>, target: u16) -> u16 {
        let cap = ctx.read(&MAX_RPM);
        let clamped = target.min(cap);
        ctx.set(clamped);
        clamped
    }

    pub fn emergency_stop(&self, ctx: &mut NotifierContext<Self>) {
        ctx.set(0);
    }
}

#[provider(auto_dispose)]
fn motor_warning(ref_: &mut Ref) -> &'static str {
    let rpm = ref_.watch(&MOTOR);
    let usb = ref_.watch(&USB_CONNECTED);
    if usb && rpm > 0 {
        "WARNING: spinning while USB tethered!"
    } else if rpm >= 2500 {
        "HIGH_RPM"
    } else {
        "OK"
    }
}

#[test]
fn riverpod_style_macros_end_to_end() {
    let mut container = ProviderContainer::new();
    let sub = container.listen(&MOTOR_WARNING, |_, _| {});

    assert_eq!(container.read(&MOTOR_WARNING), "OK");

    let applied = container.read(MOTOR.notifier()).set_target_rpm(4000);
    assert_eq!(applied, 3000);
    assert_eq!(container.read(&MOTOR_WARNING), "HIGH_RPM");

    container.set(&USB_CONNECTED, true);
    assert_eq!(
        container.read(&MOTOR_WARNING),
        "WARNING: spinning while USB tethered!"
    );

    container.read(MOTOR.notifier()).emergency_stop();
    assert_eq!(container.read(&MOTOR_WARNING), "OK");

    // `MOTOR_WARNING` has `#[provider(auto_dispose)]`, so unsubscribing disposes it.
    container.unsubscribe(&sub);
    assert!(!container.exists(&MOTOR_WARNING));
    // `MOTOR` is not auto_dispose, so its state remains alive.
    assert!(container.exists(&MOTOR));
}

static WOKE_FLAG: AtomicBool = AtomicBool::new(false);

fn dummy_waker() -> Waker {
    unsafe fn clone(_: *const ()) -> RawWaker {
        RawWaker::new(core::ptr::null(), &VTABLE)
    }
    unsafe fn wake(_: *const ()) {
        WOKE_FLAG.store(true, Ordering::SeqCst);
    }
    unsafe fn wake_by_ref(_: *const ()) {
        WOKE_FLAG.store(true, Ordering::SeqCst);
    }
    unsafe fn drop(_: *const ()) {}

    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);
    let raw = RawWaker::new(core::ptr::null(), &VTABLE);
    unsafe { Waker::from_raw(raw) }
}

#[test]
fn async_watcher_wakes_bare_metal_executor_without_holding_container_borrow() {
    WOKE_FLAG.store(false, Ordering::SeqCst);

    let mut container = ProviderContainer::new();
    let mut watcher = container.watch_async(&MOTOR);

    assert_eq!(watcher.try_next(), None);

    let waker = dummy_waker();
    let mut cx = Context::from_waker(&waker);

    // Poll `next()` before any update -> Pending, registers waker.
    {
        let mut fut = watcher.next();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);
    }
    assert!(!WOKE_FLAG.load(Ordering::SeqCst));

    // Mutate `container` freely while `watcher` exists!
    container.read(MOTOR.notifier()).set_target_rpm(1800);
    assert!(WOKE_FLAG.load(Ordering::SeqCst));

    // Next poll resolves immediately with the updated value.
    {
        let mut fut = watcher.next();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(1800));
    }

    container.unsubscribe(watcher.subscription());
}
