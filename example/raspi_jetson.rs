use core::{future::Future, task::Poll};

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use statecraft_core::{
    async_runtime::{AsyncRef, AsyncSource, AsyncValue},
    container::{ContainerError, ProviderContainer},
    notifier::{AsyncNotifier, AsyncNotifierContext},
    provider::{AsyncNotifierProvider, Provider},
    runtime::{Consumer, RuntimeConfig, StateBus},
};

#[path = "support/host_executor.rs"]
mod host_executor;

static STATE_BUS: StateBus<8> = StateBus::new();

// These values model the status message sent over a Raspberry Pi -> Jetson link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum WireState {
    Running = 1,
    SlowRunning = 2,
    Stopping = 3,
}

// This channel stands in for a serial, CAN, or other transport adapter.
static RASPI_TO_JETSON: Channel<CriticalSectionRawMutex, WireState, 1> = Channel::new();
static MOVING_STATE_HANDOFF: Signal<CriticalSectionRawMutex, MovingState> = Signal::new();
static JETSON_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static JETSON_ACK: Signal<CriticalSectionRawMutex, ()> = Signal::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MovingState {
    Running,
    SlowRunning,
    Stopping,
}

impl From<MovingState> for WireState {
    fn from(state: MovingState) -> Self {
        match state {
            MovingState::Running => Self::Running,
            MovingState::SlowRunning => Self::SlowRunning,
            MovingState::Stopping => Self::Stopping,
        }
    }
}

struct Rpm;

static ROTATE_PROVIDER: AsyncNotifierProvider<Rpm> = AsyncNotifierProvider::new("rotate", || Rpm);

impl AsyncNotifier for Rpm {
    type State = u16;
    type Error = ();

    fn build(&mut self, _: AsyncRef) -> AsyncSource<u16, ()> {
        // Initial sensor sample for this host runnable example.
        AsyncSource::Future(Box::pin(async { Ok(1_500) }))
    }
}

impl Rpm {
    fn set_rpm(
        &mut self,
        context: &mut AsyncNotifierContext<'_, u16, ()>,
        rpm: u16,
    ) -> Result<(), ContainerError> {
        context.set_state(AsyncValue::Data(rpm))
    }
}

const RUNNING_RPM: u16 = 1_000;
const SLOW_RUNNING_RPM: u16 = 200;

fn classify_rpm(rpm: u16) -> MovingState {
    if rpm >= RUNNING_RPM {
        MovingState::Running
    } else if rpm >= SLOW_RUNNING_RPM {
        MovingState::SlowRunning
    } else {
        MovingState::Stopping
    }
}

static MOVING_PROVIDER: Provider<AsyncValue<MovingState, ()>> =
    Provider::try_new("moving", |ref_| {
        let rpm = ref_.watch(&ROTATE_PROVIDER)?;
        Ok(rpm.map(classify_rpm))
    });

static MOVING_CONSUMER: Consumer<AsyncValue<MovingState, ()>> =
    Consumer::new("moving_consumer", |ref_| ref_.watch(&MOVING_PROVIDER));

async fn sensor_task() -> Result<(), ContainerError> {
    let ref_ = STATE_BUS.ref_();

    // Wait until the Jetson has received the initial Running state. This keeps
    // the demonstration deterministic while real sensors may update at any rate.
    JETSON_READY.wait().await;

    for rpm in [800, 100] {
        ref_.with_async_notifier(&ROTATE_PROVIDER, move |notifier, context| {
            notifier.set_rpm(context, rpm)
        })
        .await?;

        // Wait until the Jetson has received this state before sending the next
        // sample, so the three transitions are all visible in this demo.
        JETSON_ACK.wait().await;
    }

    Ok(())
}

async fn raspi_consumer_task() -> Result<(), ContainerError> {
    MOVING_CONSUMER
        .run(STATE_BUS.ref_(), |state| {
            if let Some(moving_state) = state.value().copied() {
                // Consumer callbacks are synchronous. Hand the state to the
                // async transmitter instead of doing transport I/O here.
                MOVING_STATE_HANDOFF.signal(moving_state);
            }
        })
        .await
}

async fn raspi_transmit_task() -> Result<(), ContainerError> {
    loop {
        let moving_state = MOVING_STATE_HANDOFF.wait().await;
        let wire_state = WireState::from(moving_state);
        println!("Raspberry Pi sends {wire_state:?}");
        RASPI_TO_JETSON.send(wire_state).await;
    }
}

// The Jetson side receives only protocol messages. It does not depend on the
// Provider, RuntimeRef, or Container APIs.
async fn jetson_receive_task() -> Result<(), ContainerError> {
    let mut received_initial_state = false;

    loop {
        let state = RASPI_TO_JETSON.receive().await;
        println!("Jetson received {state:?}");

        if received_initial_state {
            JETSON_ACK.signal(());
        } else {
            received_initial_state = true;
            JETSON_READY.signal(());
        }
    }
}

async fn application_tasks() -> Result<(), ContainerError> {
    let mut sensor = core::pin::pin!(sensor_task());
    let mut consumer = core::pin::pin!(raspi_consumer_task());
    let mut transmitter = core::pin::pin!(raspi_transmit_task());
    let mut receiver = core::pin::pin!(jetson_receive_task());

    core::future::poll_fn(|cx| {
        if let Poll::Ready(result) = sensor.as_mut().poll(cx) {
            return Poll::Ready(result);
        }

        if let Poll::Ready(result) = consumer.as_mut().poll(cx) {
            return Poll::Ready(result);
        }

        if let Poll::Ready(result) = transmitter.as_mut().poll(cx) {
            return Poll::Ready(result);
        }

        if let Poll::Ready(result) = receiver.as_mut().poll(cx) {
            return Poll::Ready(result);
        }

        Poll::Pending
    })
    .await
}

fn main() -> Result<(), ContainerError> {
    host_executor::run(
        STATE_BUS.run_with_config(
            ProviderContainer::new(),
            RuntimeConfig {
                maintenance_ms: 60_000,
                ..RuntimeConfig::default()
            },
            |_| {},
        ),
        application_tasks(),
    )?;

    println!("PASS: RPM updates propagated to the Jetson receiver");
    Ok(())
}
