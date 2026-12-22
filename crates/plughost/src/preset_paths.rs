//! Standard preset file locations and filesystem discovery. This does not load plugins,
//! inspect preset contents, or execute CLAP preset providers.
//!
//! Locations follow [Steinberg's preset locations](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Locations+Format/Preset+Locations.html)
//! and [Apple TN2157](https://developer.apple.com/library/archive/technotes/tn2157/_index.html).

mod errors;
pub use errors::PresetSearchError;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use plughost_core::PluginFormat;
use walkdir::WalkDir;

/// One standard or caller-selected search root. The directory need not exist yet.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PresetDirectory {
    /// Format whose native preset extension is used for discovery.
    pub format: PluginFormat,
    /// Filesystem path, preserving the caller's relative or absolute spelling.
    pub path: PathBuf,
}

impl PresetDirectory {
    /// A directory of `format` presets.
    #[must_use]
    pub fn new(format: PluginFormat, path: impl Into<PathBuf>) -> PresetDirectory {
        PresetDirectory {
            format,
            path: path.into(),
        }
    }
}

/// A candidate with the format's file extension, not yet parsed or class-validated.
/// Paths retain the caller's root (relative roots produce relative paths).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PresetFile {
    /// Format whose native preset extension is used for discovery.
    pub format: PluginFormat,
    /// Filesystem path, preserving the caller's relative or absolute spelling.
    pub path: PathBuf,
}

impl PresetFile {
    /// A `format` preset file.
    #[must_use]
    pub fn new(format: PluginFormat, path: impl Into<PathBuf>) -> PresetFile {
        PresetFile {
            format,
            path: path.into(),
        }
    }
}

/// The VST3 preset folder within a host application's directory.
const APPLICATION_PRESETS: &str = if cfg!(target_os = "linux") {
    "vst3/presets"
} else {
    "VST3 Presets"
};

/// Standard roots in format/priority order. No filesystem scan or directory creation occurs.
///
/// Windows uses the native Documents, RoamingAppData, and ProgramData known folders, preserving
/// redirected locations. macOS searches user, local, and network Audio/Presets for VST3 and AU.
/// Linux searches `.vst3/presets` in the user's home directory, then `/usr/share/vst3/presets` and
/// `/usr/local/share/vst3/presets`. An explicitly supplied host application directory adds its
/// `VST3 Presets` folder last, or on Linux its `vst3/presets` folder.
/// CLAP providers have their own discovery API; CLAP has no universal preset file extension.
/// Failure to resolve a standard root is returned, never hidden by a guessed fallback path.
///
/// # Errors
///
/// The error resolving a standard root, such as a known folder Windows does not give or a
/// home directory macOS or Linux does not.
pub fn standard_preset_directories(
    application_directory: Option<&Path>,
) -> io::Result<Vec<PresetDirectory>> {
    let mut directories = platform_directories()?;
    if let Some(application) = application_directory {
        directories.push(PresetDirectory {
            format: PluginFormat::Vst3,
            path: application.join(APPLICATION_PRESETS),
        });
    }
    Ok(directories)
}

#[cfg(target_os = "windows")]
fn platform_directories() -> io::Result<Vec<PresetDirectory>> {
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Documents, FOLDERID_ProgramData, FOLDERID_RoamingAppData,
    };
    [
        FOLDERID_Documents,
        FOLDERID_RoamingAppData,
        FOLDERID_ProgramData,
    ]
    .iter()
    .map(|folder| {
        Ok(PresetDirectory {
            format: PluginFormat::Vst3,
            path: known_folder(folder)?.join("VST3 Presets"),
        })
    })
    .collect()
}

#[cfg(target_os = "windows")]
fn known_folder(folder: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};

    let mut raw = std::ptr::null_mut();
    // DONT_VERIFY discovers configured roots even when no presets were installed there.
    // SAFETY: `folder` is a known folder ID and `raw` receives a string the shell allocates.
    let result = unsafe {
        SHGetKnownFolderPath(
            folder,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut raw,
        )
    };
    if result < 0 {
        // SAFETY: the shell may allocate even on failure; freeing null is allowed.
        unsafe { CoTaskMemFree(raw.cast()) };
        return Err(errors::known_folder_error(result));
    }
    let mut length = 0;
    // SAFETY: on success `raw` is a NUL-terminated wide string.
    unsafe {
        while *raw.add(length) != 0 {
            length += 1;
        }
    }
    // SAFETY: the loop above found `length` units before the terminator.
    let path = PathBuf::from(OsString::from_wide(unsafe {
        std::slice::from_raw_parts(raw, length)
    }));
    // SAFETY: `raw` is the shell's string, freed once and not used after.
    unsafe { CoTaskMemFree(raw.cast()) };
    Ok(path)
}

#[cfg(unix)]
fn home_directory() -> io::Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not resolve the user's home directory",
        )
    })
}

#[cfg(target_os = "macos")]
fn platform_directories() -> io::Result<Vec<PresetDirectory>> {
    let home = home_directory()?;
    let paths = [
        home.join("Library/Audio/Presets"),
        PathBuf::from("/Library/Audio/Presets"),
        PathBuf::from("/Network/Library/Audio/Presets"),
    ];
    Ok([PluginFormat::Vst3, PluginFormat::AudioUnit]
        .into_iter()
        .flat_map(|format| {
            paths.iter().map(move |path| PresetDirectory {
                format,
                path: path.clone(),
            })
        })
        .collect())
}

#[cfg(target_os = "linux")]
fn platform_directories() -> io::Result<Vec<PresetDirectory>> {
    Ok([
        home_directory()?.join(".vst3/presets"),
        PathBuf::from("/usr/share/vst3/presets"),
        PathBuf::from("/usr/local/share/vst3/presets"),
    ]
    .into_iter()
    .map(|path| PresetDirectory {
        format: PluginFormat::Vst3,
        path,
    })
    .collect())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn platform_directories() -> io::Result<Vec<PresetDirectory>> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Recursively finds `.vstpreset` or `.aupreset` files, sorted by their complete path.
/// Extension matching is ASCII case-insensitive; file contents are not read.
///
/// Links and Windows junctions are followed, including a linked root; a link back to one of its
/// own ancestors is not followed again. Entries that cannot be read, such as a folder without
/// permission or a broken link, are skipped. Only a root that cannot be read is an error; callers
/// decide which optional roots may be absent. Discovery does not snapshot the filesystem, so
/// files may change before the caller opens them.
///
/// # Errors
///
/// Fails with [`PresetSearchError::UnsupportedFormat`] for a CLAP root, which has no preset
/// files, and an error when the root itself cannot be read.
pub fn discover_preset_files(root: &PresetDirectory) -> Result<Vec<PresetFile>, PresetSearchError> {
    let extension = match root.format {
        PluginFormat::Vst3 => "vstpreset",
        PluginFormat::AudioUnit => "aupreset",
        _ => return Err(PresetSearchError::UnsupportedFormat(root.format)),
    };
    fs::read_dir(&root.path).map_err(|source| PresetSearchError::Io {
        path: root.path.clone(),
        source,
    })?;
    let mut files: Vec<PresetFile> = WalkDir::new(&root.path)
        .follow_links(true)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .map(|entry| PresetFile {
            format: root.format,
            path: entry.into_path(),
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
mod tests;
