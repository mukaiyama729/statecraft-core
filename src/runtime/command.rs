use alloc::boxed::Box;

use super::actor::Actor;

/// A request that can move from a client task to the container owner.
pub(super) type Command = Box<dyn FnOnce(&mut Actor) + Send + 'static>;
