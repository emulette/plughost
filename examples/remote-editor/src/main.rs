//! Works real plugins' editors from a browser: an example of an application around plughost-remote-sender, whose
//! page uses plughost-remote-receiver. It lists the installed plugins and the test plugins, opens a chain's editors on
//! a session display, previews the WAV files uploaded to its folder, saves the chain's states there, and renders the
//! files through a saved chain for download.
//!
//! It shows how the pieces join, not how to run them for others: it has no sign-in and no limit on uploads or
//! downloads, and gives the page its management key.

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod args;
#[cfg(target_os = "macos")]
mod catalog;
#[cfg(target_os = "macos")]
mod errors;
#[cfg(target_os = "macos")]
mod folder;
#[cfg(target_os = "macos")]
mod render;
#[cfg(target_os = "macos")]
mod routes;
#[cfg(target_os = "macos")]
mod serve;
#[cfg(target_os = "macos")]
mod tls;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    serve::main()
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    const MACOS_ONLY: &str = "the remote editor example runs on macOS";
    Err(MACOS_ONLY)
}
