// Included by the tests and benches that load variants of the delay fixture, so that
// `src/variant.rs` stays the one place that numbers them. The fixture is a cdylib, so the list is
// read from its source.

/// The class number `src/variant.rs` gives the variant whose module is `plughost-test-<name>`.
fn delay_class(name: &str) -> u32 {
    const VARIANTS: &str = include_str!("src/variant.rs");
    VARIANTS
        .split_once(&format!("\"plughost-test-{name}\","))
        .and_then(|(_, after)| after.trim_start().strip_prefix("0x"))
        .and_then(|after| after.split(',').next())
        .and_then(|hex| u32::from_str_radix(&hex.replace('_', ""), 16).ok())
        .unwrap_or_else(|| panic!("no delay variant {name}"))
}
