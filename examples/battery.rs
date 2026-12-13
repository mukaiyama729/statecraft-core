use core::sync::atomic::{AtomicBool, Ordering};

use embassy_executor::{Executor, Spawner, task};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use statecraft_core::{
    container::ContainerError,
    notifier::Notifier,
    provider::{NotifierProvider, Provider},
    reference::Ref,
};
use statecraft_core_embassy::ScopeDriver;

struct Battery;

impl Notifier for Battery {
    type State = u8;

    fn build(&mut self, _: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        Ok(25)
    }
}

static BATTERY: NotifierProvider<Battery> = NotifierProvider::new("battery", || Battery);
static LOW: Provider<bool> = Provider::try_new("low", |ref_| Ok(ref_.watch(&BATTERY)? < 20));

#[derive(Debug, Clone, Copy)]
enum Command {
    DrainBattery,
    Rebuild,
}

static COMMANDS: Channel<CriticalSectionRawMutex, Command, 4> = Channel::new();
static DONE: AtomicBool = AtomicBool::new(false);

#[task]
async fn battery_driver() {
    let mut driver = ScopeDriver::new();
    let low = driver
        .build_consumer(|ref_| ref_.watch(&LOW))
        .expect("initial provider build failed");
    println!("initial low: {low}");

    driver
        .with_consumer(|ref_| {
            ref_.listen(&BATTERY, |previous, next| {
                println!("battery listener: {previous:?} -> {next}");
            })?;
            ref_.listen(&LOW, |previous, next| {
                println!("low listener: {previous:?} -> {next}");
            })?;
            println!("read battery: {}", ref_.read(&BATTERY)?);
            Ok(())
        })
        .expect("listener setup failed");

    driver
        .run(
            &COMMANDS,
            |driver, command| match command {
                Command::DrainBattery => {
                    driver
                        .with_consumer(|ref_| {
                            ref_.with_notifier(&BATTERY, |_, state| {
                                state.update_state(|level| level.saturating_sub(10))
                            })?;
                            Ok(())
                        })
                        .expect("battery update failed");
                }
                Command::Rebuild => {
                    let low = driver
                        .build_consumer(|ref_| ref_.watch(&LOW))
                        .expect("consumer rebuild failed");
                    println!("rebuilt low: {low}");
                    assert!(low);
                    DONE.store(true, Ordering::Release);
                }
            },
            |report, consumer_dirty| {
                assert!(report.refresh.is_success(), "{:?}", report.refresh);
                assert!(report.failures.is_empty(), "{:?}", report.failures);

                if consumer_dirty {
                    COMMANDS
                        .try_send(Command::Rebuild)
                        .expect("command queue unexpectedly full");
                }
            },
        )
        .await;
}

#[task]
async fn drain_battery() {
    COMMANDS.send(Command::DrainBattery).await;
}

fn main() {
    let executor = Box::leak(Box::new(Executor::new()));
    executor.run_until(
        |spawner: Spawner| {
            spawner.spawn(battery_driver().unwrap());
            spawner.spawn(drain_battery().unwrap());
        },
        || DONE.load(Ordering::Acquire),
    );
}
