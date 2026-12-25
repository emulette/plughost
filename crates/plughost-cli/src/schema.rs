//! The JSON Schemas of what each command prints with `--json`, made from its types, which the
//! crate keeps in its `schemas` folder for tools that read the output. The test here fails when
//! the files are not the ones the types make; `PLUGHOST_WRITE_SCHEMAS=1 cargo test -p
//! plughost-cli schema` writes them. Each command's tests check its output against its file.

use std::path::PathBuf;

use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema};
use serde_json::{Map, Value, json};

use crate::json::{Failure, Output};
use crate::{
    analyze, catalog, devices, edit, mcp, params, preset, render, report, run, screenshot, state,
};

/// The schema of `T` as it serializes, with its definitions apart.
fn sent<T: JsonSchema>() -> (Value, Map<String, Value>) {
    let mut schema = SchemaSettings::default()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    let object = schema
        .as_object_mut()
        .expect("a type's schema is an object");
    object.remove("$schema");
    let definitions = match object.remove("$defs") {
        Some(Value::Object(definitions)) => definitions,
        _ => Map::new(),
    };
    (schema, definitions)
}

/// The schema of one of `T`'s outputs in the frame of `output`: its `schema` and `stable` as
/// constants first.
fn framed<T: JsonSchema>(output: Output, definitions: &mut Map<String, Value>) -> Value {
    let (mut schema, more) = sent::<T>();
    for (name, definition) in more {
        let kept = definitions
            .entry(name.clone())
            .or_insert(definition.clone());
        assert_eq!(*kept, definition, "two types named {name} in one output");
    }
    let properties = schema["properties"]
        .as_object_mut()
        .expect("an output's schema has properties");
    properties.insert(
        "schema".to_owned(),
        json!({
            "const": output.schema,
            "description": "The schema the output keeps to, counted apart from the other commands' schemas.",
        }),
    );
    properties.insert(
        "stable".to_owned(),
        json!({
            "const": output.stable,
            "description": "Whether the output keeps to its schema: a release changes it only under a new schema. Without it, any release may change the output under the same schema.",
        }),
    );
    let required = schema["required"]
        .as_array_mut()
        .expect("an output's schema has required properties");
    required.retain(|name| name != "schema" && name != "stable");
    required.splice(0..0, [json!("schema"), json!("stable")]);
    schema
}

/// The schema of a document that is one of `branches`.
fn document(title: &str, branches: Vec<Value>, definitions: Map<String, Value>) -> Value {
    let mut document = json!({});
    match <[Value; 1]>::try_from(branches) {
        Ok([only]) => document = only,
        Err(branches) => document["oneOf"] = Value::Array(branches),
    }
    document["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    document["title"] = json!(title);
    if !definitions.is_empty() {
        document["$defs"] = Value::Object(definitions);
    }
    document
}

/// The output of a command that prints `T`, or each of `T`s, or its failure.
macro_rules! command {
    ($title:expr, $output:expr, $($body:ty),+) => {{
        let mut definitions = Map::new();
        let branches = vec![
            $(framed::<$body>($output, &mut definitions),)+
            framed::<Failure<'static>>($output, &mut definitions),
        ];
        document($title, branches, definitions)
    }};
}

/// An `Option` the output leaves out when it is none: when it is there, it is not null.
pub(crate) fn never_null(schema: &mut Schema) {
    if let Some(Value::Array(types)) = schema.get_mut("type") {
        types.retain(|kind| kind != "null");
        if let [only] = types.as_slice() {
            let only = only.clone();
            schema.insert("type".to_owned(), only);
        }
    }
    if let Some(Value::Array(branches)) = schema.get("anyOf") {
        let kept: Vec<Value> = branches
            .iter()
            .filter(|branch| branch.get("type") != Some(&json!("null")))
            .cloned()
            .collect();
        schema.remove("anyOf");
        if let [only] = kept.as_slice()
            && let Value::Object(only) = only
        {
            for (key, value) in only {
                schema.insert(key.clone(), value.clone());
            }
        } else {
            schema.insert("anyOf".to_owned(), Value::Array(kept));
        }
    }
}

/// Each command's schema, by the name of its file.
fn schemas() -> Vec<(&'static str, Value)> {
    let check = {
        let mut definitions = Map::new();
        let report = framed::<report::Report>(report::OUTPUT, &mut definitions);
        document("plughost check --json", vec![report], definitions)
    };
    vec![
        ("check", check),
        (
            "scan",
            command!(
                "plughost scan --json",
                catalog::SCAN_OUTPUT,
                catalog::Scanned
            ),
        ),
        (
            "list",
            command!(
                "plughost list --json",
                catalog::LIST_OUTPUT,
                catalog::Listing
            ),
        ),
        (
            "render",
            command!(
                "plughost render --json",
                render::OUTPUT,
                render::Rendered,
                render::JobRendered
            ),
        ),
        (
            "run",
            command!("plughost run --json", run::OUTPUT, run::Ran),
        ),
        (
            "devices",
            command!("plughost devices --json", devices::OUTPUT, devices::Listing),
        ),
        (
            "edit",
            command!("plughost edit --json", edit::OUTPUT, edit::Edited),
        ),
        (
            "params",
            command!("plughost params --json", params::OUTPUT, params::Listing),
        ),
        (
            "state",
            command!("plughost state --json", state::OUTPUT, state::Stated),
        ),
        (
            "preset",
            command!("plughost preset --json", preset::OUTPUT, preset::Presets),
        ),
        (
            "analyze",
            command!(
                "plughost analyze --json",
                analyze::OUTPUT,
                analyze::Analysis
            ),
        ),
        (
            "screenshot",
            command!(
                "plughost screenshot --json",
                screenshot::OUTPUT,
                screenshot::Taken
            ),
        ),
        (
            "mcp-open",
            command!("plughost mcp: open and recover", mcp::OUTPUT, mcp::Opened),
        ),
        (
            "mcp-close",
            command!("plughost mcp: close", mcp::OUTPUT, mcp::Closed),
        ),
        (
            "mcp-play",
            command!(
                "plughost mcp: play, playing and stop",
                mcp::OUTPUT,
                mcp::Playing
            ),
        ),
        (
            "mcp-reload",
            command!("plughost mcp: reload", mcp::OUTPUT, mcp::ReloadedHandle),
        ),
        (
            "mcp-listen",
            command!("plughost mcp: listen", mcp::OUTPUT, mcp::Listened),
        ),
        (
            "mcp-edit",
            command!("plughost mcp: edit", mcp::OUTPUT, mcp::Edited),
        ),
    ]
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas")
}

#[test]
fn schema_files_are_the_ones_the_types_make() {
    let write = std::env::var_os("PLUGHOST_WRITE_SCHEMAS").is_some();
    for (name, schema) in schemas() {
        let path = folder().join(format!("{name}.json"));
        let made = format!("{}\n", serde_json::to_string_pretty(&schema).unwrap());
        if write {
            std::fs::create_dir_all(folder()).unwrap();
            std::fs::write(&path, made).unwrap();
        } else {
            let kept = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                kept.replace("\r\n", "\n") == made,
                "{} is not the schema the types make; write it with PLUGHOST_WRITE_SCHEMAS=1",
                path.display()
            );
        }
    }
}
