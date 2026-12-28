//! The JSON output of the commands but `check`: one object in the frame `check`'s report has, a
//! `schema` that each command counts on its own and `stable`, whether the output keeps to it,
//! holding the command's result or the failure that kept it from running.

use std::io::{self, Write};

use plughost::{PluginFormat, PluginInfo, PluginKind, PluginRef};
use serde::Serialize;

/// The frame of a command's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    /// The schema, counted apart from the other commands' schemas.
    pub schema: u32,
    /// Whether the output keeps to its schema: a release changes it only under a new schema.
    /// Without it, any release may change the output under the same schema.
    pub stable: bool,
}

#[derive(Serialize)]
struct Frame<'a, T> {
    schema: u32,
    stable: bool,
    #[serde(flatten)]
    body: &'a T,
}

/// Writes `body`'s fields after `schema` and `stable`, as one pretty-printed object followed by a
/// newline.
pub(crate) fn write<T: Serialize>(output: Output, body: &T, out: &mut dyn Write) -> io::Result<()> {
    let frame = Frame {
        schema: output.schema,
        stable: output.stable,
        body,
    };
    serde_json::to_writer_pretty(&mut *out, &frame)?;
    writeln!(out)?;
    out.flush()
}

#[derive(Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Failure<'a> {
    /// What kept the command from running.
    error: Error<'a>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Error<'a> {
    /// The text standard error shows too, for people: any release may word it differently.
    message: &'a str,
}

/// Writes the failure that kept the command from running, `message`, as its output.
pub(crate) fn write_error(output: Output, message: &str, out: &mut dyn Write) -> io::Result<()> {
    write(
        output,
        &Failure {
            error: Error { message },
        },
        out,
    )
}

/// The name the JSON output gives `format`.
pub(crate) fn format_name(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
        _ => "audio-unit",
    }
}

/// A class a command ran, as each command's JSON output names it.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Class {
    /// The class ID.
    pub id: String,
    /// `"vst3"`, `"clap"` or `"audio-unit"`.
    pub format: &'static str,
    pub name: String,
    pub vendor: String,
    /// VST3 factory or CLAP plugin URL, empty when unavailable.
    pub url: String,
    /// CLAP manual URL, empty when unavailable.
    pub manual_url: String,
    /// CLAP support URL, empty when unavailable.
    pub support_url: String,
    /// VST3 factory email, empty when unavailable.
    pub email: String,
    /// CLAP plugin description, empty when unavailable.
    pub description: String,
    pub version: String,
    /// `"effect"`, `"instrument"` (an Audio Unit generator, `augn`, too), `"midi-effect"` (a CLAP
    /// `note-effect` without `audio-effect`, or an Audio Unit MIDI processor, `aumi`) or
    /// `"music-effect"` (a CLAP `audio-effect` that is also a `note-effect`, or an Audio Unit music
    /// effect, `aumf`); a VST3 MIDI effect is an `"effect"`.
    pub kind: &'static str,
    /// The class IDs of the classes this one replaces, which a VST3 class lists in its module
    /// info or its factory's compatibility class (`Compatibility`), naming earlier VST3 classes
    /// and VST2 plugins by their VST3 class IDs; empty for other classes.
    pub replaces: Vec<String>,
}

impl Class {
    pub(crate) fn new(plugin: &PluginRef, info: &PluginInfo) -> Class {
        Class {
            id: info.id.class_id().to_string(),
            format: format_name(plugin.id().format()),
            name: info.name.clone(),
            vendor: info.vendor.clone(),
            url: info.metadata.url.clone(),
            manual_url: info.metadata.manual_url.clone(),
            support_url: info.metadata.support_url.clone(),
            email: info.metadata.email.clone(),
            description: info.metadata.description.clone(),
            version: info.version.clone(),
            replaces: info
                .replaces
                .iter()
                .map(|old| old.class_id().to_string())
                .collect(),
            kind: match info.kind {
                PluginKind::Instrument => "instrument",
                PluginKind::MidiEffect => "midi-effect",
                PluginKind::MusicEffect => "music-effect",
                _ => "effect",
            },
        }
    }
}
