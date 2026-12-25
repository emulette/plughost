//! What the command's tests share.

use std::path::Path;

/// Copies the file or bundle folder `source` to `destination`: a `.vst3` or `.clap` bundle is a
/// folder on macOS and a file on Windows.
pub(crate) fn copy(source: &Path, destination: &Path) {
    if source.is_dir() {
        std::fs::create_dir_all(destination).unwrap();
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &destination.join(entry.file_name()));
        }
    } else {
        std::fs::copy(source, destination).unwrap();
        // The system may give a copy the time of its source, where a build has its own.
        let file = std::fs::File::options().write(true).open(destination);
        file.unwrap()
            .set_modified(std::time::SystemTime::now())
            .unwrap();
    }
}
