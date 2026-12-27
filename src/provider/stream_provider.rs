use crate::{
    async_support::{
        async_value::AsyncValue,
        stream::{BoxFuture, BoxStream, StreamEmitter, box_emitter_stream, new_emitter_pair},
    },
    container::provider_container::ContainerError,
    provider::{
        base::{ProviderBase, ProviderId, ProviderMeta, ReadableProvider},
        functional::Comparator,
        override_provider::ProviderOverride,
    },
    reference::provider_ref::Ref,
};

pub type StreamProviderFactory<T, E> = for<'a> fn(&mut Ref<'a>) -> BoxStream<Result<T, E>>;

pub type EmitterStreamFactory<T, E> =
    for<'a> fn(&mut Ref<'a>, StreamEmitter<T, E>) -> BoxFuture<()>;

enum StreamSource<T: 'static, E: 'static> {
    Poll(StreamProviderFactory<T, E>),
    Emitter(EmitterStreamFactory<T, E>),
}

/// Reactive stream provider whose state is [`AsyncValue<T, E>`], updating continuously as items arrive.
///
/// Automatically drops/cancels the active stream on rebuild or `auto_dispose`.
pub struct StreamProvider<T: 'static, E: 'static = &'static str> {
    meta: ProviderMeta,
    source: StreamSource<T, E>,
    comparator: Comparator<AsyncValue<T, E>>,
}

impl<T: PartialEq + 'static, E: PartialEq + 'static> StreamProvider<T, E> {
    pub const fn new(name: &'static str, factory: StreamProviderFactory<T, E>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            source: StreamSource::Poll(factory),
            comparator: |prev, next| prev != next,
        }
    }

    pub const fn from_emitter(name: &'static str, factory: EmitterStreamFactory<T, E>) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            source: StreamSource::Emitter(factory),
            comparator: |prev, next| prev != next,
        }
    }
}

impl<T: 'static, E: 'static> StreamProvider<T, E> {
    pub const fn new_with_comparator(
        name: &'static str,
        factory: StreamProviderFactory<T, E>,
        comparator: Comparator<AsyncValue<T, E>>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            source: StreamSource::Poll(factory),
            comparator,
        }
    }

    pub const fn from_emitter_with_comparator(
        name: &'static str,
        factory: EmitterStreamFactory<T, E>,
        comparator: Comparator<AsyncValue<T, E>>,
    ) -> Self {
        Self {
            meta: ProviderMeta::new(name),
            source: StreamSource::Emitter(factory),
            comparator,
        }
    }

    pub const fn with_comparator(mut self, comparator: Comparator<AsyncValue<T, E>>) -> Self {
        self.comparator = comparator;
        self
    }

    pub const fn auto_dispose(mut self) -> Self {
        self.meta = self.meta.with_auto_dispose(true);
        self
    }

    pub fn id(&'static self) -> ProviderId {
        self.meta.id()
    }

    pub fn override_with<F>(&'static self, factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> AsyncValue<T, E> + 'static,
    {
        ProviderOverride::from_factory(self, factory)
    }

    pub fn override_with_stream<F>(&'static self, mut stream_factory: F) -> ProviderOverride
    where
        F: FnMut(&mut Ref<'_>) -> BoxStream<Result<T, E>> + 'static,
    {
        ProviderOverride::from_factory(self, move |ref_| {
            let stream = stream_factory(ref_);
            ref_.spawn_stream::<T, E>(stream);
            AsyncValue::Loading
        })
    }

    pub fn override_with_value(&'static self, value: AsyncValue<T, E>) -> ProviderOverride
    where
        T: Clone,
        E: Clone,
    {
        ProviderOverride::from_factory(self, move |_ref| value.clone())
    }

    pub fn override_with_data(&'static self, data: T) -> ProviderOverride
    where
        T: Clone,
        E: Clone,
    {
        self.override_with_value(AsyncValue::Data(data))
    }
}

impl<T: 'static, E: 'static> ProviderBase for StreamProvider<T, E> {
    type State = AsyncValue<T, E>;

    fn meta(&'static self) -> &'static ProviderMeta {
        &self.meta
    }
}

impl<T: 'static, E: 'static> ReadableProvider for StreamProvider<T, E> {
    fn create_state(&'static self, ref_: &mut Ref<'_>) -> Result<Self::State, ContainerError> {
        let stream = match &self.source {
            StreamSource::Poll(factory) => factory(ref_),
            StreamSource::Emitter(factory) => {
                let (emitter, queue) = new_emitter_pair::<T, E>();
                let producer = factory(ref_, emitter);
                box_emitter_stream(queue, producer)
            }
        };
        ref_.spawn_stream::<T, E>(stream);
        Ok(AsyncValue::Loading)
    }

    fn should_notify(&'static self, previous: &Self::State, next: &Self::State) -> bool {
        (self.comparator)(previous, next)
    }
}
