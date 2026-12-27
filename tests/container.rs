use statecraft_core::{ContainerError, Provider, ProviderContainer, StateProvider};

static PIR: StateProvider<bool> = StateProvider::value("pir", || false);
static USB: StateProvider<bool> = StateProvider::value("usb", || true);
static BATTERY: StateProvider<u8> = StateProvider::value("battery", || 82);

#[test]
fn read_and_update_state_providers_without_registration() {
    let mut container = ProviderContainer::new();

    assert!(!container.read(&PIR));
    assert!(container.read(&USB));
    assert_eq!(container.read(&BATTERY), 82);

    container.set(&PIR, true);
    container.set(&USB, false);
    container.set(&BATTERY, 90);
    let previous = container.update(&BATTERY, |battery| {
        let previous = *battery;
        *battery -= 10;
        previous
    });

    assert_eq!(previous, 90);
    assert_eq!(container.read(&BATTERY), 80);
    assert!(container.read(&PIR));
    assert!(!container.read(&USB));
}

#[test]
fn independent_containers() {
    let mut first = ProviderContainer::new();
    let mut second = ProviderContainer::new();

    first.set(&BATTERY, 100);
    second.set(&BATTERY, 30);

    assert_eq!(first.read(&BATTERY), 100);
    assert_eq!(second.read(&BATTERY), 30);
}

#[test]
fn read_ref_borrows_owned_state_without_cloning() {
    struct NonCloneBuffer(String);

    static TEXT: StateProvider<NonCloneBuffer> = StateProvider::new_with_comparator(
        "text",
        |_| NonCloneBuffer(String::from("local state")),
        |a, b| a.0 != b.0,
    );

    let mut container = ProviderContainer::new();
    let ptr1 = container.read_ref(&TEXT) as *const NonCloneBuffer;
    let ptr2 = container.read_ref(&TEXT) as *const NonCloneBuffer;
    assert_eq!(ptr1, ptr2);
    assert_eq!(container.read_ref(&TEXT).0, "local state");

    container.update(&TEXT, |buf| buf.0.push_str(" updated"));
    assert_eq!(container.read_ref(&TEXT).0, "local state updated");
}

#[test]
fn identical_static_definitions_have_distinct_provider_ids() {
    static SENSOR_A: StateProvider<u8> = StateProvider::value("dup", || 0);
    static SENSOR_B: StateProvider<u8> = StateProvider::value("dup", || 0);

    assert_ne!(SENSOR_A.id(), SENSOR_B.id());

    let mut container = ProviderContainer::new();
    container.set(&SENSOR_A, 10);
    container.set(&SENSOR_B, 20);
    assert_eq!(container.read(&SENSOR_A), 10);
    assert_eq!(container.read(&SENSOR_B), 20);
}

#[test]
fn circular_dependency_returns_error_with_try_watch() {
    static CYCLE_A: Provider<i32> =
        Provider::try_new("cycle_a", |ref_| Ok(ref_.try_watch(&CYCLE_B)? + 1));
    static CYCLE_B: Provider<i32> =
        Provider::try_new("cycle_b", |ref_| Ok(ref_.try_watch(&CYCLE_A)? + 1));

    let mut container = ProviderContainer::new();
    let err = container.try_read(&CYCLE_A).unwrap_err();
    assert_eq!(err, ContainerError::CircularDependency(CYCLE_A.id()));
}

#[test]
#[should_panic(expected = "CircularDependency")]
fn circular_dependency_panics_with_infallible_watch() {
    static CYCLE_A: Provider<i32> = Provider::new("cycle_a", |ref_| ref_.watch(&CYCLE_B) + 1);
    static CYCLE_B: Provider<i32> = Provider::new("cycle_b", |ref_| ref_.watch(&CYCLE_A) + 1);

    let mut container = ProviderContainer::new();
    let _ = container.read(&CYCLE_A);
}
