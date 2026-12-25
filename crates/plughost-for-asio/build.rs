//! Compiles the shim over a driver's C++ class with the headers of Steinberg's ASIO SDK, which may
//! not be redistributed: from the folder `ASIO_SDK_DIR` names, or fetched from Steinberg.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

const URL: &str = "https://download.steinberg.net/sdk_downloads/ASIO-SDK_2.3.5_2026-12-10.zip";
const SHA_256: &str = "ef5c3d2d6ce0ee83adfd90dad9fc1c77a7e0e82e46218312ff610919503d8da6";
/// The header that declares a driver's class, in the SDK's folder.
const HEADER: &str = "common/iasiodrv.h";
/// The headers the shim needs, in the archive.
const HEADERS: [&str; 3] = [
    "ASIOSDK/common/asio.h",
    "ASIOSDK/common/asiosys.h",
    "ASIOSDK/common/iasiodrv.h",
];
const INSTEAD: &str =
    "Set ASIO_SDK_DIR to the folder of an unpacked ASIO SDK to build without fetching it.";

fn main() {
    println!("cargo::rerun-if-changed=src/shim.cpp");
    println!("cargo::rerun-if-env-changed=ASIO_SDK_DIR");
    println!("cargo::rerun-if-env-changed=DOCS_RS");
    // The crate is empty elsewhere. docs.rs has no network, and documentation is not linked.
    if env::var_os("CARGO_CFG_WINDOWS").is_none() || env::var_os("DOCS_RS").is_some() {
        return;
    }
    if let Err(error) = build() {
        // One line, as Cargo takes no more for an error.
        let error: Vec<&str> = error.split_whitespace().collect();
        println!("cargo::error={}", error.join(" "));
    }
}

fn build() -> Result<(), String> {
    let sdk = match env::var_os("ASIO_SDK_DIR") {
        Some(sdk) => named(PathBuf::from(sdk))?,
        None => fetched()?,
    };
    cc::Build::new()
        .cpp(true)
        .file("src/shim.cpp")
        .include(sdk.join("common"))
        .try_compile("plughost_for_asio")
        .map_err(|error| {
            format!(
                "The C++ part of plughost-for-asio did not compile, which takes a C++ compiler, \
                 such as the one of Visual Studio's C++ build tools: {error}"
            )
        })?;
    println!("cargo::rustc-link-lib=ole32");
    Ok(())
}

/// The SDK's folder `sdk`, which `ASIO_SDK_DIR` names.
fn named(sdk: PathBuf) -> Result<PathBuf, String> {
    let header = sdk.join(HEADER);
    println!("cargo::rerun-if-changed={}", header.display());
    if !header.is_file() {
        return Err(format!(
            "ASIO_SDK_DIR is {}, which has no {HEADER}. It is to name the folder of an unpacked \
             ASIO SDK; without it the build fetches the SDK.",
            sdk.display()
        ));
    }
    Ok(sdk)
}

/// The folder of the SDK's headers, fetched where this build has not done so yet.
fn fetched() -> Result<PathBuf, String> {
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo sets no OUT_DIR.")?);
    let archive = out.join("asio-sdk.zip");
    if !matches!(hash(&archive), Ok(hash) if hash == SHA_256) {
        fetch(&archive)?;
    }
    run(Command::new(system("tar"))
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&out)
        .args(HEADERS))
    .map_err(|error| format!("Could not unpack the ASIO SDK: {error}. {INSTEAD}"))?;
    Ok(out.join("ASIOSDK"))
}

/// Fetches the SDK to `archive`, which is there only once its hash fits.
fn fetch(archive: &Path) -> Result<(), String> {
    let part = archive.with_extension("part");
    run(Command::new(system("curl"))
        .args(["--fail", "--location", "--proto", "=https"])
        .args(["--silent", "--show-error", "--output"])
        .arg(&part)
        .arg(URL))
    .map_err(|error| format!("Could not fetch the ASIO SDK from {URL}: {error}. {INSTEAD}"))?;
    let stored = |error: io::Error| format!("Could not store the ASIO SDK: {error}. {INSTEAD}");
    let hash = hash(&part).map_err(stored)?;
    if hash != SHA_256 {
        return Err(format!(
            "What {URL} gave is not the ASIO SDK this build knows: its SHA-256 is {hash}, not \
             {SHA_256}. {INSTEAD}"
        ));
    }
    fs::rename(&part, archive).map_err(stored)
}

fn hash(file: &Path) -> io::Result<String> {
    let digest = Sha256::digest(fs::read(file)?);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Windows' own `program`, as another of the name on the path may not unpack a ZIP archive.
fn system(program: &str) -> PathBuf {
    match env::var_os("SystemRoot") {
        Some(root) => Path::new(&root).join("System32").join(program),
        None => PathBuf::from(program),
    }
}

/// Runs `command`; an error is what it said on its standard error.
fn run(command: &mut Command) -> Result<(), String> {
    let output = (command.output())
        .map_err(|error| format!("{}: {error}", command.get_program().display()))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    match said.trim().trim_end_matches('.') {
        "" => Err(output.status.to_string()),
        said => Err(said.to_owned()),
    }
}
