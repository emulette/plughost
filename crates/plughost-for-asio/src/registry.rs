//! The ASIO drivers installed, which the registry lists.

use plughost_device::AudioError;
use plughost_device::audio::DeviceId;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::core::GUID;
use windows_registry::LOCAL_MACHINE;

/// What a driver's ID begins with, before its class ID in braces.
pub(crate) const PREFIX: &str = "asio:";

/// An ASIO driver of the system.
#[derive(Clone, Debug)]
pub(crate) struct Installed {
    pub(crate) name: String,
    pub(crate) clsid: GUID,
}

impl Installed {
    pub(crate) fn id(&self) -> DeviceId {
        // A `GUID` is written in upper case.
        DeviceId::new(format!("{PREFIX}{{{:?}}}", self.clsid))
    }
}

/// The drivers installed for programs of this one's architecture. One whose entry names no class is
/// left out.
pub(crate) fn installed() -> Result<Vec<Installed>, AudioError> {
    let drivers = match LOCAL_MACHINE.open(r"SOFTWARE\ASIO") {
        Ok(drivers) => drivers,
        Err(error) if error.code().0 == ERROR_FILE_NOT_FOUND.to_hresult().0 => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(AudioError::System(error.code().0)),
    };
    let entry = |key: String| {
        let driver = drivers.open(&key).ok()?;
        let clsid = driver.get_string("CLSID").ok()?;
        let clsid = clsid.trim().strip_prefix('{')?.strip_suffix('}')?;
        let name = (driver.get_string("Description").ok()).filter(|name| !name.is_empty());
        Some(Installed {
            clsid: GUID::try_from(clsid).ok()?,
            name: name.unwrap_or(key),
        })
    };
    let keys = (drivers.keys()).map_err(|error| AudioError::System(error.code().0))?;
    Ok(keys.filter_map(entry).collect())
}
