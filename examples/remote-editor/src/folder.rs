//! The example's folder: `files` holds the WAV files the preview plays and the renders take, which plugins' file
//! panels list too; `chains/<name>` a saved chain, its `chain.json` and each slot's state; `renders/<chain>` what
//! rendering the files through a saved chain wrote; `scan-cache.json` the plugin scan's cache.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::errors::ExampleError;

#[derive(Debug, Clone)]
pub(crate) struct Folder {
    root: PathBuf,
}

/// Whether `name` names an entry of a folder and nothing else: not empty, no dot first, no slash.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// Whether `name` is a WAV file's name.
pub(crate) fn is_wav(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wav"))
}

/// The names of the WAV files in `folder`, sorted.
pub(crate) fn wav_names(folder: &Path) -> io::Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(folder)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_name(name) && is_wav(name))
        .collect();
    names.sort();
    Ok(names)
}

/// The names of the folders in `folder`, sorted; none when it is not there.
pub(crate) fn folder_names(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_name(name))
        .collect();
    names.sort();
    Ok(names)
}

impl Folder {
    /// The folder at `root`, made with its `files` folder if they are not there.
    pub(crate) fn create(root: &Path) -> Result<Self, ExampleError> {
        let files = root.join("files");
        fs::create_dir_all(&files).map_err(|error| ExampleError::Folder(files, error))?;
        let root =
            fs::canonicalize(root).map_err(|error| ExampleError::Folder(root.to_owned(), error))?;
        Ok(Self { root })
    }

    pub(crate) fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    pub(crate) fn chains(&self) -> PathBuf {
        self.root.join("chains")
    }

    pub(crate) fn chain(&self, name: &str) -> PathBuf {
        self.chains().join(name)
    }

    pub(crate) fn renders(&self) -> PathBuf {
        self.root.join("renders")
    }

    pub(crate) fn scan_cache(&self) -> PathBuf {
        self.root.join("scan-cache.json")
    }
}

/// `error` and the errors that caused it, outermost first.
pub(crate) fn described(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// `error`, said with what was being done.
pub(crate) fn told(what: &str, error: &impl std::fmt::Display) -> String {
    format!("{what}: {error}")
}
