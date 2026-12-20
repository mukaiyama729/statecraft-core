use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use statecraft_core::{
    async_runtime::{AsyncRef, AsyncSource, AsyncValue},
    container::{ContainerError, ProviderContainer},
    notifier::{AsyncNotifier, AsyncNotifierContext},
    provider::{AsyncNotifierProvider, Provider},
    runtime::{Consumer, RuntimeConfig, RuntimeRef, StateBus},
};

#[path = "support/host_executor.rs"]
mod host_executor;

static STATE_BUS: StateBus<4> = StateBus::new();

struct Counter;

static COUNTER: AsyncNotifierProvider<Counter> = AsyncNotifierProvider::new("counter", || Counter);

impl AsyncNotifier for Counter {
    type State = u32;
    type Error = ();

    fn build(&mut self, _: AsyncRef) -> AsyncSource<u32, ()> {
        AsyncSource::Future(Box::pin(async { Ok(10) }))
    }
}

impl Counter {
    fn set_count(
        &mut self,
        context: &mut AsyncNotifierContext<'_, u32, ()>,
        count: u32,
    ) -> Result<(), ContainerError> {
        context.set_state(AsyncValue::Data(count))
    }
}

static DOUBLE: Provider<AsyncValue<u32, ()>> = Provider::try_new("double", |ref_| {
    let count = ref_.watch(&COUNTER)?;
    Ok(count.map(|count| count * 2))
});

static VIEW: Consumer<AsyncValue<u32, ()>> =
    Consumer::new("counter_view", |ref_| ref_.watch(&DOUBLE));

static RENDERED_VALUE: Signal<CriticalSectionRawMutex, u32> = Signal::new();

fn render(value: AsyncValue<u32, ()>) {
    match value {
        AsyncValue::Data(value) => {
            println!("Derived provider value: {value}");
            RENDERED_VALUE.signal(value);
        }
        AsyncValue::Refreshing(Ok(value)) | AsyncValue::Reloading(Ok(value)) => {
            println!("Updating; previous derived value: {value}");
            RENDERED_VALUE.signal(value);
        }
        AsyncValue::Loading => println!("Loading counter..."),
        AsyncValue::Error(())
        | AsyncValue::Refreshing(Err(()))
        | AsyncValue::Reloading(Err(())) => println!("Counter failed"),
    }
}

async fn update_counter(ref_: RuntimeRef<4>) -> Result<(), ContainerError> {
    let initial = RENDERED_VALUE.wait().await;
    assert_eq!(initial, 20, "10 from the notifier should map to 20");

    // This notifier method commits Data(15). DOUBLE watches COUNTER, so the
    // runtime rebuilds DOUBLE and Consumer renders its new value automatically.
    ref_.with_async_notifier(&COUNTER, |notifier, context| {
        notifier.set_count(context, 15)
    })
    .await?;

    let updated = RENDERED_VALUE.wait().await;
    assert_eq!(updated, 30, "15 from the notifier should map to 30");
    Ok(())
}

fn run_demo() -> Result<(), ContainerError> {
    let ref_ = STATE_BUS.ref_();
    host_executor::run(
        STATE_BUS.run_with_config(
            ProviderContainer::new(),
            RuntimeConfig {
                maintenance_ms: 60_000,
                ..RuntimeConfig::default()
            },
            |_| {},
        ),
        async move {
            let mut consumer = core::pin::pin!(VIEW.run(ref_, render));
            let mut update = core::pin::pin!(update_counter(ref_));

            core::future::poll_fn(|cx| {
                if let core::task::Poll::Ready(result) = update.as_mut().poll(cx) {
                    return core::task::Poll::Ready(result);
                }

                match consumer.as_mut().poll(cx) {
                    core::task::Poll::Pending => core::task::Poll::Pending,
                    core::task::Poll::Ready(Err(error)) => core::task::Poll::Ready(Err(error)),
                    core::task::Poll::Ready(Ok(())) => {
                        unreachable!("Consumer::run is an ongoing task")
                    }
                }
            })
            .await
        },
    )
}

fn main() -> Result<(), ContainerError> {
    run_demo()?;
    println!("PASS: notifier updated the watched Provider and Consumer");
    Ok(())
}
