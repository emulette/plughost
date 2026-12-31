//! Finding VST3 and CLAP bundles and inspecting them without loading their code.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

/// Plugin folders nest by vendor, but never this deep; the bound also stops cycles through
/// directories that cannot be canonicalized.
const MAX_DEPTH: usize = 12;
/// Enough for a Mach-O fat header with many slices, or a PE header.
const HEADER_BYTES: usize = 4096;

/// Finds `.vst3` and `.clap` bundles (and single-file modules on Windows) under each directory,
/// recursively, without descending into bundles. Directories keep their order; paths within one are sorted.
pub(super) fn find(directories: &[PathBuf], cancelled: &dyn Fn() -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut listed = HashSet::new();
    let mut visited = HashSet::new();
    for directory in directories {
        if cancelled() {
            break;
        }
        let mut in_directory = Vec::new();
        walk(directory, 0, &mut in_directory, &mut visited, cancelled);
        in_directory.sort();
        for path in in_directory {
            if listed.insert(path.clone()) {
                found.push(path);
            }
        }
    }
    found
}

fn walk(
    directory: &Path,
    depth: usize,
    found: &mut Vec<PathBuf>,
    visited: &mut HashSet<PathBuf>,
    cancelled: &dyn Fn() -> bool,
) {
    // Some Windows RAM and network drives list directories they cannot canonicalize.
    let key = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    if !visited.insert(key) {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if cancelled() {
            break;
        }
        let path = entry.path();
        let is_module = path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("vst3")
                || extension.eq_ignore_ascii_case("clap")
                || (cfg!(target_os = "macos") && extension.eq_ignore_ascii_case("component"))
        });
        if is_module {
            found.push(path);
        } else if depth < MAX_DEPTH && path.is_dir() {
            walk(&path, depth + 1, found, visited, cancelled);
        }
    }
}

pub(super) enum Inspection {
    Supported,
    UnsupportedArchitecture,
    Invalid,
}

/// Checks a resolved executable's header after a cache miss.
pub(super) fn inspect(executable: &Path) -> Inspection {
    let mut header = Vec::with_capacity(HEADER_BYTES);
    let read = fs::File::open(executable)
        .and_then(|file| file.take(HEADER_BYTES as u64).read_to_end(&mut header));
    if read.is_err() {
        return Inspection::Invalid;
    }
    match architectures(&header) {
        None => Inspection::Invalid,
        Some(found) if found.contains(&HOST) => Inspection::Supported,
        Some(_) => Inspection::UnsupportedArchitecture,
    }
}

#[cfg(target_os = "macos")]
pub(super) fn executable(bundle: &Path) -> Option<PathBuf> {
    use objc2_core_foundation::{CFBundle, CFURL};
    // Creating a CFBundle reads Info.plist; it does not load the binary.
    let url = CFURL::from_directory_path(bundle)?;
    let path = CFBundle::new(None, Some(&url))?
        .executable_url()?
        .to_file_path()?;
    path.is_file().then_some(path)
}

#[cfg(target_os = "windows")]
pub(super) fn executable(bundle: &Path) -> Option<PathBuf> {
    let path = match bundle.file_name() {
        Some(name) if bundle.is_dir() => bundle.join("Contents").join("x86_64-win").join(name),
        _ => bundle.to_path_buf(),
    };
    path.is_file().then_some(path)
}

/// The binaries of a bundle folder in architecture folders other than the host's: each
/// `Contents/<architecture>-win/<bundle name>` that is a file, by folder name.
#[cfg(target_os = "windows")]
pub(super) fn other_architectures(bundle: &Path) -> Vec<PathBuf> {
    let (Some(name), Ok(entries)) = (bundle.file_name(), fs::read_dir(bundle.join("Contents")))
    else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let folder = entry.file_name();
            folder != "x86_64-win" && folder.to_string_lossy().ends_with("-win")
        })
        .map(|entry| entry.path().join(name))
        .collect();
    folders.retain(|binary| binary.is_file());
    folders.sort();
    folders
}

/// The binary of a `.vst3` folder, `Contents/<machine>-linux/<stem>.so`, or a `.clap` file itself.
/// A `.vst3` that is not a folder has none: the VST3 format lays a module out as one file on
/// Windows alone, and the Linux loader opens the binary in the folder, so such a file would be
/// found here and fail as it loads.
#[cfg(target_os = "linux")]
pub(super) fn executable(bundle: &Path) -> Option<PathBuf> {
    let vst3 = bundle
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"));
    let path = match bundle.file_name() {
        Some(name) if bundle.is_dir() => {
            let stem = Path::new(name).file_stem()?.to_string_lossy();
            bundle
                .join("Contents")
                .join(ARCHITECTURE_FOLDER)
                .join(format!("{stem}.so"))
        }
        _ if vst3 => return None,
        _ => bundle.to_path_buf(),
    };
    path.is_file().then_some(path)
}

/// The binaries of a bundle folder in architecture folders other than the host's: each
/// `Contents/<architecture>-linux/<bundle name's stem>.so` that is a file, by folder name.
#[cfg(target_os = "linux")]
pub(super) fn other_architectures(bundle: &Path) -> Vec<PathBuf> {
    let (Some(stem), Ok(entries)) = (bundle.file_stem(), fs::read_dir(bundle.join("Contents")))
    else {
        return Vec::new();
    };
    let binary = format!("{}.so", stem.to_string_lossy());
    let mut folders: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let folder = entry.file_name();
            folder != ARCHITECTURE_FOLDER && folder.to_string_lossy().ends_with("-linux")
        })
        .map(|entry| entry.path().join(&binary))
        .collect();
    folders.retain(|binary| binary.is_file());
    folders.sort();
    folders
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const ARCHITECTURE_FOLDER: &str = "x86_64-linux";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const ARCHITECTURE_FOLDER: &str = "aarch64-linux";

/// Architectures are identified by their Mach-O CPU type or PE machine type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Architecture {
    Arm64,
    X86_64,
    Other,
}

#[cfg(target_arch = "aarch64")]
const HOST: Architecture = Architecture::Arm64;
#[cfg(target_arch = "x86_64")]
const HOST: Architecture = Architecture::X86_64;

const MACH_O_64: u32 = 0xFEED_FACF;
const FAT: u32 = 0xCAFE_BABE;
const FAT_64: u32 = 0xCAFE_BABF;
const CPU_ARM64: u32 = 0x0100_000C;
const CPU_X86_64: u32 = 0x0100_0007;
const PE_AMD64: u16 = 0x8664;
const PE_ARM64: u16 = 0xAA64;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// The architectures in a Mach-O (thin or fat) or PE binary header, or `None` for anything else.
pub(super) fn architectures(header: &[u8]) -> Option<Vec<Architecture>> {
    let be32 = |at: usize| Some(u32::from_be_bytes(header.get(at..at + 4)?.try_into().ok()?));
    let le32 = |at: usize| Some(u32::from_le_bytes(header.get(at..at + 4)?.try_into().ok()?));
    let mach = |cpu: u32| match cpu {
        CPU_ARM64 => Architecture::Arm64,
        CPU_X86_64 => Architecture::X86_64,
        _ => Architecture::Other,
    };
    if header.starts_with(b"\x7fELF") {
        // Class 2 is 64-bit and data 1 is little-endian; `e_machine` sits at offset 18.
        if header.get(4) != Some(&2) || header.get(5) != Some(&1) {
            return Some(vec![Architecture::Other]);
        }
        let machine = u16::from_le_bytes(header.get(18..20)?.try_into().ok()?);
        return Some(vec![match machine {
            EM_X86_64 => Architecture::X86_64,
            EM_AARCH64 => Architecture::Arm64,
            _ => Architecture::Other,
        }]);
    }
    match be32(0)? {
        magic @ (FAT | FAT_64) => {
            let entry = if magic == FAT { 20 } else { 32 };
            let count = be32(4)? as usize;
            (0..count).map(|i| be32(8 + i * entry).map(mach)).collect()
        }
        _ if le32(0)? == MACH_O_64 => Some(vec![mach(le32(4)?)]),
        _ if header.starts_with(b"MZ") => {
            let pe = le32(0x3C)? as usize;
            if header.get(pe..pe + 4)? != b"PE\0\0" {
                return None;
            }
            let machine = u16::from_le_bytes(header.get(pe + 4..pe + 6)?.try_into().ok()?);
            Some(vec![match machine {
                PE_AMD64 => Architecture::X86_64,
                PE_ARM64 => Architecture::Arm64,
                _ => Architecture::Other,
            }])
        }
        _ => None,
    }
}

/// What tells a change of a file whose change means the bundle must be scanned again. The bundle
/// folder's own time is not used: it can stay the same when files inside change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    pub path: PathBuf,
    pub size: u64,
    pub modified_nanos: u128,
    /// The inode and its change time, which no program sets: a package manager or an extracted
    /// archive gives a replaced file the modification time of its build, which can be the earlier
    /// file's. The device is left out, as its number can differ after a restart.
    #[cfg(target_os = "linux")]
    pub inode: u64,
    #[cfg(target_os = "linux")]
    pub changed: (i64, i64),
}

/// The Windows modules that a bridge's native module loads, as yabridge's does: links to the
/// installed plugin, which an update replaces without a change to the bridge's files. They are
/// what a `.vst3` folder's `Contents/<architecture>-win` folders hold, by path, and the
/// `<stem>.clap-win` beside a `.clap` file.
#[cfg(target_os = "linux")]
fn bridged(bundle: &Path) -> Vec<PathBuf> {
    let mut modules: Vec<PathBuf> = fs::read_dir(bundle.join("Contents"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|folder| folder.file_name().to_string_lossy().ends_with("-win"))
        .filter_map(|folder| fs::read_dir(folder.path()).ok())
        .flat_map(|files| files.flatten().map(|file| file.path()))
        .collect();
    modules.sort();
    modules.push(bundle.with_extension("clap-win"));
    modules
}

pub(super) fn fingerprint(bundle: &Path, executable: &Path) -> Vec<FileStamp> {
    let contents = bundle.join("Contents");
    #[cfg(target_os = "linux")]
    let bridged = bridged(bundle);
    #[cfg(not(target_os = "linux"))]
    let bridged = Vec::new();
    [
        executable.to_path_buf(),
        contents.join("Info.plist"),
        contents.join("Resources").join("moduleinfo.json"),
    ]
    .into_iter()
    .chain(bridged)
    .filter_map(|path| {
        let metadata = fs::metadata(&path).ok()?;
        let modified_nanos = metadata
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(FileStamp {
            path,
            size: metadata.len(),
            modified_nanos,
            #[cfg(target_os = "linux")]
            inode: metadata.ino(),
            #[cfg(target_os = "linux")]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn directory_cycles_and_aliases_do_not_repeat_discovered_bundles() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        fs::create_dir(&plugins).unwrap();
        let bundle = plugins.join("fixture.clap");
        fs::create_dir(&bundle).unwrap();
        symlink(&plugins, plugins.join("loop")).unwrap();
        let alias = root.path().join("alias");
        symlink(&plugins, &alias).unwrap();
        assert_eq!(find(&[plugins.clone(), alias.clone()], &|| false), [bundle]);
        assert_eq!(
            find(&[alias.clone(), plugins], &|| false),
            [alias.join("fixture.clap")]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_module_replaced_behind_a_bridge_s_link_changes_the_fingerprint() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("installed");
        let vst3 = root.path().join("bridged.vst3");
        let windows = vst3.join("Contents/x86_64-win");
        fs::create_dir_all(&windows).unwrap();
        let clap = root.path().join("bridged.clap");
        for link in [
            windows.join("bridged.vst3"),
            root.path().join("bridged.clap-win"),
        ] {
            symlink(&installed, link).unwrap();
        }
        let native = root.path().join("native.so");
        fs::write(&native, b"bridge").unwrap();
        fs::write(&installed, b"version 1").unwrap();
        let built = fs::metadata(&installed).unwrap().modified().unwrap();
        let fingerprints = || [&vst3, &clap].map(|bundle| fingerprint(bundle, &native));
        let scanned = fingerprints();
        assert_eq!(fingerprints(), scanned);
        // An update of the same size and build time.
        let update = root.path().join("update");
        fs::write(&update, b"version 2").unwrap();
        let file = fs::File::options().write(true).open(&update).unwrap();
        file.set_modified(built).unwrap();
        fs::rename(&update, &installed).unwrap();
        for (updated, scanned) in fingerprints().iter().zip(&scanned) {
            assert_ne!(updated, scanned);
        }
    }

    #[test]
    fn fat_mach_o_lists_every_slice() {
        let mut header = FAT.to_be_bytes().to_vec();
        header.extend(2u32.to_be_bytes());
        for cpu in [CPU_X86_64, CPU_ARM64] {
            header.extend(cpu.to_be_bytes());
            header.extend([0; 16]);
        }
        assert_eq!(
            architectures(&header),
            Some(vec![Architecture::X86_64, Architecture::Arm64])
        );
    }

    #[test]
    fn thin_mach_o_and_pe_are_recognized() {
        let mut thin = MACH_O_64.to_le_bytes().to_vec();
        thin.extend(CPU_X86_64.to_le_bytes());
        assert_eq!(architectures(&thin), Some(vec![Architecture::X86_64]));

        let mut pe = vec![0; 0x80];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        pe[0x44..0x46].copy_from_slice(&PE_AMD64.to_le_bytes());
        assert_eq!(architectures(&pe), Some(vec![Architecture::X86_64]));
    }

    #[test]
    fn other_files_are_not_binaries() {
        assert_eq!(architectures(b"#!/bin/sh\n"), None);
        assert_eq!(architectures(&[]), None);
    }
}
