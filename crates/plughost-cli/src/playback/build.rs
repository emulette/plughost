//! The bundles a chain plays: copies of them, so that a build may write over the ones it was
//! opened from, and what tells that a build did.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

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

/// What tells one state of the bundles from another: their files' names, lengths and times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Print(u64);

impl Print {
    pub(crate) fn of(plugins: &[PluginRef]) -> Print {
        let mut hasher = DefaultHasher::new();
        for bundle in plugins.iter().filter_map(PluginRef::bundle) {
            // Of what a bundle that is a link leads to, which is what a build changes.
            let found = fs::canonicalize(bundle);
            print(found.as_deref().unwrap_or(bundle), &mut hasher);
        }
        Print(hasher.finish())
    }
}

/// Adds what is at `path` to `hasher`; what is missing or cannot be read adds that it is.
fn print(path: &Path, hasher: &mut DefaultHasher) {
    path.hash(hasher);
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return hasher.write_u8(0);
    };
    let changed = metadata.modified().ok();
    let since = changed.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
    if !metadata.is_dir() {
        return (metadata.len(), since).hash(hasher);
    }
    let mut entries: Vec<PathBuf> = (fs::read_dir(path).into_iter().flatten())
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    entries.sort();
    for entry in entries {
        print(&entry, hasher);
    }
}

/// Watches bundles for a build that changes them.
pub(crate) struct Watch {
    plugins: Vec<PluginRef>,
    /// What they were when last taken.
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

    /// Whether a build is to be taken: the bundles are there, are not what was last taken, and have
    /// not changed since the look before, as they do while a build writes them. Each is then taken
    /// as given out.
    pub(crate) fn look(&mut self) -> bool {
        let now = Print::of(&self.plugins);
        let settled = std::mem::replace(&mut self.seen, now) == now;
        let there = (self.plugins.iter().filter_map(PluginRef::bundle)).all(Path::exists);
        let changed = settled && there && now != self.taken;
        if changed {
            self.taken = now;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
