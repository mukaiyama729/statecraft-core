use core::{
    cell::Cell,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use std::rc::Rc;

use futures_core::Stream;
use statecraft_core::{
    async_runtime::AsyncValue::{Data, Loading},
    container::{ContainerError, ProviderContainer},
    provider::{FutureProvider, StreamProvider},
    reference::AppRef,
};

struct SensorReadings(core::array::IntoIter<u8, 2>);

impl Stream for SensorReadings {
    type Item = Result<u8, ()>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.next().map(Ok))
    }
}

#[test]
fn app_ref_reads_watches_and_refreshes_async_providers() -> Result<(), ContainerError> {
    static REMOTE_LEVEL: FutureProvider<u8, ()> =
        FutureProvider::new("remote_level", |_| Box::pin(async { Ok(25) }));
    static SENSOR_LEVEL: StreamProvider<u8, ()> = StreamProvider::new("sensor_level", |_| {
        Box::pin(SensorReadings([21, 20].into_iter()))
    });

    let mut container = ProviderContainer::new();
    let changes = Rc::new(Cell::new(0));
    let observed = Rc::clone(&changes);
    let mut app = AppRef::with_on_change(&mut container, move || observed.set(observed.get() + 1));
    assert_eq!(app.watch(&REMOTE_LEVEL)?, Loading);
    assert_eq!(app.watch(&SENSOR_LEVEL)?, Loading);
    assert_eq!(changes.get(), 0);

    let mut cx = Context::from_waker(Waker::noop());
    let report = app.poll_async(&mut cx);
    assert!(report.refresh.is_success() && report.failures.is_empty());
    assert_eq!(changes.get(), 2);
    assert_eq!(app.read(&REMOTE_LEVEL)?, Data(25));
    assert_eq!(app.read(&SENSOR_LEVEL)?, Data(21));

    assert_eq!(app.refresh(&REMOTE_LEVEL)?, Loading);
    assert_eq!(changes.get(), 3);
    let report = app.poll_async(&mut cx);
    assert!(report.refresh.is_success() && report.failures.is_empty());
    assert_eq!(changes.get(), 5);
    assert_eq!(app.watch(&REMOTE_LEVEL)?, Data(25));
    assert_eq!(app.watch(&SENSOR_LEVEL)?, Data(20));
    Ok(())
}
