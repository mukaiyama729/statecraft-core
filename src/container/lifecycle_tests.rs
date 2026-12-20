use alloc::{boxed::Box, rc::Rc, vec::Vec};
use core::{
    any::Any,
    cell::RefCell,
    future::pending,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    task::{Context, Waker},
};

use crate::{
    async_runtime::AsyncValue,
    container::{ContainerError, ProviderContainer},
    lifecycle::{KeepAliveLink, ProviderObserver},
    provider::{Family, FutureProvider, Provider, ProviderId, SelectProvider},
};

#[test]
fn auto_dispose_and_resume() -> Result<(), ContainerError> {
    static CANCELS: AtomicUsize = AtomicUsize::new(0);
    static RESUMES: AtomicUsize = AtomicUsize::new(0);
    static DISPOSES: AtomicUsize = AtomicUsize::new(0);
    static SENSOR: Provider<u32> = Provider::new("sensor", |r| {
        r.on_cancel(|| {
            CANCELS.fetch_add(1, Relaxed);
        });
        r.on_resume(|| {
            RESUMES.fetch_add(1, Relaxed);
        });
        r.on_dispose(|| {
            DISPOSES.fetch_add(1, Relaxed);
        });
        100
    })
    .auto_dispose();

    let mut container = ProviderContainer::new();
    let subscription = container.listen(&SENSOR, |_, _| {})?;
    assert!(container.is_active(&SENSOR));
    assert_eq!(RESUMES.load(Relaxed), 0);

    assert!(container.unsubscribe(&subscription));
    assert!(!container.is_active(&SENSOR));
    assert_eq!(CANCELS.load(Relaxed), 1);
    assert!(container.exists(&SENSOR));
    assert_eq!(container.pending_disposal_count(), 1);

    let subscription = container.listen(&SENSOR, |_, _| {})?;
    assert_eq!(RESUMES.load(Relaxed), 1);
    assert_eq!(container.flush().disposed, 0);

    assert!(container.unsubscribe(&subscription));
    assert_eq!(container.flush().disposed, 1);
    assert!(!container.exists(&SENSOR));
    assert_eq!(CANCELS.load(Relaxed), 2);
    assert_eq!(DISPOSES.load(Relaxed), 1);
    Ok(())
}

#[test]
fn keep_transitive_dependencies_alive() -> Result<(), ContainerError> {
    static A: Provider<u32> = Provider::new("a", |_| 10).auto_dispose();
    static B: Provider<u32> = Provider::try_new("b", |r| r.watch(&A)).auto_dispose();
    static C: Provider<u32> = Provider::try_new("c", |r| r.watch(&B)).auto_dispose();

    let mut container = ProviderContainer::new();
    let subscription = container.listen(&C, |_, _| {})?;
    assert_eq!(container.flush().disposed, 0);
    assert!(container.exists(&A));
    assert!(container.exists(&B));
    assert!(container.exists(&C));
    assert!(container.is_active(&A));

    assert!(container.unsubscribe(&subscription));
    assert_eq!(container.flush().disposed, 3);
    assert!(container.is_empty());
    Ok(())
}

#[test]
fn keep_alive_prevents_disposal() -> Result<(), ContainerError> {
    static A: Provider<u32> = Provider::new("a", |_| 10).auto_dispose();

    let mut container = ProviderContainer::new();
    let link: Rc<RefCell<Option<KeepAliveLink>>> = Rc::new(RefCell::new(None));
    let captured = Rc::clone(&link);
    container.override_with(&A, move |r| {
        *captured.borrow_mut() = Some(r.keep_alive());
        Ok(10)
    });

    let subscription = container.listen(&A, |_, _| {})?;
    assert!(container.unsubscribe(&subscription));
    assert_eq!(container.flush().disposed, 0);
    assert!(container.exists(&A));

    drop(link.borrow_mut().take());
    assert_eq!(container.flush().disposed, 1);
    assert!(!container.exists(&A));
    Ok(())
}

#[test]
fn dispose_previous_build_scope() -> Result<(), ContainerError> {
    static DISPOSES: AtomicUsize = AtomicUsize::new(0);
    static A: Provider<u32> = Provider::new("a", |r| {
        r.on_dispose(|| {
            DISPOSES.fetch_add(1, Relaxed);
        });
        10
    });

    let mut container = ProviderContainer::new();
    container.read(&A)?;
    assert_eq!(DISPOSES.load(Relaxed), 0);

    container.refresh(&A)?;
    assert_eq!(DISPOSES.load(Relaxed), 1);

    assert!(container.remove(&A));
    assert_eq!(DISPOSES.load(Relaxed), 2);
    Ok(())
}

#[test]
fn dispose_cancels_pending_future() -> Result<(), ContainerError> {
    static DROPS: AtomicUsize = AtomicUsize::new(0);

    struct DropProbe;

    impl Drop for DropProbe {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Relaxed);
        }
    }

    static FUTURE: FutureProvider<u32, ()> = FutureProvider::new("future", |_| {
        Box::pin(async {
            let _probe = DropProbe;
            pending::<Result<u32, ()>>().await
        })
    })
    .auto_dispose();

    let mut container = ProviderContainer::new();
    let subscription = container.listen(&FUTURE, |_, _| {})?;
    container.poll_async(&mut Context::from_waker(Waker::noop()));
    assert_eq!(container.read(&FUTURE)?, AsyncValue::Loading);
    assert_eq!(container.live_async_jobs(), 1);

    assert!(container.unsubscribe(&subscription));
    assert_eq!(container.flush().disposed, 1);
    assert_eq!(container.live_async_jobs(), 0);
    assert_eq!(DROPS.load(Relaxed), 1);
    assert!(!container.exists(&FUTURE));
    Ok(())
}

#[test]
fn family_caches_each_argument() -> Result<(), ContainerError> {
    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    static MOTOR: Family<u8, u32> = Family::new("motor", |_, id| {
        BUILDS.fetch_add(1, Relaxed);
        Ok(u32::from(*id) * 10)
    });

    let mut container = ProviderContainer::new();
    assert_eq!(container.read_family(&MOTOR, &1)?, 10);
    assert_eq!(container.read_family(&MOTOR, &2)?, 20);
    assert_eq!(container.read_family(&MOTOR, &1)?, 10);
    assert_eq!(BUILDS.load(Relaxed), 2);

    assert!(container.invalidate_family(&MOTOR, &1));
    assert_eq!(container.read_family(&MOTOR, &1)?, 10);
    assert_eq!(container.read_family(&MOTOR, &2)?, 20);
    assert_eq!(BUILDS.load(Relaxed), 3);
    Ok(())
}

#[test]
fn dispose_unused_family_member() -> Result<(), ContainerError> {
    static MOTOR: Family<u8, u32> = Family::new("motor", |_, id| Ok(u32::from(*id))).auto_dispose();

    let mut container = ProviderContainer::new();
    let a = container.listen_family(&MOTOR, &1, |_, _| {}, false)?;
    let _b = container.listen_family(&MOTOR, &2, |_, _| {}, false)?;
    assert_eq!(container.len(), 2);

    assert!(container.unsubscribe(&a));
    assert_eq!(container.flush().disposed, 1);
    assert_eq!(container.len(), 1);
    assert!(!container.invalidate_family(&MOTOR, &1));
    assert!(container.invalidate_family(&MOTOR, &2));
    Ok(())
}

#[test]
fn override_propagates_changes() -> Result<(), ContainerError> {
    static SPEED: Provider<u32> = Provider::new("speed", |_| 10);
    static DOUBLE: Provider<u32> = Provider::try_new("double", |r| Ok(r.watch(&SPEED)? * 2));

    let mut container = ProviderContainer::new();
    assert_eq!(container.read(&DOUBLE)?, 20);

    container.override_with_value(&SPEED, 50);
    assert_eq!(container.read(&DOUBLE)?, 100);

    assert!(container.remove_override(&SPEED));
    assert_eq!(container.read(&DOUBLE)?, 20);
    Ok(())
}

#[test]
fn select_prevents_unnecessary_rebuild() -> Result<(), ContainerError> {
    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    static ROBOT: Provider<(u32, u32)> = Provider::new("robot", |_| (10, 100));
    static SPEED: SelectProvider<Provider<(u32, u32)>, u32> =
        SelectProvider::new("speed", &ROBOT, |state| state.0);
    static MOTOR_OUTPUT: Provider<u32> = Provider::try_new("motor_output", |r| {
        BUILDS.fetch_add(1, Relaxed);
        Ok(r.watch(&SPEED)? * 2)
    });

    let mut container = ProviderContainer::new();
    let _subscription = container.listen(&MOTOR_OUTPUT, |_, _| {})?;
    assert_eq!(container.read(&MOTOR_OUTPUT)?, 20);

    container.override_with_value(&ROBOT, (10, 90));
    assert!(container.flush().is_success());
    assert_eq!(BUILDS.load(Relaxed), 1);

    container.override_with_value(&ROBOT, (20, 90));
    assert!(container.flush().is_success());
    assert_eq!(BUILDS.load(Relaxed), 2);
    assert_eq!(container.read(&MOTOR_OUTPUT)?, 40);
    Ok(())
}

#[test]
fn observer_receives_state_events() -> Result<(), ContainerError> {
    struct Observer {
        values: Rc<RefCell<Vec<u32>>>,
    }

    impl ProviderObserver for Observer {
        fn did_add(&mut self, _: ProviderId, value: &dyn Any) {
            if let Some(value) = value.downcast_ref::<u32>() {
                self.values.borrow_mut().push(*value);
            }
        }

        fn did_update(&mut self, _: ProviderId, _: Option<&dyn Any>, next: &dyn Any) {
            if let Some(next) = next.downcast_ref::<u32>() {
                self.values.borrow_mut().push(*next);
            }
        }
    }

    static A: Provider<u32> = Provider::new("a", |_| 10);
    let mut container = ProviderContainer::new();
    let values = Rc::new(RefCell::new(Vec::new()));
    container.add_observer(Observer {
        values: Rc::clone(&values),
    });

    container.read(&A)?;
    container.override_with_value(&A, 20);
    container.read(&A)?;
    assert_eq!(values.borrow().as_slice(), &[10, 20]);
    Ok(())
}
