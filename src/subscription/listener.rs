use alloc::rc::Rc;
use core::any::Any;
use core::marker::PhantomData;

use crate::container::provider_container::ContainerError;

pub(crate) trait ErasedListener {
    fn notify(
        &mut self,
        previous: Option<&dyn Any>,
        next: &dyn Any,
        async_revision: Option<(u64, u64)>,
    ) -> Result<(), ContainerError>;
}

pub(crate) struct Listener<T, F> {
    callback: F,
    marker: PhantomData<fn(&T)>,
}

impl<T, F> Listener<T, F> {
    pub(crate) fn new(callback: F) -> Self {
        Self {
            callback,
            marker: PhantomData,
        }
    }
}

impl<T, F> ErasedListener for Listener<T, F>
where
    T: 'static,
    F: FnMut(Option<&T>, &T),
{
    fn notify(
        &mut self,
        previous: Option<&dyn Any>,
        next: &dyn Any,
        _async_revision: Option<(u64, u64)>,
    ) -> Result<(), ContainerError> {
        let next = next
            .downcast_ref::<Rc<T>>()
            .ok_or(ContainerError::TypeMismatch)?;

        let previous = match previous {
            Some(value) => Some(
                value
                    .downcast_ref::<Rc<T>>()
                    .ok_or(ContainerError::TypeMismatch)?,
            ),

            None => None,
        };

        (self.callback)(previous.map(Rc::as_ref), next.as_ref());

        Ok(())
    }
}

/// Internal listener variant for consumers that need to retain a state snapshot.
pub(crate) struct SharedListener<T, F> {
    callback: F,
    marker: PhantomData<fn(&T)>,
}

impl<T, F> SharedListener<T, F> {
    pub(crate) fn new(callback: F) -> Self {
        Self {
            callback,
            marker: PhantomData,
        }
    }
}

impl<T, F> ErasedListener for SharedListener<T, F>
where
    T: 'static,
    F: FnMut(Option<Rc<T>>, Rc<T>, Option<(u64, u64)>),
{
    fn notify(
        &mut self,
        previous: Option<&dyn Any>,
        next: &dyn Any,
        async_revision: Option<(u64, u64)>,
    ) -> Result<(), ContainerError> {
        let next = next
            .downcast_ref::<Rc<T>>()
            .ok_or(ContainerError::TypeMismatch)?;

        let previous = match previous {
            Some(value) => Some(
                value
                    .downcast_ref::<Rc<T>>()
                    .ok_or(ContainerError::TypeMismatch)?
                    .clone(),
            ),
            None => None,
        };

        (self.callback)(previous, next.clone(), async_revision);
        Ok(())
    }
}
