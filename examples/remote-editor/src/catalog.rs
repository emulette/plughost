//! The plugins sessions may load. A scan loads each plugin, and one without a license may show a window to answer, so
//! it reuses the cached results of every bundle that has not changed; those that have, such as the test plugins
//! run.sh builds again, are loaded again.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use plughost::{HostIdentity, PluginFormat, Scanner, default_directories};
use plughost_remote_sender::ListedPlugin;

use crate::errors::ExampleError;

/// The plugins found in `extra` and, with `installed`, the standard folders; with `rescan`, every bundle is loaded
/// again instead of the cached results of those that have not changed.
pub(crate) fn plugins(
    helper: &Path,
    cache: &Path,
    host: &HostIdentity,
    extra: &[PathBuf],
    installed: bool,
    rescan: bool,
) -> Result<Vec<ListedPlugin>, ExampleError> {
    let mut directories = extra.to_vec();
    if installed {
        directories.extend(default_directories());
    }
    let scanner = Scanner::new(helper, cache)
        .host(host.clone())
        .directories(directories);
    if rescan {
        match fs::remove_file(cache) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(ExampleError::ScanCache(cache.to_path_buf(), error));
            }
            _ => {}
        }
    }
    tracing::info!("scanning the plugins; a new or changed plugin may show a window to answer");
    let catalog = scanner
        .scan(&|bundle| tracing::debug!(bundle = %bundle.path.display(), "scanned"))
        .map_err(ExampleError::Scan)?;
    let mut plugins: Vec<ListedPlugin> = catalog
        .plugins()
        .into_iter()
        // Audio Units come from the system's registry, not from folders.
        .filter(|(_, info)| installed || info.id.format() != PluginFormat::AudioUnit)
        .map(|(reference, info)| ListedPlugin {
            plugin: info.id.clone(),
            name: info.name.clone(),
            vendor: info.vendor.clone(),
            reference,
        })
        .collect();
    plugins.sort_by(|a, b| (&a.vendor, &a.name).cmp(&(&b.vendor, &b.name)));
    tracing::info!(plugins = plugins.len(), "listed the plugins");
    Ok(plugins)
}
