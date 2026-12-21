//! A command's JSON output, held to the schema the crate keeps for it in its `schemas` folder.

use std::path::PathBuf;

use serde_json::Value;

/// The JSON `command` printed on `stdout`, after checking it against the command's schema.
pub(crate) fn parsed(command: &str, stdout: &[u8]) -> Value {
    let output: Value = serde_json::from_slice(stdout).unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("schemas")
        .join(format!("{command}.json"));
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&output)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "`{command} --json` does not keep to {}: {errors:#?}\n{output:#}",
        path.display()
    );
    output
}
