#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

mod calls;
mod editor;
mod errors;
mod events;
mod host;
mod lifetime;
#[cfg(target_os = "linux")]
mod locale;
mod presets;
mod process;
#[cfg(target_os = "macos")]
mod regular;
#[cfg(target_os = "macos")]
mod remote;
mod scan;

use std::io;
use std::process::ExitCode;
use std::sync::PoisonError;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use interprocess::local_socket::Stream;
use interprocess::local_socket::prelude::*;
use plughost_core::internal::DiagnosticBuffer;
use plughost_core::ipc::shared::transfer;
use plughost_core::ipc::{
    Hello, MessageReader, MessageWriter, PROTOCOL_VERSION, Request, Response,
};
use plughost_core::{Failure, FailureKind};

use crate::errors::CONNECT;

/// How often the main thread services OS events, including while requests keep arriving.
const EVENT_INTERVAL: Duration = Duration::from_millis(10);

/// The least time between two services of OS events on Linux, whatever wakes the main thread: a
/// plugin may leave a descriptor readable that it has the helper wait on.
#[cfg(target_os = "linux")]
const EVENT_GAP: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Scan,
    Host,
    /// Host mode for remote editors (macOS): the helper never activates itself.
    #[cfg(target_os = "macos")]
    Remote,
}

/// Whether the plughost library started this process as its helper. An executable that is also
/// an application calls it before anything else and, when it is true, only [`run`].
pub fn started_as_helper() -> bool {
    std::env::var_os(plughost_core::ipc::HELPER_VARIABLE).is_some()
}

/// Runs the helper until the application disconnects or asks it to shut down.
pub fn run() -> ExitCode {
    abort_on_panic();
    // A program a plugin starts inherits the environment, and one that is its own helper too would
    // take itself for one.
    // SAFETY: `main` calls this before anything else, so no other thread uses the environment.
    unsafe { std::env::remove_var(plughost_core::ipc::HELPER_VARIABLE) };
    #[cfg(target_os = "linux")]
    if std::env::var_os("PLUGHOST_CORE_DUMPS").is_none_or(|value| value != "1") {
        lifetime::skip_core_dumps();
    }
    // The socket's name is a path on macOS, which need not be Unicode.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let parsed = match args.as_slice() {
        [mode, name, parent] => {
            let mode = match mode.to_str() {
                Some("scan") => Some(Mode::Scan),
                Some("host") => Some(Mode::Host),
                #[cfg(target_os = "macos")]
                Some("remote") => Some(Mode::Remote),
                _ => None,
            };
            mode.zip(
                parent
                    .to_str()
                    .and_then(|parent| parent.parse::<u32>().ok()),
            )
            .map(|(mode, parent)| (mode, name.as_os_str(), parent))
        }
        _ => None,
    };
    let Some((mode, name, parent)) = parsed else {
        errors::report(
            "usage: <scan|host|remote> <socket name> <parent pid>, with the token on standard input",
        );
        return ExitCode::from(2);
    };
    // Read before anything else reads standard input, and before a plugin could.
    let token = match plughost_core::ipc::bootstrap::read_token() {
        Ok(token) => token,
        Err(error) => {
            errors::report(&format!("{CONNECT}: {error}"));
            return ExitCode::FAILURE;
        }
    };
    if std::env::var_os(plughost_core::ipc::KEEP_SUBNORMALS_VARIABLE)
        .is_some_and(|value| value == "1")
    {
        plughost_formats::flush_subnormals(false);
    }
    if let Err(error) = lifetime::watch_parent(parent) {
        errors::report(&error.to_string());
        return ExitCode::FAILURE;
    }
    match serve(mode, name, token) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            errors::report(&format!("{CONNECT}: {error}"));
            ExitCode::FAILURE
        }
    }
}

/// Ends the whole helper on any panic, after the default report. A panic that unwound instead
/// would end one thread without a reply, clear the slot that thread recorded, and leave the
/// application waiting for a timeout that names no slot; a panic in a VST3 or Objective-C
/// callback cannot unwind at all. An abort keeps the slot recorded, so the application reports
/// a crash of it. clack-host catches a panic in a CLAP host callback and goes on, which this
/// replaces with the abort too: the state the panic left behind is not known to be sound.
fn abort_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::abort();
    }));
}

fn serve(mode: Mode, name: &std::ffi::OsStr, token: u64) -> io::Result<()> {
    let _runtime = events::init(mode != Mode::Scan)?;
    #[cfg(target_os = "linux")]
    locale::enter();
    // Before any plugin loads, so none sees the helper activate or inactive.
    #[cfg(target_os = "macos")]
    if mode == Mode::Remote
        && let Some(mtm) = objc2::MainThreadMarker::new()
    {
        remote::enter();
        remote::input::install(mtm);
    }
    #[cfg(target_os = "macos")]
    if mode == Mode::Host
        && std::env::var_os(plughost_core::ipc::REGULAR_APP_VARIABLE)
            .is_some_and(|value| value == "1")
        && let Some(mtm) = objc2::MainThreadMarker::new()
    {
        regular::enable(mtm);
    }
    #[cfg(unix)]
    let name = name.to_fs_name::<interprocess::local_socket::GenericFilePath>()?;
    #[cfg(target_os = "windows")]
    let name = name.to_ns_name::<interprocess::local_socket::GenericNamespaced>()?;
    let stream = Arc::new(Stream::connect(name)?);
    let receive = Connection(Arc::clone(&stream));
    let mut send = MessageWriter::new(Connection(stream));
    send.write(&Hello {
        protocol: PROTOCOL_VERSION.to_owned(),
        token,
    })?;
    let responder = Responder {
        send: Arc::new(Mutex::new(send)),
        waiting: Arc::new(Mutex::new(Waiting {
            requests: 0,
            since: Instant::now(),
        })),
        diagnostics: DiagnosticBuffer::default(),
    };
    #[cfg(target_os = "macos")]
    if mode == Mode::Remote {
        let responder = responder.clone();
        thread::spawn(move || {
            loop {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the keep-alive is sent on a period, with nothing else to wait for"
                )]
                thread::sleep(KEEP_ALIVE / 4);
                if responder.keep_alive().is_err() {
                    break;
                }
            }
        });
    }

    let (requests, incoming) = mpsc::channel::<Request<'static>>();
    let mut host = None;
    let mut blocks = None;
    let mut transfers = None;
    if mode != Mode::Scan {
        let (processing, work) = process::Processing::spawn(responder.clone())?;
        #[cfg(target_os = "macos")]
        let remote = mode == Mode::Remote;
        #[cfg(not(target_os = "macos"))]
        let remote = false;
        let transfer = Arc::new(transfer::Receiver::take_from_stdin()?);
        transfers = Some(Arc::clone(&transfer));
        host = Some(host::Host::new(
            transfer,
            responder.clone(),
            processing,
            remote,
        ));
        blocks = Some(work);
    }
    let reader = responder.clone();
    // Only a remote-mode helper keeps the requests its main thread holds alive.
    #[cfg(target_os = "macos")]
    let counted = mode == Mode::Remote;
    #[cfg(not(target_os = "macos"))]
    let counted = false;
    // A remote-mode helper starts its sessions on this reader.
    let sessions = transfers.filter(|_| counted);
    thread::spawn(move || {
        let responder = reader;
        let mut receive = MessageReader::new(receive);
        while let Ok(request) = receive.read::<Request<'static>>() {
            let handled = match (request, &blocks, &sessions) {
                (
                    Request::Process {
                        context,
                        submission,
                    },
                    Some(blocks),
                    _,
                ) => blocks
                    .send(process::Work::Block {
                        context,
                        submission,
                    })
                    .is_ok(),
                // Not through the main thread, which a plugin's dialog or menu may hold.
                #[cfg(target_os = "macos")]
                (
                    Request::RemoteSession {
                        commands,
                        notices,
                        menu_timeout_ms,
                    },
                    _,
                    Some(transfer),
                ) => {
                    let response = remote::session::open(
                        transfer,
                        commands,
                        notices,
                        Duration::from_millis(menu_timeout_ms),
                    );
                    responder.send(&response).is_ok()
                }
                (request, _, _) => {
                    if counted {
                        responder.begin();
                    }
                    let sent = requests.send(request).is_ok();
                    events::wake();
                    sent
                }
            };
            if !handled {
                break;
            }
        }
        // This reader must terminate a modal/hung main thread when its owner disconnects.
        lifetime::disconnected();
    });

    let mut next_tick = Instant::now() + EVENT_INTERVAL;
    #[cfg(target_os = "linux")]
    let mut gap_ends = Instant::now();
    loop {
        if Instant::now() >= next_tick {
            events::with_pool(|| {
                events::pump();
                if let Some(host) = &mut host {
                    host.tick();
                }
            });
            // Between requests, so the one that saves the state is answered.
            #[cfg(target_os = "macos")]
            if regular::session_over() {
                return Ok(());
            }
            next_tick = Instant::now() + EVENT_INTERVAL;
            #[cfg(target_os = "linux")]
            {
                gap_ends = Instant::now() + EVENT_GAP;
            }
        }
        // macOS waits on the main run loop, which the reader wakes, so run loop sources, timers
        // and the main queue run while the helper waits.
        // Linux waits on what the plugins wait on: their descriptors, their timers and the
        // editor windows' connections, besides the reader's wake.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let request = match incoming.try_recv() {
            Ok(Request::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Ok(request) => request,
            #[cfg(target_os = "linux")]
            Err(mpsc::TryRecvError::Empty) => {
                let now = Instant::now();
                if now < gap_ends {
                    events::wait(&[], gap_ends - now);
                    continue;
                }
                let mut descriptors = Vec::new();
                let due = host
                    .as_mut()
                    .and_then(|host| host.idle_wakes(&mut descriptors))
                    .map_or(next_tick, |due| due.min(next_tick));
                if events::wait(&descriptors, due.saturating_duration_since(now)) {
                    next_tick = Instant::now();
                }
                continue;
            }
            #[cfg(target_os = "macos")]
            Err(mpsc::TryRecvError::Empty) => {
                events::with_pool(|| {
                    events::wait(next_tick.saturating_duration_since(Instant::now()));
                });
                continue;
            }
        };
        #[cfg(target_os = "windows")]
        let request =
            match incoming.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok(Request::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            };
        #[cfg(target_os = "macos")]
        events::with_pool(|| events::handling(|| handle(&mut host, request, &responder)))?;
        #[cfg(not(target_os = "macos"))]
        events::with_pool(|| handle(&mut host, request, &responder))?;
    }
}

/// Serves one request on the main thread.
fn handle(
    host: &mut Option<host::Host>,
    request: Request<'_>,
    responder: &Responder,
) -> io::Result<()> {
    match (host, request) {
        (
            None,
            Request::Scan {
                bundle,
                host,
                interactive,
            },
        ) => {
            if interactive {
                events::activate();
            }
            scan::scan(&bundle, &host, responder)?
        }
        (None, Request::PresetProviders { bundle, host }) => {
            presets::providers(&bundle, &host, responder)?
        }
        (
            None,
            Request::DiscoverPresets {
                bundle,
                host,
                target,
            },
        ) => presets::discover(&bundle, &host, &target, responder)?,
        (None, Request::ListAudioUnits) => scan::list_audio_units(responder)?,
        (Some(host), request) => responder.answer(&host.handle(request))?,
        (None, _) => responder.fail(
            None,
            Failure::new(FailureKind::Protocol, errors::WRONG_MODE),
        )?,
    }
    Ok(())
}

/// The longest a remote-mode helper lets a request held on the main thread go without a
/// keep-alive message to the application. The helper checks four times as often, so a message
/// is at most a quarter of this late.
#[cfg(target_os = "macos")]
const KEEP_ALIVE: Duration = Duration::from_secs(1);

/// The requests a remote-mode helper's main thread has yet to answer, and since when it works on
/// the first of them or last kept them alive. It is apart from the writer: the reader thread
/// records requests while the main thread may wait to write a response the application does not
/// read yet.
struct Waiting {
    requests: usize,
    since: Instant,
}

/// The connection to the application, which the request reader and the responders share: a
/// stream reads and writes through a shared reference, and the connection closes when the last
/// one goes.
pub(crate) struct Connection(Arc<Stream>);

impl io::Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buffer)
    }
}

impl io::Write for Connection {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

/// Writes responses to the application, from the main thread and the processing thread. The
/// application sends one request at a time, so their responses do not interleave.
#[derive(Clone)]
pub(crate) struct Responder {
    send: Arc<Mutex<MessageWriter<Connection>>>,
    waiting: Arc<Mutex<Waiting>>,
    diagnostics: DiagnosticBuffer,
}

impl Responder {
    /// Writes one response. A failure is also kept for the application's diagnostics drain.
    pub(crate) fn send(&self, response: &Response) -> io::Result<()> {
        if let Response::Failed { slot, failure } = response {
            record_failure(&self.diagnostics, *slot, failure);
        }
        self.writer().write(response)
    }

    /// Writes the main thread's answer to a request, which it then no longer holds.
    fn answer(&self, response: &Response) -> io::Result<()> {
        if let Response::Failed { slot, failure } = response {
            record_failure(&self.diagnostics, *slot, failure);
        }
        let mut writer = self.writer();
        let written = writer.write(response);
        let mut waiting = self.waiting();
        waiting.requests = waiting.requests.saturating_sub(1);
        waiting.since = Instant::now();
        written
    }

    fn writer(&self) -> std::sync::MutexGuard<'_, MessageWriter<Connection>> {
        self.send.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that the main thread has a request to answer.
    fn begin(&self) {
        let mut waiting = self.waiting();
        if waiting.requests == 0 {
            waiting.since = Instant::now();
        }
        waiting.requests += 1;
    }

    /// Keeps a request the main thread has held for a while alive while its run loop runs, in
    /// a dialog's, a menu's or a panel's loop. A main thread held up outside any loop sends
    /// nothing, and the application's timeout ends the helper as before.
    #[cfg(target_os = "macos")]
    fn keep_alive(&self) -> io::Result<()> {
        // The writer first, as `answer` takes them: an answer written meanwhile is seen.
        let mut writer = self.writer();
        let held = {
            let waiting = self.waiting();
            waiting.requests > 0 && waiting.since.elapsed() >= KEEP_ALIVE
        };
        if held && remote::watch::running_within(KEEP_ALIVE) {
            writer.write(&Response::Progress)?;
            self.waiting().since = Instant::now();
        }
        Ok(())
    }

    pub(crate) fn fail(&self, slot: Option<usize>, failure: Failure) -> io::Result<()> {
        self.send(&Response::Failed { slot, failure })
    }

    /// Keeps a warning about the helper itself for the application's diagnostics drain.
    pub(crate) fn warn(&self, message: &str) {
        self.diagnostics.record(
            plughost_core::DiagnosticSeverity::Warning,
            message,
            None,
            None,
        );
    }
}

pub(crate) fn record_failure(
    diagnostics: &DiagnosticBuffer,
    slot: Option<usize>,
    failure: &Failure,
) {
    diagnostics.record(
        plughost_core::DiagnosticSeverity::Error,
        &failure.message,
        slot,
        Some(failure.kind),
    );
}
