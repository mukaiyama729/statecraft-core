use alloc::{boxed::Box, vec::Vec};
use core::any::Any;
use core::marker::PhantomData;

use crate::provider::base::ProviderId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DependencyEdge {
    pub(crate) subscriber: ProviderId,
    pub(crate) dependency: ProviderId,
}

impl DependencyEdge {
    pub(crate) const fn new(subscriber: ProviderId, dependency: ProviderId) -> Self {
        Self {
            subscriber,
            dependency,
        }
    }
}

pub(crate) trait EdgeFilter {
    fn should_dirty(&self, next_dep_value: &dyn Any) -> bool;
}

struct SelectFilter<T, S, F> {
    selector: F,
    cached: S,
    _marker: PhantomData<fn(&T) -> S>,
}

impl<T, S, F> EdgeFilter for SelectFilter<T, S, F>
where
    T: 'static,
    S: PartialEq + 'static,
    F: Fn(&T) -> S,
{
    fn should_dirty(&self, next_dep_value: &dyn Any) -> bool {
        let Some(typed) = next_dep_value.downcast_ref::<T>() else {
            return true;
        };
        (self.selector)(typed) != self.cached
    }
}

pub(crate) fn make_select_filter<T, S, F>(selector: F, cached: S) -> Box<dyn EdgeFilter>
where
    T: 'static,
    S: PartialEq + 'static,
    F: Fn(&T) -> S + 'static,
{
    Box::new(SelectFilter {
        selector,
        cached,
        _marker: PhantomData,
    })
}

pub(crate) enum EdgeCondition {
    Unconditional,
    Filtered(Vec<Box<dyn EdgeFilter>>),
}

impl EdgeCondition {
    pub(crate) fn add_filter(&mut self, filter: Box<dyn EdgeFilter>) {
        match self {
            EdgeCondition::Unconditional => {}
            EdgeCondition::Filtered(filters) => filters.push(filter),
        }
    }

    pub(crate) fn should_dirty(&self, next_dep_value: &dyn Any) -> bool {
        match self {
            EdgeCondition::Unconditional => true,
            EdgeCondition::Filtered(filters) => {
                filters.iter().any(|f| f.should_dirty(next_dep_value))
            }
        }
    }
}
