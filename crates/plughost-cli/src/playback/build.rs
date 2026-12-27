//! The bundles a chain plays: copies of them, so that a build may write over the ones it was
//! opened from, and what tells that a build did.

mod image;

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

use plughost::{PluginFormat, PluginRef};

/// How the folders of copies begin, in the system's folder for temporary files.
const FOLDER: &str = "plughost-build-";
/// The extension of the file beside such a folder that is locked while its process runs.
const LOCK: &str = "lock";

/// Copies of bundles, removed as it drops: drop it after the chain that has them open.
pub(crate) struct Copies {
    folder: PathBuf,
    /// Tells other processes that the copies are in use.
    lock: Option<File>,
    /// The slots' plugins, in the copies where they are in a bundle.
    pub(crate) plugins: Vec<PluginRef>,
    /// What the bundles were as they were copied.
    pub(crate) print: Print,
}

impl Copies {
    /// Copies the bundles `plugins` are in, each once.
    pub(crate) fn new(plugins: &[PluginRef]) -> io::Result<Copies> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        static CLEARED: Once = Once::new();
        CLEARED.call_once(|| clear(&std::env::temp_dir()));
        let folder = std::env::temp_dir().join(format!(
            "{FOLDER}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // One left by a process that was ended and had this one's ID is of no use to anyone.
        let _ = fs::remove_dir_all(&folder);
        // Locked before there is a folder, so that no other process takes the folder for one left.
        let lock = File::create(folder.with_extension(LOCK))?;
        lock.lock()?;
        fs::create_dir(&folder)?;
        let print = Print::of(plugins);
        let mut copies = Copies {
            folder,
            lock: Some(lock),
            plugins: Vec::with_capacity(plugins.len()),
            print,
        };
        let mut copied: Vec<(&Path, PathBuf)> = Vec::new();
        for plugin in plugins {
            let Some(bundle) = plugin.bundle() else {
                copies.plugins.push(plugin.clone());
                continue;
            };
            let copy = match copied.iter().find(|(from, _)| *from == bundle) {
                Some((_, copy)) => copy.clone(),
                None => {
                    let name = bundle.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                    // In a folder of its own, for two bundles of one name.
                    let folder = copies.folder.join(copied.len().to_string());
                    fs::create_dir(&folder)?;
                    let copy = folder.join(name);
                    // A bundle installed as a link to where it is built is the one it links to.
                    copy_all(&fs::canonicalize(bundle)?, &copy)?;
                    copied.push((bundle, copy.clone()));
                    copy
                }
            };
            copies.plugins.push(moved(plugin, copy));
        }
        if Print::of(plugins) != copies.print {
            return Err(io::Error::other("it changed while it was copied"));
        }
        Ok(copies)
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        let removed = fs::remove_dir_all(&self.folder);
        self.lock = None;
        // Windows removes no file that is open, as by a helper that is still ending. The lock's
        // file then stays, by which the next process finds the folder to clear.
        if removed.is_ok() {
            let _ = fs::remove_file(self.folder.with_extension(LOCK));
        }
    }
}

/// Removes the copies in `folder` of processes that were ended before they could.
fn clear(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(FOLDER) {
            continue;
        }
        let (copies, lock) = (entry.path(), entry.path().with_extension(LOCK));
        if copies != lock && File::open(&lock).is_ok_and(|lock| lock.try_lock().is_ok()) {
            // Else left for the next, as by [`Copies::drop`].
            if fs::remove_dir_all(copies).is_ok() {
                let _ = fs::remove_file(lock);
            }
        }
    }
}

/// `plugin`, in the bundle at `bundle`.
fn moved(plugin: &PluginRef, bundle: PathBuf) -> PluginRef {
    let class = plugin.id().class_id().as_str();
    match plugin.id().format() {
        PluginFormat::Vst3 => PluginRef::vst3(bundle, class),
        PluginFormat::Clap => PluginRef::clap(bundle, class),
        _ => PluginRef::audio_unit_bundle(bundle, class),
    }
}

/// Copies a file, or a folder with all in it. Links stay links where the system has them, as the
/// frameworks in a bundle are laid out with.
fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if fs::symlink_metadata(from)?.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if !fs::metadata(from)?.is_dir() {
        return fs::copy(from, to).map(drop);
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_all(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Identifies a build even when a copy tool restores file lengths and modification times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Print(u64);

impl Print {
    pub(crate) fn of(plugins: &[PluginRef]) -> Print {
        Self::scan(plugins, false).0
    }

    /// Check headers only when the watch has already seen a change that might have settled.
    fn scan(plugins: &[PluginRef], check: bool) -> (Print, bool) {
        let mut hasher = DefaultHasher::new();
        let mut partial = false;
        for bundle in plugins.iter().filter_map(PluginRef::bundle) {
            // Of what a bundle that is a link leads to, which is what a build changes.
            let found = fs::canonicalize(bundle);
            let root = found.as_deref().unwrap_or(bundle);
            partial |= print(root, root, &mut hasher, check);
        }
        (Print(hasher.finish()), partial)
    }
}

/// Adds what is at `path` to `hasher` and reports a visibly truncated module.
fn print(root: &Path, path: &Path, hasher: &mut DefaultHasher, check: bool) -> bool {
    path.hash(hasher);
    let Ok(metadata) = fs::symlink_metadata(path) else {
        hasher.write_u8(0);
        return false;
    };
    if !metadata.is_dir() {
        (metadata.len(), metadata.modified().ok()).hash(hasher);
        // Keep resource tracking independent of permissions and other metadata-only changes.
        if !metadata.is_file() || !module(root, path) {
            return false;
        }
        // Copy tools can restore mtime, even on an in-place overwrite.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            )
                .hash(hasher);
        }
        #[cfg(windows)]
        metadata.created().ok().hash(hasher);

        return sample(path, metadata.len(), hasher, check).unwrap_or(false);
    }
    let mut entries: Vec<PathBuf> = (fs::read_dir(path).into_iter().flatten())
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    entries.sort();
    let mut partial = false;
    for entry in entries {
        partial |= print(root, &entry, hasher, check);
    }
    partial
}

/// The single-file module or a binary directly in a bundle's platform folder.
fn module(root: &Path, path: &Path) -> bool {
    if root == path {
        return true;
    }
    let Some(folder) = path.strip_prefix(root).ok().and_then(Path::parent) else {
        return false;
    };
    if folder.parent() != Some(Path::new("Contents")) {
        return false;
    }
    let platform = folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    platform == "MacOS"
        || (platform.ends_with("-linux") && path.extension().is_some_and(|ext| ext == "so"))
        || (platform.ends_with("-win")
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("vst3")))
}

/// A single header page often includes a build ID even where file times have coarse resolution.
/// Missing or unrecognized headers are for the loader to diagnose.
fn sample(path: &Path, length: u64, hasher: &mut DefaultHasher, check: bool) -> io::Result<bool> {
    use std::io::Read;

    const HEADER_BYTES: usize = 4096;
    let mut page = [0; HEADER_BYTES];
    let size = usize::try_from(length)
        .unwrap_or(usize::MAX)
        .min(page.len());
    let header = &mut page[..size];
    File::open(path)?.read_exact(header)?;
    header.hash(hasher);
    Ok(check && image::truncated(header, length).unwrap_or(false))
}

/// Watches bundles for a build that changes them.
pub(crate) struct Watch {
    plugins: Vec<PluginRef>,
    /// Last settled build considered. A visibly short image must grow or change its header
    /// before another attempt can succeed.
    taken: Print,
    /// What they were at the last look.
    seen: Print,
}

impl Watch {
    /// Watches the bundles of `plugins`, last taken as `taken`.
    pub(crate) fn new(plugins: &[PluginRef], taken: Print) -> Watch {
        Watch {
            plugins: plugins.to_vec(),
            taken,
            seen: taken,
        }
    }

    /// The bundles were taken as `print`.
    pub(crate) fn take(&mut self, print: Print) {
        (self.taken, self.seen) = (print, print);
    }

    /// Offer a new build once, after two matching looks with no sign of a short image.
    pub(crate) fn look(&mut self) -> bool {
        let (now, partial) = Print::scan(&self.plugins, self.seen != self.taken);
        let settled = std::mem::replace(&mut self.seen, now) == now;
        let there = (self.plugins.iter().filter_map(PluginRef::bundle)).all(Path::exists);
        let changed = settled && there && now != self.taken;
        if changed {
            self.taken = now;
        }
        changed && !partial
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn bundle(folder: &Path) -> PluginRef {
        let inside = folder.join("a.clap/Contents");
        fs::create_dir_all(&inside).unwrap();
        fs::write(inside.join("code"), b"one").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("code", inside.join("link")).unwrap();
        PluginRef::clap(folder.join("a.clap"), "class")
    }

    #[test]
    fn copies_hold_what_the_bundle_was_and_go_as_they_drop() {
        let folder = tempfile::tempdir().unwrap();
        let plugin = bundle(folder.path());
        let copies = Copies::new(&[plugin.clone(), plugin.clone()]).unwrap();
        fs::remove_dir_all(plugin.bundle().unwrap()).unwrap();
        let copy = copies.plugins[0].bundle().unwrap().to_owned();
        assert_eq!(copies.plugins[1].bundle().unwrap(), copy);
        assert_eq!(copies.plugins[0].id(), plugin.id());
        assert_eq!(fs::read(copy.join("Contents/code")).unwrap(), b"one");
        #[cfg(unix)]
        assert!(copy.join("Contents/link").is_symlink());
        drop(copies);
        assert!(!copy.exists());
    }

    #[test]
    #[cfg(windows)]
    fn copies_still_open_as_they_drop_are_left_to_be_cleared() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = tempfile::tempdir().unwrap();
        let copies = Copies::new(&[bundle(folder.path())]).unwrap();
        let code = copies.plugins[0].bundle().unwrap().join("Contents/code");
        let (left, lock) = (copies.folder.clone(), copies.folder.with_extension(LOCK));
        let open = (File::options().read(true).share_mode(0).open(code)).unwrap();
        drop(copies);
        assert!(left.exists() && lock.exists());
        drop(open);
        clear(&std::env::temp_dir());
        assert!(!left.exists() && !lock.exists());
    }

    #[test]
    #[cfg(unix)]
    fn a_bundle_that_is_a_link_is_copied_and_watched_where_it_leads() {
        let folder = tempfile::tempdir().unwrap();
        let built = folder.path().join("built");
        let code = bundle(&built).bundle().unwrap().join("Contents/code");
        for (name, to) in [
            ("absolute.clap", built.join("a.clap")),
            ("relative.clap", "built/a.clap".into()),
        ] {
            let link = folder.path().join(name);
            std::os::unix::fs::symlink(to, &link).unwrap();
            let plugins = [PluginRef::clap(&link, "class")];
            fs::write(&code, name).unwrap();
            let copies = Copies::new(&plugins).unwrap();
            let mut watch = Watch::new(&plugins, copies.print);
            assert!(!watch.look());
            // Of another length, as both may be written within one tick of the files' times.
            fs::write(&code, b"another").unwrap();
            assert!(!watch.look());
            assert!(watch.look(), "{name}");
            let copy = copies.plugins[0].bundle().unwrap().join("Contents/code");
            assert_eq!(fs::read(copy).unwrap(), name.as_bytes());
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_link_switched_between_builds_of_the_same_length_and_time_is_seen_once() {
        use std::os::unix::fs::symlink;

        let folder = tempfile::tempdir().unwrap();
        let link = folder.path().join("installed.clap");
        for (name, contents) in [("first", b"one"), ("next", b"two")] {
            let build = folder.path().join(name);
            fs::create_dir(&build).unwrap();
            let path = build.join("a.clap");
            fs::write(&path, contents).unwrap();
            let file = File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        }
        symlink("first/a.clap", &link).unwrap();
        let plugins = [PluginRef::clap(&link, "class")];
        let mut watch = Watch::new(&plugins, Print::of(&plugins));
        let staged = folder.path().join("staged");
        symlink("next/a.clap", &staged).unwrap();
        fs::rename(staged, &link).unwrap();
        assert!(!watch.look());
        assert!(watch.look());
        assert!(!watch.look());
    }

    #[test]
    fn copies_are_cleared_once_their_process_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let copies = |name: &str| {
            let copies = folder.path().join(name);
            fs::create_dir(&copies).unwrap();
            (File::create(copies.with_extension(LOCK)).unwrap(), copies)
        };
        let (_, left) = copies("plughost-build-1-0");
        let (lock, used) = copies("plughost-build-2-0");
        lock.lock().unwrap();
        let (_, other) = copies("other");
        clear(folder.path());
        assert!(!left.exists() && !left.with_extension(LOCK).exists());
        assert!(used.exists() && other.exists());
    }

    #[test]
    fn a_build_can_keep_the_size_and_modification_time_of_the_previous_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.clap");
        let write = |file: &Path, bytes: &[u8]| {
            fs::write(file, bytes).unwrap();
            let file = File::options().write(true).open(file).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        };
        write(&path, b"one");
        let plugins = [PluginRef::clap(&path, "class")];
        let mut watch = Watch::new(&plugins, Print::of(&plugins));
        write(&path, b"two");
        assert!(!watch.look());
        assert!(watch.look());
        assert!(!watch.look());

        let next = folder.path().join("next");
        write(&next, b"six");
        fs::rename(next, &path).unwrap();
        assert!(!watch.look());
        assert!(watch.look());
        assert!(!watch.look());
    }

    #[test]
    fn a_pause_before_the_last_segment_of_a_build_does_not_open_it() {
        let folder = tempfile::tempdir().unwrap();
        let contents = folder.path().join("a.clap/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        let code = contents.join("MacOS/a");
        fs::write(&code, b"earlier").unwrap();
        let plugins = [PluginRef::clap(folder.path().join("a.clap"), "class")];
        let mut watch = Watch::new(&plugins, Print::of(&plugins));

        // A 64-bit Mach-O with one LC_SEGMENT_64 at offset 32, whose last 32 bytes are still to come.
        let mut image = [0u8; 136];
        image[..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        image[16..20].copy_from_slice(&1u32.to_le_bytes());
        image[20..24].copy_from_slice(&72u32.to_le_bytes());
        image[32..36].copy_from_slice(&0x19u32.to_le_bytes());
        image[36..40].copy_from_slice(&72u32.to_le_bytes());
        image[72..80].copy_from_slice(&104u64.to_le_bytes());
        image[80..88].copy_from_slice(&32u64.to_le_bytes());
        fs::write(&code, &image[..104]).unwrap();
        for _ in 0..4 {
            assert!(!watch.look());
        }
        fs::write(&code, image).unwrap();
        assert!(!watch.look());
        assert!(watch.look());
        assert!(!watch.look());

        // Only the module is loaded. A resource with the same prefix can be of any length.
        fs::create_dir(contents.join("Resources")).unwrap();
        fs::write(contents.join("Resources/a.clap"), &image[..104]).unwrap();
        fs::write(contents.join("MacOS/empty"), []).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../Resources/a.clap", contents.join("MacOS/link")).unwrap();
        assert!(!watch.look());
        assert!(watch.look());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let resource = contents.join("Resources/a.clap");
            fs::set_permissions(resource, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(!watch.look());
            assert!(!watch.look());
        }
    }

    #[test]
    fn a_build_is_taken_once_after_it_settled() {
        let folder = tempfile::tempdir().unwrap();
        let plugin = bundle(folder.path());
        let code = plugin.bundle().unwrap().join("Contents/code");
        let plugins = [plugin.clone()];
        let mut watch = Watch::new(&plugins, Print::of(&plugins));
        assert!(!watch.look());
        // Being written: gone, then there and growing.
        fs::remove_dir_all(plugin.bundle().unwrap()).unwrap();
        assert!(!watch.look());
        assert!(!watch.look());
        bundle(folder.path());
        fs::write(&code, b"two, longer").unwrap();
        assert!(!watch.look());
        fs::write(&code, b"two, longer still").unwrap();
        assert!(!watch.look());
        assert!(watch.look());
        assert!(!watch.look());
    }
}
