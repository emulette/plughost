//! `plughost preset`: lists a plugin's factory presets, selects one, imports and exports its
//! native preset files, and saves the state that results.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use plughost::{Chain, FactoryPreset, StatePurpose};
use serde::Serialize;

use crate::errors::{
    CHAIN, FACTORY_PRESET, PRESET_EXPORT, PRESET_IMPORT, PRESET_READ, PRESET_WRITE, WRITE,
};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError, state};

/// The schema of `preset --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate the plugin is prepared at, as some formats select factory presets only once
/// prepared.
const RATE: f64 = 48_000.0;

#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Select the factory preset or program with this name
    #[arg(long, value_name = "NAME")]
    factory: Option<String>,
    /// Load this native preset file: a `.vstpreset` for a VST3 plugin, an `.aupreset` for an
    /// Audio Unit
    #[arg(long, value_name = "FILE")]
    import: Option<PathBuf>,
    /// Save the plugin's preset as a native preset file, after `--factory` and `--import`
    #[arg(long, value_name = "FILE")]
    export: Option<PathBuf>,
    /// Save the plugin's project state to this state file, after `--factory` and `--import`;
    /// with `--chain`, nothing is kept in the chain definition
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub fn json(&self) -> bool {
        self.json
    }
}

/// A factory preset, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Factory {
    pub name: String,
    /// The program list it belongs to; `null` outside one.
    pub group: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Presets {
    class: Class,
    slot: usize,
    factory: Vec<Factory>,
    selected: Option<String>,
    imported: Option<String>,
    exported: Option<String>,
    /// The state file written; `null` without `--state` or when the plugin saves no state.
    state: Option<String>,
}

/// The factory presets of the plugin in `slot`; none for a plugin without them.
pub fn factory(chain: &mut Chain, slot: usize) -> Result<Vec<FactoryPreset>, ToolError> {
    match chain.factory_presets(slot) {
        Ok(presets) => Ok(presets),
        Err(error) if error.kind() == plughost::FailureKind::Unsupported => Ok(Vec::new()),
        Err(error) => Err(ToolError::new(CHAIN, &error)),
    }
}

/// Selects the factory preset named `name` among `presets` for the plugin in `slot`.
pub fn select(
    chain: &mut Chain,
    slot: usize,
    presets: &[FactoryPreset],
    name: &str,
) -> Result<(), ToolError> {
    let mut named = presets.iter().filter(|preset| preset.name == name);
    let (Some(preset), None) = (named.next(), named.next()) else {
        return Err(ToolError::message(format!("{FACTORY_PRESET} \"{name}\"")));
    };
    chain
        .select_factory_preset(slot, &preset.id)
        .map_err(|error| ToolError::new(CHAIN, &error))
}

pub fn preset(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let mut opened = arguments.plugin.find(helper)?.open(helper, None, &[])?;
    opened.prepare(RATE)?;
    let presets = factory(&mut opened.chain, opened.slot)?;
    if let Some(name) = &arguments.factory {
        select(&mut opened.chain, opened.slot, &presets, name)?;
    }
    if let Some(path) = &arguments.import {
        let bytes = std::fs::read(path).map_err(|error| ToolError::new(PRESET_READ, &error))?;
        opened
            .chain
            .import_preset(opened.slot, &bytes)
            .map_err(|error| ToolError::new(PRESET_IMPORT, &error))?;
    }
    if let Some(path) = &arguments.export {
        let bytes = opened
            .chain
            .export_preset(opened.slot)
            .map_err(|error| ToolError::new(PRESET_EXPORT, &error))?;
        std::fs::write(path, bytes).map_err(|error| ToolError::new(PRESET_WRITE, &error))?;
    }
    let state = match &arguments.state {
        Some(path) => {
            state::save_slot(&mut opened.chain, opened.slot, StatePurpose::Project, path)?
                .then(|| path.display().to_string())
        }
        None => None,
    };
    let presets = Presets {
        class: opened.class.clone(),
        slot: opened.slot,
        factory: presets
            .into_iter()
            .map(|preset| Factory {
                name: preset.name,
                group: preset.group,
            })
            .collect(),
        selected: arguments.factory.clone(),
        imported: arguments
            .import
            .as_ref()
            .map(|path| path.display().to_string()),
        exported: arguments
            .export
            .as_ref()
            .map(|path| path.display().to_string()),
        state,
    };
    let written = if arguments.json {
        json::write(OUTPUT, &presets, out)
    } else {
        write_presets(&presets, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_presets(presets: &Presets, out: &mut dyn Write) -> io::Result<()> {
    writeln!(
        out,
        "{} | {} | {}",
        presets.class.name, presets.class.vendor, presets.class.id
    )?;
    if presets.factory.is_empty() {
        writeln!(out, "no factory presets")?;
    }
    for preset in &presets.factory {
        match &preset.group {
            Some(group) => writeln!(out, "  {} ({group})", preset.name)?,
            None => writeln!(out, "  {}", preset.name)?,
        }
    }
    for (done, path) in [
        ("selected", &presets.selected),
        ("imported", &presets.imported),
        ("exported to", &presets.exported),
        ("state saved to", &presets.state),
    ] {
        if let Some(path) = path {
            writeln!(out, "{done} {path}")?;
        }
    }
    Ok(())
}
