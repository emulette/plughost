//! The helper executable an application ships: a `main` that calls `plughost_helper::run`.
//! On macOS it is packaged and signed as a background `.app`. Built with the `realtime-audit`
//! feature it is the real-time audit helper, whose allocator counts the host's allocations on the
//! processing thread, and which reports the counts on standard error as it exits. Only this
//! helper reports them: an application that runs itself as its helper prints nothing of its own.

#[cfg(feature = "realtime-audit")]
#[global_allocator]
static ALLOCATOR: plughost_core::audit::Allocator = plughost_core::audit::Allocator;

fn main() -> std::process::ExitCode {
    let exit = plughost_helper::run();
    #[cfg(feature = "realtime-audit")]
    {
        use std::io::Write;
        #[expect(
            clippy::disallowed_methods,
            reason = "the example reports the audit on standard error"
        )]
        let _ = writeln!(
            std::io::stderr(),
            "plughost helper: {}",
            plughost_core::audit::report()
        );
    }
    exit
}
