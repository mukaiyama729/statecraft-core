use alloc::{boxed::Box, collections::VecDeque, rc::Rc};
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

/// Owned, pinned, `#![no_std]` future type used by async providers (`!Send` allowed because
/// `ProviderContainer` is single-owner).
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;

/// Owned, pinned, `#![no_std]` stream type used by stream providers.
pub type BoxStream<T> = Pin<Box<dyn PollStream<Item = T> + 'static>>;

/// Minimal `#![no_std]` stream trait (avoids requiring external `futures-core` crate).
pub trait PollStream {
    type Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>>;
}

struct PollFnStream<F>(F);

impl<T, F> PollStream for PollFnStream<F>
where
    F: FnMut(&mut Context<'_>) -> Poll<Option<T>>,
{
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // SAFETY: `PollFnStream` is never structurally pinned.
        let this = unsafe { self.get_unchecked_mut() };
        (this.0)(cx)
    }
}

/// Creates a [`BoxStream`] from a polling closure, analogous to `core::future::poll_fn`.
pub fn poll_fn_stream<T: 'static, F>(f: F) -> BoxStream<T>
where
    F: FnMut(&mut Context<'_>) -> Poll<Option<T>> + 'static,
{
    Box::pin(PollFnStream(f))
}

/// Creates a [`BoxStream`] from any fixed/iterable sequence of items.
pub fn iter_stream<I>(iter: I) -> BoxStream<I::Item>
where
    I: IntoIterator + 'static,
    I::IntoIter: 'static,
    I::Item: 'static,
{
    let mut it = iter.into_iter();
    poll_fn_stream(move |_cx| Poll::Ready(it.next()))
}

/// Yield handle passed into generator-style `#[stream_provider]` and `#[stream_notifier]` async functions.
///
/// Allows emitting stream items using standard `async`/`await` syntax without external `futures` crates:
/// ```ignore
/// emitter.emit_data(sensor_val).await;
/// ```
pub struct StreamEmitter<T, E = &'static str> {
    queue: Rc<RefCell<VecDeque<Result<T, E>>>>,
}

impl<T, E> Clone for StreamEmitter<T, E> {
    fn clone(&self) -> Self {
        Self {
            queue: Rc::clone(&self.queue),
        }
    }
}

impl<T, E> StreamEmitter<T, E> {
    pub fn emit(&self, item: Result<T, E>) -> EmitYield {
        self.queue.borrow_mut().push_back(item);
        EmitYield { yielded: false }
    }

    pub fn emit_data(&self, value: T) -> EmitYield {
        self.emit(Ok(value))
    }

    pub fn emit_error(&self, err: E) -> EmitYield {
        self.emit(Err(err))
    }
}

/// Future returned by [`StreamEmitter::emit`], yielding control once so [`ProviderContainer`]
/// immediately observes and propagates each emitted item in order.
pub struct EmitYield {
    yielded: bool,
}

impl Future for EmitYield {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.yielded {
            Poll::Ready(())
        } else {
            self.yielded = true;
            Poll::Pending
        }
    }
}

struct EmitterStream<T, E> {
    queue: Rc<RefCell<VecDeque<Result<T, E>>>>,
    producer: BoxFuture<()>,
    done: bool,
}

impl<T: 'static, E: 'static> PollStream for EmitterStream<T, E> {
    type Item = Result<T, E>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(item) = self.queue.borrow_mut().pop_front() {
            return Poll::Ready(Some(item));
        }

        if self.done {
            return Poll::Ready(None);
        }

        if self.producer.as_mut().poll(cx).is_ready() {
            self.done = true;
        }

        if let Some(item) = self.queue.borrow_mut().pop_front() {
            Poll::Ready(Some(item))
        } else if self.done {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

/// Builds a [`BoxStream`] from an `async` producer function and a [`StreamEmitter`].
pub fn async_stream<T, E, F, Fut>(producer_fn: F) -> BoxStream<Result<T, E>>
where
    T: 'static,
    E: 'static,
    F: FnOnce(StreamEmitter<T, E>) -> Fut,
    Fut: Future<Output = ()> + 'static,
{
    let queue = Rc::new(RefCell::new(VecDeque::new()));
    let emitter = StreamEmitter {
        queue: Rc::clone(&queue),
    };
    let producer = Box::pin(producer_fn(emitter));
    Box::pin(EmitterStream {
        queue,
        producer,
        done: false,
    })
}

/// Wraps a pre-constructed producer `BoxFuture<()>` paired with its `StreamEmitter`.
pub fn stream_from_parts<T: 'static, E: 'static>(
    emitter: StreamEmitter<T, E>,
    producer: BoxFuture<()>,
) -> BoxStream<Result<T, E>> {
    Box::pin(EmitterStream {
        queue: emitter.queue,
        producer,
        done: false,
    })
}

pub(crate) type EmitterQueue<T, E> = Rc<RefCell<VecDeque<Result<T, E>>>>;

pub(crate) fn new_emitter_pair<T, E>() -> (StreamEmitter<T, E>, EmitterQueue<T, E>)
{
    let queue = Rc::new(RefCell::new(VecDeque::new()));
    (
        StreamEmitter {
            queue: Rc::clone(&queue),
        },
        queue,
    )
}

pub(crate) fn box_emitter_stream<T: 'static, E: 'static>(
    queue: EmitterQueue<T, E>,
    producer: BoxFuture<()>,
) -> BoxStream<Result<T, E>> {
    Box::pin(EmitterStream {
        queue,
        producer,
        done: false,
    })
}
