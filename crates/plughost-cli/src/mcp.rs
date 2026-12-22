//! `plughost mcp`: a Model Context Protocol server on stdin and stdout, whose tools run the
//! commands and work on chains it keeps open. The command line is the helper of every chain, as
//! for the other commands. A tool's result is the JSON its command prints with `--json`; a
//! failure is that JSON's `error` object, in a result marked as an error.
//!
//! The command tools take the command's own arguments. The session tools open a plugin or a
//! chain definition as a handle and work on it: requests on one handle run in turn, and those on
//! different handles at once. A handle whose helper ended fails until `recover` opens it again
//! from the state it last kept.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use clap::Parser;
use plughost::{Chain, ChainSnapshot, ParameterAddress, ParameterSetting};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::errors::{CHAIN, EDITOR, MCP_SERVE};
use crate::json::{self, Class, Output};
use crate::open::Selection;
use crate::params::{self, Address, Setting};
use crate::state::Purpose;
use crate::{Cli, Exit, ToolError, execute, preset, screenshot, state};

/// The schema of the session tools' own output, `open`'s, `close`'s, `recover`'s and `edit`'s,
/// counted apart from the commands' schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The most chains open at once. Each runs its own helper process, so a client that opens chains
/// and leaves them open would pile up processes; this bounds the pile.
const SESSIONS: usize = 8;

/// The rate an open chain is prepared at.
const RATE: f64 = 48_000.0;

#[derive(clap::Args)]
pub(crate) struct Arguments {}

/// Serves the tools on stdin and stdout until the client ends the connection, then closes every
/// chain no call is working on, and ends with the calls still running.
pub(crate) fn serve(helper: &Path) -> Result<Exit, ToolError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| ToolError::new(MCP_SERVE, &error))?;
    let served = runtime.block_on(async {
        let server = Server::new(helper.to_owned());
        let running = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|error| ToolError::new(MCP_SERVE, &error))?;
        running
            .waiting()
            .await
            .map_err(|error| ToolError::new(MCP_SERVE, &error))?;
        Ok(Exit::Passed)
    });
    // Calls still running end with the process; their helpers end when its connections close.
    runtime.shutdown_background();
    served
}

/// A chain kept open, with each slot's class and the snapshot `recover` opens it from.
struct Session {
    chain: Chain,
    classes: Vec<Class>,
    snapshot: ChainSnapshot,
}

impl Session {
    fn slot(&self, slot: usize) -> Result<Class, ToolError> {
        self.classes.get(slot).cloned().ok_or_else(|| {
            ToolError::message(format!(
                "the handle's chain has no slot {slot} of its {}",
                self.classes.len()
            ))
        })
    }

    /// Keeps what the chain now holds for `recover`.
    fn keep(&mut self) -> Result<(), ToolError> {
        self.snapshot = self
            .chain
            .snapshot()
            .map_err(|error| ToolError::new(CHAIN, &error))?;
        Ok(())
    }
}

/// A handle's session, `None` once closed.
type Shared = Arc<Mutex<Option<Session>>>;

#[derive(Default)]
struct Sessions {
    next: u64,
    /// The chains being opened, counted against the most open at once.
    pending: usize,
    open: HashMap<u64, Shared>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub(crate) struct Server {
    helper: Arc<PathBuf>,
    sessions: Arc<Mutex<Sessions>>,
}

/// A command's arguments, as on the command line after the command's name.
#[derive(Deserialize, schemars::JsonSchema)]
struct CommandArguments {
    /// The command's arguments, without `--json`, which the server adds
    #[serde(default)]
    arguments: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct Handle {
    /// A handle `open` returned
    handle: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditRequest {
    /// A handle `open` returned
    handle: u64,
    /// The slot, counted from 0
    #[serde(default)]
    slot: usize,
    /// Open the editor, or close it
    open: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ParamsRequest {
    /// A handle `open` returned, to work on its chain; the command's `arguments` otherwise
    handle: Option<u64>,
    /// With `handle`: the slot, counted from 0; 0 when not given
    slot: Option<usize>,
    /// With `handle`: parameters to read, by ID or title; all of them when empty
    #[serde(default)]
    get: Vec<String>,
    /// With `handle`: values to write, as `<ID or title>=<value>`, the value normalized, `plain:<number>` or
    /// `text:<text>`
    #[serde(default)]
    set: Vec<String>,
    /// With `handle`: parameters of classes the plugin replaces, as `<class ID>:<parameter ID>`,
    /// to find the parameters that take their place
    #[serde(default)]
    compatible: Vec<String>,
    /// Without `handle`: the command's arguments; the other fields then stay out
    #[serde(default)]
    arguments: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct StateRequest {
    /// A handle `open` returned, to work on its chain; the command's `arguments` otherwise
    handle: Option<u64>,
    /// With `handle`: the slot, counted from 0; 0 when not given
    slot: Option<usize>,
    /// With `handle`: restore the plugin from this state file first
    load: Option<PathBuf>,
    /// With `handle`: save the plugin's state to this file
    save: Option<PathBuf>,
    /// With `handle`: the state restored and saved, `project`, the default, or `preset`
    purpose: Option<Purpose>,
    /// Without `handle`: the command's arguments; the other fields then stay out
    #[serde(default)]
    arguments: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PresetRequest {
    /// A handle `open` returned, to work on its chain; the command's `arguments` otherwise
    handle: Option<u64>,
    /// With `handle`: the slot, counted from 0; 0 when not given
    slot: Option<usize>,
    /// With `handle`: select the factory preset or program with this name
    factory: Option<String>,
    /// With `handle`: select the user preset with this name, of an Audio Unit that keeps them
    user: Option<String>,
    /// With `handle`: load this native preset file
    import: Option<PathBuf>,
    /// With `handle`: the factory program, by name, whose data `load_program` replaces and
    /// `save_program` saves
    program: Option<String>,
    /// With `handle` and `program`: replace the program's data with this file's
    load_program: Option<PathBuf>,
    /// With `handle` and `program`: save the program's data to this file
    save_program: Option<PathBuf>,
    /// With `handle`: save the plugin's preset as a native preset file
    export: Option<PathBuf>,
    /// Without `handle`: the command's arguments; the other fields then stay out
    #[serde(default)]
    arguments: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ScreenshotRequest {
    /// A handle `open` returned, to work on its chain; the command's `arguments` otherwise
    handle: Option<u64>,
    /// With `handle`: the slot, counted from 0; 0 when not given
    slot: Option<usize>,
    /// With `handle`: the PNG file to write
    out: Option<PathBuf>,
    /// With `handle`: how long a closed editor draws, once opened, before the picture, in
    /// milliseconds; 1000 when not given
    wait: Option<u64>,
    /// Without `handle`: the command's arguments; the other fields then stay out
    #[serde(default)]
    arguments: Vec<String>,
}

/// How long a closed editor draws before its picture, in milliseconds, when no `wait` is given.
const WAIT: u64 = 1000;

/// Whether a request gives a field that only a call on a handle reads.
trait HandleFields {
    fn handle_fields(&self) -> bool;
}

impl HandleFields for ParamsRequest {
    fn handle_fields(&self) -> bool {
        self.slot.is_some()
            || !self.get.is_empty()
            || !self.set.is_empty()
            || !self.compatible.is_empty()
    }
}

impl HandleFields for StateRequest {
    fn handle_fields(&self) -> bool {
        self.slot.is_some() || self.load.is_some() || self.save.is_some() || self.purpose.is_some()
    }
}

impl HandleFields for PresetRequest {
    fn handle_fields(&self) -> bool {
        self.slot.is_some()
            || self.factory.is_some()
            || self.user.is_some()
            || self.import.is_some()
            || self.program.is_some()
            || self.load_program.is_some()
            || self.save_program.is_some()
            || self.export.is_some()
    }
}

impl HandleFields for ScreenshotRequest {
    fn handle_fields(&self) -> bool {
        self.slot.is_some() || self.out.is_some() || self.wait.is_some()
    }
}

/// The handle of a call on one, `None` for a call with the command's arguments, or the failure of
/// a call that mixes the two, so that no field goes unread.
fn handle_of(
    output: Output,
    handle: Option<u64>,
    request: &impl HandleFields,
    arguments: &[String],
) -> Result<Option<u64>, CallToolResult> {
    let refused = |message: &str| {
        Err(failure(
            Some(output),
            &ToolError::message(message.to_owned()),
        ))
    };
    match handle {
        Some(_) if !arguments.is_empty() => refused(
            "a call on a handle takes the tool's own fields; `arguments` are for a call without one",
        ),
        None if request.handle_fields() => refused(
            "a call without a handle takes the command's options in `arguments`; the tool's other fields need a `handle`",
        ),
        _ => Ok(handle),
    }
}

#[derive(Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct Opened {
    /// The handle the session tools take
    handle: u64,
    /// The class of each slot of the chain
    slots: Vec<Class>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct Closed {
    /// The handle closed
    handle: u64,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct Edited {
    /// The handle
    handle: u64,
    /// The slot whose editor opened or closed
    slot: usize,
    /// Whether the editor is now open
    open: bool,
}

#[derive(clap::Parser)]
#[command(no_binary_name = true)]
struct OpenArguments {
    #[command(flatten)]
    plugin: Selection,
}

/// The tool result of a body or a failure, in the frame of `output`.
fn result<T: Serialize>(output: Output, outcome: Result<T, ToolError>) -> CallToolResult {
    let mut written = Vec::new();
    match outcome {
        Ok(body) => {
            let _ = json::write(output, &body, &mut written);
            CallToolResult::structured(parsed(&written))
        }
        Err(error) => failure(Some(output), &error),
    }
}

/// The tool result of a failure, in the frame of `output`, or alone for a command, such as
/// `check`, whose output has no frame for one.
fn failure(output: Option<Output>, error: &ToolError) -> CallToolResult {
    let message = error.to_string();
    let Some(output) = output else {
        return CallToolResult::structured_error(json!({ "error": { "message": message } }));
    };
    let mut written = Vec::new();
    let _ = json::write_error(output, &message, &mut written);
    CallToolResult::structured_error(parsed(&written))
}

fn parsed(written: &[u8]) -> Value {
    serde_json::from_slice(written).unwrap_or(Value::Null)
}

impl Server {
    fn new(helper: PathBuf) -> Server {
        Server {
            helper: Arc::new(helper),
            sessions: Arc::default(),
        }
    }

    /// Runs the command `name` with `arguments` and `--json`, on a thread that may block.
    async fn command(&self, name: &'static str, arguments: Vec<String>) -> CallToolResult {
        let helper = Arc::clone(&self.helper);
        blocking(move || {
            let line = ["plughost", name, "--json"]
                .into_iter()
                .map(OsString::from)
                .chain(arguments.into_iter().map(OsString::from));
            let cli = match Cli::try_parse_from(line) {
                Ok(cli) => cli,
                Err(error) => return failure(crate::output_of(name), &arguments_error(&error)),
            };
            let output = cli.command.json_output();
            let mut written = Vec::new();
            match execute(&helper, &cli.command, &mut written) {
                Ok(_) => CallToolResult::structured(parsed(&written)),
                Err(error) => failure(output, &error),
            }
        })
        .await
    }

    /// Runs `work` on the session `handle`, on a thread that may block.
    async fn on<T: Serialize + Send + 'static>(
        &self,
        output: Output,
        handle: u64,
        work: impl FnOnce(&mut Session) -> Result<T, ToolError> + Send + 'static,
    ) -> CallToolResult {
        let session = lock(&self.sessions).open.get(&handle).cloned();
        blocking(move || {
            let mut session = session.as_deref().map(lock);
            match session.as_mut().and_then(|session| session.as_mut()) {
                Some(session) => result(output, work(session)),
                None => failure(Some(output), &no_handle(handle)),
            }
        })
        .await
    }
}

fn no_handle(handle: u64) -> ToolError {
    ToolError::message(format!("no open chain has the handle {handle}"))
}

/// Why the arguments are not the command's, as the command line says it.
fn arguments_error(error: &clap::Error) -> ToolError {
    let rendered = error.render().to_string();
    let why = rendered
        .strip_prefix("error: ")
        .unwrap_or(&rendered)
        .trim_end();
    ToolError::message(format!("the arguments are not the command's: {why}"))
}

/// Runs `work` on a thread that may block, and its result.
async fn blocking(work: impl FnOnce() -> CallToolResult + Send + 'static) -> CallToolResult {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| {
            failure(
                None,
                &ToolError::new("the tool's work ended without a result", &error),
            )
        })
}

#[tool_router]
impl Server {
    #[tool(description = "Scan plugin folders into the scan cache, as `plughost scan` does")]
    async fn scan(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("scan", request.arguments).await
    }

    #[tool(description = "List the plugins of the scan cache, as `plughost list` does")]
    async fn list(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("list", request.arguments).await
    }

    #[tool(description = "Check a plugin, as `plughost check` does: its report, schema 2")]
    async fn check(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("check", request.arguments).await
    }

    #[tool(
        description = "Render a render job or a plugin's input to WAV, as `plughost render` does"
    )]
    async fn render(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("render", request.arguments).await
    }

    #[tool(
        description = "Measure a WAV file's loudness and peaks, null it against another, and measure a plugin's latency, aliasing and time to process silence, as `plughost analyze` does"
    )]
    async fn analyze(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("analyze", request.arguments).await
    }

    #[tool(
        description = "Play a plugin through the default output device for `--seconds`, as `plughost run --json` does"
    )]
    async fn run(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("run", request.arguments).await
    }

    #[tool(
        description = "Open a plugin, or a chain definition with `--chain`, and keep it open as a handle; takes the arguments that pick the plugin: the target, `--class`, `--chain`, `--folder` and `--cache`"
    )]
    async fn open(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        let helper = Arc::clone(&self.helper);
        let sessions = Arc::clone(&self.sessions);
        blocking(move || result(OUTPUT, open(&helper, &sessions, request.arguments))).await
    }

    #[tool(description = "Close a handle's chain, after the calls on it that started before")]
    async fn close(&self, Parameters(Handle { handle }): Parameters<Handle>) -> CallToolResult {
        let sessions = Arc::clone(&self.sessions);
        blocking(move || result(OUTPUT, close(&sessions, handle))).await
    }

    #[tool(
        description = "Open a handle's chain again in a new helper, from the state it last kept: after its helper ended, or to start over"
    )]
    async fn recover(&self, Parameters(Handle { handle }): Parameters<Handle>) -> CallToolResult {
        self.on(OUTPUT, handle, move |session| {
            let chain = session
                .chain
                .recover(&session.snapshot.slots)
                .map_err(|error| ToolError::new(CHAIN, &error))?;
            session.chain = chain;
            Ok(Opened {
                handle,
                slots: session.classes.clone(),
            })
        })
        .await
    }

    #[tool(
        description = "Open or close the editor of a handle's slot, for someone to look at and operate: its window comes to the front without taking the keyboard focus"
    )]
    async fn edit(&self, Parameters(request): Parameters<EditRequest>) -> CallToolResult {
        let EditRequest { handle, slot, open } = request;
        self.on(OUTPUT, handle, move |session| {
            session.slot(slot)?;
            if open {
                session
                    .chain
                    .open_editor_without_focus(slot)
                    .map_err(|error| ToolError::new(EDITOR, &error))?;
            } else {
                session
                    .chain
                    .close_editor(slot)
                    .map_err(|error| ToolError::new(CHAIN, &error))?;
                session.keep()?;
            }
            Ok(Edited { handle, slot, open })
        })
        .await
    }

    #[tool(
        description = "List, read and write a plugin's parameters: of a handle's slot, or with `plughost params`'s arguments"
    )]
    async fn params(&self, Parameters(request): Parameters<ParamsRequest>) -> CallToolResult {
        let handle = match handle_of(params::OUTPUT, request.handle, &request, &request.arguments) {
            Ok(Some(handle)) => handle,
            Ok(None) => return self.command("params", request.arguments).await,
            Err(refused) => return refused,
        };
        let slot = request.slot.unwrap_or_default();
        self.on(params::OUTPUT, handle, move |session| {
            let class = session.slot(slot)?;
            let addresses = parse::<Address>(&request.get)?
                .into_iter()
                .map(|address| address.0)
                .collect::<Vec<ParameterAddress>>();
            let settings = parse::<Setting>(&request.set)?
                .into_iter()
                .map(|setting| setting.0)
                .collect::<Vec<ParameterSetting>>();
            if !settings.is_empty() {
                let written = params::write(&mut session.chain, slot, &settings);
                let kept = session.keep();
                written?;
                kept?;
            }
            Ok(params::Listing {
                class,
                slot,
                parameters: params::read(&mut session.chain, slot, &addresses)?,
                remote_controls: params::remote_controls(&mut session.chain, slot)?,
                compatible: params::compatible(
                    &mut session.chain,
                    slot,
                    &parse::<params::Replaced>(&request.compatible)?,
                )?,
                kept: None,
            })
        })
        .await
    }

    #[tool(
        description = "Restore a plugin from a state file and save its state to one: of a handle's slot, or with `plughost state`'s arguments"
    )]
    async fn state(&self, Parameters(request): Parameters<StateRequest>) -> CallToolResult {
        let handle = match handle_of(state::OUTPUT, request.handle, &request, &request.arguments) {
            Ok(Some(handle)) => handle,
            Ok(None) => return self.command("state", request.arguments).await,
            Err(refused) => return refused,
        };
        let slot = request.slot.unwrap_or_default();
        let purpose = request.purpose.unwrap_or_default();
        self.on(state::OUTPUT, handle, move |session| {
            let class = session.slot(slot)?;
            if let Some(path) = &request.load {
                let plugin = &session.chain.references()[slot];
                let loaded = state::load(plugin, path)?;
                session
                    .chain
                    .restore_state(slot, &loaded, purpose.into())
                    .map_err(|error| {
                        ToolError::new("could not restore the plugin's state", &error)
                    })?;
                session.keep()?;
            }
            state::stated(
                &mut session.chain,
                slot,
                class,
                request.load.as_deref(),
                request.save.as_deref(),
                purpose,
            )
        })
        .await
    }

    #[tool(
        description = "List a plugin's factory and user presets, select one, and load or save a native preset file: of a handle's slot, or with `plughost preset`'s arguments"
    )]
    async fn preset(&self, Parameters(request): Parameters<PresetRequest>) -> CallToolResult {
        let handle = match handle_of(preset::OUTPUT, request.handle, &request, &request.arguments) {
            Ok(Some(handle)) => handle,
            Ok(None) => return self.command("preset", request.arguments).await,
            Err(refused) => return refused,
        };
        let slot = request.slot.unwrap_or_default();
        self.on(preset::OUTPUT, handle, move |session| {
            let class = session.slot(slot)?;
            if request.program.is_none()
                && (request.load_program.is_some() || request.save_program.is_some())
            {
                return Err(ToolError::message(
                    "loading or saving a handle's program data needs `program`, the program's name"
                        .to_owned(),
                ));
            }
            let changes = request.factory.is_some()
                || request.user.is_some()
                || request.import.is_some()
                || request.load_program.is_some();
            let presets = preset::on_chain(
                &mut session.chain,
                slot,
                class,
                &preset::Request {
                    factory: request.factory.as_deref(),
                    user: request.user.as_deref(),
                    import: request.import.as_deref(),
                    program: request.program.as_deref(),
                    load_program: request.load_program.as_deref(),
                    save_program: request.save_program.as_deref(),
                    export: request.export.as_deref(),
                    state: None,
                },
            );
            if changes {
                let kept = session.keep();
                let presets = presets?;
                kept?;
                return Ok(presets);
            }
            presets
        })
        .await
    }

    #[tool(
        description = "Save a picture of a plugin's editor window as a PNG file: of a handle's slot, its editor opened for the picture when closed, or with `plughost screenshot`'s arguments"
    )]
    async fn screenshot(
        &self,
        Parameters(request): Parameters<ScreenshotRequest>,
    ) -> CallToolResult {
        let handle = match handle_of(
            screenshot::OUTPUT,
            request.handle,
            &request,
            &request.arguments,
        ) {
            Ok(Some(handle)) => handle,
            Ok(None) => return self.command("screenshot", request.arguments).await,
            Err(refused) => return refused,
        };
        let slot = request.slot.unwrap_or_default();
        self.on(screenshot::OUTPUT, handle, move |session| {
            let class = session.slot(slot)?;
            let out = request.out.ok_or_else(|| {
                ToolError::message(
                    "a picture of a handle's editor needs `out`, the PNG file to write".to_owned(),
                )
            })?;
            let png = screenshot::create(&out)?;
            screenshot::on_chain(
                &mut session.chain,
                slot,
                class,
                png,
                Duration::from_millis(request.wait.unwrap_or(WAIT)),
            )
        })
        .await
    }
}

/// Parses each of `texts` as the command line does.
fn parse<T: std::str::FromStr<Err = String>>(texts: &[String]) -> Result<Vec<T>, ToolError> {
    texts
        .iter()
        .map(|text| text.parse().map_err(ToolError::message))
        .collect()
}

/// Opens the plugin `arguments` name, prepared, as a new session.
fn open(
    helper: &Path,
    sessions: &Mutex<Sessions>,
    arguments: Vec<String>,
) -> Result<Opened, ToolError> {
    {
        let mut sessions = lock(sessions);
        if sessions.open.len() + sessions.pending >= SESSIONS {
            return Err(ToolError::message(format!(
                "no more chains may be open at once than {SESSIONS}"
            )));
        }
        sessions.pending += 1;
    }
    let session = session(helper, arguments);
    let mut sessions = lock(sessions);
    sessions.pending -= 1;
    let session = session?;
    sessions.next += 1;
    let handle = sessions.next;
    let slots = session.classes.clone();
    sessions
        .open
        .insert(handle, Arc::new(Mutex::new(Some(session))));
    Ok(Opened { handle, slots })
}

fn session(helper: &Path, arguments: Vec<String>) -> Result<Session, ToolError> {
    let arguments =
        OpenArguments::try_parse_from(arguments).map_err(|error| arguments_error(&error))?;
    let found = arguments.plugin.find(helper, None)?;
    let classes = found.classes().to_vec();
    let mut opened = found.open(helper, None, &[])?;
    opened.prepare(RATE)?;
    let snapshot = opened
        .chain
        .snapshot()
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    Ok(Session {
        chain: opened.chain,
        classes,
        snapshot,
    })
}

/// Closes the handle's chain once the calls on it before have ended; later ones find it closed.
fn close(sessions: &Mutex<Sessions>, handle: u64) -> Result<Closed, ToolError> {
    let shared = lock(sessions)
        .open
        .get(&handle)
        .cloned()
        .ok_or_else(|| no_handle(handle))?;
    let session = lock(&shared).take().ok_or_else(|| no_handle(handle))?;
    drop(session);
    lock(sessions).open.remove(&handle);
    Ok(Closed { handle })
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("plughost", env!("CARGO_PKG_VERSION")))
            .with_instructions(
            "Hosts VST3, CLAP and Audio Unit plugins: scan and list them, check, render, analyze and play them, and keep plugins or chain definitions open as handles to read and write their parameters, state and presets and to open or picture their editors. Each result is the JSON the command line prints with --json.",
        )
    }
}
