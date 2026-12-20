use crate::{
    container::ContainerError,
    provider::{Provider, functional::TryProviderFactory},
};

use super::RuntimeRef;

/// A reactive projection of provider state that can drive an application task.
///
/// The view is a regular auto-disposed provider. Its watched dependencies are
/// tracked by the existing dependency graph; `run` forwards each observed view
/// update to the caller's render function.
pub struct Consumer<V: 'static> {
    view_provider: Provider<V>,
}

impl<V: 'static> Consumer<V> {
    pub const fn new(name: &'static str, builder: TryProviderFactory<V>) -> Self {
        Self {
            view_provider: Provider::try_new(name, builder).auto_dispose(),
        }
    }

    /// Return the provider backing this consumer's view.
    pub fn provider(&'static self) -> &'static Provider<V> {
        &self.view_provider
    }
}

impl<V> Consumer<V>
where
    V: Clone + PartialEq + Send + 'static,
{
    /// Render the initial view and every later observed change.
    ///
    /// The task runs until it is cancelled. Subscription delivery uses the
    /// runtime's latest-value signal, so rapid intermediate views can coalesce.
    pub async fn run<const N: usize, F>(
        &'static self,
        ref_: RuntimeRef<N>,
        mut render: F,
    ) -> Result<(), ContainerError>
    where
        F: FnMut(V),
    {
        let mut subscription = ref_.watch(&self.view_provider).await?;

        loop {
            render(subscription.changed().await);
        }
    }
}
