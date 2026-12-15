use core::{
    future::Future,
    task::{Context, Poll, Waker},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Wake,
    thread::{self, Thread},
    time::Duration,
};

use embassy_time::MockDriver;

struct ThreadWake {
    thread: Thread,
    notified: AtomicBool,
}

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.notified.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// Run a never-ending StateBus runtime together with a finite application future.
pub fn run<R, A>(runtime: R, application: A) -> A::Output
where
    R: Future,
    A: Future,
{
    MockDriver::get().reset();

    let mut runtime = Box::pin(runtime);
    let mut application = Box::pin(application);
    let state = Arc::new(ThreadWake {
        thread: thread::current(),
        notified: AtomicBool::new(true),
    });
    let waker = Waker::from(Arc::clone(&state));
    let mut context = Context::from_waker(&waker);

    loop {
        match runtime.as_mut().poll(&mut context) {
            Poll::Pending => {}
            Poll::Ready(_) => panic!("StateBus runtime returned unexpectedly"),
        }

        if let Poll::Ready(output) = application.as_mut().poll(&mut context) {
            return output;
        }

        if !state.notified.swap(false, Ordering::AcqRel) {
            thread::park_timeout(Duration::from_secs(5));
            assert!(
                state.notified.swap(false, Ordering::AcqRel),
                "reactive example timed out waiting for the runtime"
            );
        }
    }
}
