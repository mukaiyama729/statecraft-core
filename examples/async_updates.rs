use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};
use std::rc::Rc;

use embassy_executor::{Executor, Spawner, task};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use statecraft_core::{
    async_runtime::{AsyncRef, AsyncValue, BoxFuture},
    container::ContainerError,
    provider::FutureProvider,
};
use statecraft_core_embassy::ScopeDriver;

type Source = FutureProvider<u32, &'static str>;
type ObservedStates = Vec<AsyncValue<u32, &'static str>>;
type Observer = FutureProvider<ObservedStates, ContainerError>;

#[derive(Debug, Clone, Copy)]
enum Command {
    Rebuild,
}

static COMMANDS: Channel<CriticalSectionRawMutex, Command, 4> = Channel::new();
static DATA_DELAY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static ERROR_DELAY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static DATA_SOURCE_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static ERROR_SOURCE_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static DONE: AtomicBool = AtomicBool::new(false);

static DATA_SOURCE: Source = FutureProvider::new("data source", |_| {
    Box::pin(async {
        DATA_SOURCE_DONE.signal(());
        Ok(42)
    })
});
static ERROR_SOURCE: Source = FutureProvider::new("error source", |_| {
    Box::pin(async {
        ERROR_SOURCE_DONE.signal(());
        Err("offline")
    })
});

static DATA_UPDATES: Observer = FutureProvider::new("data updates", |ref_| {
    collect_after_delay(ref_, &DATA_SOURCE, &DATA_DELAY)
});
static ERROR_UPDATES: Observer = FutureProvider::new("error updates", |ref_| {
    collect_after_delay(ref_, &ERROR_SOURCE, &ERROR_DELAY)
});

fn collect_after_delay(
    ref_: AsyncRef,
    source: &'static Source,
    delay: &'static Signal<CriticalSectionRawMutex, ()>,
) -> BoxFuture<ObservedStates, ContainerError> {
    Box::pin(async move {
        // The source has completed before this observer registers its history.
        delay.wait().await;

        let mut updates = ref_.watch_updates(source);
        let mut observed = Vec::new();
        while let Some(update) = updates.next().await {
            let update = update?;
            let completed = !matches!(&*update, AsyncValue::Loading);
            observed.push((*update).clone());
            if completed {
                break;
            }
        }
        Ok(observed)
    })
}

fn saw_expected_updates<T, E>(
    value: &AsyncValue<Vec<AsyncValue<T, E>>, ContainerError>,
    is_data: impl FnOnce(&T) -> bool,
    is_error: impl FnOnce(&E) -> bool,
) -> bool {
    let AsyncValue::Data(states) = value else {
        return false;
    };

    let [AsyncValue::Loading, final_state] = states.as_slice() else {
        return false;
    };

    match final_state {
        AsyncValue::Data(value) => is_data(value),
        AsyncValue::Error(error) => is_error(error),
        AsyncValue::Loading => false,
    }
}

#[task]
async fn async_updates_driver() {
    let mut driver = ScopeDriver::new();
    let rebuild_enqueued = Rc::new(Cell::new(false));
    let (data_source, error_source, data_observer, error_observer) = driver
        .build_consumer(|ref_| {
            let data_observer = ref_.watch(&DATA_UPDATES)?;
            let error_observer = ref_.watch(&ERROR_UPDATES)?;
            let data_source = ref_.read(&DATA_SOURCE)?;
            let error_source = ref_.read(&ERROR_SOURCE)?;
            Ok((data_source, error_source, data_observer, error_observer))
        })
        .expect("initial provider build failed");
    println!("initial source states: {data_source:?}, {error_source:?}");
    println!("initial observer states: {data_observer:?}, {error_observer:?}");

    let command_rebuild_enqueued = Rc::clone(&rebuild_enqueued);
    let report_rebuild_enqueued = Rc::clone(&rebuild_enqueued);
    driver
        .run(
            &COMMANDS,
            move |driver, Command::Rebuild| {
                command_rebuild_enqueued.set(false);
                let (data, error) = driver
                    .build_consumer(|ref_| {
                        Ok((ref_.watch(&DATA_UPDATES)?, ref_.watch(&ERROR_UPDATES)?))
                    })
                    .expect("consumer rebuild failed");
                println!("rebuilt observers: data={data:?}, error={error:?}");

                let saw_data = saw_expected_updates(&data, |value| *value == 42, |_| false);
                let saw_error =
                    saw_expected_updates(&error, |_| false, |value| *value == "offline");
                if saw_data && saw_error {
                    DONE.store(true, Ordering::Release);
                }
            },
            move |report, consumer_dirty| {
                assert!(report.refresh.is_success(), "{:?}", report.refresh);
                assert!(report.failures.is_empty(), "{:?}", report.failures);

                if consumer_dirty && !report_rebuild_enqueued.replace(true) {
                    COMMANDS
                        .try_send(Command::Rebuild)
                        .expect("command queue unexpectedly full");
                }
            },
        )
        .await;
}

#[task]
async fn release_observers() {
    DATA_SOURCE_DONE.wait().await;
    ERROR_SOURCE_DONE.wait().await;

    DATA_DELAY.signal(());
    ERROR_DELAY.signal(());
}

fn main() {
    let executor = Box::leak(Box::new(Executor::new()));
    executor.run_until(
        |spawner: Spawner| {
            spawner.spawn(async_updates_driver().unwrap());
            spawner.spawn(release_observers().unwrap());
        },
        || DONE.load(Ordering::Acquire),
    );
}
