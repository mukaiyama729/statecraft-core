use crate::provider::base::ProviderId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerError {
    TypeMismatch,
    MissingState,
    CircularDependency(ProviderId),
    SubscriptionIdExhausted,
}
