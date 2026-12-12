use statecraft_core::{
    container::{ContainerError, ProviderContainer},
    notifier::Notifier,
    provider::{NotifierProvider, Provider},
    reference::Ref,
};

#[derive(Clone, PartialEq)]
struct RobotState {
    pir_detected: bool,
    usb_connected: bool,
    battery: u8,
}

struct Robot;

impl Notifier for Robot {
    type State = RobotState;

    fn build(&mut self, _: &mut Ref<'_>) -> Result<RobotState, ContainerError> {
        Ok(RobotState {
            pir_detected: false,
            usb_connected: true,
            battery: 82,
        })
    }
}

static ROBOT: NotifierProvider<Robot> = NotifierProvider::new("robot", || Robot);
static BATTERY: Provider<u8> = Provider::try_new("battery", |r| Ok(r.watch(&ROBOT)?.battery));

#[test]
fn read_and_update_fields_without_registration() -> Result<(), ContainerError> {
    let mut container = ProviderContainer::new();
    let initial = container.read_ref(&ROBOT)?;
    assert!(!initial.pir_detected);
    assert!(initial.usb_connected);
    assert_eq!(container.read(&BATTERY)?, 82);

    let previous = container.with_notifier(&ROBOT, |_, ctx| {
        ctx.set_state(RobotState {
            pir_detected: true,
            usb_connected: false,
            battery: 90,
        })?;
        let previous = ctx.state()?.battery;
        ctx.update_state(|state| RobotState {
            battery: state.battery - 10,
            ..*state
        })?;
        Ok(previous)
    })?;

    assert_eq!(previous, 90);
    assert_eq!(container.read(&BATTERY)?, 80);
    let updated = container.read_ref(&ROBOT)?;
    assert!(updated.pir_detected);
    assert!(!updated.usb_connected);
    Ok(())
}

#[test]
fn notifier_updates_watching_providers_before_returning() -> Result<(), ContainerError> {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::atomic::{AtomicU8, Ordering::Relaxed},
    };

    static LOW: Provider<bool> = Provider::try_new("low", |r| Ok(r.watch(&BATTERY)? < 80));
    static LAST_UNLISTENED_VALUE: AtomicU8 = AtomicU8::new(0);
    static UNLISTENED: Provider<u8> = Provider::try_new("unlistened", |r| {
        let battery = r.watch(&BATTERY)?;
        LAST_UNLISTENED_VALUE.store(battery, Relaxed);
        Ok(battery)
    });
    static UNRELATED: Provider<()> = Provider::new("unrelated", |_| ());

    let mut container = ProviderContainer::new();
    let changes = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&changes);
    container.listen(&LOW, move |previous, next| {
        observed.borrow_mut().push((previous.copied(), *next));
    })?;
    assert_eq!(container.read(&UNLISTENED)?, 82);

    container.listen(&UNRELATED, |_, _| {})?;
    container.invalidate(&UNRELATED);

    container.with_notifier(&ROBOT, |_, ctx| {
        ctx.update_state(|state| RobotState {
            battery: 75,
            ..*state
        })
    })?;

    assert_eq!(*changes.borrow(), [(Some(false), true)]);
    assert_eq!(LAST_UNLISTENED_VALUE.load(Relaxed), 75);
    assert_eq!(container.pending_refresh_count(), 1);
    Ok(())
}

#[test]
fn independent_containers() -> Result<(), ContainerError> {
    let mut first = ProviderContainer::new();
    let mut second = ProviderContainer::new();
    second.with_notifier(&ROBOT, |_, ctx| {
        ctx.set_state(RobotState {
            pir_detected: true,
            usb_connected: true,
            battery: 30,
        })
    })?;
    first.with_notifier(&ROBOT, |_, ctx| {
        ctx.update_state(|state| RobotState {
            battery: 100,
            ..*state
        })
    })?;

    assert_eq!(first.read(&BATTERY)?, 100);
    assert_eq!(second.read(&BATTERY)?, 30);
    Ok(())
}

#[test]
fn read_ref_borrows_owned_state_without_copying() -> Result<(), ContainerError> {
    struct Text;
    impl Notifier for Text {
        type State = String;

        fn build(&mut self, _: &mut Ref<'_>) -> Result<String, ContainerError> {
            Ok(String::from("local state"))
        }
    }

    static TEXT: NotifierProvider<Text> = NotifierProvider::new("text", || Text);
    let mut container = ProviderContainer::new();
    let value = container.read_ref(&TEXT)?;
    assert_eq!(value, "local state");
    // 2 回目の read_ref は Container を再借用するため、バッファのアドレスだけを残す。
    let buffer = value.as_ptr();
    assert_eq!(buffer, container.read_ref(&TEXT)?.as_ptr());

    let suffix = String::from(" updated");
    container.with_notifier(&TEXT, |_, ctx| {
        ctx.update_state(move |text| text.clone() + &suffix)
    })?;
    assert_eq!(container.read_ref(&TEXT)?, "local state updated");
    Ok(())
}
