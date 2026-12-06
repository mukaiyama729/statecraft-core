use core::marker::PhantomData;

use crate::{
    container::provider_container::{ContainerError, ProviderContainer},
    provider::base::ProviderId,
};

pub struct NotifierContext<'a, T: 'static> {
    container: &'a mut ProviderContainer,
    provider_id: ProviderId,

    marker: PhantomData<fn() -> T>,
}

impl<'a, T: 'static> NotifierContext<'a, T> {
    pub(crate) fn new(container: &'a mut ProviderContainer, provider_id: ProviderId) -> Self {
        Self {
            container,
            provider_id,
            marker: PhantomData,
        }
    }

    pub fn provider_id(&self) -> ProviderId {
        self.provider_id
    }

    // Getter
    pub fn state(&self) -> Result<&T, ContainerError> {
        self.container.cached_state::<T>(self.provider_id)
    }

    // Setter
    pub fn set_state(&mut self, next: T) -> Result<(), ContainerError> {
        self.container.commit_value(self.provider_id, next, None)
    }

    // 現在の状態に基づいて次の状態を生成
    pub fn update_state<F>(&mut self, update: F) -> Result<(), ContainerError>
    where
        F: FnOnce(&T) -> T,
    {
        let next = {
            let previous = self.state()?;

            update(previous)
        };

        self.set_state(next)
    }
}
