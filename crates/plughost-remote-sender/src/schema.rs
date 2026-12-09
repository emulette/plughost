//! The JSON Schemas of the sender's wire, made from its types: the management API's requests and answers, and the
//! messages a viewer and the sender exchange on the `control` channel. The receiver package keeps them in its
//! `schema/` folder and makes its types and its checks of what it receives from them, and its tests check those
//! against one of each message the sender's samples hold (`test/messages.json`). The tests here fail when the files
//! are not the ones the types make; `PLUGHOST_WRITE_SCHEMAS=1 cargo test -p plughost-remote-sender schema` writes
//! them.

use std::path::PathBuf;

use plughost::Layout;
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde_json::{Value, json};

use crate::api::{
    ChainBody, ConfirmedBody, DisplaysBody, OpenedBody, PluginsBody, ProblemBody, SessionsBody,
};
use crate::connection::{Description, DescriptionKind};
use crate::protocol::FromViewer;
use crate::remote_sender::{Admission, Permissions};
use crate::router::{
    ChainPlugin, Confirm, InsertSlot, MoveSlot, OpenSession, SetBypass, SetStereoFrom, ShowEditor,
};
use crate::wire::ToViewer;

/// A plugin ID as it serializes: its format and its class ID in the format's canonical form.
pub fn plugin_id(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "object",
        "properties": {
            "format": { "type": "string", "enum": ["vst3", "audio-unit", "clap"] },
            "class_id": { "type": "string" },
        },
        "required": ["format", "class_id"],
    })
}

/// The names of the layouts with channels.
fn layout_names() -> Vec<&'static str> {
    Layout::ALL
        .into_iter()
        .filter(|layout| *layout != Layout::None)
        .map(Layout::name)
        .collect()
}

/// A layout's name, as a definition the schemas share.
pub fn layout_name(generator: &mut SchemaGenerator) -> Schema {
    let path = format!("#{}/LayoutName", generator.settings().definitions_path);
    generator
        .definitions_mut()
        .entry("LayoutName")
        .or_insert_with(|| {
            json!({
                "description": "The name of a layout with channels, such as `stereo` or `surround51`.",
                "type": "string",
                "enum": layout_names(),
            })
        });
    json_schema!({ "$ref": path })
}

/// A layout's name, or null.
pub fn optional_layout_name(generator: &mut SchemaGenerator) -> Schema {
    json_schema!({ "anyOf": [layout_name(generator), { "type": "null" }] })
}

/// An `Option` the sender leaves out when it is none: when it is there, it is not null.
pub fn never_null(schema: &mut Schema) {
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

/// The schema of what the sender sends: an `Option` it always sends is required and may be null.
fn sent<T: JsonSchema>() -> Schema {
    SchemaSettings::default()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<T>()
}

/// The schema of what the sender takes: an `Option` may be left out.
fn taken<T: JsonSchema>() -> Schema {
    SchemaSettings::default()
        .for_deserialize()
        .into_generator()
        .into_root_schema_for::<T>()
}

/// The schemas of the management API, by name.
pub fn management() -> Value {
    json!({
        "schemas": {
            "pluginsResponse": sent::<PluginsBody<'static>>(),
            "displaysResponse": sent::<DisplaysBody>(),
            "permissionsResponse": sent::<Permissions>(),
            "sessionsResponse": sent::<SessionsBody>(),
            "openRequest": taken::<OpenSession>(),
            "openResponse": sent::<OpenedBody>(),
            "chainResponse": sent::<ChainBody>(),
            "insertRequest": taken::<InsertSlot>(),
            "replaceRequest": taken::<ChainPlugin>(),
            "moveRequest": taken::<MoveSlot>(),
            "bypassRequest": taken::<SetBypass>(),
            "stereoFromRequest": taken::<SetStereoFrom>(),
            "editorRequest": taken::<ShowEditor>(),
            "confirmRequest": taken::<Confirm>(),
            "confirmResponse": sent::<ConfirmedBody>(),
            "tokenResponse": sent::<Admission>(),
            "problem": sent::<ProblemBody>(),
            "offer": taken::<Description>(),
            "answer": sent::<Description>(),
        }
    })
}

/// The schemas of the viewer messages, by direction, and the version they are of.
pub fn viewer() -> Value {
    json!({
        "protocol": crate::wire::PROTOCOL,
        "schemas": {
            "serverMessage": sent::<ToViewer>(),
            "viewerMessage": taken::<FromViewer>(),
        }
    })
}

/// Where the receiver keeps the schemas.
pub fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/plughost-remote-receiver/schema")
}

/// The files of the schemas and what they hold.
pub fn documents() -> [(&'static str, Value); 2] {
    [
        ("remote-management.json", management()),
        ("remote-viewer.json", viewer()),
    ]
}

/// The messages the receiver's tests check its validators with: one of each the sender sends a viewer and one of
/// each a viewer sends the sender.
fn samples() -> Value {
    json!({
        "server": every_server_message().iter().map(crate::contract::json).collect::<Vec<_>>(),
        "viewer": every_viewer_message(),
    })
}

/// Whether `path` holds `made`, or writes it there when `PLUGHOST_WRITE_SCHEMAS` is set.
fn assert_kept(path: &std::path::Path, made: &Value) {
    let made = serde_json::to_string_pretty(made).expect("a document as JSON") + "\n";
    if std::env::var("PLUGHOST_WRITE_SCHEMAS").is_ok_and(|write| write == "1") {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        std::fs::write(path, made).expect("the document written");
        return;
    }
    let kept = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        kept == made,
        "{} is not the one the types make; write it with PLUGHOST_WRITE_SCHEMAS=1",
        path.display()
    );
}

#[test]
fn the_receivers_schemas_are_the_ones_the_types_make() {
    for (file, document) in documents() {
        assert_kept(&folder().join(file), &document);
    }
}

#[test]
fn the_receiver_is_released_with_the_sender() {
    let manifest =
        std::fs::read_to_string(folder().join("../package.json")).expect("the package manifest");
    let manifest: Value = serde_json::from_str(&manifest).expect("the package manifest as JSON");
    assert_eq!(manifest["version"], json!(env!("CARGO_PKG_VERSION")));
}

#[test]
fn the_receivers_samples_are_the_ones_the_sender_makes() {
    assert_kept(&folder().join("../test/messages.json"), &samples());
}

/// One of each message the sender sends a viewer.
fn every_server_message() -> Vec<ToViewer> {
    use crate::wire::{
        ChainTold, CursorTold, EndReason, MenuItemStateTold, MenuItemTold, PanelKindTold,
        PanelTold, TransportTold, WarningCode, WindowKindTold, WindowTold,
    };
    let chain = ChainTold {
        plugins: vec!["Vendor Plugin".to_owned()],
        bypass: vec![false],
        stereo_from: None,
        shown: 0,
        editor: 7,
        no_editor: false,
        audio: true,
    };
    let item = MenuItemTold {
        index: 0,
        title: "Preset".to_owned(),
        enabled: true,
        state: MenuItemStateTold::On,
        separator: false,
        submenu: Vec::new(),
    };
    vec![
        ToViewer::Hello {
            protocol: crate::wire::PROTOCOL,
            session: 3,
            chain: chain.clone(),
            width: 1280.0,
            height: 720.0,
            scale: 2.0,
            idle_limit_ms: 300_000,
            idle_left_ms: 240_000,
        },
        ToViewer::Chain {
            chain: ChainTold {
                stereo_from: Some(0),
                no_editor: true,
                ..chain
            },
        },
        ToViewer::Region {
            width: 1300.0,
            height: 800.0,
        },
        ToViewer::Windows {
            windows: vec![WindowTold {
                id: 42,
                kind: WindowKindTold::Dialog,
                x: 10.0,
                y: 20.0,
                w: 300.0,
                h: 200.0,
                outside: false,
                closable: true,
            }],
        },
        ToViewer::Cursor {
            shape: CursorTold::Named("pointer"),
            hidden: false,
        },
        ToViewer::Cursor {
            shape: CursorTold::Image {
                png: "iVBORw0KGgo=".to_owned(),
                width: 16.0,
                height: 16.0,
                hot: [1.0, 1.0],
            },
            hidden: false,
        },
        ToViewer::Nested { depth: 1 },
        ToViewer::MenuOpened {
            menu: 5,
            items: vec![MenuItemTold {
                submenu: vec![item.clone()],
                ..item
            }],
            frame: None,
        },
        ToViewer::MenuClosed { menu: 5 },
        ToViewer::Panel {
            panel: PanelTold {
                panel: 2,
                kind: PanelKindTold::Open,
                name: String::new(),
                types: vec!["wav".to_owned()],
                multiple: false,
                directories: false,
                message: String::new(),
                folder: "Samples".to_owned(),
                files: vec!["a.wav".to_owned()],
                path: PathBuf::from("/tmp/Samples"),
            },
        },
        ToViewer::PanelFinished { panel: 2 },
        ToViewer::OpenUrl {
            url: "https://example.com".to_owned(),
        },
        ToViewer::Reveal {
            names: vec!["a.wav".to_owned()],
        },
        ToViewer::EditorClosed { slot: 0 },
        ToViewer::DisplayLost,
        ToViewer::Stopped {
            detail: "the display went away".to_owned(),
        },
        ToViewer::Ended {
            reason: EndReason::SessionFailed,
            detail: Some("the helper hung up".to_owned()),
        },
        ToViewer::Warning {
            code: WarningCode::FileNotLoaded,
            detail: "no such file".to_owned(),
        },
        ToViewer::Pong { c: 1.5 },
        ToViewer::Frame {
            ts: 90_000,
            input: 12,
            encode_micros: 800,
        },
        ToViewer::Stats {
            frames: 30,
            bytes: 4096,
            dropped: 0,
            encode_micros: 900,
            uptime: 1.5,
        },
        ToViewer::Transport {
            transport: TransportTold {
                file: 0,
                id: "file".to_owned(),
                files: 1,
                position: 0.5,
                length: 2.0,
                end: 1.5,
                playing: true,
                looping: false,
                bypass: false,
            },
        },
    ]
}

#[test]
fn every_kind_of_server_message_is_one_the_schema_takes() {
    let messages = crate::contract::viewer("serverMessage");
    let kinds = viewer()["schemas"]["serverMessage"]["oneOf"]
        .as_array()
        .expect("the message kinds")
        .len();
    let mut seen = std::collections::BTreeSet::new();
    for message in every_server_message() {
        let message = crate::contract::json(&message);
        crate::contract::assert_matches(&messages, &message);
        seen.insert(message["t"].as_str().expect("a kind").to_owned());
    }
    assert_eq!(
        seen.len(),
        kinds,
        "a kind of message has no sample: {seen:?}"
    );
}

/// One of each message a viewer sends the sender.
fn every_viewer_message() -> Vec<Value> {
    vec![
        json!({ "t": "pointer", "seq": 1, "kind": "down", "button": "middle", "x": 1.0, "y": 2.0, "clicks": 1, "mods": 0 }),
        json!({ "t": "motion", "seq": 2, "dx": 1.0, "dy": -1.0, "mods": 0 }),
        json!({ "t": "wheel", "seq": 3, "x": 1.0, "y": 2.0, "dx": 0.0, "dy": 3.0, "unit": "line", "mods": 0 }),
        json!({ "t": "key", "seq": 4, "down": true, "code": 0, "chars": "a", "bare": "a", "repeat": false, "mods": 0 }),
        json!({ "t": "text", "seq": 5, "text": "한" }),
        json!({ "t": "mods", "seq": 6, "mods": 9 }),
        json!({ "t": "release" }),
        json!({ "t": "menu-choose", "menu": 5, "path": [0, 1] }),
        json!({ "t": "menu-close", "menu": 5 }),
        json!({ "t": "window-move", "window": 42, "x": 10.0, "y": 20.0 }),
        json!({ "t": "window-close", "window": 42 }),
        json!({ "t": "panel-answer", "panel": 2, "names": null }),
        json!({ "t": "key-frame" }),
        json!({ "t": "ping", "c": 1.5 }),
        json!({ "t": "play" }),
        json!({ "t": "stop" }),
        json!({ "t": "seek", "position": 1.0 }),
        json!({ "t": "loop", "on": true }),
        json!({ "t": "bypass", "on": false }),
        json!({ "t": "file", "index": 1 }),
    ]
}

#[test]
fn every_kind_of_viewer_message_the_schema_takes_is_one_the_sender_reads() {
    let messages = crate::contract::viewer("viewerMessage");
    let samples = every_viewer_message();
    let kinds = viewer()["schemas"]["viewerMessage"]["oneOf"]
        .as_array()
        .expect("the message kinds")
        .len();
    assert_eq!(samples.len(), kinds, "a kind of message has no sample");
    for sample in samples {
        crate::contract::assert_matches(&messages, &sample);
        serde_json::from_value::<FromViewer>(sample.clone())
            .unwrap_or_else(|error| panic!("{sample} is not read: {error}"));
    }
}

#[test]
fn every_management_answer_is_one_its_schema_takes() {
    use plughost::{PluginFormat, PluginId, PluginRef};

    use crate::api::{ConfirmedBody, DisplaysBody, PluginsBody, SessionBody, StoredBody};
    use crate::config::ListedPlugin;
    use crate::ice::IceServer;
    use crate::remote_sender::DisplayUse;

    let id = PluginId::new(PluginFormat::Clap, "com.example.plugin");
    let plugins = [ListedPlugin {
        plugin: id.clone(),
        name: "Plugin".to_owned(),
        vendor: "Example".to_owned(),
        reference: PluginRef::clap(
            "/Library/Audio/Plug-Ins/CLAP/Example.clap",
            "com.example.plugin",
        ),
    }];
    let chain = ChainBody {
        plugins: Vec::new(),
        shown: 0,
        no_editor: true,
        audio: false,
        stereo_from: None,
        refused: None,
    };
    let answers = [
        (
            "pluginsResponse",
            crate::contract::json(&PluginsBody { plugins: &plugins }),
        ),
        (
            "displaysResponse",
            crate::contract::json(&DisplaysBody {
                displays: vec![DisplayUse {
                    id: 2,
                    width: 1920.0,
                    height: 1080.0,
                    session: None,
                }],
            }),
        ),
        (
            "permissionsResponse",
            crate::contract::json(&Permissions {
                screen_recording: true,
                accessibility: false,
            }),
        ),
        (
            "sessionsResponse",
            crate::contract::json(&SessionsBody {
                sessions: vec![SessionBody {
                    chain,
                    session: 3,
                    uptime: 12,
                }],
            }),
        ),
        (
            "confirmResponse",
            crate::contract::json(&ConfirmedBody {
                states: vec![StoredBody {
                    plugin: id,
                    bytes: 12,
                    sha256: "00".repeat(32),
                    bypass: false,
                }],
                stereo_from: None,
            }),
        ),
        (
            "tokenResponse",
            crate::contract::json(&Admission {
                token: "token".to_owned(),
                ice_servers: vec![IceServer {
                    urls: vec!["stun:stun.example.com".to_owned()],
                    username: String::new(),
                    credential: String::new(),
                }],
            }),
        ),
        (
            "answer",
            crate::contract::json(&Description {
                kind: DescriptionKind::Answer,
                sdp: "v=0\r\n".to_owned(),
            }),
        ),
        (
            "problem",
            crate::contract::json(&ProblemBody {
                slot: Some(1),
                input: Some(Layout::Mono.name()),
                output: Some(Layout::Stereo.name()),
                ..ProblemBody::new("the plugin does not take the layout")
            }),
        ),
    ];
    for (name, answer) in answers {
        crate::contract::assert_matches(&crate::contract::management(name), &answer);
    }
}

/// What checks the sender reads a sample.
type Reads = fn(&Value);

/// Whether the sender reads `sample` as a `T`.
fn read<T: serde::de::DeserializeOwned>(sample: &Value) {
    if let Err(error) = serde_json::from_value::<T>(sample.clone()) {
        panic!("{sample} is not read: {error}");
    }
}

#[test]
fn every_management_request_its_schema_takes_is_one_the_sender_reads() {
    let id = json!({ "format": "clap", "class_id": "com.example.plugin" });
    let requests: [(&str, Value, Reads); 9] = [
        (
            "openRequest",
            json!({
                "chain": {
                    "slots": [
                        { "plugin": id, "state": "states/1", "bypass": false },
                        { "plugin": id, "bypass": true },
                    ],
                    "stereoFrom": null,
                },
                "file": 3,
            }),
            read::<OpenSession>,
        ),
        (
            "insertRequest",
            json!({ "slot": 1, "plugin": id, "state": { "key": "states/2" } }),
            read::<InsertSlot>,
        ),
        (
            "replaceRequest",
            json!({ "plugin": id }),
            read::<ChainPlugin>,
        ),
        ("moveRequest", json!({ "to": 0 }), read::<MoveSlot>),
        (
            "bypassRequest",
            json!({ "bypass": true }),
            read::<SetBypass>,
        ),
        (
            "stereoFromRequest",
            json!({ "slot": null }),
            read::<SetStereoFrom>,
        ),
        ("editorRequest", json!({ "slot": 0 }), read::<ShowEditor>),
        (
            "confirmRequest",
            json!({ "states": ["states/1", null] }),
            read::<Confirm>,
        ),
        (
            "offer",
            json!({ "type": "offer", "sdp": "v=0\r\n" }),
            read::<Description>,
        ),
    ];
    let schemas = management();
    let missing: Vec<&String> = schemas["schemas"]
        .as_object()
        .expect("the schemas")
        .keys()
        .filter(|name| name.ends_with("Request") || *name == "offer")
        .filter(|name| !requests.iter().any(|(sample, ..)| sample == name))
        .collect();
    assert!(missing.is_empty(), "requests without a sample: {missing:?}");
    for (name, sample, read) in requests {
        crate::contract::assert_matches(&crate::contract::management(name), &sample);
        read(&sample);
    }
}
