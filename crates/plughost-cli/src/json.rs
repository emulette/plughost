//! The JSON output of the commands but `check`: one object in the frame `check`'s report has, a
//! `schema` that each command counts on its own and `stable: false`, holding the command's result
//! or the failure that kept it from running.

use std::io::{self, Write};

use plughost::{PluginFormat, PluginInfo, PluginKind, PluginRef};
use serde::Serialize;

/// Neither output keeps to a rule yet: any release may change it, under the same schema.
const STABLE: bool = false;

#[derive(Serialize)]
struct Frame<'a, T> {
    schema: u32,
    stable: bool,
    #[serde(flatten)]
    body: &'a T,
}

/// Writes `body`'s fields after `schema` and `stable`, as one pretty-printed object followed by a
/// newline.
pub fn write<T: Serialize>(schema: u32, body: &T, out: &mut dyn Write) -> io::Result<()> {
    let frame = Frame {
        schema,
        stable: STABLE,
        body,
    };
    serde_json::to_writer_pretty(&mut *out, &frame)?;
    writeln!(out)?;
    out.flush()
}

#[derive(Serialize)]
struct Failure<'a> {
    error: Error<'a>,
}

#[derive(Serialize)]
struct Error<'a> {
    message: &'a str,
}

/// Writes the failure that kept the command from running, `message`, as its output.
pub fn write_error(schema: u32, message: &str, out: &mut dyn Write) -> io::Result<()> {
    write(
        schema,
        &Failure {
            error: Error { message },
        },
        out,
    )
}

/// The name the JSON output gives `format`.
pub fn format_name(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
        _ => "audio-unit",
    }
}

/// A class a command ran, as each command's JSON output names it.
#[derive(Clone, Debug, Serialize)]
pub struct Class {
    pub id: String,
    pub format: &'static str,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub kind: &'static str,
}

impl Class {
    pub fn new(plugin: &PluginRef, info: &PluginInfo) -> Class {
        Class {
            id: info.id.class_id().to_string(),
            format: format_name(plugin.id().format()),
            name: info.name.clone(),
            vendor: info.vendor.clone(),
            version: info.version.clone(),
            kind: match info.kind {
                PluginKind::Instrument => "instrument",
                PluginKind::MidiEffect => "midi-effect",
                PluginKind::MusicEffect => "music-effect",
                _ => "effect",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_an_error_object_in_the_frame() {
        let mut written = Vec::new();
        write_error(1, "no plugin bundle at x", &mut written).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "schema": 1,
                "stable": false,
                "error": {"message": "no plugin bundle at x"},
            })
        );
    }
}
