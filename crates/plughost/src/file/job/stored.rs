//! The stored form of a render job: the JSON fields, with a schema checked before the rest.

use std::path::{Path, PathBuf};

use crate::{RenderOptions, TailPolicy};
use plughost_core::internal::{midi_length, ump_words};
use serde::{Deserialize, Deserializer};

use super::errors::{EVENT_INVALID, EVENT_LENGTH, VALUE_OR_MODULATION};
use super::{
    AutomationPoint, AutomationTime, InputEvent, JobError, JobEvents, RENDER_JOB_SCHEMA, RenderJob,
    WavFormat,
};
use crate::{
    ChainDefinition, Event, EventData, ExpressionKind, Note, NoteExpression, NoteParameter,
    ParameterAddress,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    /// Checked before the rest is read.
    #[serde(rename = "schema")]
    _schema: u32,
    chain: serde_json::Value,
    #[serde(default, deserialize_with = "present")]
    audio: Option<String>,
    #[serde(default, deserialize_with = "present")]
    midi: Option<String>,
    #[serde(default)]
    automation: Vec<StoredPoint>,
    #[serde(default, deserialize_with = "present")]
    input_events: Option<Vec<StoredEvent>>,
    output: String,
    #[serde(default, deserialize_with = "present")]
    events: Option<StoredEvents>,
    #[serde(default, deserialize_with = "present")]
    sample_rate: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    output_rate: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    format: Option<String>,
    #[serde(default, deserialize_with = "present")]
    tail: Option<String>,
    #[serde(default, deserialize_with = "present")]
    max_tail_seconds: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    tempo: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEvents {
    file: String,
    #[serde(default, deserialize_with = "present")]
    slot: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPoint {
    slot: usize,
    #[serde(default, deserialize_with = "present")]
    id: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    value: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    modulation: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    sample: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    beat: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEvent {
    #[serde(default, deserialize_with = "present")]
    sample: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    beat: Option<f64>,
    #[serde(default)]
    port: usize,
    kind: String,
    #[serde(default, deserialize_with = "present")]
    channel: Option<u8>,
    #[serde(default, deserialize_with = "present")]
    key: Option<u8>,
    #[serde(default, deserialize_with = "present")]
    velocity: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    note_id: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    expression: Option<StoredExpression>,
    #[serde(default, deserialize_with = "present")]
    value: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    modulation: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    id: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    bytes: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "present")]
    words: Option<Vec<u32>>,
}

/// A note expression by name, or a VST3 plugin's own by its type ID.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredExpression {
    Name(String),
    Custom(u32),
}

/// The fields each kind of input event takes, besides its time and port.
fn event_fields(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "note_on" | "note_off" => &["channel", "key", "velocity", "note_id"],
        "choke" => &["channel", "key", "note_id"],
        "expression" => &["channel", "key", "note_id", "expression", "value"],
        "midi" | "sysex" => &["bytes"],
        "ump" => &["words"],
        "note_parameter" => &["id", "channel", "key", "note_id", "value", "modulation"],
        _ => return None,
    })
}

impl StoredEvent {
    /// The event, or why it is not one.
    fn event(self) -> Result<InputEvent, JobError> {
        let time = match (self.sample, self.beat) {
            (Some(sample), None) => AutomationTime::Sample(sample),
            (None, Some(beat)) if beat >= 0.0 => AutomationTime::Beat(beat),
            (None, Some(_)) => return Err(syntax(&"an input event's beat must be from 0")),
            _ => {
                return Err(syntax(
                    &"an input event needs exactly one of `sample` and `beat`",
                ));
            }
        };
        let kind = self.kind.as_str();
        let allowed = event_fields(kind)
            .ok_or_else(|| syntax(&format_args!("unknown input event kind {kind:?}")))?;
        let present = [
            ("channel", self.channel.is_some()),
            ("key", self.key.is_some()),
            ("velocity", self.velocity.is_some()),
            ("note_id", self.note_id.is_some()),
            ("expression", self.expression.is_some()),
            ("value", self.value.is_some()),
            ("modulation", self.modulation.is_some()),
            ("id", self.id.is_some()),
            ("bytes", self.bytes.is_some()),
            ("words", self.words.is_some()),
        ];
        if let Some((name, _)) = present
            .iter()
            .find(|(name, present)| *present && !allowed.contains(name))
        {
            return Err(syntax(&format_args!(
                "an input event of this kind does not take the field {name:?}: {kind:?}"
            )));
        }
        let needed = |name: &str| {
            syntax(&format_args!(
                "an input event of this kind needs the field {name:?}: {kind:?}"
            ))
        };
        let channel = self.channel.unwrap_or(0);
        let note = || -> Result<Note, JobError> {
            let velocity = if kind == "choke" {
                0.0
            } else {
                self.velocity.ok_or_else(|| needed("velocity"))?
            };
            let note = Note::new(channel, self.key.ok_or_else(|| needed("key"))?, velocity);
            Ok(match self.note_id {
                Some(id) => note.with_id(id),
                None => note,
            })
        };
        let data = match kind {
            "note_on" => EventData::NoteOn(note()?),
            "note_off" => EventData::NoteOff(note()?),
            "choke" => EventData::Choke(note()?),
            "expression" => {
                let kind = match self.expression.ok_or_else(|| needed("expression"))? {
                    StoredExpression::Custom(id) => ExpressionKind::Custom(id),
                    StoredExpression::Name(name) => match name.as_str() {
                        "volume" => ExpressionKind::Volume,
                        "pan" => ExpressionKind::Pan,
                        "tuning" => ExpressionKind::Tuning,
                        "vibrato" => ExpressionKind::Vibrato,
                        "expression" => ExpressionKind::Expression,
                        "brightness" => ExpressionKind::Brightness,
                        "pressure" => ExpressionKind::Pressure,
                        _ => return Err(syntax(&format_args!("unknown note expression {name:?}"))),
                    },
                };
                let expression = NoteExpression::new(
                    channel,
                    self.key.ok_or_else(|| needed("key"))?,
                    kind,
                    self.value.ok_or_else(|| needed("value"))?,
                );
                EventData::Expression(match self.note_id {
                    Some(id) => expression.with_id(id),
                    None => expression,
                })
            }
            "midi" => {
                let bytes = self.bytes.ok_or_else(|| needed("bytes"))?;
                let length = bytes
                    .first()
                    .and_then(|status| midi_length(*status))
                    .ok_or_else(|| syntax(&EVENT_INVALID))?;
                // A message is given whole, as a packet is.
                if bytes.len() != length {
                    return Err(syntax(&EVENT_LENGTH));
                }
                let mut message = [0; 3];
                message[..length].copy_from_slice(&bytes);
                EventData::Midi(message)
            }
            "sysex" => {
                let bytes = self.bytes.ok_or_else(|| needed("bytes"))?;
                if !Event::sysex(0, &bytes).is_valid() {
                    return Err(syntax(&EVENT_INVALID));
                }
                return Ok(InputEvent::sysex(time, bytes).on_port(self.port));
            }
            "ump" => {
                let words = self.words.ok_or_else(|| needed("words"))?;
                if words.first().map(|first| ump_words(*first)) != Some(words.len()) {
                    return Err(syntax(&EVENT_LENGTH));
                }
                let mut packet = [0; 4];
                packet[..words.len()].copy_from_slice(&words);
                EventData::Ump(packet)
            }
            // "note_parameter", the one kind left.
            _ => {
                let id = self.id.ok_or_else(|| needed("id"))?;
                let key = self.key.ok_or_else(|| needed("key"))?;
                let change = match (self.value, self.modulation) {
                    (Some(value), None) => NoteParameter::value(id, channel, key, value),
                    (None, Some(amount)) => NoteParameter::modulation(id, channel, key, amount),
                    _ => return Err(syntax(&VALUE_OR_MODULATION)),
                };
                EventData::NoteParameter(match self.note_id {
                    Some(id) => change.with_note_id(id),
                    None => change,
                })
            }
        };
        if !Event::new(0, data).is_valid() {
            return Err(syntax(&EVENT_INVALID));
        }
        Ok(InputEvent::new(time, data).on_port(self.port))
    }
}

/// A field that, when present, holds a value: a `null`, which JSON5 also reads `NaN` and
/// `Infinity` as, is refused rather than taken as absent.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn syntax(error: &dyn std::fmt::Display) -> JobError {
    JobError::Syntax(error.to_string())
}

pub(super) fn parse(text: &str, directory: &Path) -> Result<RenderJob, JobError> {
    let crate::document::Document(value) = json5::from_str(text).map_err(|error| syntax(&error))?;
    // A later schema is reported as such, before its new fields are refused as unknown.
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .filter(|schema| *schema > 0)
        .ok_or_else(|| syntax(&"`schema` must be a whole number from 1"))?;
    if schema > u64::from(RENDER_JOB_SCHEMA) {
        return Err(JobError::Schema(u32::try_from(schema).unwrap_or(u32::MAX)));
    }
    let stored: Stored = serde_json::from_value(value).map_err(|error| syntax(&error))?;
    let chain = match stored.chain {
        serde_json::Value::String(path) => ChainDefinition::read(&directory.join(path)),
        value => ChainDefinition::from_value(value, directory),
    }
    .map_err(JobError::Chain)?;
    let slots = chain.slots.len();
    let in_chain = |slot: usize| {
        if slot < slots {
            Ok(slot)
        } else {
            Err(syntax(&format_args!("the chain has no slot {slot}")))
        }
    };
    let automation = stored
        .automation
        .into_iter()
        .map(|point| {
            let parameter = match (point.id, point.title) {
                (Some(id), None) => ParameterAddress::Id(id),
                (None, Some(title)) => ParameterAddress::Title(title),
                _ => {
                    return Err(syntax(
                        &"an automation point needs exactly one of `id` and `title`",
                    ));
                }
            };
            let time = match (point.sample, point.beat) {
                (Some(sample), None) => AutomationTime::Sample(sample),
                (None, Some(beat)) if beat >= 0.0 => AutomationTime::Beat(beat),
                (None, Some(_)) => return Err(syntax(&"an automation beat must be from 0")),
                _ => {
                    return Err(syntax(
                        &"an automation point needs exactly one of `sample` and `beat`",
                    ));
                }
            };
            let slot = in_chain(point.slot)?;
            match (point.value, point.modulation) {
                (Some(value), None) if (0.0..=1.0).contains(&value) => {
                    Ok(AutomationPoint::new(slot, parameter, value, time))
                }
                (Some(_), None) => Err(syntax(&"an automation value must be from 0 to 1")),
                (None, Some(amount)) if (-1.0..=1.0).contains(&amount) => {
                    Ok(AutomationPoint::modulation(slot, parameter, amount, time))
                }
                (None, Some(_)) => Err(syntax(&"a modulation amount must be from -1 to 1")),
                _ => Err(syntax(&VALUE_OR_MODULATION)),
            }
        })
        .collect::<Result<_, _>>()?;
    if stored.input_events.is_some() && schema < 2 {
        return Err(syntax(&"`input_events` needs schema 2"));
    }
    let input_events = stored
        .input_events
        .unwrap_or_default()
        .into_iter()
        .map(StoredEvent::event)
        .collect::<Result<_, _>>()?;
    let events = stored
        .events
        .map(|events| {
            Ok::<_, JobError>(JobEvents {
                file: PathBuf::from(events.file),
                slot: events.slot.map(in_chain).transpose()?,
            })
        })
        .transpose()?;
    let format = stored
        .format
        .map(|name| match name.as_str() {
            "int8" => Ok(WavFormat::Int8),
            "int16" => Ok(WavFormat::Int16),
            "int24" => Ok(WavFormat::Int24),
            "int32" => Ok(WavFormat::Int32),
            "float32" => Ok(WavFormat::Float32),
            _ => Err(syntax(&format_args!("unknown sample format {name:?}"))),
        })
        .transpose()?;
    let mut render = RenderOptions::default();
    match stored.tail.as_deref() {
        None | Some("until_silence") => {}
        Some("reported") => render.tail = TailPolicy::Reported,
        Some(other) => return Err(syntax(&format_args!("unknown tail policy {other:?}"))),
    }
    if let Some(seconds) = stored.max_tail_seconds {
        if seconds < 0.0 {
            return Err(syntax(&"the maximum tail must be from 0 seconds"));
        }
        render.max_tail_seconds = seconds;
    }
    if [stored.sample_rate, stored.output_rate].contains(&Some(0)) {
        return Err(syntax(&"a sample rate must be above 0"));
    }
    let mut job = RenderJob::new(chain, PathBuf::from(stored.output));
    job.audio = stored.audio.map(PathBuf::from);
    job.midi = stored.midi.map(PathBuf::from);
    job.automation = automation;
    job.input_events = input_events;
    job.events = events;
    job.sample_rate = stored.sample_rate;
    job.output_rate = stored.output_rate;
    job.format = format;
    job.render = render;
    if let Some(tempo) = stored.tempo {
        if tempo <= 0.0 {
            return Err(syntax(&"the tempo must be a number above 0"));
        }
        job.tempo = tempo;
    }
    job.directory = directory.to_path_buf();
    Ok(job)
}
