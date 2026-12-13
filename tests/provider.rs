use statecraft_core::{
    container::{ContainerError, ProviderContainer},
    notifier::{Notifier, NotifierContext},
    provider::NotifierProvider,
    reference::Ref,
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
