use std::error::Error;

pub(crate) type BenchError = Box<dyn Error + Send + Sync>;
pub(crate) type Result<T> = std::result::Result<T, BenchError>;

pub(crate) const THREAD: &str = "the callback thread panicked";
pub(crate) const EVENT_PORTS: &str =
    "an event chain plugin lacks the event port or main bus it needs";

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
