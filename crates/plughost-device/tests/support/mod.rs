//! What the tests of the system's audio devices share.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use plughost_device::audio::{DeviceChoice, DeviceId, DeviceInfo, devices};

/// How long a test waits for what it expects before it fails.
pub const WAIT: Duration = Duration::from_secs(10);

pub fn default_output() -> DeviceInfo {
    let mut devices = devices().unwrap().into_iter();
    devices.find(|device| device.default_output).unwrap()
}

/// Keeps the tests of a file that take it from playing and recording at the same time.
pub fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A device whose input is what its output plays, which nobody hears.
pub struct Loopback {
    pub output: DeviceChoice,
    pub input: DeviceChoice,
    /// Keeps the tests from hearing each other.
    _alone: MutexGuard<'static, ()>,
}

/// The loopback whose output `PLUGHOST_TEST_LOOPBACK` names by its ID. On macOS its input is
/// that device's; elsewhere it is a device of its own, which `PLUGHOST_TEST_LOOPBACK_INPUT` names.
pub fn loopback() -> Loopback {
    let alone = alone();
    let device = |variable: &str| {
        let id = std::env::var(variable).unwrap_or_else(|_| panic!("a device's ID in {variable}"));
        DeviceChoice::Id(DeviceId::new(id))
    };
    Loopback {
        output: device("PLUGHOST_TEST_LOOPBACK"),
        input: device(if cfg!(target_os = "macos") {
            "PLUGHOST_TEST_LOOPBACK"
        } else {
            "PLUGHOST_TEST_LOOPBACK_INPUT"
        }),
        _alone: alone,
    }
}
