use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use statecraft_core::{
    container::{ContainerError, ProviderContainer},
    notifier::{Notifier, NotifierAccess, NotifierContext, NotifierHandle},
    provider::{NotifierProvider, Provider},
    reference::{AppRef, Ref},
};

struct BatteryLogic {
    drain: u8,
}

impl Notifier for BatteryLogic {
    type State = u8;

    fn build(&mut self, _: &mut Ref<'_>) -> Result<u8, ContainerError> {
        Ok(82)
    }
}

impl BatteryLogic {
    fn tick(&self, ctx: &mut NotifierContext<'_, u8>) -> Result<(), ContainerError> {
        ctx.update_state(|battery| battery.saturating_sub(self.drain))
    }
}

struct BatteryAccess<'a>(NotifierHandle<'a, BatteryLogic>);

impl NotifierAccess for BatteryLogic {
    type Access<'a> = BatteryAccess<'a>;

    fn bind<'a>(handle: NotifierHandle<'a, Self>) -> Self::Access<'a> {
        BatteryAccess(handle)
    }
}

impl BatteryAccess<'_> {
    fn change_state(&mut self, battery: u8) -> Result<(), ContainerError> {
        self.0.set_state(battery)
    }

    fn tick(&mut self) -> Result<(), ContainerError> {
        self.0.run(|logic, ctx| logic.tick(ctx))
    }
}

#[test]
fn notifier_preserves_logic_across_calls() -> Result<(), ContainerError> {
    static BATTERY: NotifierProvider<BatteryLogic> =
        NotifierProvider::new("battery", || BatteryLogic { drain: 10 });
    let mut container = ProviderContainer::new();

    container.with_notifier(&BATTERY, |logic, ctx| {
        logic.tick(ctx)?;
        assert_eq!(logic.drain, 10);
        logic.drain = 5;
        Ok(())
    })?;
    assert_eq!(container.read(&BATTERY)?, 72);

    container.with_notifier(&BATTERY, |logic, ctx| logic.tick(ctx))?;
    assert_eq!(container.read(&BATTERY)?, 67);
    Ok(())
}

#[test]
fn app_ref_exposes_custom_notifier_methods_that_update_watchers() -> Result<(), ContainerError> {
    static BATTERY: NotifierProvider<BatteryLogic> =
        NotifierProvider::new("battery", || BatteryLogic { drain: 10 });
    static PERCENT: Provider<u8> = Provider::try_new("percent", |r| r.watch(&BATTERY));

    let mut container = ProviderContainer::new();
    let mut app = AppRef::new(&mut container);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&changes);
    app.listen(&PERCENT, move |previous, next| {
        observed.borrow_mut().push((previous.copied(), *next));
    })?;

    let mut battery = app.watch(BATTERY.notifier())?;
    battery.change_state(75)?;
    assert_eq!(*changes.borrow(), [(Some(82), 75)]);
    battery.tick()?;
    assert_eq!(*changes.borrow(), [(Some(82), 75), (Some(75), 65)]);
    assert_eq!(app.read(&PERCENT)?, 65);

    app.read(BATTERY.notifier())?.change_state(50)?;
    assert_eq!(
        *changes.borrow(),
        [(Some(82), 75), (Some(75), 65), (Some(65), 50)]
    );
    Ok(())
}

#[test]
fn app_ref_watches_values_once_until_it_is_dropped() -> Result<(), ContainerError> {
    static BATTERY: NotifierProvider<BatteryLogic> =
        NotifierProvider::new("battery", || BatteryLogic { drain: 10 });
    static PERCENT: Provider<u8> = Provider::try_new("percent", |r| r.watch(&BATTERY));

    let mut container = ProviderContainer::new();
    let invalidations = Rc::new(Cell::new(0));
    let calls = Rc::clone(&invalidations);
    let subscription = {
        let mut app = AppRef::with_on_change(&mut container, move || calls.set(calls.get() + 1));
        let subscription = app.listen(&PERCENT, |_, _| {})?;
        assert_eq!(app.watch(&PERCENT)?, 82);
        assert_eq!(app.watch(&PERCENT)?, 82);
        assert_eq!(app.watch_ref(&PERCENT)?, &82);
        assert_eq!(app.read(&BATTERY)?, 82);

        app.read(BATTERY.notifier())?.change_state(75)?;
        assert_eq!(invalidations.get(), 1);
        subscription
    };

    assert_eq!(container.listener_count(&PERCENT), 1);
    assert_eq!(container.listener_count(&BATTERY), 0);

    let mut app = AppRef::new(&mut container);
    app.read(BATTERY.notifier())?.change_state(65)?;
    assert_eq!(invalidations.get(), 1);
    assert!(app.unsubscribe(&subscription));
    assert_eq!(container.read(&PERCENT)?, 65);
    Ok(())
}
