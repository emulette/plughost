//! `plughost scan` and `plughost list`: the plugins installed in the platform's plugin folders, or
//! in the folders given, scanned into a cache that `list`, `render --job` and `run --chain` read
//! without loading plugin code.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use plughost::{
    BundleScan, Catalog, HoldReason, PluginId, PluginInfo, PluginRef, ScanOutcome, Scanner, Source,
};
use serde::Serialize;

use crate::errors::WRITE;
use crate::json::{self, Class, Output};
use crate::{Exit, ToolError};

/// The schema of `scan --json`'s output, counted apart from the other commands' schemas, and
/// whether it keeps to it.
pub(crate) const SCAN_OUTPUT: Output = Output {
    schema: 1,
    stable: true,
};
/// The schema of `list --json`'s output, counted apart from the other commands' schemas, and
/// whether it keeps to it.
pub(crate) const LIST_OUTPUT: Output = Output {
    schema: 1,
    stable: true,
};

/// The cache file's name in the platform's cache folder.
const CACHE_FILE: &str = "scan-cache.json";

/// Where the scan cache is and which folders are scanned.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct Folders {
    /// The scan cache file; `plughost/scan-cache.json` in the platform's cache folder by default
    #[arg(long, value_name = "FILE")]
    pub cache: Option<PathBuf>,
    /// A folder to look for plugins in, in place of the platform's standard folders; give it
    /// once for each folder
    #[arg(long = "folder", value_name = "DIR")]
    pub folders: Vec<PathBuf>,
}

impl Folders {
    /// Fails with `message` when a folder or the cache is given to a command that reads
    /// neither.
    pub(crate) fn unused(&self, message: &str) -> Result<(), ToolError> {
        if self.cache.is_none() && self.folders.is_empty() {
            Ok(())
        } else {
            Err(ToolError::message(message.to_owned()))
        }
    }

    /// The cache file.
    fn cache(&self) -> Result<PathBuf, ToolError> {
        match &self.cache {
            Some(cache) => Ok(cache.clone()),
            None => cache_folder()
                .map(|folder| folder.join(CACHE_FILE))
                .ok_or_else(|| {
                    ToolError::message(
                    "the platform's cache folder is not known from the environment; give --cache"
                        .to_owned(),
                )
                }),
        }
    }

    /// A scanner of the folders that keeps its results in the cache.
    pub(crate) fn scanner(&self, helper: &Path) -> Result<(Scanner, PathBuf), ToolError> {
        let cache = self.cache()?;
        let mut scanner = Scanner::new(helper, &cache);
        if !self.folders.is_empty() {
            scanner = scanner.directories(self.folders.clone());
        }
        Ok((scanner, cache))
    }

    /// The classes the cache and the bundles' metadata name, found without loading plugin
    /// code.
    pub(crate) fn catalog(&self, helper: &Path) -> Result<Catalog, ToolError> {
        Ok(self.scanner(helper)?.0.discover())
    }
}

/// `plughost` in the platform's per-user cache folder.
fn cache_folder() -> Option<PathBuf> {
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    let folder = if cfg!(windows) {
        variable("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Caches"))
    } else {
        variable("XDG_CACHE_HOME")
            .filter(|folder| folder.is_absolute())
            .or_else(|| variable("HOME").map(|home| home.join(".cache")))
    };
    folder.map(|folder| folder.join("plughost"))
}

/// Where the command puts files no one named a place for: [`cache_folder`], made if it is missing.
/// The folder for temporary files, which takes its place where there is none to write in, can be
/// mounted to run no code from, as `/tmp` often is, and other users write in it.
pub(crate) fn own_folder() -> PathBuf {
    cache_folder()
        .filter(|folder| std::fs::create_dir_all(folder).is_ok() && is_writable(folder))
        .unwrap_or_else(std::env::temp_dir)
}

/// Whether files can be made in `folder`, which is there: one that another user made, or that is on
/// a file system mounted to be read only, takes none.
#[cfg(unix)]
fn is_writable(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(folder) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `folder` is a nul-terminated path that outlives the call.
    unsafe { libc::access(folder.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn is_writable(_folder: &Path) -> bool {
    true
}

/// The classes of `definition`'s slots in `catalog`, or a failure naming the first it lacks.
pub(crate) fn slot_classes(
    catalog: &Catalog,
    definition: &plughost::ChainDefinition,
) -> Result<Vec<Class>, ToolError> {
    let plugins = catalog.plugins();
    definition
        .slots
        .iter()
        .map(|slot| {
            plugins
                .iter()
                .find(|(plugin, _)| *plugin.id() == slot.plugin)
                .map(|(plugin, info)| Class::new(plugin, info))
                .ok_or_else(|| ToolError::message(not_found(&slot.plugin)))
        })
        .collect()
}

/// The message for a plugin a chain names that the catalog does not have.
pub(crate) fn not_found(id: &PluginId) -> String {
    format!(
        "no plugin in the scanned folders has this ID; `plughost scan` finds newly installed ones: {} {}",
        json::format_name(id.format()),
        id.class_id()
    )
}

#[derive(clap::Args)]
pub(crate) struct ScanArguments {
    #[command(flatten)]
    folders: Folders,
    /// Load the bundles again that earlier scans had skipped for failing or not responding: one
    /// at a time, in front, waiting up to 24 hours for you to answer a dialog a plugin shows
    #[arg(long)]
    retry: bool,
    /// Print the result, or the failure, as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args)]
pub(crate) struct ListArguments {
    #[command(flatten)]
    folders: Folders,
    /// Print the result, or the failure, as JSON
    #[arg(long)]
    pub json: bool,
}

/// A bundle as `scan` reports it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Bundle {
    path: String,
    /// `found`, `not_inspected`, `blocked`, `unsupported_architecture`, `invalid_bundle`,
    /// `failed`, `crashed`, `timed_out`, `cancelled`, `skipped`, or `other`, for an outcome a
    /// later plughost library has.
    outcome: &'static str,
    /// Why a failed, crashed scan failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    detail: Option<String>,
    /// Failed scans in a row of the unchanged bundle.
    failures: u32,
    /// Skipped by later scans, having failed too often.
    excluded: bool,
    /// Why later scans skip the bundle until it changes: `unresponsive` since its scan stopped
    /// responding, or `other`, for a reason a later plughost library has.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    held: Option<&'static str>,
    classes: Vec<Class>,
}

/// What `scan` found.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Scanned {
    cache: String,
    bundles: Vec<Bundle>,
    /// The Audio Units in the system registry; on macOS alone.
    audio_units: Vec<Class>,
}

/// A class as `list` gives it, with its bundle, if it has one.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Listed {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    path: Option<String>,
    class: Class,
}

/// What `list` found.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Listing {
    cache: String,
    plugins: Vec<Listed>,
    /// Bundles whose classes are known only once `scan` loads them.
    not_inspected: Vec<String>,
}

/// The outcome's name and detail.
fn outcome(outcome: &ScanOutcome) -> (&'static str, Option<String>) {
    match outcome {
        ScanOutcome::Found(_) => ("found", None),
        ScanOutcome::NotInspected => ("not_inspected", None),
        ScanOutcome::Cancelled => ("cancelled", None),
        ScanOutcome::Skipped => ("skipped", None),
        ScanOutcome::Blocked => ("blocked", None),
        ScanOutcome::UnsupportedArchitecture => ("unsupported_architecture", None),
        ScanOutcome::InvalidBundle => ("invalid_bundle", None),
        ScanOutcome::Failed(failure) => ("failed", Some(failure.message.clone())),
        ScanOutcome::Crashed(status) => ("crashed", Some(status.clone())),
        ScanOutcome::TimedOut => ("timed_out", None),
        _ => ("other", None),
    }
}

fn classes(plugins: Vec<(PluginRef, &PluginInfo)>) -> Vec<Class> {
    plugins
        .iter()
        .map(|(plugin, info)| Class::new(plugin, info))
        .collect()
}

fn bundle(scan: &BundleScan) -> Bundle {
    let (outcome, detail) = outcome(&scan.outcome);
    Bundle {
        path: scan.path.display().to_string(),
        outcome,
        detail,
        failures: scan.failures,
        excluded: scan.excluded,
        held: scan.held.map(|reason| match reason {
            HoldReason::Unresponsive => "unresponsive",
            _ => "other",
        }),
        classes: classes(scan.plugins()),
    }
}

fn audio_units(catalog: &Catalog) -> Vec<Class> {
    match &catalog.audio_units {
        ScanOutcome::Found(found) => found
            .iter()
            .map(|info| Class::new(&PluginRef::audio_unit(info.id.class_id().as_str()), info))
            .collect(),
        _ => Vec::new(),
    }
}

/// Scans the folders' bundles, loading each changed one in a helper, and with `--retry` those
/// earlier scans had this one skip, and keeps the results in the cache.
pub(crate) fn scan(
    helper: &Path,
    arguments: &ScanArguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let (scanner, cache) = arguments.folders.scanner(helper)?;
    let failed = |error| ToolError::new("scanning the plugin folders failed", &error);
    let mut catalog = scanner.scan(&|_| {}).map_err(failed)?;
    if arguments.retry {
        // One this scan loaded has just had its try.
        for bundle in &mut catalog.bundles {
            if bundle.source == Source::Cache && (bundle.excluded || bundle.held.is_some()) {
                *bundle = scanner.retry(&bundle.path).map_err(failed)?;
            }
        }
    }
    let scanned = Scanned {
        cache: cache.display().to_string(),
        bundles: catalog.bundles.iter().map(bundle).collect(),
        audio_units: audio_units(&catalog),
    };
    let written = if arguments.json {
        json::write(SCAN_OUTPUT, &scanned, out)
    } else {
        write_scanned(&scanned, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_scanned(scanned: &Scanned, out: &mut dyn Write) -> io::Result<()> {
    for bundle in &scanned.bundles {
        match &bundle.detail {
            Some(detail) => writeln!(out, "{}: {} ({detail})", bundle.path, bundle.outcome)?,
            None => writeln!(out, "{}: {}", bundle.path, bundle.outcome)?,
        }
        for class in &bundle.classes {
            writeln!(out, "  {}", class_line(class))?;
        }
    }
    for class in &scanned.audio_units {
        writeln!(out, "audio unit: {}", class_line(class))?;
    }
    writeln!(out, "kept in {}", scanned.cache)
}

fn class_line(class: &Class) -> String {
    format!(
        "{} | {} | {} {} | {}",
        class.name, class.vendor, class.format, class.id, class.kind
    )
}

/// Lists the classes the cache and the bundles' metadata name, without loading plugin code.
pub(crate) fn list(
    helper: &Path,
    arguments: &ListArguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let (scanner, cache) = arguments.folders.scanner(helper)?;
    let catalog = scanner.discover();
    let listing = Listing {
        cache: cache.display().to_string(),
        plugins: catalog
            .plugins()
            .iter()
            .map(|(plugin, info)| Listed {
                path: plugin.bundle().map(|path| path.display().to_string()),
                class: Class::new(plugin, info),
            })
            .collect(),
        not_inspected: catalog
            .bundles
            .iter()
            .filter(|scan| scan.outcome == ScanOutcome::NotInspected)
            .map(|scan| scan.path.display().to_string())
            .collect(),
    };
    let written = if arguments.json {
        json::write(LIST_OUTPUT, &listing, out)
    } else {
        write_listing(&listing, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_listing(listing: &Listing, out: &mut dyn Write) -> io::Result<()> {
    for listed in &listing.plugins {
        match &listed.path {
            Some(path) => writeln!(out, "{} | {path}", class_line(&listed.class))?,
            None => writeln!(out, "{}", class_line(&listed.class))?,
        }
    }
    for path in &listing.not_inspected {
        writeln!(out, "not inspected, until `plughost scan`: {path}")?;
    }
    Ok(())
}
