use crate::{async_runtime::AsyncValue, container::ContainerError, provider::ReadableProvider};

use super::{handle::StateHandle, subscription::StateSubscription};

/// Application-facing operations for a running state runtime.
///
/// `RuntimeRef` reuses the command-backed handle so it never accesses the
/// container directly. Provider builds continue to use `Ref` or `AsyncRef`.
pub type RuntimeRef<const N: usize> = StateHandle<N>;

impl<const N: usize> StateHandle<N> {
    /// Subscribe to the provider's current state and subsequent changes.
    pub async fn watch<P>(
        &self,
        provider: &'static P,
    ) -> Result<StateSubscription<P::State, N>, ContainerError>
    where
        P: ReadableProvider,
        P::State: Clone + Send,
    {
        self.subscribe(provider).await
    }

    /// Wait until an async provider reaches `Data` or `Error`.
    ///
    /// Loading and refresh/reload states are skipped. The subscription observes
    /// the latest state, so intermediate updates may be coalesced.
    pub async fn read_future<P, T, E>(
        &self,
        provider: &'static P,
    ) -> Result<Result<T, E>, ContainerError>
    where
        P: ReadableProvider<State = AsyncValue<T, E>>,
        T: Clone + Send + 'static,
        E: Clone + Send + 'static,
    {
        let mut subscription = self.watch(provider).await?;

        loop {
            match subscription.changed().await {
                AsyncValue::Data(value) => return Ok(Ok(value)),
                AsyncValue::Error(error) => return Ok(Err(error)),
                AsyncValue::Loading | AsyncValue::Refreshing(_) | AsyncValue::Reloading(_) => {}
            }
        }
    }
}
