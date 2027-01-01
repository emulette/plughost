//! The application bundle a helper that is a regular application starts from on macOS: the system
//! lists an application for the Dock and for screen control by its bundle's identifier, which an
//! executable outside one has not.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The name of the link to the helper, which is also the process's.
const EXECUTABLE: &str = "plughost-helper";

/// The identifier is one for every helper and version, as the user allows screen control by it.
/// `LSUIElement` keeps the helper out of the Dock until it shows an editor. An executable outside
/// a bundle may load from HTTP addresses, which plugins that do so count on, and one in a bundle
/// only with `NSAllowsArbitraryLoads`.
const INFO: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>plughost-helper</string>
    <key>CFBundleIdentifier</key>
    <string>com.studio.plughost.editor</string>
    <key>CFBundleName</key>
    <string>plughost</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>"#,
    env!("CARGO_PKG_VERSION"),
    r#"</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsArbitraryLoads</key>
        <true/>
    </dict>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
"#
);

/// A bundle in a temporary directory that holds a link to a helper, removed as this drops. One
/// left by an application that was killed stays until the system clears the temporary directory.
pub(super) struct Bundle {
    executable: PathBuf,
    _directory: tempfile::TempDir,
}

impl Bundle {
    /// A bundle for `helper`, or `None` when it is in one already.
    pub(super) fn around(helper: &Path) -> io::Result<Option<Bundle>> {
        let helper = std::path::absolute(helper)?;
        if in_bundle(&helper) {
            return Ok(None);
        }
        let directory = tempfile::Builder::new().prefix("plughost-").tempdir()?;
        // macOS 27 prints a line about its sandbox on standard error, which is the application's,
        // as an application starts from a path with a link in it, which the temporary directory's
        // has.
        let contents = directory
            .path()
            .canonicalize()?
            .join("plughost.app/Contents");
        let executables = contents.join("MacOS");
        std::fs::create_dir_all(&executables)?;
        std::fs::write(contents.join("Info.plist"), INFO)?;
        let executable = executables.join(EXECUTABLE);
        std::os::unix::fs::symlink(helper, &executable)?;
        Ok(Some(Bundle {
            executable,
            _directory: directory,
        }))
    }

    pub(super) fn executable(&self) -> &Path {
        &self.executable
    }
}

/// Whether `executable` is where a bundle has its executables, `<name>.app/Contents/MacOS`.
fn in_bundle(executable: &Path) -> bool {
    let mut folders = executable.ancestors().skip(1);
    folders.next().and_then(Path::file_name) == Some(OsStr::new("MacOS"))
        && folders.next().and_then(Path::file_name) == Some(OsStr::new("Contents"))
        && folders
            .next()
            .and_then(Path::extension)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_outside_a_bundle_gets_one_that_goes_with_it() {
        let directory = tempfile::tempdir().unwrap();
        let helper = directory.path().join("helper");
        std::fs::write(&helper, "helper").unwrap();
        let bundle = Bundle::around(&helper).unwrap().unwrap();
        let executable = bundle.executable().to_path_buf();
        assert_eq!(std::fs::read(&executable).unwrap(), b"helper");
        assert!(in_bundle(&executable));
        drop(bundle);
        assert!(!executable.ancestors().nth(4).unwrap().exists());
        assert!(helper.exists());
    }

    #[test]
    fn a_helper_in_a_bundle_starts_from_its_own() {
        let own = Path::new("/Applications/Some.app/Contents/MacOS/helper");
        assert!(Bundle::around(own).unwrap().is_none());
        assert!(!in_bundle(Path::new("/opt/Contents/MacOS/helper")));
        assert!(!in_bundle(Path::new(
            "/Applications/Some.app/Contents/Helpers/helper"
        )));
    }
}
