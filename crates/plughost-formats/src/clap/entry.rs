//! A loaded `.clap` module, which classes, plugins and preset providers are read from.
use std::path::{Path, PathBuf};

use clack_host::prelude::PluginEntry;
use plughost_core::PluginInfo;

use super::errors::ClapError;

/// A loaded `.clap` module. Its entry stays initialized while it or a plugin created from it
/// lives, and clones share it.
#[derive(Clone)]
pub struct Entry {
    entry: PluginEntry,
    path: PathBuf,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Entry {
    /// Loads and initializes the `.clap` bundle at `bundle`.
    ///
    /// # Safety
    ///
    /// The plugin's code runs in this process unchecked and can corrupt or end it. Load only
    /// trusted plugins, or load them in a separate process as `plughost`'s helper does.
    ///
    /// # Errors
    ///
    /// Fails when the bundle does not load or its entry does not initialize.
    pub unsafe fn load(bundle: &Path) -> Result<Entry, crate::Error> {
        #[cfg(target_os = "linux")]
        let library = &library_path(bundle);
        #[cfg(not(target_os = "linux"))]
        let library = bundle;
        // SAFETY: the caller accepts running the module's code.
        let entry = unsafe { PluginEntry::load(library) }.map_err(ClapError::Load)?;
        #[cfg(target_os = "linux")]
        keep_loaded(library);
        Ok(Entry {
            entry,
            path: bundle.to_path_buf(),
        })
    }

    /// The bundle the module was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The plugin classes the module's factory lists. A class without an ID, or with one that is
    /// not UTF-8, is left out.
    ///
    /// # Errors
    ///
    /// Fails when the module has no plugin factory.
    pub fn classes(&self) -> Result<Vec<PluginInfo>, crate::Error> {
        let factory = self
            .entry
            .get_plugin_factory()
            .ok_or(ClapError::NoFactory)?;
        Ok(factory
            .plugin_descriptors()
            .filter_map(super::plugin::info)
            .collect())
    }

    pub(super) fn native(&self) -> &PluginEntry {
        &self.entry
    }
}

/// The path to load the bundle from: `dlopen` looks for a name without a slash among the system's
/// libraries, not in the current directory.
#[cfg(target_os = "linux")]
fn library_path(bundle: &Path) -> PathBuf {
    std::path::absolute(bundle).unwrap_or_else(|_| bundle.to_path_buf())
}

/// Keeps the module mapped after its last close: a plugin built with Rust registers thread-local
/// destructors on the host threads that call it, and they run when those threads end. dyld on
/// macOS does not unload such an image either.
#[cfg(target_os = "linux")]
fn keep_loaded(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: with RTLD_NOLOAD `dlopen` only finds the module loaded above and runs none of its
    // code; the handle it returns is closed once.
    unsafe {
        let handle = libc::dlopen(
            path.as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_NOLOAD | libc::RTLD_NODELETE,
        );
        if !handle.is_null() {
            libc::dlclose(handle);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_a_slash_is_looked_up_in_the_current_directory() {
        let current = std::env::current_dir().unwrap();
        assert_eq!(
            library_path(Path::new("Synth.clap")),
            current.join("Synth.clap")
        );
    }
}
