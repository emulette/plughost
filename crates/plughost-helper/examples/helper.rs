//! The helper executable an application ships: a `main` that calls `plughost_helper::run`.
//! On macOS it is packaged and signed as a background `.app`. Built with the `realtime-audit`
//! feature it is the real-time audit helper, whose allocator counts the host's allocations on the
//! processing thread.

#[cfg(feature = "realtime-audit")]
#[global_allocator]
static ALLOCATOR: plughost_core::audit::Allocator = plughost_core::audit::Allocator;

fn main() -> std::process::ExitCode {
    plughost_helper::run()
}
