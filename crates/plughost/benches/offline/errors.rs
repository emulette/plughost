use std::error::Error;

pub(crate) type BenchError = Box<dyn Error + Send + Sync>;
pub(crate) type Result<T> = std::result::Result<T, BenchError>;

pub(crate) const ARGUMENTS: &str = "invalid arguments; use --help for benchmark options";
pub(crate) const AUDIO: &str =
    "rendered audio does not match the routing fixture's expected samples";
pub(crate) const TIMING: &str = "the routing fixture must report zero latency and tail";
pub(crate) const STATE: &str = "the restored fixture state does not match the saved state";

pub(crate) fn fail(message: &'static str) -> BenchError {
    std::io::Error::other(message).into()
}

/// The error followed by each cause; plughost errors keep the native reason in `source()`.
pub(crate) fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}
