use core::sync::atomic::{AtomicUsize, Ordering};
use std::{cell::RefCell, rc::Rc};

use statecraft_core::{
    NotifierContext, NotifierProvider, Provider, ProviderContainer, StateProvider, notifier,
};

struct BatteryLogic {
    drain: u8,
}

#[notifier]
impl BatteryLogic {
    fn build(&self) -> u8 {
        82
    }

    pub fn tick(&self, ctx: &mut NotifierContext<Self>) {
        ctx.update(|battery| *battery = battery.saturating_sub(self.drain));
    }
}

#[test]
fn notifier_preserves_logic_and_exposes_riverpod_style_handle() {
    static BATTERY_NOTIFIER: NotifierProvider<BatteryLogic> =
        NotifierProvider::new("battery_notifier", BatteryLogic { drain: 10 });

    let mut container = ProviderContainer::new();
    container.read(BATTERY_NOTIFIER.notifier()).tick();

    assert_eq!(container.read(&BATTERY_NOTIFIER), 72);
    assert_eq!(BATTERY_NOTIFIER.logic().drain, 10);
}

#[test]
fn diamond_dependency_rebuilds_glitch_free_exactly_once() {
    static ROOT: StateProvider<i32> = StateProvider::value("root", || 1);
    static LEFT: Provider<i32> = Provider::new("left", |r| r.watch(&ROOT) * 10);
    static RIGHT: Provider<i32> = Provider::new("right", |r| r.watch(&ROOT) * 100);

    static COMBINED_BUILDS: AtomicUsize = AtomicUsize::new(0);
    static COMBINED: Provider<i32> = Provider::new("combined", |r| {
        COMBINED_BUILDS.fetch_add(1, Ordering::SeqCst);
        r.watch(&LEFT) + r.watch(&RIGHT)
    });

    COMBINED_BUILDS.store(0, Ordering::SeqCst);
    let mut container = ProviderContainer::new();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let observed_cb = Rc::clone(&observed);

    container.listen_with_options(
        &COMBINED,
        move |_prev, &next| observed_cb.borrow_mut().push(next),
        true,
    );

    assert_eq!(COMBINED_BUILDS.load(Ordering::SeqCst), 1);
    assert_eq!(*observed.borrow(), vec![110]);

    // Updating ROOT changes both LEFT and RIGHT; COMBINED must rebuild once and never observe a mixed glitch state (e.g. 20 + 100 = 120).
    container.set(&ROOT, 2);

    assert_eq!(COMBINED_BUILDS.load(Ordering::SeqCst), 2);
    assert_eq!(*observed.borrow(), vec![110, 220]);
}

#[test]
fn early_cutoff_skips_downstream_rebuild_when_intermediate_value_unchanged() {
    static RAW_BATTERY: StateProvider<u8> = StateProvider::value("raw_battery", || 85);
    static BATTERY_BARS: Provider<u8> = Provider::new("battery_bars", |r| r.watch(&RAW_BATTERY) / 20);

    static ICON_BUILDS: AtomicUsize = AtomicUsize::new(0);
    static BATTERY_ICON: Provider<&'static str> = Provider::new("battery_icon", |r| {
        ICON_BUILDS.fetch_add(1, Ordering::SeqCst);
        match r.watch(&BATTERY_BARS) {
            0 => "empty",
            1 => "low",
            2 | 3 => "medium",
            _ => "full",
        }
    });

    ICON_BUILDS.store(0, Ordering::SeqCst);
    let mut container = ProviderContainer::new();
    let _sub = container.listen(&BATTERY_ICON, |_prev, _next| {});
    assert_eq!(ICON_BUILDS.load(Ordering::SeqCst), 1);

    // 85 / 20 == 4 and 81 / 20 == 4 -> BATTERY_BARS did not change, so BATTERY_ICON must not rebuild!
    container.set(&RAW_BATTERY, 81);
    assert_eq!(ICON_BUILDS.load(Ordering::SeqCst), 1);

    // 79 / 20 == 3 -> BATTERY_BARS changed (4 -> 3), so BATTERY_ICON rebuilds!
    container.set(&RAW_BATTERY, 79);
    assert_eq!(ICON_BUILDS.load(Ordering::SeqCst), 2);
    assert_eq!(container.read(&BATTERY_ICON), "medium");
}

#[test]
fn select_rebuilds_only_when_selected_slice_changes() {
    #[derive(Clone, PartialEq)]
    struct RobotTelemetry {
        pir_detected: bool,
        battery: u8,
    }

    static TELEMETRY: StateProvider<RobotTelemetry> = StateProvider::value("telemetry", || {
        RobotTelemetry {
            pir_detected: false,
            battery: 80,
        }
    });

    static LOW_BATTERY_BUILDS: AtomicUsize = AtomicUsize::new(0);
    static LOW_BATTERY_ALERT: Provider<bool> = Provider::new("low_battery_alert", |r| {
        LOW_BATTERY_BUILDS.fetch_add(1, Ordering::SeqCst);
        r.select(&TELEMETRY, |t| t.battery < 20)
    });

    LOW_BATTERY_BUILDS.store(0, Ordering::SeqCst);
    let mut container = ProviderContainer::new();
    let _sub = container.listen(&LOW_BATTERY_ALERT, |_, _| {});
    assert_eq!(LOW_BATTERY_BUILDS.load(Ordering::SeqCst), 1);
    assert!(!container.read(&LOW_BATTERY_ALERT));

    // Flip `pir_detected` and change `battery` from 80 -> 50 (still >= 20): alert must NOT rebuild!
    container.update(&TELEMETRY, |t| {
        t.pir_detected = true;
        t.battery = 50;
    });
    assert_eq!(LOW_BATTERY_BUILDS.load(Ordering::SeqCst), 1);

    // Drop `battery` below 20: selector output flips false -> true, triggering rebuild!
    container.update(&TELEMETRY, |t| t.battery = 15);
    assert_eq!(LOW_BATTERY_BUILDS.load(Ordering::SeqCst), 2);
    assert!(container.read(&LOW_BATTERY_ALERT));
}

#[test]
fn watch_vs_read_and_conditional_dependency_switching() {
    static USE_PRIMARY: StateProvider<bool> = StateProvider::value("use_primary", || true);
    static PRIMARY: StateProvider<i32> = StateProvider::value("primary", || 10);
    static BACKUP: StateProvider<i32> = StateProvider::value("backup", || 99);
    static NON_REACTIVE_OFFSET: StateProvider<i32> = StateProvider::value("offset", || 1);

    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    static ACTIVE_SENSOR: Provider<i32> = Provider::new("active_sensor", |r| {
        BUILDS.fetch_add(1, Ordering::SeqCst);
        let base = if r.watch(&USE_PRIMARY) {
            r.watch(&PRIMARY)
        } else {
            r.watch(&BACKUP)
        };
        // `r.read` does NOT subscribe to changes!
        base + r.read(&NON_REACTIVE_OFFSET)
    });

    BUILDS.store(0, Ordering::SeqCst);
    let mut container = ProviderContainer::new();
    let _sub = container.listen(&ACTIVE_SENSOR, |_, _| {});
    assert_eq!(container.read(&ACTIVE_SENSOR), 11);
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    // Mutating NON_REACTIVE_OFFSET or BACKUP does not trigger rebuild while USE_PRIMARY == true.
    container.set(&NON_REACTIVE_OFFSET, 5);
    container.set(&BACKUP, 200);
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    // Switch branch to BACKUP: now picks up BACKUP (200) + latest NON_REACTIVE_OFFSET (5) = 205.
    container.set(&USE_PRIMARY, false);
    assert_eq!(container.read(&ACTIVE_SENSOR), 205);
    assert_eq!(BUILDS.load(Ordering::SeqCst), 2);

    // Now mutating PRIMARY must NOT trigger rebuild because stale edge was cleared!
    container.set(&PRIMARY, 500);
    assert_eq!(BUILDS.load(Ordering::SeqCst), 2);
}

#[test]
fn overrides_and_cascading_auto_dispose_with_on_dispose() {
    static DISPOSE_LOG: AtomicUsize = AtomicUsize::new(0);

    static HARDWARE_ADC: Provider<u16> = Provider::new("hardware_adc", |r| {
        r.on_dispose(|| {
            DISPOSE_LOG.fetch_add(10, Ordering::SeqCst);
        });
        0 // Real hardware would read register here
    })
    .auto_dispose();

    static SCALED_VOLTAGE: Provider<u32> = Provider::new("scaled_voltage", |r| {
        r.on_dispose(|| {
            DISPOSE_LOG.fetch_add(1, Ordering::SeqCst);
        });
        u32::from(r.watch(&HARDWARE_ADC)) * 2
    })
    .auto_dispose();

    DISPOSE_LOG.store(0, Ordering::SeqCst);

    let mut container = ProviderContainer::with_overrides([HARDWARE_ADC.override_with(|r| {
        r.on_dispose(|| {
            DISPOSE_LOG.fetch_add(100, Ordering::SeqCst);
        });
        1650
    })]);

    let sub = container.listen(&SCALED_VOLTAGE, |_, _| {});
    assert_eq!(container.read(&SCALED_VOLTAGE), 3300);
    assert!(container.exists(&SCALED_VOLTAGE));
    assert!(container.exists(&HARDWARE_ADC));

    // Unsubscribing from SCALED_VOLTAGE cascades disposal to HARDWARE_ADC as well!
    assert!(container.unsubscribe(&sub));
    assert!(!container.exists(&SCALED_VOLTAGE));
    assert!(!container.exists(&HARDWARE_ADC));
    assert_eq!(DISPOSE_LOG.load(Ordering::SeqCst), 101);
}
