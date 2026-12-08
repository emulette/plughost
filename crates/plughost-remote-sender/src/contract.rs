//! The JSON Schemas of the sender's wire as the receiver keeps them, the management API's and the viewer messages',
//! which the tests check what the sender sends against.

use serde_json::Value;

use crate::schema;

/// The kept document `file`.
fn exported(file: &str) -> Value {
    let text = std::fs::read_to_string(schema::folder().join(file)).expect("the schema file");
    serde_json::from_str(&text).expect("the schema JSON")
}

fn validator(document: &Value, name: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&document["schemas"][name]).expect("a valid schema")
}

/// The management API's schema `name`, such as `openResponse` or `problem`.
pub fn management(name: &str) -> jsonschema::Validator {
    validator(&exported("remote-management.json"), name)
}

/// The viewer messages' schema `name`: `serverMessage` or `viewerMessage`.
pub fn viewer(name: &str) -> jsonschema::Validator {
    validator(&exported("remote-viewer.json"), name)
}

/// What the sender sends, as JSON.
pub fn json(sent: &impl serde::Serialize) -> Value {
    serde_json::to_value(sent).expect("what is sent as JSON")
}

/// Asserts `instance` matches the schema, naming every mismatch.
pub fn assert_matches(validator: &jsonschema::Validator, instance: &Value) {
    let mismatches: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(mismatches.is_empty(), "{mismatches:?} in {instance}");
}
