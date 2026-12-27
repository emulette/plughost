//! `plughost params`: lists a plugin's parameters with their values, reads the ones asked for,
//! writes values, keeping them in the chain definition or the state file, and finds the
//! parameters that take the place of those of the classes the plugin replaces.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use plughost::{
    Chain, ParameterAddress, ParameterFunction, ParameterInfo, ParameterSetting, ParameterValue,
    PluginFormat, PluginId, PluginState, REMOTE_CONTROLS_PER_PAGE,
};
use serde::Serialize;

use crate::errors::{CHAIN, COMPATIBLE, PARAMETER, PARAMETER_SETTING, WRITE};
use crate::json::{self, Class, Output};
use crate::open::{Definition, Plugin};
use crate::{Exit, ToolError, state};

/// The schema of `params --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: true,
};

#[derive(clap::Args)]
pub(crate) struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Read this parameter alone: its ID when it is digits only, its title otherwise; give it
    /// once for each parameter. Every parameter is read without one
    #[arg(long, value_name = "PARAMETER")]
    get: Vec<Address>,
    /// Write a value, `PARAMETER=VALUE`: the parameter as `--get` takes it, and a normalized
    /// value from 0 to 1, `plain:<value>` in the plugin's units, or `text:<text>` as the plugin
    /// shows it. Values are written in order and kept in the chain definition, which is written
    /// again as JSON, or in `--state`
    #[arg(long, value_name = "PARAMETER=VALUE")]
    set: Vec<Setting>,
    /// Find the parameter that takes the place of a parameter of a class the plugin replaces, as
    /// its `replaces` lists, `CLASS:ID`: that class's VST3 class ID and the parameter's ID; give
    /// it once for each parameter
    #[arg(long, value_name = "CLASS:ID")]
    compatible: Vec<Replaced>,
    /// State file restored when it exists, and saved after `--set` writes values
    #[arg(long, value_name = "FILE", conflicts_with = "chain")]
    state: Option<PathBuf>,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub(crate) fn json(&self) -> bool {
        self.json
    }
}

/// A parameter as `--get` takes it.
#[derive(Clone, Debug)]
pub(crate) struct Address(pub ParameterAddress);

impl FromStr for Address {
    type Err = String;

    fn from_str(text: &str) -> Result<Address, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("name a parameter by its ID or its title".to_owned());
        }
        Ok(Address(match text.parse::<u64>() {
            Ok(id) if text.bytes().all(|byte| byte.is_ascii_digit()) => ParameterAddress::Id(id),
            _ => ParameterAddress::Title(text.to_owned()),
        }))
    }
}

/// A parameter of a replaced class, as `--compatible` takes it.
#[derive(Clone, Debug)]
pub(crate) struct Replaced {
    class: String,
    parameter: u64,
}

impl FromStr for Replaced {
    type Err = String;

    fn from_str(text: &str) -> Result<Replaced, String> {
        let (class, parameter) = text.trim().rsplit_once(':').ok_or(COMPATIBLE)?;
        let parameter = parameter.parse::<u64>().map_err(|_| COMPATIBLE)?;
        if class.len() != 32 || !class.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(COMPATIBLE.to_owned());
        }
        Ok(Replaced {
            class: class.to_ascii_uppercase(),
            parameter,
        })
    }
}

/// The parameter that takes the place of a replaced class's, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Compatible {
    /// The replaced class's VST3 class ID.
    pub class: String,
    /// The replaced class's parameter.
    pub parameter: u64,
    /// The plugin's parameter in its place; `null` when the plugin names none.
    pub id: Option<u64>,
}

/// The parameters of `slot` that take the place of the `replaced` ones.
pub(crate) fn compatible(
    chain: &mut Chain,
    slot: usize,
    replaced: &[Replaced],
) -> Result<Vec<Compatible>, ToolError> {
    replaced
        .iter()
        .map(|replaced| {
            let class = PluginId::new(PluginFormat::Vst3, replaced.class.clone());
            let id = chain
                .compatible_parameter(slot, &class, replaced.parameter)
                .map_err(|error| ToolError::new(CHAIN, &error))?;
            Ok(Compatible {
                class: replaced.class.clone(),
                parameter: replaced.parameter,
                id,
            })
        })
        .collect()
}

/// A value to write, as `--set` takes it.
#[derive(Clone, Debug)]
pub(crate) struct Setting(pub ParameterSetting);

impl FromStr for Setting {
    type Err = String;

    fn from_str(text: &str) -> Result<Setting, String> {
        let (address, value) = text
            .split_once('=')
            .ok_or_else(|| PARAMETER_SETTING.to_owned())?;
        let Address(address) = address.parse()?;
        let value = if let Some(plain) = value.strip_prefix("plain:") {
            let plain: f64 = plain
                .trim()
                .parse()
                .map_err(|_| PARAMETER_SETTING.to_owned())?;
            if !plain.is_finite() {
                return Err(PARAMETER_SETTING.to_owned());
            }
            ParameterValue::Plain(plain)
        } else if let Some(text) = value.strip_prefix("text:") {
            ParameterValue::Text(text.to_owned())
        } else {
            let value: f64 = value
                .trim()
                .parse()
                .map_err(|_| PARAMETER_SETTING.to_owned())?;
            if !(0.0..=1.0).contains(&value) {
                return Err(PARAMETER_SETTING.to_owned());
            }
            ParameterValue::Normalized(value)
        };
        Ok(Setting(ParameterSetting::new(address, value)))
    }
}

/// A parameter and its value, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Parameter {
    pub id: u64,
    pub title: String,
    pub short_title: String,
    pub units: String,
    /// The normalized value; `null` when the plugin does not report one.
    pub value: Option<f64>,
    /// The value in the plugin's units; `null` when the plugin does not convert it.
    pub plain: Option<f64>,
    /// The value as the plugin shows it; `null` when the plugin does not show it.
    pub text: Option<String>,
    /// The normalized default; `null` when the format does not give one.
    pub default: Option<f64>,
    /// The number of steps; 0 for a continuous parameter.
    pub steps: u32,
    pub flags: Vec<&'static str>,
    /// Audio Unit parameter unit code, or `null` if unavailable.
    pub native_unit: Option<u32>,
    /// Audio Unit parameter options bitmask, or `null` if unavailable.
    pub native_flags: Option<u32>,
    /// The addresses of parameters that change with this Audio Unit parameter.
    pub dependents: Vec<u64>,
    /// Zero-based position in the Audio Unit's overview, or `null` if absent.
    pub overview_index: Option<u32>,
    /// The functions the plugin names the parameter for, by their VST3 names, such as
    /// `LowLatencyMode`.
    pub functions: Vec<&'static str>,
}

/// A remote controls page, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct RemoteControls {
    pub section: String,
    pub id: u32,
    pub name: String,
    /// The parameter ID of each of the eight controls; `null` for a control left empty.
    pub parameters: [Option<u64>; REMOTE_CONTROLS_PER_PAGE],
    /// Whether the page belongs to the loaded preset.
    pub for_preset: bool,
}

/// Where written values were kept.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kept {
    /// In the chain definition file.
    Chain(String),
    /// In the state file.
    State(String),
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Listing {
    pub class: Class,
    pub slot: usize,
    pub parameters: Vec<Parameter>,
    /// The plugin's remote controls pages, in its order.
    pub remote_controls: Vec<RemoteControls>,
    /// The parameters that take the place of those `--compatible` names, in its order.
    pub compatible: Vec<Compatible>,
    pub kept: Option<Kept>,
}

fn flags(info: &ParameterInfo) -> Vec<&'static str> {
    let flags = info.flags;
    [
        (flags.automatable, "automatable"),
        (flags.discrete, "discrete"),
        (flags.list, "list"),
        (flags.read_only, "read-only"),
        (flags.hidden, "hidden"),
        (flags.bypass, "bypass"),
        (flags.program_change, "program-change"),
        (flags.wrapping, "wrapping"),
        (flags.expert, "expert"),
        (flags.can_ramp, "can-ramp"),
        (flags.modulatable, "modulatable"),
        (flags.note_automation.note_id, "automatable-per-note-id"),
        (flags.note_automation.key, "automatable-per-key"),
        (flags.note_automation.channel, "automatable-per-channel"),
        (flags.note_automation.port, "automatable-per-port"),
        (flags.note_modulation.note_id, "modulatable-per-note-id"),
        (flags.note_modulation.key, "modulatable-per-key"),
        (flags.note_modulation.channel, "modulatable-per-channel"),
        (flags.note_modulation.port, "modulatable-per-port"),
    ]
    .into_iter()
    .filter_map(|(set, name)| set.then_some(name))
    .collect()
}

/// The parameters `addresses` names in `slot`, or all of them for none, with their values.
pub(crate) fn read(
    chain: &mut Chain,
    slot: usize,
    addresses: &[ParameterAddress],
) -> Result<Vec<Parameter>, ToolError> {
    let listing = chain
        .parameters(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    let infos: Vec<ParameterInfo> = listing.iter().map(|(info, _)| info.clone()).collect();
    let chosen: Vec<usize> = if addresses.is_empty() {
        (0..listing.len()).collect()
    } else {
        let mut chosen = Vec::with_capacity(addresses.len());
        for address in addresses {
            let id = id(&infos, address)?;
            let index = infos
                .iter()
                .position(|info| info.id == id)
                .expect("`id` finds IDs among `infos`");
            if !chosen.contains(&index) {
                chosen.push(index);
            }
        }
        chosen
    };
    let mut functions: Vec<(u64, &'static str)> = Vec::new();
    for &function in ParameterFunction::ALL {
        if let Some(id) = chain
            .parameter_for_function(slot, function)
            .map_err(|error| ToolError::new(CHAIN, &error))?
        {
            functions.push((id, function.name()));
        }
    }
    let audio_unit = chain
        .plugins()
        .get(slot)
        .is_some_and(|info| info.id.format() == PluginFormat::AudioUnit);
    chosen
        .into_iter()
        .map(|index| {
            let (info, value) = &listing[index];
            // Only Audio Units supply the extra options and parameter relationships.
            let details = if audio_unit {
                match chain.parameter_details(slot, info.id) {
                    Ok(details) => Some(details),
                    Err(error) if error.kind() == plughost::FailureKind::Unsupported => None,
                    Err(error) => return Err(ToolError::new(CHAIN, &error)),
                }
            } else {
                None
            };
            let plain = value.and_then(|value| chain.parameter_to_plain(slot, info.id, value).ok());
            let text = value.and_then(|value| chain.parameter_text(slot, info.id, value).ok());
            Ok(Parameter {
                id: info.id,
                title: info.title.clone(),
                short_title: info.short_title.clone(),
                units: info.units.clone(),
                value: *value,
                plain,
                text,
                default: info.default_value,
                steps: info.step_count,
                flags: flags(info),
                native_unit: details.as_ref().and_then(|d| d.native_unit),
                native_flags: details.as_ref().and_then(|d| d.native_flags),
                overview_index: details.as_ref().and_then(|d| d.overview_index),
                dependents: details.map(|d| d.dependents).unwrap_or_default(),
                functions: functions
                    .iter()
                    .filter(|(id, _)| *id == info.id)
                    .map(|(_, name)| *name)
                    .collect(),
            })
        })
        .collect()
}

/// The remote controls pages of the plugin in `slot`.
pub(crate) fn remote_controls(
    chain: &mut Chain,
    slot: usize,
) -> Result<Vec<RemoteControls>, ToolError> {
    Ok(chain
        .remote_control_pages(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?
        .into_iter()
        .map(|page| RemoteControls {
            section: page.section,
            id: page.id,
            name: page.name,
            parameters: page.parameters,
            for_preset: page.for_preset,
        })
        .collect())
}

/// Writes `settings`, in order, to the plugin in `slot` of `chain`, which is open.
pub(crate) fn write(
    chain: &mut Chain,
    slot: usize,
    settings: &[ParameterSetting],
) -> Result<(), ToolError> {
    let chain_error = |error: plughost::Error| ToolError::new(CHAIN, &error);
    let infos: Vec<ParameterInfo> = chain
        .parameters(slot)
        .map_err(chain_error)?
        .into_iter()
        .map(|(info, _)| info)
        .collect();
    for setting in settings {
        let id = id(&infos, &setting.parameter)?;
        let value = match &setting.value {
            ParameterValue::Normalized(value) => Ok(*value),
            ParameterValue::Plain(plain) => chain.parameter_to_normalized(slot, id, *plain),
            ParameterValue::Text(text) => chain.parameter_from_text(slot, id, text),
            _ => return Err(ToolError::message(PARAMETER_SETTING.to_owned())),
        }
        .map_err(chain_error)?;
        chain.set_parameter(slot, id, value).map_err(chain_error)?;
    }
    Ok(())
}

/// The ID of the parameter `address` names among `infos`.
fn id(infos: &[ParameterInfo], address: &ParameterAddress) -> Result<u64, ToolError> {
    match address {
        ParameterAddress::Id(id) if infos.iter().any(|info| info.id == *id) => Ok(*id),
        ParameterAddress::Id(id) => Err(ToolError::message(format!("{PARAMETER}: ID {id}"))),
        ParameterAddress::Title(title) => ParameterInfo::find_by_title(infos, title)
            .map(|info| info.id)
            .map_err(|error| ToolError::new(PARAMETER, &error)),
        _ => Err(ToolError::message(PARAMETER.to_owned())),
    }
}

/// Keeps the values `settings` wrote to `slot` in `definition`'s file, in place of the slot's
/// earlier values of the same parameters: by ID and normalized, as the parameters now read, or
/// as given for a parameter that reads no value. The file is written as JSON.
pub(crate) fn keep_in_definition(
    chain: &mut Chain,
    slot: usize,
    definition: &mut Definition,
    settings: &[ParameterSetting],
) -> Result<Kept, ToolError> {
    let listing = chain
        .parameters(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    let infos: Vec<ParameterInfo> = listing.iter().map(|(info, _)| info.clone()).collect();
    let parameters = &mut definition.chain.slots[slot].parameters;
    for setting in settings {
        let written = id(&infos, &setting.parameter)?;
        parameters.retain(|kept| id(&infos, &kept.parameter).ok() != Some(written));
        let value = listing
            .iter()
            .find(|(info, _)| info.id == written)
            .and_then(|(_, value)| *value);
        parameters.push(match value {
            Some(value) => ParameterSetting::new(
                ParameterAddress::Id(written),
                ParameterValue::Normalized(value),
            ),
            None => setting.clone(),
        });
    }
    definition
        .chain
        .write(&definition.path)
        .map_err(|error| ToolError::new("could not write the chain definition", &error))?;
    Ok(Kept::Chain(definition.path.display().to_string()))
}

pub(crate) fn params(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let found = arguments.plugin.find(helper)?;
    let state: Option<PluginState> = match &arguments.state {
        Some(path) => state::slot(found.plugin(), path)?.0.state,
        None => None,
    };
    let settings: Vec<ParameterSetting> = arguments.set.iter().map(|set| set.0.clone()).collect();
    let mut opened = found.open(helper, state, &settings)?;
    let kept = match (&mut opened.definition, &arguments.state) {
        _ if settings.is_empty() => None,
        (Some(definition), _) => Some(keep_in_definition(
            &mut opened.chain,
            opened.slot,
            definition,
            &settings,
        )?),
        (None, Some(path)) => {
            state::save(&mut opened.chain, path)?.then(|| Kept::State(path.display().to_string()))
        }
        (None, None) => None,
    };
    let addresses: Vec<ParameterAddress> = arguments
        .get
        .iter()
        .map(|address| address.0.clone())
        .collect();
    let parameters = read(&mut opened.chain, opened.slot, &addresses)?;
    let remote_controls = remote_controls(&mut opened.chain, opened.slot)?;
    let compatible = compatible(&mut opened.chain, opened.slot, &arguments.compatible)?;
    let listing = Listing {
        class: opened.class.clone(),
        slot: opened.slot,
        parameters,
        remote_controls,
        compatible,
        kept,
    };
    let written = if arguments.json {
        json::write(OUTPUT, &listing, out)
    } else {
        write_listing(&listing, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_listing(listing: &Listing, out: &mut dyn Write) -> io::Result<()> {
    writeln!(
        out,
        "{} | {} | {}",
        listing.class.name, listing.class.vendor, listing.class.id
    )?;
    for parameter in &listing.parameters {
        let value = match (parameter.value, &parameter.text) {
            (Some(value), Some(text)) => format!("{value:.4} ({text})"),
            (Some(value), None) => format!("{value:.4}"),
            (None, _) => "no value".to_owned(),
        };
        let flags = if parameter.flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", parameter.flags.join(", "))
        };
        let functions = if parameter.functions.is_empty() {
            String::new()
        } else {
            format!(" [{}]", parameter.functions.join(", "))
        };
        writeln!(
            out,
            "  {:>10}  {}: {value}{functions}{flags}",
            parameter.id, parameter.title
        )?;
    }
    for page in &listing.remote_controls {
        let controls: Vec<String> = page
            .parameters
            .iter()
            .map(|id| id.map_or_else(|| "-".to_owned(), |id| id.to_string()))
            .collect();
        writeln!(
            out,
            "  remote controls {} / {}{}: {}",
            page.section,
            page.name,
            if page.for_preset { " (preset)" } else { "" },
            controls.join(" ")
        )?;
    }
    for compatible in &listing.compatible {
        let id = compatible
            .id
            .map_or_else(|| "none".to_owned(), |id| id.to_string());
        writeln!(
            out,
            "  in place of {} of {}: {id}",
            compatible.parameter, compatible.class
        )?;
    }
    match &listing.kept {
        Some(Kept::Chain(path)) => writeln!(out, "values kept in {path}"),
        Some(Kept::State(path)) => writeln!(out, "state saved to {path}"),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::Setting;

    #[test]
    fn a_plain_value_that_is_not_a_finite_number_is_refused() {
        for text in ["0=plain:nan", "0=plain:inf", "0=plain:-inf"] {
            assert!(text.parse::<Setting>().is_err(), "{text}");
        }
        assert!("0=plain:-6".parse::<Setting>().is_ok());
    }
}
