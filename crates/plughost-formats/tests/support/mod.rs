//! Fixture locations, the lock that runs a binary's native tests one at a time, and the
//! repository's counting allocator, which each test binary that declares `mod support;` installs as
//! its global allocator.
#![allow(
    dead_code,
    reason = "every test target that declares this module uses a different part of it"
)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[path = "../../../../test-support/allocator.rs"]
mod allocator;

/// Runs `call` and returns its result with the allocations, reallocations, and deallocations the
/// current thread made meanwhile.
pub(crate) fn heap_requests<T>(call: impl FnOnce() -> T) -> (T, u64) {
    let (value, heap) = allocator::measure(call);
    (value, heap.requests())
}

/// The test plug-in `file`, such as `plughost-test-delay.clap`, that `scripts/build-test-plugins.sh`
/// or `.ps1` builds.
pub(crate) fn test_plugin(file: &str) -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "../../target/test-plugins",
        file,
    ]
    .iter()
    .collect()
}

mod delay {
    include!("../../../../test-plugins/delay/variants.rs");
}

pub(crate) use delay::Variant as DelayVariant;

/// The delay fixture's variant whose bundle is `plughost-test-{name}`.
pub(crate) fn delay_variant(name: &str) -> DelayVariant {
    DelayVariant::of_module(&format!("plughost-test-{name}"))
        .unwrap_or_else(|| panic!("no delay variant {name}"))
}

/// The VST3 class ID of the delay fixture's `variant`, as hexadecimal text.
pub(crate) fn delay_vst3_class(variant: DelayVariant) -> String {
    format!("706C7567686F737444656C61{:08X}", variant.id())
}

/// Holds the binary's native tests to one at a time, as one host thread would load and call the
/// plug-ins. A failed test does not fail the ones after it.
pub(crate) fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Loads a test plug-in's CLAP module.
#[cfg(feature = "clap")]
pub(crate) fn clap_entry(bundle: &std::path::Path) -> plughost_formats::clap::Entry {
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    unsafe { plughost_formats::clap::Entry::load(bundle) }.unwrap()
}
