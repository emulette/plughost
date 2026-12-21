//! `plughost-remote-example-display`: makes a virtual display and holds it until it is stopped (Ctrl-C). A virtual
//! display goes away with the process that made it, and each one made and removed leaves ColorSync load that only a
//! restart clears, so start this once in the logged-in GUI session and keep it running across the example's restarts;
//! the example takes the display for a session display, or by `--display <id>`. Logs go to standard error.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::io::IsTerminal;
    use std::process::ExitCode;

    use objc2_foundation::{NSDate, NSRunLoop};
    use plughost_remote_sender::VirtualDisplay;

    #[expect(
        clippy::disallowed_methods,
        reason = "the example logs to standard error"
    )]
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let held = match VirtualDisplay::new() {
        Ok(held) => held,
        Err(error) => {
            tracing::error!(%error, "no virtual display was made");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(
        display = held.id(),
        "holding the virtual display until Ctrl-C; start the example with --display {}",
        held.id()
    );
    // The display's own events come on the main queue, which the main run loop serves.
    loop {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(60.0));
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    const MACOS_ONLY: &str = "the virtual display runs on macOS";
    Err(MACOS_ONLY)
}
