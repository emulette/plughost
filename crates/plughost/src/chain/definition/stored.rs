//! The stored form of a chain definition: the JSON fields, with a schema checked before the rest.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use plughost_core::{ChainLayout, InputError, Layout, PluginId, PluginState};
use serde::{Deserialize, Deserializer, Serialize};

use super::errors::LAYOUT_SLOTS;
use super::{
    CHAIN_DEFINITION_SCHEMA, ChainDefinition, DefinitionError, ParameterAddress, ParameterSetting,
    ParameterValue, SlotDefinition, SlotState,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<StoredLayout>,
    #[serde(default)]
    slots: Vec<StoredSlot>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredLayout {
    input: String,
    outputs: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSlot {
    plugin: StoredPlugin,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    vendor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<StoredState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parameters: Vec<StoredParameter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    host_bypass: bool,
}

/// A [`PluginId`] in its persisted form, whose fields alone a definition takes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPlugin {
    format: serde_json::Value,
    class_id: serde_json::Value,
}

/// Base64 text of the state's bytes, or `{"file": <path>}`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredState {
    Inline(String),
    File(StoredFile),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredFile {
    file: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredParameter {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    id: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    normalized: Option<f64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    plain: Option<f64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    text: Option<String>,
}

/// A field that, when present, holds a value: a `null`, which JSON5 also reads `NaN` and
/// `Infinity` as, is refused rather than taken as absent.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn syntax(error: &dyn std::fmt::Display) -> DefinitionError {
    DefinitionError::Syntax(error.to_string())
}

pub(super) fn parse(text: &str, directory: &Path) -> Result<ChainDefinition, DefinitionError> {
    let crate::document::Document(value) = json5::from_str(text).map_err(|error| syntax(&error))?;
    from_value(value, directory)
}

pub(super) fn from_value(
    value: serde_json::Value,
    directory: &Path,
) -> Result<ChainDefinition, DefinitionError> {
    // A later schema is reported as such, before its new fields are refused as unknown.
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .filter(|schema| *schema > 0)
        .ok_or_else(|| syntax(&"`schema` must be a whole number from 1"))?;
    if schema > u64::from(CHAIN_DEFINITION_SCHEMA) {
        return Err(DefinitionError::Schema(
            u32::try_from(schema).unwrap_or(u32::MAX),
        ));
    }
    let stored: Stored = serde_json::from_value(value).map_err(|error| syntax(&error))?;
    let slots: Vec<SlotDefinition> = stored
        .slots
        .into_iter()
        .enumerate()
        .map(|(index, slot)| read_slot(index, slot))
        .collect::<Result<_, _>>()?;
    let layout = stored
        .layout
        .map(|layout| read_layout(layout, slots.len()))
        .transpose()?;
    Ok(ChainDefinition {
        slots,
        layout,
        directory: directory.to_path_buf(),
    })
}

fn read_layout(stored: StoredLayout, slots: usize) -> Result<ChainLayout, DefinitionError> {
    let layout = |name: &str| {
        Layout::from_name(name).ok_or_else(|| syntax(&format_args!("unknown layout {name:?}")))
    };
    if stored.outputs.len() != slots {
        return Err(syntax(&LAYOUT_SLOTS));
    }
    let mut chain = ChainLayout::uniform(layout(&stored.input)?, 0);
    chain.outputs = stored
        .outputs
        .iter()
        .map(|name| layout(name))
        .collect::<Result<_, _>>()?;
    Ok(chain)
}

fn read_slot(index: usize, stored: StoredSlot) -> Result<SlotDefinition, DefinitionError> {
    let plugin = serde_json::to_value(stored.plugin)
        .and_then(serde_json::from_value::<PluginId>)
        .map_err(|error| syntax(&error))?;
    let state = match stored.state {
        None => None,
        Some(StoredState::Inline(text)) => {
            let refused = |error| DefinitionError::State { slot: index, error };
            let bytes = STANDARD
                .decode(text.as_bytes())
                .map_err(|_| refused(InputError::StateBytes))?;
            Some(SlotState::Inline(
                PluginState::from_bytes(&bytes).map_err(refused)?,
            ))
        }
        Some(StoredState::File(file)) => Some(SlotState::File(PathBuf::from(file.file))),
    };
    let parameters = stored
        .parameters
        .into_iter()
        .map(read_parameter)
        .collect::<Result<_, _>>()?;
    Ok(SlotDefinition {
        plugin,
        name: stored.name,
        vendor: stored.vendor,
        state,
        parameters,
        host_bypass: stored.host_bypass,
    })
}

fn read_parameter(stored: StoredParameter) -> Result<ParameterSetting, DefinitionError> {
    let parameter = match (stored.id, stored.title) {
        (Some(id), None) => ParameterAddress::Id(id),
        (None, Some(title)) => ParameterAddress::Title(title),
        _ => return Err(syntax(&"a parameter needs exactly one of `id` and `title`")),
    };
    let value = match (stored.normalized, stored.plain, stored.text) {
        (Some(value), None, None) => ParameterValue::Normalized(value),
        (None, Some(plain), None) => ParameterValue::Plain(plain),
        (None, None, Some(text)) => ParameterValue::Text(text),
        _ => {
            return Err(syntax(
                &"a parameter needs exactly one of `normalized`, `plain` and `text`, each a number or text",
            ));
        }
    };
    Ok(ParameterSetting { parameter, value })
}

pub(super) fn to_json(definition: &ChainDefinition) -> Result<String, DefinitionError> {
    if let Some(layout) = &definition.layout
        && layout.outputs.len() != definition.slots.len()
    {
        return Err(DefinitionError::LayoutSlots {
            outputs: layout.outputs.len(),
            slots: definition.slots.len(),
        });
    }
    let stored = Stored {
        schema: CHAIN_DEFINITION_SCHEMA,
        layout: definition.layout.as_ref().map(|layout| StoredLayout {
            input: layout.input.name().to_owned(),
            outputs: layout
                .outputs
                .iter()
                .map(|layout| layout.name().to_owned())
                .collect(),
        }),
        slots: definition
            .slots
            .iter()
            .enumerate()
            .map(|(index, slot)| write_slot(index, slot))
            .collect::<Result<_, _>>()?,
    };
    serde_json::to_string_pretty(&stored).map_err(|error| syntax(&error))
}

fn write_slot(index: usize, slot: &SlotDefinition) -> Result<StoredSlot, DefinitionError> {
    let plugin = serde_json::to_value(&slot.plugin)
        .and_then(serde_json::from_value::<StoredPlugin>)
        .map_err(|error| syntax(&error))?;
    let state = match &slot.state {
        None => None,
        Some(SlotState::Inline(state)) => {
            Some(StoredState::Inline(STANDARD.encode(state.to_bytes())))
        }
        Some(SlotState::File(path)) => {
            let file = path
                .to_str()
                .ok_or(DefinitionError::PathEncoding { slot: index })?;
            // Written with `/`, which every platform reads.
            let file = if cfg!(windows) {
                file.replace('\\', "/")
            } else {
                file.to_owned()
            };
            Some(StoredState::File(StoredFile { file }))
        }
    };
    let parameters = slot
        .parameters
        .iter()
        .map(|setting| write_parameter(index, setting))
        .collect::<Result<_, _>>()?;
    Ok(StoredSlot {
        plugin,
        name: slot.name.clone(),
        vendor: slot.vendor.clone(),
        state,
        parameters,
        host_bypass: slot.host_bypass,
    })
}

fn write_parameter(
    index: usize,
    setting: &ParameterSetting,
) -> Result<StoredParameter, DefinitionError> {
    let finite = |value: f64| {
        value
            .is_finite()
            .then_some(value)
            .ok_or(DefinitionError::NonFinite { slot: index })
    };
    let mut stored = StoredParameter::default();
    match &setting.parameter {
        ParameterAddress::Id(id) => stored.id = Some(*id),
        ParameterAddress::Title(title) => stored.title = Some(title.clone()),
    }
    match &setting.value {
        ParameterValue::Normalized(value) => stored.normalized = Some(finite(*value)?),
        ParameterValue::Plain(plain) => stored.plain = Some(finite(*plain)?),
        ParameterValue::Text(text) => stored.text = Some(text.clone()),
    }
    Ok(stored)
}
