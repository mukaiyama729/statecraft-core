use statecraft_core::{
    ConsumerError, ProviderScope,
    container::ContainerError,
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
fn read_and_update_fields_without_registration() -> Result<(), ConsumerError> {
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| {
        let initial = ref_.read(&ROBOT)?;
        assert!(!initial.pir_detected);
        assert!(initial.usb_connected);
        assert_eq!(ref_.read(&BATTERY)?, 82);
        Ok(())
    })?;

    let previous = consumer.with_ref(&mut scope, |ref_| {
        ref_.with_notifier(&ROBOT, |_, ctx| {
            ctx.set_state(RobotState {
                pir_detected: true,
                usb_connected: false,
                battery: 90,
            })?;
            let previous = ctx.state()?.battery;
            ctx.update_state(|state| RobotState {
                battery: state.battery - 10,
                ..state.clone()
            })?;
            Ok(previous)
        })
    })?;

    assert_eq!(previous, 90);
    consumer.with_ref(&mut scope, |ref_| {
        assert_eq!(ref_.read(&BATTERY)?, 80);
        let updated = ref_.read(&ROBOT)?;
        assert!(updated.pir_detected);
        assert!(!updated.usb_connected);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn independent_scopes() -> Result<(), ConsumerError> {
    let mut first_scope = ProviderScope::new();
    let mut first = first_scope.consumer();
    let mut second_scope = ProviderScope::new();
    let mut second = second_scope.consumer();

    second.with_ref(&mut second_scope, |ref_| {
        ref_.with_notifier(&ROBOT, |_, ctx| {
            ctx.set_state(RobotState {
                pir_detected: true,
                usb_connected: true,
                battery: 30,
            })
        })
    })?;
    first.with_ref(&mut first_scope, |ref_| {
        ref_.with_notifier(&ROBOT, |_, ctx| {
            ctx.update_state(|state| RobotState {
                battery: 100,
                ..state.clone()
            })
        })
    })?;

    assert_eq!(first.with_ref(&mut first_scope, |r| r.read(&BATTERY))?, 100);
    assert_eq!(
        second.with_ref(&mut second_scope, |r| r.read(&BATTERY))?,
        30
    );
    Ok(())
}

#[test]
fn read_ref_borrows_owned_state_without_copying() -> Result<(), ConsumerError> {
    struct Text;
    impl Notifier for Text {
        type State = String;

        fn build(&mut self, _: &mut Ref<'_>) -> Result<String, ContainerError> {
            Ok(String::from("local state"))
        }
    }

    static TEXT: NotifierProvider<Text> = NotifierProvider::new("text", || Text);
    let mut scope = ProviderScope::new();
    let mut consumer = scope.consumer();
    consumer.with_ref(&mut scope, |ref_| {
        let value = ref_.read_ref(&TEXT)?;
        assert_eq!(value, "local state");
        let buffer = value.as_ptr();
        assert_eq!(buffer, ref_.read_ref(&TEXT)?.as_ptr());
        Ok(())
    })?;

    let suffix = String::from(" updated");
    consumer.with_ref(&mut scope, |ref_| {
        ref_.with_notifier(&TEXT, |_, ctx| {
            ctx.update_state(move |text| text.clone() + &suffix)
        })
    })?;
    assert_eq!(
        consumer.with_ref(&mut scope, |ref_| ref_.read(&TEXT))?,
        "local state updated"
    );
    Ok(())
}
