//! The command's messages, read from the source that keeps them, so that a test names the failure
//! it expects without repeating its wording.

/// The message `src/errors.rs` keeps as the constant `name`.
pub fn message(name: &str) -> &'static str {
    let source = include_str!("../../src/errors.rs");
    let declaration = format!("pub const {name}: &str =");
    let start = source
        .find(&declaration)
        .unwrap_or_else(|| panic!("src/errors.rs has no message {name}"));
    let value = &source[start + declaration.len()..];
    let opening = value.find('"').unwrap() + 1;
    let closing = opening + value[opening..].find("\";").unwrap();
    &value[opening..closing]
}
