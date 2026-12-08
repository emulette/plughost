//! The JSON Schemas of the sender's wire, the management API's and the viewer messages', which the tests check what
//! the sender sends against.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

/// The exported document `file` of the fixtures.
fn exported(file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(file);
    let text = std::fs::read_to_string(&path).expect("the contract file");
    serde_json::from_str(&text).expect("the contract JSON")
}

fn validator(document: &Value, name: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&document["schemas"][name]).expect("a valid schema")
}

/// The management API's schema `name`, such as `openResponse` or `refusal`.
pub fn management(name: &str) -> jsonschema::Validator {
    validator(&exported("remote-sender-management.json"), name)
}

/// The viewer messages' schema `name`: `serverMessage` or `viewerMessage`.
pub fn viewer(name: &str) -> jsonschema::Validator {
    validator(&exported("remote-sender-viewer.json"), name)
}

/// Asserts `instance` matches the schema, naming every mismatch.
pub fn assert_matches(validator: &jsonschema::Validator, instance: &Value) {
    let mismatches: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(mismatches.is_empty(), "{mismatches:?} in {instance}");
}

/// The codes the viewer messages' contract lists under `name`: `endReasons` or `warningCodes`.
pub fn codes(name: &str) -> BTreeSet<String> {
    exported("remote-sender-viewer.json")[name]
        .as_array()
        .expect("a list of codes")
        .iter()
        .map(|code| code.as_str().expect("a code").to_owned())
        .collect()
}
