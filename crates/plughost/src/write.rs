//! Writes files whole: beside their path, which they take once complete, so that a write that
//! fails leaves the file that was there.

use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

/// The links followed from a path before it is taken as it is: as many as Linux follows.
const MAX_LINKS: usize = 40;

/// Writes `bytes` to the file at `path`, as [`std::fs::write`] does, but to a temporary file beside
/// it that takes its place once complete, with its permissions: a write that fails, as on a full
/// disk, leaves the file that was there. Where `path` is a link, the file it leads to is
/// replaced, and a device or a pipe stays and takes the bytes. For a file of
/// [`PluginState::to_bytes`](crate::PluginState::to_bytes), say, which
/// [`read_within`](crate::read_within) reads.
///
/// # Errors
///
/// Fails with the error of making, writing or renaming the temporary file, as in a directory that
/// cannot be written.
pub fn whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let beside = Beside::new(path)?;
    beside.file().write_all(bytes)?;
    beside.finish()
}

/// A file written before it takes its path; dropped before that, it leaves the path as it was.
pub(crate) struct Beside {
    temporary: NamedTempFile,
    /// The path to take: what the links at the one given lead to.
    path: PathBuf,
    /// The path is a device or a pipe, which takes the file's bytes and stays what it is.
    stream: bool,
}

impl Beside {
    /// A temporary file in the directory of the file that `path` leads to, with the permissions
    /// that file has, or a new file's.
    pub(crate) fn new(path: &Path) -> io::Result<Beside> {
        // The system refuses to follow some links, as another user's in a shared folder, which
        // are then not followed by hand either.
        let existing = match fs::metadata(path) {
            Ok(existing) => Some(existing),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if (existing.as_ref()).is_some_and(|existing| !existing.is_file() && !existing.is_dir()) {
            return Ok(Beside {
                temporary: NamedTempFile::new()?,
                path: path.to_owned(),
                stream: true,
            });
        }
        let path = followed(path);
        // A temporary file is made for its owner alone; the output is an ordinary file, which the
        // umask narrows.
        #[cfg(unix)]
        let builder = {
            let mut builder = tempfile::Builder::new();
            builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
            builder
        };
        #[cfg(not(unix))]
        let builder = tempfile::Builder::new();
        let temporary = builder.tempfile_in(path.parent().unwrap_or(Path::new("")))?;
        if let Some(existing) = existing {
            fs::set_permissions(temporary.path(), existing.permissions())?;
        }
        Ok(Beside {
            temporary,
            path,
            stream: false,
        })
    }

    /// The file to write.
    pub(crate) fn file(&self) -> &File {
        self.temporary.as_file()
    }

    /// The path the file takes.
    #[cfg(feature = "file")]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Puts the complete file in the place of the one at its path.
    pub(crate) fn finish(self) -> io::Result<()> {
        if self.stream {
            let mut written = self.file();
            written.seek(SeekFrom::Start(0))?;
            let mut stream = File::options().write(true).open(&self.path)?;
            return io::copy(&mut written, &mut stream).map(drop);
        }
        self.temporary
            .persist(self.path)
            .map(drop)
            .map_err(|error| error.error)
    }
}

/// Where a file written to `path` is: the end of the links there, whether or not it exists.
fn followed(path: &Path) -> PathBuf {
    let mut path = path.to_owned();
    for _ in 0..MAX_LINKS {
        let Ok(link) = fs::read_link(&path) else {
            break;
        };
        path = path.parent().unwrap_or(Path::new("")).join(link);
    }
    path
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, symlink};

    use super::*;

    #[test]
    fn a_file_is_replaced_and_not_written_over() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("file");
        fs::write(&path, b"earlier").unwrap();
        // Holds the earlier file, which a write that failed partway would have damaged.
        let mut earlier = File::open(&path).unwrap();
        whole(&path, b"new").unwrap();
        assert_eq!(io::read_to_string(&mut earlier).unwrap(), "earlier");
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_link_stays_and_the_file_it_leads_to_is_replaced_or_made() {
        let folder = tempfile::tempdir().unwrap();
        let elsewhere = folder.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let (file, link) = (elsewhere.join("file"), folder.path().join("link"));
        symlink("elsewhere/next", &link).unwrap();
        symlink("file", elsewhere.join("next")).unwrap();
        for contents in ["made", "replaced"] {
            whole(&link, contents.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), contents);
            assert!(link.is_symlink() && elsewhere.join("next").is_symlink());
            assert!(!file.is_symlink());
        }
    }

    #[test]
    fn a_pipe_stays_and_takes_the_bytes_of_the_complete_file() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = folder.path().join("pipe");
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` is a nul-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let taken = std::thread::spawn({
            let pipe = pipe.clone();
            move || fs::read(pipe).unwrap()
        });
        whole(&pipe, b"whole").unwrap();
        assert_eq!(taken.join().unwrap(), b"whole");
        assert!(fs::metadata(&pipe).unwrap().file_type().is_fifo());
    }
}
