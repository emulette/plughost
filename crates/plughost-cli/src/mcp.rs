//! `plughost mcp`: a Model Context Protocol server on stdin and stdout, whose tools run the
//! commands and work on chains it keeps open. The command line is the helper of every chain, as
//! for the other commands. A tool's result is the JSON its command prints with `--json`; a
//! failure is that JSON's `error` object, in a result marked as an error.
//!
//! The command tools take the command's own arguments. The session tools open a plugin or a
//! chain definition as a handle and work on it: requests on one handle run in turn, and those on
//! different handles at once. A handle whose helper ended fails until `recover` opens it again
//! from the state it last kept.
//!
//! A handle plays through an audio device between `play` and `stop`, while the other tools work on
//! it. A thread of its own looks after it meanwhile, taking the session's lock for a moment at a
//! time, so a tool that waits, for an editor to draw or for a build to open, waits without the lock.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::{Duration, Instant};

use clap::Parser;
use plughost::{ChainCanceller, ParameterAddress, ParameterSetting, Transport};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analyze::Levels;
use crate::errors::{CHAIN, EDITOR, MCP_SERVE};
use crate::json::{self, Class, Output};
use crate::open::{self, Selection};
use crate::params::{self, Address, Setting};
use crate::playback::{
    Choice, Copies, History, MAX_QUANTUM, Measurements, Opener, Ports, Reloaded, SECONDS, Session,
    Settings, Wake, wait,
};
use crate::signals::Signals;
use crate::state::Purpose;
use crate::{Cli, Exit, ToolError, catalog, devices, execute, preset, screenshot, state};

/// The schema of the session tools' own output, of those without a command of their name,
/// counted apart from the commands' schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The most chains open at once. Each runs its own helper process, so a client that opens chains
/// and leaves them open would pile up processes; this bounds the pile.
const SESSIONS: usize = 8;
/// How long the calls and checks at work as the client leaves may take before their chains are left
/// unsaved, and the commands at work as a signal comes, which ends them too, before they are left
/// unfinished: longer than a build takes to take over, and short enough for a client that waits.
const LEAVE: Duration = Duration::from_secs(5);

#[derive(clap::Args)]
pub(crate) struct Arguments {}

/// Serves the tools on stdin and stdout until the client ends the connection or a signal asks the
/// process to end, then saves the states of the chains that play, closes every chain once the call
/// that works on it is done, and after a signal lets the commands at work end, which it asks too,
/// all within [`LEAVE`], and ends with the calls still running.
pub(crate) fn serve(helper: &Path) -> Result<Exit, ToolError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| ToolError::new(MCP_SERVE, &error))?;
    let (ask, asked) = tokio::sync::oneshot::channel();
    let _signals = Signals::listen(move || {
        let _ = ask.send(());
    })?;
    let served = runtime.block_on(async {
        let server = Server::new(helper.to_owned());
        let sessions = Arc::clone(&server.sessions);
        let commands = Arc::clone(&server.commands);
        let serving = async {
            let running = server
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|error| ToolError::new(MCP_SERVE, &error))?;
            running
                .waiting()
                .await
                .map_err(|error| ToolError::new(MCP_SERVE, &error))
        };
        let ending = tokio::select! {
            // The service gave them time already.
            served = serving => { served?; None }
            Ok(()) = asked => Some(&*commands),
        };
        tokio::task::block_in_place(|| end(&sessions, ending, LEAVE));
        Ok(Exit::Passed)
    });
    // Calls still running end with the process; their helpers end when its connections close.
    runtime.shutdown_background();
    served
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
}

/// A handle's session, `None` once closed.
struct Shared {
    /// Held by a tool from its start to its end, so that the tools work on a handle one after
    /// another, also one that lets what looks after the session in between.
    turn: Mutex<()>,
    session: Mutex<Option<Session>>,
}

#[derive(Default)]
struct Sessions {
    next: u64,
    /// The chains being opened, counted against the most open at once.
    pending: usize,
    open: HashMap<u64, Arc<Shared>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub(crate) struct Server {
    helper: Arc<PathBuf>,
    sessions: Arc<Mutex<Sessions>>,
    /// Read by each command at work.
    commands: Arc<RwLock<()>>,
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
    /// With `handle`: the state restored and saved: `project`, the default, `preset`, or
    /// `duplicate`, a copy of the instance, for CLAP plugins with state-context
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

/// What a chain plays, where it is no file.
#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Source {
    /// A quiet tone
    Tone,
    /// A note, held one second of every two
    Note,
    /// The input of `input_device`, or of the system's default input
    Input,
    /// Silence, for an instrument a MIDI port plays or a plugin that makes its own sound
    Silence,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PlayRequest {
    /// A handle `open` returned
    handle: u64,
    /// What the chain plays; an instrument its note and an effect the tone when not given, or
    /// `input` with an `input_device`, or silence with a `midi_input` for an instrument
    source: Option<Source>,
    /// A WAV file the chain plays in place of a `source`, looped
    file: Option<PathBuf>,
    /// The audio device to play on, by the name or ID `devices` lists; the system's default when
    /// not given, which playing follows when it changes
    output_device: Option<String>,
    /// The audio device whose input the chain processes, by its name or ID, or `system` for what
    /// other programs play, on Linux through PipeWire
    input_device: Option<String>,
    /// Frames per callback asked of the device; 256 when not given
    quantum: Option<u32>,
    /// The MIDI input port that plays the chain
    midi_input: Option<String>,
    /// The MIDI output port that the chain's events go to
    midi_output: Option<String>,
    /// Reload the plugin on its own when a build has changed its bundle, or no longer
    watch: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ListenRequest {
    /// A handle `play` plays
    handle: u64,
    /// How many of the last seconds, up to 20; 3 when not given
    seconds: Option<f64>,
    /// The WAV file to write the chain's output to
    out: Option<PathBuf>,
    /// The WAV file to write the chain's input to
    input_out: Option<PathBuf>,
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

/// How a handle plays, or played until it stopped.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct Playing {
    /// The handle
    handle: u64,
    /// Whether the chain plays now.
    playing: bool,
    /// The build open, counted from 1, the one opened first; each reload that takes over adds 1.
    generation: u32,
    /// Whether a build that changes the bundle is reloaded.
    watch: bool,
    /// The name of the device played on, while the system has it.
    output_device: Option<String>,
    /// The name of the device whose input the chain processes.
    input_device: Option<String>,
    /// The rate, in Hz, that the device and the chain run at.
    sample_rate: f64,
    /// The frames the chain processes at once.
    quantum: usize,
    /// The most frames a callback of the device has.
    device_frames: usize,
    /// The frames from the chain's input to its output: the plugins' latency and the quanta held
    /// before playing.
    latency: u32,
    /// The frames from the output's connector on, and from the input's to the chain, as the device
    /// reports them, with what the blocks add.
    device_latency: usize,
    /// The frames played since the start.
    position: u64,
    /// What was measured since the start, unless the chain no longer plays.
    measurements: Option<Measurements>,
    /// Helpers replaced by new ones after they failed.
    recoveries: u32,
    /// The device's underruns and overruns.
    xruns: u64,
    /// Changes of default device or format after which it played on, as texts for people.
    device_changes: Vec<String>,
    /// The device's errors after which it played on, as texts for people.
    device_errors: Vec<String>,
    /// Why the device stopped, which ended playing, as a text for people.
    device_stopped: Option<String>,
    /// Why no new helper could replace one that failed, which ended playing, as a text for people.
    recovery_failed: Option<String>,
    /// Other things to know, as texts for people.
    notes: Vec<String>,
    /// The reloads of the handle, in order.
    reloads: Vec<Reloaded>,
    /// The files each slot's state is saved to when the client leaves while the chain plays; none
    /// once it stopped.
    state_files: Vec<String>,
}

/// What played last.
#[derive(Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct Listened {
    /// The handle
    handle: u64,
    /// The build that played, as `play` counts them. No frames of another are in it.
    generation: u32,
    sample_rate: u32,
    /// The first frame, counted from the start of playing.
    from: u64,
    /// The frame after the last.
    to: u64,
    /// The chain's input; null for a chain that takes none.
    input: Option<Levels>,
    /// The chain's output; null for a chain that gives none.
    output: Option<Levels>,
}

/// The result of `reload`.
#[derive(Serialize)]
#[cfg_attr(test, derive(::schemars::JsonSchema))]
pub(crate) struct ReloadedHandle {
    /// The handle
    handle: u64,
    /// The class of each slot of the chain that is now open
    slots: Vec<Class>,
    #[serde(flatten)]
    reloaded: Reloaded,
}

#[derive(clap::Parser)]
#[command(no_binary_name = true)]
struct OpenArguments {
    #[command(flatten)]
    plugin: Selection,
    /// Open copies of the plugins' bundles, so that a build may write over them meanwhile
    #[arg(long)]
    copy: bool,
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

fn command_line(name: &str, arguments: Vec<String>) -> Result<Cli, ToolError> {
    let line = ["plughost", name, "--json"]
        .into_iter()
        .map(OsString::from)
        .chain(arguments.into_iter().map(OsString::from));
    Cli::try_parse_from(line).map_err(|error| arguments_error(&error))
}

/// Let a newly opened editor draw until the requested time passes or the client cancels.
fn wait_for_draw(context: &RequestContext<RoleServer>, wait: Duration) {
    tokio::runtime::Handle::current().block_on(async {
        let _ = tokio::time::timeout(wait, context.ct.cancelled()).await;
    });
}

impl Server {
    fn new(helper: PathBuf) -> Server {
        Server {
            helper: Arc::new(helper),
            sessions: Arc::default(),
            commands: Arc::default(),
        }
    }

    /// Runs the command `name` with `arguments` and `--json`, on a thread that may block.
    async fn command(&self, name: &'static str, arguments: Vec<String>) -> CallToolResult {
        let helper = Arc::clone(&self.helper);
        let commands = Arc::clone(&self.commands);
        blocking(move || {
            let _at_work = commands.read().unwrap_or_else(PoisonError::into_inner);
            let cli = match command_line(name, arguments) {
                Ok(cli) => cli,
                Err(error) => return failure(crate::output_of(name), &error),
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
        self.with(output, handle, move |shared| on(shared, handle, work))
            .await
    }

    /// Runs `work` with the handle's session, not locked, on a thread that may block.
    async fn with<T: Serialize + Send + 'static>(
        &self,
        output: Output,
        handle: u64,
        work: impl FnOnce(&Arc<Shared>) -> Result<T, ToolError> + Send + 'static,
    ) -> CallToolResult {
        let session = lock(&self.sessions).open.get(&handle).cloned();
        blocking(move || {
            result(
                output,
                session.ok_or_else(|| no_handle(handle)).and_then(|shared| {
                    let _turn = lock(&shared.turn);
                    work(&shared)
                }),
            )
        })
        .await
    }
}

/// Runs `work` on the session `shared` holds, which is `handle`'s, in turn with the others that
/// work on it.
fn on<T>(
    shared: &Shared,
    handle: u64,
    work: impl FnOnce(&mut Session) -> Result<T, ToolError>,
) -> Result<T, ToolError> {
    match lock(&shared.session).as_mut() {
        Some(session) => work(session),
        None => Err(no_handle(handle)),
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
        description = "Play a plugin through an audio device for `--seconds`, as `plughost run --json` does, and return once it ends; `play` plays an open handle while other tools work on it"
    )]
    async fn run(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("run", request.arguments).await
    }

    #[tool(
        description = "List the audio devices and MIDI ports that `run` and `play` take, as `plughost devices` does"
    )]
    async fn devices(&self, Parameters(request): Parameters<CommandArguments>) -> CallToolResult {
        self.command("devices", request.arguments).await
    }

    #[tool(
        description = "Play a handle's chain through an audio device, and return at once: it plays on, with its parameters, state, presets and editor open to the other tools, until `stop`. On a handle that plays, a `source`, a `file` or `watch` alone changes that and plays on, without a gap unless the source is or was `input`, and anything else starts over; on one whose device stopped, they or nothing at all play again on the same devices"
    )]
    async fn play(&self, Parameters(request): Parameters<PlayRequest>) -> CallToolResult {
        let handle = request.handle;
        self.with(OUTPUT, handle, move |shared| {
            play(shared, &request, Box::new(devices::open))
        })
        .await
    }

    #[tool(
        description = "Tell how a handle plays: its devices, latency, measurements, underruns, reloads and failures"
    )]
    async fn playing(&self, Parameters(Handle { handle }): Parameters<Handle>) -> CallToolResult {
        self.on(OUTPUT, handle, move |session| playing(session, handle))
            .await
    }

    #[tool(description = "Stop playing a handle's chain, which stays open as it is")]
    async fn stop(&self, Parameters(Handle { handle }): Parameters<Handle>) -> CallToolResult {
        self.on(OUTPUT, handle, move |session| {
            let mut played = playing(session, handle)?;
            if let Some((history, _)) = session.stop() {
                played.tell(history);
            }
            session.rest()?;
            session.keep()?;
            played.playing = false;
            played.state_files.clear();
            Ok(played)
        })
        .await
    }

    #[tool(
        description = "Open the bundles of a handle's plugins as they are now, after a build, with the state the plugins have, and put them in the place of the ones open: without a gap where the handle plays. A build that does not open, refuses the state, or crashes or hangs as it begins to play leaves the one before as it is; `result` says which"
    )]
    async fn reload(&self, Parameters(Handle { handle }): Parameters<Handle>) -> CallToolResult {
        self.with(OUTPUT, handle, move |shared| {
            let rebuild = on(shared, handle, Session::rebuild)?;
            let built = rebuild.open();
            on(shared, handle, |session| {
                let reloaded = session.take(built);
                Ok(ReloadedHandle {
                    handle,
                    slots: session.classes.clone(),
                    reloaded,
                })
            })
        })
        .await
    }

    #[tool(
        description = "Measure the last seconds a handle played: the loudness and peaks of the chain's input and output, of the build that plays now alone, and save them as WAV files, which `analyze` takes"
    )]
    async fn listen(&self, Parameters(request): Parameters<ListenRequest>) -> CallToolResult {
        let handle = request.handle;
        self.with(OUTPUT, handle, move |shared| {
            let seconds = request.seconds.unwrap_or(3.0);
            if !(seconds > 0.0 && seconds <= f64::from(SECONDS)) {
                return Err(ToolError::message(format!(
                    "`seconds` must be above 0 and at most {SECONDS}"
                )));
            }
            let heard = on(shared, handle, |session| {
                session.heard(seconds).ok_or_else(not_playing)
            })?;
            for (input, path) in [(false, &request.out), (true, &request.input_out)] {
                if let Some(path) = path {
                    heard.write(input, path)?;
                }
            }
            let (from, to) = heard.frames();
            Ok(Listened {
                handle,
                generation: heard.generation,
                sample_rate: heard.sample_rate,
                from,
                to,
                input: heard.levels(true)?,
                output: heard.levels(false)?,
            })
        })
        .await
    }

    #[tool(
        description = "Open a plugin, or a chain definition with `--chain`, and keep it open as a handle; takes the arguments that pick the plugin: the target, `--class`, `--chain`, `--folder` and `--cache`, and `--copy` to open copies of the bundles, for a plugin that is built again meanwhile"
    )]
    async fn open(
        &self,
        Parameters(request): Parameters<CommandArguments>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let helper = Arc::clone(&self.helper);
        let sessions = Arc::clone(&self.sessions);
        let canceller = ChainCanceller::new();
        let start = canceller.clone();
        let cancellation = context.ct;
        let stopped = cancellation.clone();
        let loading = blocking(move || {
            result(
                OUTPUT,
                open(
                    &sessions,
                    || session(&helper, request.arguments, start),
                    || stopped.is_cancelled(),
                ),
            )
        });
        tokio::pin!(loading);
        tokio::select! {
            result = &mut loading => result,
            () = cancellation.cancelled() => {
                // Ending a helper waits for its process to exit.
                let _ = tokio::task::spawn_blocking(move || canceller.cancel()).await;
                loading.await
            }
        }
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
            if session.ended() {
                session.stop();
                let chain = session
                    .chain
                    .recover(&session.snapshot.slots)
                    .map_err(|error| ToolError::new(CHAIN, &error))?;
                session.chain = chain;
            } else {
                session.recover();
                if let Some(failed) = (session.player.as_ref())
                    .and_then(|player| player.history.recovery_failed.clone())
                {
                    return Err(ToolError::message(format!("{CHAIN}: {failed}")));
                }
            }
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
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let handle = match handle_of(
            screenshot::OUTPUT,
            request.handle,
            &request,
            &request.arguments,
        ) {
            Ok(Some(handle)) => handle,
            Ok(None) => {
                let helper = Arc::clone(&self.helper);
                return blocking(move || {
                    let taken = command_line("screenshot", request.arguments).and_then(|cli| {
                        let crate::Command::Screenshot(arguments) = cli.command else {
                            unreachable!("parsed the screenshot command")
                        };
                        screenshot::from_arguments(
                            &helper,
                            &arguments,
                            |wait| wait_for_draw(&context, wait),
                            || context.ct.is_cancelled(),
                        )
                    });
                    result(screenshot::OUTPUT, taken)
                })
                .await;
            }
            Err(refused) => return refused,
        };
        let slot = request.slot.unwrap_or_default();
        self.with(screenshot::OUTPUT, handle, move |shared| {
            let out = request.out.ok_or_else(|| {
                ToolError::message(
                    "a picture of a handle's editor needs `out`, the PNG file to write".to_owned(),
                )
            })?;
            let (opened, png) = on(shared, handle, |session| {
                session.slot(slot)?;
                let png = screenshot::create(&out)?;
                Ok((screenshot::show(&mut session.chain, slot)?, png))
            })?;
            if opened {
                wait_for_draw(
                    &context,
                    Duration::from_millis(request.wait.unwrap_or(WAIT)),
                );
            }
            on(shared, handle, |session| {
                let class = session.slot(slot)?;
                screenshot::take(&mut session.chain, slot, class, png, opened, || {
                    context.ct.is_cancelled()
                })
            })
        })
        .await
    }
}

fn not_playing() -> ToolError {
    ToolError::message("the handle does not play: call `play` first".to_owned())
}

/// Plays the handle's chain, or changes what it plays.
fn play(shared: &Arc<Shared>, request: &PlayRequest, opener: Opener) -> Result<Playing, ToolError> {
    let handle = request.handle;
    let chosen = match (&request.file, request.source) {
        (Some(_), Some(_)) => {
            return Err(ToolError::message(
                "give a `source` or a `file`, not both".to_owned(),
            ));
        }
        (Some(file), None) => Some(Choice::File(file.clone())),
        (None, Some(Source::Tone)) => Some(Choice::Tone),
        (None, Some(Source::Note)) => Some(Choice::Note),
        (None, Some(Source::Input)) => Some(Choice::Input),
        (None, Some(Source::Silence)) => Some(Choice::Silence),
        (None, None) => request.input_device.is_some().then_some(Choice::Input),
    };
    if request.input_device.is_some() && chosen != Some(Choice::Input) {
        return Err(ToolError::message(
            "an `input_device` is played by the source `input`".to_owned(),
        ));
    }
    let (started, playing) = on(shared, handle, |session| {
        if let Some(watch) = request.watch {
            session.watch(watch);
        }
        let changes_only = request.output_device.is_none()
            && request.input_device.is_none()
            && request.quantum.is_none()
            && request.midi_input.is_none()
            && request.midi_output.is_none();
        let mut wakes = None;
        let ended = session.ended();
        match &mut session.player {
            // On the devices it was playing on.
            Some(player) if ended && changes_only => {
                player.play_again(&mut session.chain, chosen)?;
            }
            Some(player) if changes_only => {
                if let Some(source) = chosen {
                    player.change_source(&mut session.chain, source)?;
                }
            }
            _ => {
                let settings = settings(session, request, chosen)?;
                session.stop();
                // Opened after the ports of what played before are closed.
                let ports = Ports::open(
                    request.midi_input.as_deref(),
                    request.midi_output.as_deref(),
                );
                let played = ports.and_then(|ports| session.play(settings, opener, ports));
                if played.is_err() {
                    // The tools that work on a chain that does not play find it as before.
                    let _ = session.rest();
                }
                wakes = Some(played?);
            }
        }
        Ok((wakes, playing(session, handle)?))
    })?;
    if let Some(wakes) = started {
        let shared = Arc::downgrade(shared);
        std::thread::spawn(move || {
            look_after(&wakes, |wake| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Some(session) = lock(&shared.session).as_mut() {
                    session.attend(wake);
                }
            });
        });
    }
    Ok(playing)
}

/// Calls `attend` for each of `wakes` and once a second, until the player that sends them is gone.
fn look_after(wakes: &Receiver<Wake>, attend: impl Fn(Option<Wake>)) {
    const SECOND: Duration = Duration::from_secs(1);
    let mut check = Instant::now() + SECOND;
    while let Ok(wake) = wait(wakes, check) {
        if wake.is_none() {
            check = Instant::now() + SECOND;
        }
        attend(wake);
    }
}

fn settings(
    session: &Session,
    request: &PlayRequest,
    chosen: Option<Choice>,
) -> Result<Settings, ToolError> {
    let quantum = request.quantum.unwrap_or(256);
    if !(1..=MAX_QUANTUM).contains(&quantum) {
        return Err(ToolError::message(format!(
            "`quantum` must be from 1 to {MAX_QUANTUM}"
        )));
    }
    let instrument = (session.classes.first()).is_some_and(|class| class.kind == "instrument");
    let mut transport = Transport::new(0, true);
    transport.tempo = Some(120.0);
    transport.time_signature = Some(plughost::TimeSignature::new(4, 4));
    transport.beat_position = Some(0.0);
    transport.bar_position = Some(plughost::BarPosition::new(0.0, 0));
    Ok(Settings {
        output: devices::choice(request.output_device.as_deref(), false)?,
        input: Some(devices::choice(request.input_device.as_deref(), true)?),
        quantum: quantum as usize,
        layout: session.layout.clone(),
        source: chosen.unwrap_or(match (instrument, &request.midi_input) {
            (false, _) => Choice::Tone,
            (true, None) => Choice::Note,
            (true, Some(_)) => Choice::Silence,
        }),
        midi_learn: false,
        mpe: false,
        transport,
    })
}

fn playing(session: &mut Session, handle: u64) -> Result<Playing, ToolError> {
    let ended = session.ended();
    let (generation, watch) = (session.generation, session.watches());
    let state_files = (0..session.classes.len())
        .map(|slot| state_file(handle, slot).display().to_string())
        .collect();
    let status = session.chain.realtime_status();
    let player = session.player.as_mut().ok_or_else(not_playing)?;
    let measurements = status
        .filter(|_| !ended)
        .map(|status| player.measure.summary(&session.chain, &status));
    let mut playing = Playing {
        handle,
        playing: !ended,
        generation,
        watch,
        output_device: devices::name(&player.settings.output, false),
        input_device: (player.settings.recorded()).and_then(|input| devices::name(input, true)),
        sample_rate: player.shape.sample_rate,
        quantum: player.shape.quantum,
        device_frames: player.format.frames.max(),
        latency: player.latency,
        device_latency: player.device_latency(),
        position: player.position(),
        measurements,
        recoveries: 0,
        xruns: 0,
        device_changes: Vec::new(),
        device_errors: Vec::new(),
        device_stopped: None,
        recovery_failed: None,
        notes: Vec::new(),
        reloads: session.reloads.clone(),
        state_files,
    };
    playing.tell(player.history.clone());
    Ok(playing)
}

impl Playing {
    fn tell(&mut self, history: History) {
        self.recoveries = history.recoveries;
        self.xruns = history.xruns;
        self.device_changes = history.device_changes;
        self.device_errors = history.device_errors;
        self.device_stopped = history.device_stopped;
        self.recovery_failed = history.recovery_failed;
        self.notes = history.notes;
        self.notes.extend(history.dropped);
    }
}

/// The file the state of a handle's slot is saved to when the client leaves while it plays.
fn state_file(handle: u64, slot: usize) -> PathBuf {
    let name = format!(
        "plughost-mcp-{}-{handle}-{slot}.plughost-state",
        std::process::id()
    );
    catalog::own_folder().join(name)
}

/// Saves the states of the chains that play, as the client left, and closes every chain, but for
/// those a call still works on after `patience`. Within it, also waits for the `commands` at work.
fn end(sessions: &Mutex<Sessions>, commands: Option<&RwLock<()>>, patience: Duration) {
    /// The time between two looks at the sessions that are worked on.
    const LOOK: Duration = Duration::from_millis(5);
    let until = Instant::now() + patience;
    let mut open = std::mem::take(&mut lock(sessions).open);
    // Closed once every state is saved, as a helper may take a while to end.
    let mut saved = Vec::new();
    loop {
        open.retain(|handle, shared| {
            let mut session = match shared.session.try_lock() {
                Ok(session) => session,
                Err(TryLockError::Poisoned(session)) => session.into_inner(),
                Err(TryLockError::WouldBlock) => return true,
            };
            if let Some(mut session) = session.take() {
                if session.player.is_some() {
                    save(*handle, &mut session);
                }
                saved.push(session);
            }
            false
        });
        let at_work = commands
            .is_some_and(|commands| matches!(commands.try_write(), Err(TryLockError::WouldBlock)));
        if (open.is_empty() && !at_work) || Instant::now() >= until {
            return;
        }
        std::thread::park_timeout(LOOK);
    }
}

fn save(handle: u64, session: &mut Session) {
    // A helper that failed leaves the state it last kept.
    let _ = session.keep();
    for (slot, kept) in session.snapshot.slots.iter().enumerate() {
        let _ = state::write(kept.state.as_ref(), &state_file(handle, slot));
    }
}

/// Parses each of `texts` as the command line does.
fn parse<T: std::str::FromStr<Err = String>>(texts: &[String]) -> Result<Vec<T>, ToolError> {
    texts
        .iter()
        .map(|text| text.parse().map_err(ToolError::message))
        .collect()
}

/// A place held while the helper starts. A worker may unwind before it returns the session.
struct Pending<'a> {
    sessions: &'a Mutex<Sessions>,
    active: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.active {
            lock(self.sessions).pending -= 1;
        }
    }
}

fn open(
    sessions: &Mutex<Sessions>,
    load: impl FnOnce() -> Result<Session, ToolError>,
    cancelled: impl Fn() -> bool,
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
    let mut pending = Pending {
        sessions,
        active: true,
    };
    let session = load()?;
    let slots = session.classes.clone();
    let mut sessions = lock(sessions);
    // The client never receives a handle for a cancelled request.
    if cancelled() {
        return Err(ToolError::message(
            "opening the chain was cancelled".to_owned(),
        ));
    }
    sessions.pending -= 1;
    pending.active = false;
    sessions.next += 1;
    let handle = sessions.next;
    let shared = Shared {
        turn: Mutex::new(()),
        session: Mutex::new(Some(session)),
    };
    sessions.open.insert(handle, Arc::new(shared));
    Ok(Opened { handle, slots })
}

fn session(
    helper: &Path,
    arguments: Vec<String>,
    canceller: ChainCanceller,
) -> Result<Session, ToolError> {
    let arguments =
        OpenArguments::try_parse_from(arguments).map_err(|error| arguments_error(&error))?;
    let mut found = arguments.plugin.find(helper, None)?;
    let classes = found.classes().to_vec();
    let plugins = found.plugins();
    let copies = (arguments.copy)
        .then(|| Copies::new(&plugins))
        .transpose()
        .map_err(|error| ToolError::new("could not copy the bundle", &error))?;
    if let Some(copies) = &copies {
        found = found.with_bundles(&copies.plugins);
    }
    let mut options = open::operated();
    options.canceller = Some(canceller);
    let mut opened = found.open_with(helper, None, &[], &options)?;
    opened.prepare(open::RATE)?;
    let layout = opened.layout().cloned();
    let mut session = Session::new(
        helper.to_owned(),
        copies,
        opened.chain,
        classes,
        plugins,
        Arc::new(|_| Ok(())),
    )?;
    session.layout = layout;
    Ok(session)
}

/// Closes the handle's chain once the calls on it before have ended; later ones find it closed.
fn close(sessions: &Mutex<Sessions>, handle: u64) -> Result<Closed, ToolError> {
    let shared = lock(sessions)
        .open
        .get(&handle)
        .cloned()
        .ok_or_else(|| no_handle(handle))?;
    let _turn = lock(&shared.turn);
    let session = (lock(&shared.session).take()).ok_or_else(|| no_handle(handle))?;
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
            "Hosts VST3, CLAP and Audio Unit plugins: scan and list them, check, render, analyze and play them, and keep plugins or chain definitions open as handles to read and write their parameters, state and presets and to open or picture their editors, to play them through an audio device while doing so, listen to what plays, and reload a plugin that was built again without a gap. Each result is the JSON the command line prints with --json.",
        )
    }
}

#[cfg(test)]
mod tests;
