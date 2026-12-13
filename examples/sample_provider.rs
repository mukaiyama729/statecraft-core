use core::sync::atomic::{AtomicBool, Ordering};
use std::{cell::RefCell, rc::Rc};

use embassy_executor::{Executor, Spawner, task};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use statecraft_core::{
    ConsumerRef,
    async_runtime::{AsyncRef, AsyncSource, AsyncValue},
    container::ContainerError,
    notifier::{AsyncNotifier, AsyncNotifierContext},
    provider::{AsyncNotifierProvider, Provider},
};
use statecraft_core_embassy::ScopeDriver;

struct SampleDataNotifier;

impl AsyncNotifier for SampleDataNotifier {
    type State = u32;
    type Error = ();

    fn build(&mut self, _: AsyncRef) -> AsyncSource<Self::State, Self::Error> {
        AsyncSource::Future(Box::pin(async { Ok(10) }))
    }
}

impl SampleDataNotifier {
    fn add_value(
        &mut self,
        amount: u32,
        ctx: &mut AsyncNotifierContext<'_, u32, ()>,
    ) -> Result<(), ContainerError> {
        let value = ctx
            .state()?
            .value()
            .copied()
            .ok_or(ContainerError::MissingState)?;
        ctx.set_state(AsyncValue::Data(value + amount))
    }
}

static SAMPLE_DATA_PROVIDER: AsyncNotifierProvider<SampleDataNotifier> =
    AsyncNotifierProvider::new("sample data", || SampleDataNotifier);

static SAMPLE_PROVIDER: Provider<Option<u32>> = Provider::try_new("sample", |ref_| {
    let value = match ref_.watch(&SAMPLE_DATA_PROVIDER)? {
        AsyncValue::Loading | AsyncValue::Error(_) => None,
        AsyncValue::Data(value) => Some(value * 2),
    };
    Ok(value)
});

#[derive(Debug, Clone, Copy)]
enum Command {
    Rebuild,
    AddValue(u32),
}

static COMMANDS: Channel<CriticalSectionRawMutex, Command, 4> = Channel::new();
static DONE: AtomicBool = AtomicBool::new(false);

#[task]
async fn sample_provider_driver() {
    let mut driver = ScopeDriver::new();
    let notifications = Rc::new(RefCell::new(Vec::new()));

    let log = Rc::clone(&notifications);
    driver
        .with_consumer(|ref_: &mut ConsumerRef<'_>| {
            ref_.listen_with_options(
                &SAMPLE_PROVIDER,
                move |_, next| {
                    println!("SampleProvider notified: {next:?}");
                    log.borrow_mut().push(*next);
                },
                true,
            )?;
            Ok(())
        })
        .expect("SampleProvider listener setup failed");

    let initial = driver
        .build_consumer(|ref_: &mut ConsumerRef<'_>| ref_.watch(&SAMPLE_PROVIDER))
        .expect("initial provider build failed");
    println!("initial SampleProvider: {initial:?}");
    assert_eq!(initial, None);

    let mut added_value = false;
    driver
        .run(
            &COMMANDS,
            move |driver, command| match command {
                Command::Rebuild => {
                    let value = driver
                        .build_consumer(|ref_: &mut ConsumerRef<'_>| ref_.watch(&SAMPLE_PROVIDER))
                        .expect("consumer rebuild failed");
                    println!("rebuilt SampleProvider: {value:?}");

                    if !added_value {
                        assert_eq!(value, Some(20));
                        added_value = true;
                        COMMANDS
                            .try_send(Command::AddValue(5))
                            .expect("command queue unexpectedly full");
                    } else {
                        assert_eq!(value, Some(30));
                        assert_eq!(
                            *notifications.borrow(),
                            [None, Some(20), Some(30)],
                            "SampleProvider should notify with each recalculated value"
                        );
                        DONE.store(true, Ordering::Release);
                    }
                }
                Command::AddValue(amount) => {
                    driver
                        .with_consumer(|ref_: &mut ConsumerRef<'_>| {
                            ref_.with_async_notifier(&SAMPLE_DATA_PROVIDER, |notifier, ctx| {
                                notifier.add_value(amount, ctx)
                            })
                        })
                        .expect("SampleDataProvider.add_value failed");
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

fn main() {
    let executor = Box::leak(Box::new(Executor::new()));
    executor.run_until(
        |spawner: Spawner| {
            spawner.spawn(sample_provider_driver().unwrap());
        },
        || DONE.load(Ordering::Acquire),
    );
}
