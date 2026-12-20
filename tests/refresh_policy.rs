use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use statecraft_core::{
    container::{ProviderContainer, RefreshPolicy},
    provider::Provider,
};

static SOURCE_VALUE: AtomicU32 = AtomicU32::new(1);
static SOURCE_BUILDS: AtomicUsize = AtomicUsize::new(0);
static DERIVED_BUILDS: AtomicUsize = AtomicUsize::new(0);

static SOURCE: Provider<u32> = Provider::new("refresh-policy-source", |_| {
    SOURCE_BUILDS.fetch_add(1, Ordering::Relaxed);
    SOURCE_VALUE.load(Ordering::Relaxed)
});

static DERIVED: Provider<u32> = Provider::try_new("refresh-policy-derived", |ref_| {
    DERIVED_BUILDS.fetch_add(1, Ordering::Relaxed);
    Ok(ref_.watch(&SOURCE)? * 2)
});

#[test]
fn all_mounted_refreshes_an_unobserved_derived_provider() {
    SOURCE_VALUE.store(1, Ordering::Relaxed);
    SOURCE_BUILDS.store(0, Ordering::Relaxed);
    DERIVED_BUILDS.store(0, Ordering::Relaxed);

    let mut container = ProviderContainer::new();
    container.set_refresh_policy(RefreshPolicy::AllMounted);

    assert_eq!(container.read(&DERIVED), Ok(2));
    assert_eq!(SOURCE_BUILDS.load(Ordering::Relaxed), 1);
    assert_eq!(DERIVED_BUILDS.load(Ordering::Relaxed), 1);

    SOURCE_VALUE.store(2, Ordering::Relaxed);
    assert!(container.invalidate(&SOURCE));
    assert!(container.flush().is_success());

    // The dependency chain was refreshed even though DERIVED has no listener.
    assert_eq!(SOURCE_BUILDS.load(Ordering::Relaxed), 2);
    assert_eq!(DERIVED_BUILDS.load(Ordering::Relaxed), 2);
    assert_eq!(container.read(&DERIVED), Ok(4));
}
