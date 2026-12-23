//! One short-lived, supervised helper per native CLAP provider operation.
use crate::Error;
use crate::helper::{Helper, Mode};
use plughost_core::ipc::{Request, Response};
use plughost_core::{
    HostIdentity, InputError, PresetDiscovery, PresetDiscoveryTarget, PresetLocation,
    PresetProviderInfo,
};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

/// How [`preset_providers`] and [`discover_presets`] run the helper that queries a bundle's
/// providers. Start from [`PresetQueryOptions::default`] and change what differs.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PresetQueryOptions {
    /// The identity presented to the providers (default: [`HostIdentity::default`]).
    pub host: HostIdentity,
    /// How long the query may take once the helper has started, the bundle's loading included
    /// (default: 30 seconds).
    pub timeout: Duration,
    /// Variables set in the helper's environment on top of the application's (default: none),
    /// as [`crate::SpawnOptions::environment`] sets them for a chain's helper: `HOME` (or
    /// the variables named there for Windows and Linux) moves the support folders a provider declares
    /// its locations in and reads its presets from. A later entry for the same name wins.
    pub environment: Vec<(OsString, OsString)>,
}

impl Default for PresetQueryOptions {
    fn default() -> PresetQueryOptions {
        PresetQueryOptions {
            host: HostIdentity::default(),
            timeout: Duration::from_secs(30),
            environment: Vec::new(),
        }
    }
}

impl PresetQueryOptions {
    /// These options presenting `host`.
    #[must_use]
    pub fn with_host(mut self, host: HostIdentity) -> PresetQueryOptions {
        self.host = host;
        self
    }

    /// These options with `timeout`.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> PresetQueryOptions {
        self.timeout = timeout;
        self
    }

    /// These options with `environment` set in the helper's.
    #[must_use]
    pub fn with_environment(
        mut self,
        environment: Vec<(OsString, OsString)>,
    ) -> PresetQueryOptions {
        self.environment = environment;
        self
    }
}

/// Lists CLAP providers and declared preset locations. Provider code runs only in a scan helper.
///
/// # Errors
///
/// Fails with [`Error::Input`] for an invalid host identity or a `bundle` path the helper
/// cannot take, [`Error::HelperStart`] when the helper does not start, an environment variable
/// the system refuses included, [`Error::Handshake`] or [`Error::ProtocolVersion`] when the scan
/// helper does not connect, [`Error::Operation`] when the helper cannot load the bundle or
/// query its providers, and [`Error::Crashed`], [`Error::TimedOut`], [`Error::Cancelled`] or
/// [`Error::Protocol`] when the helper fails.
pub fn preset_providers(
    helper: &Path,
    bundle: &Path,
    options: &PresetQueryOptions,
) -> Result<Vec<PresetProviderInfo>, Error> {
    options
        .host
        .validate()
        .map_err(|error| Error::Input { slot: None, error })?;
    if bundle.to_str().is_none() {
        return Err(path_encoding());
    }
    let mut helper = Helper::spawn(helper, Mode::Scan, &options.environment)?;
    match helper.request(
        Request::PresetProviders {
            bundle: bundle.to_owned(),
            host: options.host.clone(),
        },
        options.timeout,
    )? {
        Response::PresetProviders(providers) => Ok(providers),
        _ => Err(Error::Protocol),
    }
}
/// Queries metadata at one provider-declared location, preset/container file, or directory.
/// A directory is crawled for the provider's file types in one helper, and a file the provider
/// refuses is listed in `failed_files`. A crash or timeout ends only this short-lived helper and
/// fails the whole query; query the files of such a directory one by one to isolate the file.
///
/// # Errors
///
/// As [`preset_providers`], and [`Error::Input`] for a target that is not valid, and
/// [`Error::Operation`] when the provider refuses the location.
pub fn discover_presets(
    helper: &Path,
    bundle: &Path,
    target: &PresetDiscoveryTarget,
    options: &PresetQueryOptions,
) -> Result<PresetDiscovery, Error> {
    options
        .host
        .validate()
        .map_err(|error| Error::Input { slot: None, error })?;
    if bundle.to_str().is_none() || !encodable(&target.location) {
        return Err(path_encoding());
    }
    target
        .validate()
        .map_err(|error| Error::Input { slot: None, error })?;
    let mut helper = Helper::spawn(helper, Mode::Scan, &options.environment)?;
    match helper.request(
        Request::DiscoverPresets {
            bundle: bundle.to_owned(),
            host: options.host.clone(),
            target: target.clone(),
        },
        options.timeout,
    )? {
        Response::DiscoveredPresets(presets) => Ok(presets),
        _ => Err(Error::Protocol),
    }
}

/// Whether the helper's Unicode path protocol can carry `location`.
pub(crate) fn encodable(location: &PresetLocation) -> bool {
    match location {
        PresetLocation::File { path } => path.to_str().is_some(),
        PresetLocation::Plugin => true,
        _ => false,
    }
}

fn path_encoding() -> Error {
    Error::Input {
        slot: None,
        error: InputError::PathEncoding,
    }
}
