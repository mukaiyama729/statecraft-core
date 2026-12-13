mod actor;
mod bus;
mod command;
mod driver;
mod handle;
mod response;
mod subscription;

pub use bus::StateBus;
pub use driver::RuntimeConfig;
pub use handle::StateHandle;
pub use subscription::StateSubscription;

#[cfg(all(test, feature = "embassy"))]
mod type_tests {
    use super::{StateBus, StateHandle, StateSubscription};

    #[test]
    fn shared_runtime_handles_can_cross_cores() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_send<T: Send>() {}

        assert_send_sync::<StateBus<16>>();
        assert_send_sync::<StateHandle<16>>();
        assert_send::<StateSubscription<u32, 16>>();
    }
}
