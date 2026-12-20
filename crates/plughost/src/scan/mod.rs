//! Scanning installed plugins in helper processes, one helper per bundle.

mod bundle;
mod cache;
#[cfg(test)]
mod catalog_tests;
mod control;
mod execute;
use control::Work;
pub use control::{ScanControl, ScanEvent, ScanItem, ScanStage, ScanTarget};
#[cfg(any(test, fuzzing))]
pub(crate) mod fuzz;
mod moduleinfo;
mod policy;
pub use policy::{ScanAction, ScanPolicy};
mod run;

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plughost_core::ipc::Request;
use plughost_core::{Failure, PluginFormat, PluginId, PluginInfo};
use plughost_core::{HostIdentity, PluginRef};

use self::bundle::Inspection;
use crate::errors::Error;

/// The result of scanning one bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScanOutcome {
    /// Metadata for the classes found, without a guarantee that every class can be instantiated.
    Found(Vec<PluginInfo>),
    /// Metadata discovery found a compatible binary, but no class metadata or cached result.
    /// Native inspection is required; this is not a plugin failure.
    NotInspected,
    /// The caller cancelled the operation. Never counted or cached as a plugin failure.
    Cancelled,
    /// The caller skipped this item. Never counted or cached as a plugin failure.
    Skipped,
    /// Excluded by the caller's policy, including during retry. Cached results are preserved.
    Blocked,
    /// The binary does not contain the helper's architecture, or, on Windows and Linux, a bundle
    /// folder has binaries only in other architectures' folders; it was not loaded.
    UnsupportedArchitecture,
    /// There is no binary, for example the remains of an interrupted install.
    InvalidBundle,
    /// Scanning returned a plugin or host error.
    Failed(Failure),
    /// The helper process died while loading the module, with its exit status.
    Crashed(String),
    /// The helper made no progress within the stall timeout and was terminated. Not counted as
    /// a failure: a plugin that stops responding usually waits for someone to answer a dialog,
    /// such as a license or a copy protection check, so a scanner with a cache holds the bundle
    /// ([`HoldReason::Unresponsive`]).
    TimedOut,
}

impl ScanOutcome {
    fn is_failure(&self) -> bool {
        matches!(self, ScanOutcome::Failed(_) | ScanOutcome::Crashed(_))
    }
}

/// Why later scans skip a bundle without loading it, apart from failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HoldReason {
    /// Its scan stopped responding ([`ScanOutcome::TimedOut`]).
    Unresponsive,
}

/// How a bundle result was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    /// Native inspection was selected; failure or interruption may occur before loading.
    Loaded,
    /// Read from `moduleinfo.json` without loading.
    ModuleInfo,
    /// Unchanged native result from an earlier scan.
    Cache,
    /// Inspected without loading (policy, architecture or missing binary).
    Inspected,
}

/// One discovered bundle and its outcome, provenance, and automatic exclusion status.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleScan {
    /// The discovered bundle path, preserving search-directory priority.
    pub path: PathBuf,
    /// Classes or the reason this bundle supplied no classes.
    pub outcome: ScanOutcome,
    /// Metadata source or the inspection path selected for this result.
    pub source: Source,
    /// Consecutive failed scans of this unchanged bundle: errors and crashes, not scans that
    /// stopped responding, which neither count nor clear them.
    pub failures: u32,
    /// Failed too often; skipped until [`Scanner::retry`].
    pub excluded: bool,
    /// Held, as a scan that stopped responding holds a bundle: later scans give its cached
    /// outcome without loading it until it changes, or [`Scanner::retry`] or [`Scanner::inspect`]
    /// scans it. `None` for a scanner without a cache, which keeps nothing between calls.
    pub held: Option<HoldReason>,
}

/// Ordered discovery results for native bundles and the Audio Unit registry.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Catalog {
    /// Every VST3, CLAP, and (on macOS) Audio Unit `.component` bundle found, in directory
    /// priority order.
    pub bundles: Vec<BundleScan>,
    /// Allowed Audio Units in the system registry (macOS), read fresh by a helper without loading.
    pub audio_units: ScanOutcome,
}

impl BundleScan {
    /// The classes this bundle supplied, each with the reference that loads it from this bundle,
    /// without a guarantee of successful loading. Empty unless the outcome is
    /// [`ScanOutcome::Found`].
    pub fn plugins(&self) -> Vec<(PluginRef, &PluginInfo)> {
        let ScanOutcome::Found(classes) = &self.outcome else {
            return Vec::new();
        };
        classes
            .iter()
            .filter_map(|class| {
                let class_id = class.id.class_id().as_str();
                let plugin = match class.id.format() {
                    PluginFormat::Vst3 => PluginRef::vst3(&self.path, class_id),
                    PluginFormat::Clap => PluginRef::clap(&self.path, class_id),
                    PluginFormat::AudioUnit => PluginRef::audio_unit_bundle(&self.path, class_id),
                    // A helper reported a class no bundle can hold.
                    _ => return None,
                };
                Some((plugin, class))
            })
            .collect()
    }
}

impl Catalog {
    /// Every discovered plugin class identity, without a guarantee of successful loading.
    /// When bundles share a [`PluginId`], the one found first (in the higher priority directory)
    /// wins.
    pub fn plugins(&self) -> Vec<(PluginRef, &PluginInfo)> {
        let mut seen = HashSet::new();
        let audio_units = match &self.audio_units {
            ScanOutcome::Found(classes) => classes.as_slice(),
            _ => &[],
        };
        self.bundles
            .iter()
            .flat_map(BundleScan::plugins)
            .chain(
                audio_units
                    .iter()
                    .map(|class| (PluginRef::audio_unit(class.id.class_id().as_str()), class)),
            )
            .filter(|(plugin, _)| seen.insert(plugin.id().clone()))
            .collect()
    }

    /// The class that replaces `old`, a class no longer installed or of an earlier version or
    /// format, as [`PluginInfo::replaces`] lists it, with the reference that loads it: the first
    /// of [`Catalog::plugins`] that lists it, in their priority order, which is not the order of
    /// versions when several replace it. An application that opens a session of `old` and finds
    /// no such class with [`Catalog::resolve`] loads this class in its place and maps its
    /// parameters with [`crate::Chain::compatible_parameter`]. `None` when no class replaces it.
    pub fn replacement(&self, old: &PluginId) -> Option<(PluginRef, &PluginInfo)> {
        self.plugins()
            .into_iter()
            .find(|(_, info)| info.replaces.contains(old))
    }

    /// Where the class `id` is installed: the reference [`Catalog::plugins`] gives it, from the
    /// highest priority directory that has it. `None` when the catalog has no such class.
    pub fn resolve(&self, id: &PluginId) -> Option<PluginRef> {
        self.plugins()
            .into_iter()
            .map(|(plugin, _)| plugin)
            .find(|plugin| plugin.id() == id)
    }
}

/// The standard VST3 and CLAP folders of the platform, highest priority first, and the folders in
/// `CLAP_PATH`; on Linux the absolute folders in `VST3_PATH` come before the VST3 folders.
/// Applications add their own plugin folders.
pub fn default_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        for format in ["VST3", "CLAP"] {
            if let Some(home) = &home {
                directories.push(home.join("Library/Audio/Plug-Ins").join(format));
            }
            directories.push(PathBuf::from("/Library/Audio/Plug-Ins").join(format));
        }
        directories.push(PathBuf::from("/Network/Library/Audio/Plug-Ins/VST3"));
    }
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let common = std::env::var_os("CommonProgramFiles").map(PathBuf::from);
        for format in ["VST3", "CLAP"] {
            if let Some(local) = &local {
                directories.push(local.join("Programs\\Common").join(format));
            }
            if let Some(common) = &common {
                directories.push(common.join(format));
            }
        }
    }
    #[cfg(target_os = "linux")]
    directories.extend(linux_directories(
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
        std::env::var_os("VST3_PATH").as_deref(),
    ));
    if let Some(paths) = std::env::var_os("CLAP_PATH") {
        directories.extend(std::env::split_paths(&paths));
    }
    directories
}

/// The standard VST3 and CLAP folders of Linux under `home`, after the folders `vst3_path` lists.
/// The VST3 SDK's hosts read no variable; `VST3_PATH` is the Linux hosts' own, read here as JUCE's
/// hosts read it: split at `:` and put before the standard folders, which stay. An empty or
/// relative entry is left out, as a scan would otherwise depend on the working folder.
#[cfg(target_os = "linux")]
fn linux_directories(home: Option<&Path>, vst3_path: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = vst3_path
        .map(|paths| {
            std::env::split_paths(paths)
                .filter(|path| path.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    if let Some(home) = home {
        directories.push(home.join(".vst3"));
    }
    for directory in [
        "/usr/lib64/vst3",
        "/usr/lib/vst3",
        "/usr/local/lib64/vst3",
        "/usr/local/lib/vst3",
    ] {
        directories.push(PathBuf::from(directory));
    }
    if let Some(home) = home {
        directories.push(home.join(".clap"));
    }
    for directory in ["/usr/lib/clap", "/usr/lib64/clap", "/usr/local/lib/clap"] {
        directories.push(PathBuf::from(directory));
    }
    directories
}

/// Configures metadata discovery, supervised native scans, caching, and selection policy.
/// Each native bundle scan runs in a short-lived helper; discovery alone does not load it.
#[derive(Debug)]
pub struct Scanner {
    helper: PathBuf,
    /// Where native results are kept; `None` keeps none.
    cache: Option<PathBuf>,
    directories: Vec<PathBuf>,
    jobs: usize,
    stall_timeout: Duration,
    exclude_after: u32,
    policy: ScanPolicy,
    host: HostIdentity,
    environment: Vec<(OsString, OsString)>,
}

/// A bundle's scan result and the cache entry to keep for it.
type Scanned = (BundleScan, Option<cache::Entry>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Metadata,
    Native,
    /// Native code now, cached or excluded, without bringing the helper to the front.
    Inspect,
    /// Native code now, cached or excluded, in front and waiting for someone to answer.
    Retry,
}

impl ScanMode {
    fn stall_timeout(self, configured: Duration) -> Duration {
        if self == Self::Retry {
            // A wait long enough to answer a license dialog by hand.
            Duration::from_secs(24 * 60 * 60)
        } else {
            configured
        }
    }
}

impl Scanner {
    /// Scans the platform's standard folders with `helper`, keeping native results in `cache`.
    /// Native inspection is serial unless [`Self::jobs`] is explicitly set.
    #[must_use]
    pub fn new(helper: &Path, cache: &Path) -> Scanner {
        Scanner {
            cache: Some(cache.to_path_buf()),
            ..Scanner::without_cache(helper)
        }
    }

    /// Scans with `helper` as [`Self::new`] does, but keeps no cache: nothing is read or
    /// written, every native scan loads its bundle, and failures are counted within one call
    /// alone, so no bundle is excluded. Use it with [`Self::inspect`] or [`Self::retry`] to open
    /// one bundle whose path is known.
    #[must_use]
    pub fn without_cache(helper: &Path) -> Scanner {
        Scanner {
            helper: helper.to_path_buf(),
            cache: None,
            directories: default_directories(),
            jobs: 1,
            stall_timeout: Duration::from_secs(30),
            exclude_after: 2,
            policy: ScanPolicy::default(),
            host: HostIdentity::default(),
            environment: Vec::new(),
        }
    }

    /// The identity native inspection presents to plugins, as [`crate::Chain::spawn`] does
    /// (default: [`HostIdentity::default`]). VST3 factories receive it as their host context;
    /// CLAP inspection reads descriptors without a host. Cached native results are reused
    /// whichever identity inspected them. An invalid identity fails [`Self::scan`] and
    /// [`Self::retry`] with [`Error::Input`] before any helper starts.
    #[must_use]
    pub fn host(mut self, host: HostIdentity) -> Scanner {
        self.host = host;
        self
    }

    /// Variables set in each scan helper's environment on top of the application's (default:
    /// none), as [`crate::SpawnOptions::environment`] sets them for a chain's helper. Plugins
    /// that open their support folders or logs while they load find them from these. Cached
    /// native results are reused whichever environment inspected them.
    #[must_use]
    pub fn environment(mut self, environment: Vec<(OsString, OsString)>) -> Scanner {
        self.environment = environment;
        self
    }

    /// Folders to scan, highest priority first.
    #[must_use]
    pub fn directories(mut self, directories: Vec<PathBuf>) -> Scanner {
        self.directories = directories;
        self
    }

    /// Selects bundles and registered Audio Units. Blocked bundles remain visible with
    /// [`ScanOutcome::Blocked`]; blocked Audio Units are omitted from registry results.
    /// Rules apply to discovery, native scanning and retry, independently of failure exclusion.
    #[must_use]
    pub fn policy(mut self, policy: ScanPolicy) -> Scanner {
        self.policy = policy;
        self
    }

    /// Native inspection helpers to run at the same time (default: one). Zero selects one.
    /// The Audio Unit registry uses one of these slots and overlaps bundle inspection when
    /// this limit exceeds one.
    /// Parallel inspection can open multiple plugin dialogs concurrently.
    #[must_use]
    pub fn jobs(mut self, jobs: usize) -> Scanner {
        self.jobs = jobs.max(1);
        self
    }

    /// How long a helper may go without progress (module loaded, each class) before it is
    /// terminated.
    #[must_use]
    pub fn stall_timeout(mut self, timeout: Duration) -> Scanner {
        self.stall_timeout = timeout;
        self
    }

    /// Discovers bundles without loading their plugin code. Uses unchanged native cache entries,
    /// static VST3 metadata and binary headers. Missing/malformed metadata yields
    /// [`ScanOutcome::NotInspected`], never an automatic native load. The cache is not written.
    /// Audio Unit registry enumeration uses a helper without instantiating Audio Units.
    /// Discovery does not prove that a plugin can be instantiated or process audio.
    pub fn discover(&self) -> Catalog {
        self.discover_controlled(&ScanControl::default(), &|_| {})
    }

    /// Metadata discovery with cancellation, per-item skipping and stage notifications.
    /// Filesystem traversal checks cancellation between entries; an OS filesystem call itself
    /// cannot be interrupted. Items not admitted before cancellation are absent from the catalog.
    pub fn discover_controlled(
        &self,
        control: &ScanControl,
        events: &(dyn Fn(&ScanEvent) + Sync),
    ) -> Catalog {
        let cache = self.load_cache();
        let paths = bundle::find(&self.directories, &|| control.is_cancelled());
        let mut bundles = Vec::new();
        for path in paths {
            let Some(work) = control.begin(ScanTarget::Bundle(path.clone()), events) else {
                break;
            };
            let (scan, _) =
                self.scan_bundle(&path, cache.bundles.get(&path), ScanMode::Metadata, &work);
            events(&ScanEvent::BundleFinished(scan.clone()));
            bundles.push(scan);
        }
        Catalog {
            bundles,
            audio_units: self.list_audio_units(control, events, None),
        }
    }

    /// Inspects native classes, calling `progress` as each bundle finishes. Reuses unchanged
    /// native cache results, but static module metadata does not replace native inspection.
    /// Plugins can show dialogs during loading. This does not instantiate every plugin class
    /// or verify DSP capabilities. Audio Units are listed from their registry only.
    /// Cache access can fail; each bundle's problems are in its outcome. With a cache, changed
    /// results are written to it before the completion callback, including when a later bundle
    /// is interrupted, and synced to stable storage when the scan ends.
    ///
    /// # Errors
    ///
    /// As [`Self::scan_controlled`].
    pub fn scan(&self, progress: &(dyn Fn(&BundleScan) + Sync)) -> Result<Catalog, Error> {
        self.scan_controlled(&ScanControl::default(), &|event| {
            if let ScanEvent::BundleFinished(scan) = event {
                progress(scan);
            }
        })
    }

    /// Reads the Audio Unit registry through a helper. There is none on other platforms.
    fn list_audio_units(
        &self,
        control: &ScanControl,
        events: &(dyn Fn(&ScanEvent) + Sync),
        aborted: Option<&std::sync::atomic::AtomicBool>,
    ) -> ScanOutcome {
        let outcome = match control.begin(ScanTarget::AudioUnits, events) {
            None => ScanOutcome::Cancelled,
            Some(work) => {
                let work = if let Some(aborted) = aborted {
                    work.abort_on(aborted)
                } else {
                    work
                };
                if let Some(outcome) = work.stage(ScanStage::Inspecting) {
                    outcome
                } else if cfg!(target_os = "macos") {
                    self.execute(Request::ListAudioUnits, self.stall_timeout, &work)
                        .unwrap_or_else(outcome_of)
                } else {
                    ScanOutcome::Found(Vec::new())
                }
            }
        };
        events(&ScanEvent::AudioUnitsFinished(outcome.clone()));
        outcome
    }

    /// Scans one bundle again with a 24-hour stall timeout, even if excluded, so the user can answer
    /// a dialog the plugin shows: the helper comes to the front. Updates the cache, if any.
    /// Explicit policy blocks still apply.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an invalid host identity, and [`Error::Cache`] when the
    /// scanner's cache cannot be locked, read or written, as when another scan writes it; the
    /// bundle's own problems are in its outcome.
    pub fn retry(&self, path: &Path) -> Result<BundleScan, Error> {
        self.retry_controlled(path, &ScanControl::default(), &|_| {})
    }

    /// Interactive retry with the same stop/stage contract as [`Self::scan_controlled`].
    ///
    /// # Errors
    ///
    /// As [`Self::retry`].
    pub fn retry_controlled(
        &self,
        path: &Path,
        control: &ScanControl,
        events: &(dyn Fn(&ScanEvent) + Sync),
    ) -> Result<BundleScan, Error> {
        self.scan_now(path, ScanMode::Retry, control, events)
    }

    /// Scans one bundle's native code now, even if it is cached or excluded, as
    /// [`Self::retry`] does, but for no one to answer: the helper stays in the background and
    /// [`Self::stall_timeout`] applies. Updates the cache, if any. Explicit policy blocks still
    /// apply.
    ///
    /// # Errors
    ///
    /// As [`Self::retry`].
    pub fn inspect(&self, path: &Path) -> Result<BundleScan, Error> {
        self.scan_now(path, ScanMode::Inspect, &ScanControl::default(), &|_| {})
    }

    fn scan_now(
        &self,
        path: &Path,
        mode: ScanMode,
        control: &ScanControl,
        events: &(dyn Fn(&ScanEvent) + Sync),
    ) -> Result<BundleScan, Error> {
        self.validate_host()?;
        if control.is_cancelled() {
            let cache = self.load_cache();
            let scan = self.interrupted(
                path,
                cache.bundles.get(path),
                ScanOutcome::Cancelled,
                Source::Inspected,
            );
            events(&ScanEvent::BundleFinished(scan.clone()));
            return Ok(scan);
        }
        let writer = self.open_cache()?;
        let cached = writer
            .as_ref()
            .and_then(|writer| writer.entry(path))
            .cloned();
        let Some(work) = control.begin(ScanTarget::Bundle(path.to_path_buf()), events) else {
            let scan = self.interrupted(
                path,
                cached.as_ref(),
                ScanOutcome::Cancelled,
                Source::Inspected,
            );
            events(&ScanEvent::BundleFinished(scan.clone()));
            return Ok(scan);
        };
        let (scan, entry) = self.scan_bundle(path, cached.as_ref(), mode, &work);
        if let Some(mut writer) = writer {
            writer.update(path, entry).map_err(Error::Cache)?;
            writer.finish().map_err(Error::Cache)?;
        }
        events(&ScanEvent::BundleFinished(scan.clone()));
        Ok(scan)
    }

    /// The cache's native results, or none without a cache.
    fn load_cache(&self) -> cache::Cache {
        self.cache.as_deref().map(cache::load).unwrap_or_default()
    }

    /// The cache's writer, or `None` without a cache.
    fn open_cache(&self) -> Result<Option<cache::Writer>, Error> {
        self.cache
            .as_deref()
            .map(cache::Writer::open)
            .transpose()
            .map_err(Error::Cache)
    }

    fn validate_host(&self) -> Result<(), Error> {
        self.host
            .validate()
            .map_err(|error| Error::Input { slot: None, error })
    }

    fn interrupted(
        &self,
        path: &Path,
        cached: Option<&cache::Entry>,
        outcome: ScanOutcome,
        source: Source,
    ) -> BundleScan {
        let failures = cached.map_or(0, |entry| entry.failures);
        BundleScan {
            path: path.to_path_buf(),
            outcome,
            source,
            failures,
            excluded: failures >= self.exclude_after,
            held: cached.and_then(|entry| self.held(&entry.outcome)),
        }
    }

    /// Why later scans skip a bundle whose outcome, kept in the cache, is `outcome`.
    fn held(&self, outcome: &ScanOutcome) -> Option<HoldReason> {
        (self.cache.is_some() && *outcome == ScanOutcome::TimedOut)
            .then_some(HoldReason::Unresponsive)
    }

    fn scan_bundle(
        &self,
        path: &Path,
        cached: Option<&cache::Entry>,
        mode: ScanMode,
        work: &Work<'_>,
    ) -> Scanned {
        if let Some(outcome) = work.stage(ScanStage::Inspecting) {
            return (
                self.interrupted(path, cached, outcome, Source::Inspected),
                cached.cloned(),
            );
        }
        if !self.policy.allows_bundle(path) {
            return (
                self.interrupted(path, cached, ScanOutcome::Blocked, Source::Inspected),
                cached.cloned(),
            );
        }
        let scan = |outcome: ScanOutcome, source, failures, excluded| BundleScan {
            path: path.to_path_buf(),
            held: self.held(&outcome),
            outcome,
            source,
            failures,
            excluded,
        };
        if path.to_str().is_none() {
            return (
                scan(
                    ScanOutcome::Failed(Failure::new(
                        plughost_core::FailureKind::InvalidInput,
                        plughost_core::InputError::PathEncoding.to_string(),
                    )),
                    Source::Inspected,
                    0,
                    false,
                ),
                None,
            );
        }
        let Some(executable) = bundle::executable(path) else {
            // A bundle built only for other architectures cannot run here, which is no fault of
            // the bundle. Only the host's folder is loaded, so a binary in another does not run
            // here whatever its header says: an ARM64EC binary's header names x64.
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            let outcome = if bundle::other_architectures(path)
                .iter()
                .any(|binary| !matches!(bundle::inspect(binary), Inspection::Invalid))
            {
                ScanOutcome::UnsupportedArchitecture
            } else {
                ScanOutcome::InvalidBundle
            };
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            let outcome = ScanOutcome::InvalidBundle;
            return (scan(outcome, Source::Inspected, 0, false), None);
        };
        let fingerprint = bundle::fingerprint(path, &executable);
        let unchanged = cached.filter(|entry| entry.fingerprint == fingerprint);
        if let Some(entry) = unchanged
            && !matches!(mode, ScanMode::Inspect | ScanMode::Retry)
        {
            let excluded = entry.failures >= self.exclude_after;
            if mode == ScanMode::Metadata || !entry.outcome.is_failure() || excluded {
                let result = scan(
                    entry.outcome.clone(),
                    Source::Cache,
                    entry.failures,
                    excluded,
                );
                return (result, Some(entry.clone()));
            }
        }
        match bundle::inspect(&executable) {
            Inspection::Supported => {}
            Inspection::UnsupportedArchitecture => {
                return (
                    scan(
                        ScanOutcome::UnsupportedArchitecture,
                        Source::Inspected,
                        0,
                        false,
                    ),
                    None,
                );
            }
            Inspection::Invalid => {
                return (
                    scan(ScanOutcome::InvalidBundle, Source::Inspected, 0, false),
                    None,
                );
            }
        }

        if mode == ScanMode::Metadata {
            let (outcome, source) = match moduleinfo::read(path) {
                Some(classes) => (ScanOutcome::Found(classes), Source::ModuleInfo),
                None => (ScanOutcome::NotInspected, Source::Inspected),
            };
            return (scan(outcome, source, 0, false), None);
        }
        let outcome = match self.execute(
            Request::Scan {
                bundle: path.to_path_buf(),
                host: self.host.clone(),
                interactive: mode == ScanMode::Retry,
            },
            mode.stall_timeout(self.stall_timeout),
            work,
        ) {
            Ok(outcome) => outcome,
            // The cache keeps its entry, but a changed bundle's failures no longer count.
            Err(error) => {
                return (
                    self.interrupted(path, unchanged, outcome_of(error), Source::Loaded),
                    cached.cloned(),
                );
            }
        };
        if matches!(outcome, ScanOutcome::Cancelled | ScanOutcome::Skipped) {
            return (
                self.interrupted(path, unchanged, outcome, Source::Loaded),
                cached.cloned(),
            );
        }
        let before = unchanged.map_or(0, |entry| entry.failures);
        let failures = match outcome {
            ScanOutcome::TimedOut => before,
            ref outcome if outcome.is_failure() => before.saturating_add(1),
            _ => 0,
        };
        let entry = cache::Entry {
            fingerprint,
            outcome: outcome.clone(),
            failures,
        };
        let excluded = failures >= self.exclude_after;
        (
            scan(outcome, Source::Loaded, failures, excluded),
            Some(entry),
        )
    }
}

fn outcome_of(error: Error) -> ScanOutcome {
    match error {
        Error::Crashed { status, .. } => {
            ScanOutcome::Crashed(status.map(|status| status.to_string()).unwrap_or_default())
        }
        Error::TimedOut { .. } => ScanOutcome::TimedOut,
        Error::Operation { failure, .. } => ScanOutcome::Failed(failure),
        error => ScanOutcome::Failed(Failure::new(error.kind(), error.diagnostic())),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod directory_tests {
    use super::*;

    #[test]
    fn the_absolute_folders_of_vst3_path_come_before_the_standard_ones() {
        let home = Path::new("/home/user");
        let standard = linux_directories(Some(home), None);
        let listed = linux_directories(
            Some(home),
            Some(std::ffi::OsStr::new("/opt/vst3::relative/vst3:/srv/vst3")),
        );
        let mut expected = vec![PathBuf::from("/opt/vst3"), PathBuf::from("/srv/vst3")];
        expected.extend(standard.iter().cloned());
        assert_eq!(listed, expected);
        assert_eq!(standard.first(), Some(&home.join(".vst3")));
    }
}
