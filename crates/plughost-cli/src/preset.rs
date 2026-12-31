//! `plughost preset`: lists a plugin's factory and user presets, selects one, imports and exports
//! its native preset files and a factory program's data, and saves the state that results.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use plughost::{Chain, FactoryPreset, MAX_PRESET_BYTES, MAX_STATE_BYTES, StatePurpose, UserPreset};
use serde::Serialize;

use crate::errors::{CHAIN, FACTORY_PRESET, WRITE};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError, state};

/// The schema of `preset --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate the plugin is prepared at, as some formats select factory presets only once
/// prepared.
const RATE: f64 = 48_000.0;

#[derive(clap::Args)]
pub(crate) struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Select the factory preset or program with this name
    #[arg(long, value_name = "NAME")]
    factory: Option<String>,
    /// Select the user preset with this name, of an Audio Unit that keeps user presets, after
    /// `--factory`
    #[arg(long, value_name = "NAME")]
    user: Option<String>,
    /// Load this native preset file: a `.vstpreset` for a VST3 plugin, an `.aupreset` for an
    /// Audio Unit
    #[arg(long, value_name = "FILE")]
    import: Option<PathBuf>,
    /// The factory program, by name, whose data `--load-program` replaces and `--save-program`
    /// saves: a VST3 plugin's, through `IProgramListData`
    #[arg(long, value_name = "NAME")]
    program: Option<String>,
    /// Replace the data of the `--program` program with this file's, after `--import`
    #[arg(long, value_name = "FILE", requires = "program")]
    load_program: Option<PathBuf>,
    /// Save the data of the `--program` program to this file, after `--load-program`
    #[arg(long, value_name = "FILE", requires = "program")]
    save_program: Option<PathBuf>,
    /// Save the plugin's preset as a native preset file, after the presets selected and
    /// `--import`
    #[arg(long, value_name = "FILE")]
    export: Option<PathBuf>,
    /// Save the plugin's project state to this state file, after the presets selected and
    /// `--import`;
    /// with `--chain`, nothing is kept in the chain definition
    #[arg(long, value_name = "FILE")]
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

/// A factory preset, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Factory {
    pub name: String,
    /// The program list it belongs to; `null` outside one.
    pub group: Option<String>,
    /// VST3 program creator, if supplied.
    pub creator: Option<String>,
    /// VST3 program description, if supplied.
    pub description: Option<String>,
    /// Native VST3 instrument category path, if supplied.
    pub instrument: Option<String>,
    /// Native VST3 style category path, if supplied.
    pub style: Option<String>,
    /// VST3 character tags in program order.
    pub characters: Vec<String>,
}

/// A user preset, as the JSON output gives it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct User {
    pub name: String,
    /// The number the plugin selects it by.
    pub number: i64,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Presets {
    class: Class,
    slot: usize,
    factory: Vec<Factory>,
    /// The user presets the plugin keeps itself: those of an Audio Unit that supports them.
    user: Vec<User>,
    selected: Option<String>,
    /// The user preset selected; `null` without `--user`.
    selected_user: Option<String>,
    imported: Option<String>,
    /// The program data file loaded; `null` without `--load-program`.
    program_loaded: Option<String>,
    /// The program data file written; `null` without `--save-program`.
    program_saved: Option<String>,
    exported: Option<String>,
    /// The state file written; `null` without `--state` or when the plugin saves no state.
    state: Option<String>,
}

/// The factory presets of the plugin in `slot`; none for a plugin without them.
pub(crate) fn factory(chain: &mut Chain, slot: usize) -> Result<Vec<FactoryPreset>, ToolError> {
    match chain.factory_presets(slot) {
        Ok(presets) => Ok(presets),
        Err(error) if error.kind() == plughost::FailureKind::Unsupported => Ok(Vec::new()),
        Err(error) => Err(ToolError::new(CHAIN, &error)),
    }
}

/// Selects the factory preset named `name` among `presets` for the plugin in `slot`.
pub(crate) fn select(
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

/// The factory program named `name` among `presets`.
fn program<'a>(presets: &'a [FactoryPreset], name: &str) -> Result<&'a FactoryPreset, ToolError> {
    let mut named = presets.iter().filter(|preset| preset.name == name);
    match (named.next(), named.next()) {
        (Some(preset), None) => Ok(preset),
        _ => Err(ToolError::message(format!("{FACTORY_PRESET} \"{name}\""))),
    }
}

/// Selects the user preset named `name` among `presets` for the plugin in `slot`.
fn select_user(
    chain: &mut Chain,
    slot: usize,
    presets: &[UserPreset],
    name: &str,
) -> Result<(), ToolError> {
    let mut named = presets.iter().filter(|preset| preset.name == name);
    let (Some(preset), None) = (named.next(), named.next()) else {
        return Err(ToolError::message(format!(
            "the plugin has no single user preset named \"{name}\""
        )));
    };
    chain
        .select_user_preset(slot, preset.number)
        .map_err(|error| ToolError::new(CHAIN, &error))
}

/// What to do with a plugin's presets, in this order.
pub(crate) struct Request<'a> {
    /// The factory preset to select.
    pub factory: Option<&'a str>,
    /// The user preset to select.
    pub user: Option<&'a str>,
    /// The native preset file to load.
    pub import: Option<&'a Path>,
    /// The factory program whose data the next two load and save.
    pub program: Option<&'a str>,
    /// The program data file to load.
    pub load_program: Option<&'a Path>,
    /// The program data file to save.
    pub save_program: Option<&'a Path>,
    /// The state file to save.
    pub state: Option<&'a Path>,
    /// The native preset file to save.
    pub export: Option<&'a Path>,
}

/// Lists the factory and user presets of the plugin in `slot` of `chain`, which is prepared, and
/// does what `request` asks.
pub(crate) fn on_chain(
    chain: &mut Chain,
    slot: usize,
    class: Class,
    request: &Request<'_>,
) -> Result<Presets, ToolError> {
    let presets = factory(chain, slot)?;
    let users = chain
        .user_presets(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    if let Some(name) = request.factory {
        select(chain, slot, &presets, name)?;
    }
    if let Some(name) = request.user {
        select_user(chain, slot, &users, name)?;
    }
    if let Some(path) = request.import {
        let bytes = plughost::read_within(path, MAX_PRESET_BYTES)
            .map_err(|error| ToolError::new("could not read the preset file", &error))?;
        chain
            .import_preset_file(slot, path, &bytes)
            .map_err(|error| ToolError::new("the plugin could not load the preset file", &error))?;
    }
    if let (Some(name), Some(path)) = (request.program, request.load_program) {
        let bytes = plughost::read_within(path, MAX_STATE_BYTES)
            .map_err(|error| ToolError::new("could not read the program data file", &error))?;
        chain
            .set_program_data(slot, &program(&presets, name)?.id, &bytes)
            .map_err(|error| {
                ToolError::new("the plugin could not take the program's data", &error)
            })?;
    }
    if let (Some(name), Some(path)) = (request.program, request.save_program) {
        let bytes = chain
            .program_data(slot, &program(&presets, name)?.id)
            .map_err(|error| {
                ToolError::new("the plugin could not save the program's data", &error)
            })?;
        plughost::write_whole(path, &bytes)
            .map_err(|error| ToolError::new("could not write the program data file", &error))?;
    }
    // Both are taken from the plugin before either file is written, so a plugin that refuses
    // one, as a CLAP plugin refuses an export, leaves no file.
    let saved = match request.state {
        Some(_) => state::save_state(chain, slot, StatePurpose::Project)?,
        None => None,
    };
    let exported =
        match request.export {
            Some(path) => Some(chain.export_preset_file(slot, path).map_err(|error| {
                ToolError::new("the plugin could not save a preset file", &error)
            })?),
            None => None,
        };
    let state = match request.state {
        Some(path) => state::write(saved.as_ref(), path)?.then(|| path.display().to_string()),
        None => None,
    };
    if let (Some(path), Some(bytes)) = (request.export, exported) {
        plughost::write_whole(path, &bytes)
            .map_err(|error| ToolError::new("could not write the preset file", &error))?;
    }
    let shown = |path: Option<&Path>| path.map(|path| path.display().to_string());
    Ok(Presets {
        class,
        slot,
        factory: presets
            .into_iter()
            .map(|preset| Factory {
                name: preset.name,
                group: preset.group,
                creator: preset.creator,
                description: preset.description,
                instrument: preset.instrument,
                style: preset.style,
                characters: preset.characters,
            })
            .collect(),
        user: users
            .into_iter()
            .map(|preset| User {
                name: preset.name,
                number: preset.number,
            })
            .collect(),
        selected: request.factory.map(str::to_owned),
        selected_user: request.user.map(str::to_owned),
        imported: shown(request.import),
        program_loaded: shown(request.load_program),
        program_saved: shown(request.save_program),
        exported: shown(request.export),
        state,
    })
}

pub(crate) fn preset(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let mut opened = arguments.plugin.find(helper)?.open(helper, None, &[])?;
    opened.prepare(RATE)?;
    let presets = on_chain(
        &mut opened.chain,
        opened.slot,
        opened.class.clone(),
        &Request {
            factory: arguments.factory.as_deref(),
            user: arguments.user.as_deref(),
            import: arguments.import.as_deref(),
            program: arguments.program.as_deref(),
            load_program: arguments.load_program.as_deref(),
            save_program: arguments.save_program.as_deref(),
            export: arguments.export.as_deref(),
            state: arguments.state.as_deref(),
        },
    )?;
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
    if !presets.user.is_empty() {
        writeln!(out, "user presets")?;
    }
    for preset in &presets.user {
        writeln!(out, "  {}", preset.name)?;
    }
    for (done, path) in [
        ("selected", &presets.selected),
        ("selected", &presets.selected_user),
        ("imported", &presets.imported),
        ("program data loaded from", &presets.program_loaded),
        ("program data saved to", &presets.program_saved),
        ("exported to", &presets.exported),
        ("state saved to", &presets.state),
    ] {
        if let Some(path) = path {
            writeln!(out, "{done} {path}")?;
        }
    }
    Ok(())
}
