//! The stored form of a render job: the JSON fields, with a schema checked before the rest.

use std::path::{Path, PathBuf};

use crate::{RenderOptions, TailPolicy};
use serde::{Deserialize, Deserializer};

use super::errors::{
    ADDRESS, BEAT, FORMAT, MODULATION, RATE, SCHEMA_FIELD, SLOT, TAIL, TAIL_SECONDS, TEMPO, TIME,
    VALUE, VALUE_OR_MODULATION,
};
use super::{
    AutomationPoint, AutomationTime, JobError, JobEvents, RENDER_JOB_SCHEMA, RenderJob, WavFormat,
};
use crate::{ChainDefinition, ParameterAddress};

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

pub fn parse(text: &str, directory: &Path) -> Result<RenderJob, JobError> {
    let crate::document::Document(value) = json5::from_str(text).map_err(|error| syntax(&error))?;
    // A later schema is reported as such, before its new fields are refused as unknown.
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .filter(|schema| *schema > 0)
        .ok_or_else(|| syntax(&SCHEMA_FIELD))?;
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
            Err(syntax(&format_args!("{SLOT} {slot}")))
        }
    };
    let automation = stored
        .automation
        .into_iter()
        .map(|point| {
            let parameter = match (point.id, point.title) {
                (Some(id), None) => ParameterAddress::Id(id),
                (None, Some(title)) => ParameterAddress::Title(title),
                _ => return Err(syntax(&ADDRESS)),
            };
            let time = match (point.sample, point.beat) {
                (Some(sample), None) => AutomationTime::Sample(sample),
                (None, Some(beat)) if beat >= 0.0 => AutomationTime::Beat(beat),
                (None, Some(_)) => return Err(syntax(&BEAT)),
                _ => return Err(syntax(&TIME)),
            };
            let slot = in_chain(point.slot)?;
            match (point.value, point.modulation) {
                (Some(value), None) if (0.0..=1.0).contains(&value) => {
                    Ok(AutomationPoint::new(slot, parameter, value, time))
                }
                (Some(_), None) => Err(syntax(&VALUE)),
                (None, Some(amount)) if (-1.0..=1.0).contains(&amount) => {
                    Ok(AutomationPoint::modulation(slot, parameter, amount, time))
                }
                (None, Some(_)) => Err(syntax(&MODULATION)),
                _ => Err(syntax(&VALUE_OR_MODULATION)),
            }
        })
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
            _ => Err(syntax(&format_args!("{FORMAT} {name:?}"))),
        })
        .transpose()?;
    let mut render = RenderOptions::default();
    match stored.tail.as_deref() {
        None | Some("until_silence") => {}
        Some("reported") => render.tail = TailPolicy::Reported,
        Some(other) => return Err(syntax(&format_args!("{TAIL} {other:?}"))),
    }
    if let Some(seconds) = stored.max_tail_seconds {
        if seconds < 0.0 {
            return Err(syntax(&TAIL_SECONDS));
        }
        render.max_tail_seconds = seconds;
    }
    if [stored.sample_rate, stored.output_rate].contains(&Some(0)) {
        return Err(syntax(&RATE));
    }
    let mut job = RenderJob::new(chain, PathBuf::from(stored.output));
    job.audio = stored.audio.map(PathBuf::from);
    job.midi = stored.midi.map(PathBuf::from);
    job.automation = automation;
    job.events = events;
    job.sample_rate = stored.sample_rate;
    job.output_rate = stored.output_rate;
    job.format = format;
    job.render = render;
    if let Some(tempo) = stored.tempo {
        if tempo <= 0.0 {
            return Err(syntax(&TEMPO));
        }
        job.tempo = tempo;
    }
    job.directory = directory.to_path_buf();
    Ok(job)
}
