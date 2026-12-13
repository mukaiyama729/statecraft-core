use crate::{
    element::ProviderElement,
    provider::{Family, ProviderBase, ProviderId},
    reference::{
        Ref,
        build_context::{BuildContext, BuildFrame},
    },
    subscription::Subscription,
};

use super::{ContainerError, ProviderContainer, ProviderPointer};

impl ProviderContainer {
    pub(super) fn mount_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<ProviderId, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: PartialEq + 'static,
    {
        let id = self.families.id_for(family.id(), argument)?;

        self.pointer_manager.upsert_with(id, || {
            let element = ProviderElement::<T>::from_id(id, |previous, next| previous != next);
            ProviderPointer::from_parts(family, element, Self::rebuild_family::<A, T>)
                .with_argument(argument.clone())
        });
        self.lifecycle.register(id, family.is_auto_dispose());

        Ok(id)
    }

    fn rebuild_family<A, T>(
        &mut self,
        id: ProviderId,
        frame: &BuildFrame<'_>,
    ) -> Result<(), ContainerError>
    where
        A: Clone + 'static,
        T: 'static,
    {
        let pointer = self
            .pointer_manager
            .get(id)
            .ok_or(ContainerError::MissingState)?;
        let family = pointer
            .definition::<Family<A, T>>()
            .ok_or(ContainerError::TypeMismatch)?;
        let argument = pointer
            .argument::<A>()
            .ok_or(ContainerError::TypeMismatch)?
            .clone();

        self.lifecycle.end_scope(id);

        let mut ref_ = Ref::new(BuildContext::new(self, frame));
        let value = family.create(&mut ref_, &argument)?;
        let (dependencies, scope) = ref_.into_parts();

        self.commit_build(id, value, dependencies, scope)
    }

    pub fn read_family<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> Result<T, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        let id = self.mount_family(family, argument)?;
        self.ensure_at_read_boundary(id)?;
        self.cached_state::<T>(id).cloned()
    }

    pub(crate) fn read_family_with_parent<A, T>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
        parent: Option<&BuildFrame<'_>>,
    ) -> Result<(ProviderId, T), ContainerError>
    where
        A: Ord + Clone + 'static,
        T: Clone + PartialEq + 'static,
    {
        let id = self.mount_family(family, argument)?;
        self.ensure_by_id(id, parent)?;
        let value = self.cached_state::<T>(id)?.clone();
        Ok((id, value))
    }

    pub fn listen_family<A, T, F>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
        callback: F,
        fire_immediately: bool,
    ) -> Result<Subscription, ContainerError>
    where
        A: Ord + Clone + 'static,
        T: PartialEq + 'static,
        F: FnMut(Option<&T>, &T) + 'static,
    {
        let id = self.mount_family(family, argument)?;
        self.ensure_by_id(id, None)?;
        self.register_listener(id, callback, fire_immediately)
    }

    pub fn invalidate_family<A: Ord + 'static, T: 'static>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> bool {
        self.families
            .lookup(family.id(), argument)
            .is_some_and(|id| self.invalidate_by_id(id))
    }

    pub fn remove_family<A: Ord + 'static, T: 'static>(
        &mut self,
        family: &'static Family<A, T>,
        argument: &A,
    ) -> bool {
        let Some(id) = self.families.lookup(family.id(), argument) else {
            return false;
        };

        let removed = self.remove_by_id(id);
        if removed {
            self.reconcile_lifecycle();
        }
        removed
    }
}
