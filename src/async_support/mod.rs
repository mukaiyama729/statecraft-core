pub mod async_value;
pub(crate) mod driver;
pub mod stream;

pub use async_value::AsyncValue;
pub use stream::{
    BoxFuture, BoxStream, EmitYield, PollStream, StreamEmitter, async_stream, iter_stream,
    poll_fn_stream, stream_from_parts,
};

#[doc(hidden)]
pub fn __box_pin<F>(future: F) -> BoxFuture<F::Output>
where
    F: core::future::Future + 'static,
{
    alloc::boxed::Box::pin(future)
}

#[doc(hidden)]
pub fn __build_emitter_stream<T, E, F>(build_fn: F) -> BoxStream<Result<T, E>>
where
    T: 'static,
    E: 'static,
    F: FnOnce(StreamEmitter<T, E>) -> BoxFuture<()>,
{
    let (emitter, queue) = stream::new_emitter_pair::<T, E>();
    let producer = build_fn(emitter);
    stream::box_emitter_stream(queue, producer)
}
