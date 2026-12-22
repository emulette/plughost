//! Processing on a thread of its own, which owns the chain's processing state: the processors,
//! the shared slots, prepared storage, alignment delays and event buffers. The blocks the reader
//! thread forwards and the commands of the main thread wake it through one bounded queue and run
//! in arrival order, so a command takes effect between blocks. The main thread builds what a
//! command installs and drops what it replaces, which the processing thread hands back in the
//! command. The processing thread does not wait for the main thread, which keeps running the
//! editors and the event loop while blocks are processed, except when it installs a new
//! pipeline: clearing its timing observations takes the lock the main thread holds for a moment
//! as it records one.

mod audio;
pub(crate) mod audio_timing;
pub(crate) mod bypass;
mod changes;
pub(crate) mod events;
mod parameters;
pub(crate) mod prepared;
pub(crate) mod realtime;
pub(crate) mod shared;

use std::io;
use std::mem::swap;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::sync::PoisonError;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};

use plughost_core::ipc::shared::realtime::Control;
use plughost_core::ipc::shared::{Caller, Submission};
use plughost_core::{BlockContext, ChangeBatch, InputError, PluginTiming, RoutedChainConfig};
use plughost_formats::BlockProcessor;

use crate::Responder;
use crate::calls::Calls;
use audio_timing::{Alignment, AudioTiming, DelayReplacement};
use changes::{Changes, Observations};
pub(crate) use changes::{Room as ChangeRoom, Slots as ChangeSlots};
pub(crate) use parameters::Parameters;

/// Blocks and commands waiting for the processing thread. The application sends one block at a
/// time, and the main thread waits for each command it needs answered.
const QUEUE: usize = 64;

/// What block processing needs from the chain, which the main thread changes with commands.
#[derive(Default)]
pub(crate) struct Pipeline {
    pub processors: Vec<Box<dyn BlockProcessor>>,
    pub prepared: Option<prepared::Prepared>,
    pub transport: Option<shared::Transport>,
    /// The realtime ring the application installed for the prepared chain.
    pub realtime: Option<Box<realtime::Transport>>,
    pub audio_config: Option<RoutedChainConfig>,
    pub alignment: Option<Box<Alignment>>,
    /// Event routing and its block storage, planned with the audio routing.
    pub events: Option<(events::EventPlan, events::EventBuffers)>,
    /// Events overflowed a block's budget; processing waits for a reset, which clears the notes
    /// slots may still hold.
    pub resync: bool,
    /// The realtime worker runs: blocks go on with the current activations while a plugin's
    /// restart request waits, which is still reported.
    pub restart_deferred: bool,
    /// The realtime worker runs for an endpoint that passes live MIDI controllers to the
    /// plugins' MIDI learn.
    pub midi_learn: bool,
    pub changes: Changes,
    /// Each slot's host bypass, installed with the prepared chain.
    pub host_bypass: bypass::HostBypass,
    /// Each slot's parameter metadata, against which block automation is validated.
    ///
    /// The main thread refreshes a slot's entry whenever the plugin reports changed metadata: on
    /// every idle tick, and before it answers any request. The application sends a block only
    /// after the previous response, and commands run in the order they were sent, so a block is
    /// validated against metadata at least as new as every request answered before it. A change
    /// the plugin makes on its own (from a timer or its editor) is seen at the next tick; a block
    /// processed in between, or while a plugin holds up the main thread, is validated against the
    /// previous metadata.
    pub parameters: Vec<Parameters>,
    pub calls: Calls,
}

/// What the processing thread does next.
pub(crate) enum Work {
    /// A block the application sent.
    Block {
        context: BlockContext,
        submission: Submission,
    },
    /// A slot's timing the main thread read, for the application's changes.
    Observe(usize, PluginTiming),
    /// A change the main thread waits for; it gets the command back.
    Command(Command),
}

/// A change of the processing state. The processing thread swaps what a command carries with
/// what it replaces, so the command handed back holds the replaced state for the main thread to
/// drop.
pub(crate) enum Command {
    /// The pipeline of a newly loaded chain.
    Load(Box<Pipeline>),
    Processors(Vec<Box<dyn BlockProcessor>>),
    /// The processors after slots were inserted, replaced, removed or moved: the timing changes
    /// kept by slot number are dropped with the numbering they were recorded under.
    Slots(Vec<Box<dyn BlockProcessor>>),
    Calls(Calls),
    Prepare(Box<Prepare>),
    Replace(Box<Replace>),
    /// The alignment planned after a native reset, which ended the notes the plugins held: each
    /// slot ends the notes it sent at the start of the next block.
    Reset(Option<Box<Alignment>>),
    /// Turns a prepared slot's host bypass on or off, crossfading when `ramp` is set.
    HostBypass {
        slot: usize,
        enabled: bool,
        ramp: bool,
    },
    Parameters(usize, Parameters),
    /// Checks the complete render's distinct targets using the same metadata as block checks.
    ValidateAutomation(Vec<(usize, u64, bool)>, Option<(usize, InputError)>),
    /// Answers, for each target, whether its slot takes the ramps of that parameter as
    /// segments ([`audio::takes_ramps`]), in room the main thread allocated.
    TakeRamps(Vec<(usize, u64)>, Vec<bool>),
    /// Takes the timing changes collected so far into the batch, whose room the main thread
    /// allocated.
    Changes(ChangeBatch),
    /// Runs one of a slot's audio-thread calls.
    Run(usize, Call),
    Realtime(realtime::Realtime),
}

/// A prepared audio configuration.
pub(crate) struct Prepare {
    /// The processors of fresh instances, when preparing again replaced them.
    pub processors: Option<Vec<Box<dyn BlockProcessor>>>,
    pub prepared: Option<prepared::Prepared>,
    pub transport: Option<shared::Transport>,
    pub audio_config: Option<RoutedChainConfig>,
    pub alignment: Option<Box<Alignment>>,
    pub events: Option<(events::EventPlan, events::EventBuffers)>,
    pub parameters: Vec<Parameters>,
    pub timings: Vec<PluginTiming>,
    /// Room for the timings of the prepared chain's slots.
    pub change_room: ChangeRoom,
    pub host_bypass: bypass::HostBypass,
}

/// A slot's new instance, retimed when the chain is prepared.
pub(crate) struct Replace {
    pub slot: usize,
    pub processor: Box<dyn BlockProcessor>,
    pub retime: Option<Retime>,
}

pub(crate) struct Retime {
    pub parameters: Parameters,
    pub timing: PluginTiming,
    pub delays32: Option<DelayReplacement<f32>>,
    pub delays64: Option<DelayReplacement<f64>>,
    pub plan: AudioTiming,
    /// The chain's event lines at the new timing.
    pub events: events::EventLines,
}

impl Pipeline {
    fn apply(&mut self, command: &mut Command) {
        match command {
            Command::Load(pipeline) => {
                // Keep the sender's observation cache attached to the new pipeline. The
                // replaced cache is handed back to the main thread with the old pipeline.
                swap(
                    &mut self.changes.observations,
                    &mut pipeline.changes.observations,
                );
                swap(self, pipeline);
                self.changes
                    .observations
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
            }
            Command::Processors(processors) => swap(&mut self.processors, processors),
            Command::Slots(processors) => {
                swap(&mut self.processors, processors);
                self.changes.clear();
            }
            Command::Calls(calls) => swap(&mut self.calls, calls),
            Command::Prepare(prepare) => {
                if let Some(processors) = &mut prepare.processors {
                    swap(&mut self.processors, processors);
                }
                swap(&mut self.prepared, &mut prepare.prepared);
                swap(&mut self.transport, &mut prepare.transport);
                swap(&mut self.audio_config, &mut prepare.audio_config);
                swap(&mut self.alignment, &mut prepare.alignment);
                swap(&mut self.events, &mut prepare.events);
                swap(&mut self.parameters, &mut prepare.parameters);
                swap(&mut self.host_bypass, &mut prepare.host_bypass);
                self.changes.reserve(&mut prepare.change_room);
                for (slot, timing) in prepare.timings.iter().enumerate() {
                    self.changes.observe(slot, *timing);
                }
                self.resync = false;
            }
            Command::Replace(replace) => {
                // The running worker defers the new instance's restart requests too.
                if self.restart_deferred {
                    replace.processor.defer_restart(true);
                }
                if self.midi_learn {
                    replace.processor.set_midi_learn(true);
                }
                swap(&mut self.processors[replace.slot], &mut replace.processor);
                if let (Some(retime), Some(alignment)) = (&mut replace.retime, &mut self.alignment)
                {
                    swap(&mut self.parameters[replace.slot], &mut retime.parameters);
                    self.changes.observe(replace.slot, retime.timing);
                    if let (Some(bank), Some(delays)) =
                        (&mut alignment.delays32, &mut retime.delays32)
                    {
                        bank.replace_slot(delays);
                    }
                    if let (Some(bank), Some(delays)) =
                        (&mut alignment.delays64, &mut retime.delays64)
                    {
                        bank.replace_slot(delays);
                    }
                    swap(&mut alignment.timing, &mut retime.plan);
                    alignment.events.retime(&mut retime.events);
                }
            }
            Command::Reset(alignment) => {
                self.resync = false;
                swap(&mut self.alignment, alignment);
                self.host_bypass.settle();
                if let Some((_, buffers)) = &mut self.events {
                    buffers.reset();
                }
            }
            Command::HostBypass {
                slot,
                enabled,
                ramp,
            } => self.host_bypass.set(*slot, *enabled, *ramp),
            Command::Parameters(slot, parameters) => {
                if let Some(cached) = self.parameters.get_mut(*slot) {
                    swap(cached, parameters);
                }
            }
            Command::Changes(batch) => self.changes.take_into(batch),
            Command::ValidateAutomation(targets, failure) => {
                *failure = targets.iter().find_map(|&(slot, id, modulation)| {
                    let change = if modulation {
                        plughost_core::ParameterChange::modulation(id, 0, 0.0)
                    } else {
                        plughost_core::ParameterChange::new(id, 0, 0.0)
                    };
                    self.parameters
                        .get(slot)
                        .ok_or(InputError::Slot)
                        .and_then(|parameters| parameters.get(id))
                        .and_then(|info| info.change_value(&change))
                        .err()
                        .map(|error| (slot, error))
                });
            }
            Command::TakeRamps(targets, taken) => {
                taken.clear();
                taken.extend(targets.iter().map(|&(slot, id)| {
                    audio::takes_ramps(&self.processors, &self.parameters, slot, id)
                }));
            }
            Command::Run(slot, call) => {
                let _call = self.calls.enter(Caller::Processing, *slot);
                crate::events::with_pool(|| call.run());
            }
            Command::Realtime(realtime::Realtime::Install(transport)) => {
                swap(&mut self.realtime, transport);
            }
            // The processing thread runs the worker, which hands the start command back and
            // adopts a resync's generation.
            Command::Realtime(
                realtime::Realtime::Start | realtime::Realtime::Stop | realtime::Realtime::Resync,
            ) => {}
        }
    }
}

/// The processing thread's way to hand a command back to the main thread that waits for it.
pub(crate) struct HandBack {
    sender: SyncSender<Command>,
    /// Ends the main thread's wait, which also handles the messages sent to it.
    #[cfg(windows)]
    answered: Arc<OwnedHandle>,
}

impl HandBack {
    /// Whether the main thread is still there to take `command`.
    pub(crate) fn send(&self, command: Command) -> bool {
        let sent = self.sender.send(command).is_ok();
        #[cfg(windows)]
        crate::events::raise(&self.answered);
        sent
    }
}

/// The main thread sees the processing thread gone.
#[cfg(windows)]
impl Drop for HandBack {
    fn drop(&mut self) {
        crate::events::raise(&self.answered);
    }
}

/// The main thread's way to the processing thread.
pub(crate) struct Processing {
    work: SyncSender<Work>,
    /// The installed ring's doorbell, which wakes a running worker for each command.
    bell: Mutex<Option<Arc<Control>>>,
    /// Commands handed back; the main thread waits for each before it sends the next.
    returned: Mutex<Receiver<Command>>,
    #[cfg(windows)]
    answered: Arc<OwnedHandle>,
    thread: ThreadId,
    observations: Observations,
}

impl Processing {
    /// Starts the processing thread, which answers blocks through `responder`. Blocks go to the
    /// returned sender.
    pub(crate) fn spawn(responder: Responder) -> io::Result<(Arc<Processing>, SyncSender<Work>)> {
        let (work, queue) = mpsc::sync_channel(QUEUE);
        let (sender, returned) = mpsc::sync_channel(1);
        #[cfg(windows)]
        let answered = Arc::new(crate::events::signal()?);
        let handed_back = HandBack {
            sender,
            #[cfg(windows)]
            answered: Arc::clone(&answered),
        };
        let observations = Observations::default();
        let observed = Arc::clone(&observations);
        let thread = thread::Builder::new()
            .name("plughost processing".to_owned())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                crate::locale::enter();
                serve(&queue, &handed_back, &responder, observed);
            })?;
        let processing = Processing {
            work: work.clone(),
            bell: Mutex::new(None),
            returned: Mutex::new(returned),
            #[cfg(windows)]
            answered,
            thread: thread.thread().id(),
            observations,
        };
        Ok((Arc::new(processing), work))
    }

    /// Runs `command` between blocks and returns it with the state it replaced. A helper whose
    /// processing thread is gone cannot go on.
    pub(crate) fn request(&self, command: Command) -> Command {
        let returned = self.returned.lock().unwrap_or_else(PoisonError::into_inner);
        if self.work.send(Work::Command(command)).is_err() {
            crate::lifetime::disconnected();
        }
        self.ring();
        self.answer(&returned)
    }

    /// Waits for the processing thread to hand the command back.
    #[cfg(not(windows))]
    fn answer(&self, returned: &Receiver<Command>) -> Command {
        returned
            .recv()
            .unwrap_or_else(|_| crate::lifetime::disconnected())
    }

    /// Waits for the processing thread to hand the command back, handling meanwhile the
    /// messages other threads send this one, as a plugin may from its processing. A handler
    /// that asked for another command here would wait for itself; the helper's handlers do not,
    /// and a plugin's own handlers do not reach the processing thread.
    #[cfg(windows)]
    fn answer(&self, returned: &Receiver<Command>) -> Command {
        loop {
            match returned.try_recv() {
                Ok(command) => return command,
                Err(mpsc::TryRecvError::Disconnected) => crate::lifetime::disconnected(),
                Err(mpsc::TryRecvError::Empty) => crate::events::wait_sent(&self.answered),
            }
        }
    }

    /// Sets the doorbell that commands ring, which a realtime worker waits on.
    pub(crate) fn set_bell(&self, bell: Option<Arc<Control>>) {
        *self.bell.lock().unwrap_or_else(PoisonError::into_inner) = bell;
    }

    /// Wakes a realtime worker to read the queue, which otherwise it reads only when a callback
    /// submits a quantum.
    fn ring(&self) {
        if let Some(bell) = &*self.bell.lock().unwrap_or_else(PoisonError::into_inner) {
            bell.ring();
        }
    }

    /// Records a slot's timing without waiting, and wakes a realtime worker to take it, so that
    /// observations do not fill the queue while no callback submits. A full queue skips it: the
    /// next idle tick reads the timing again.
    pub(crate) fn observe(&self, slot: usize, timing: PluginTiming) -> bool {
        let Ok(mut observed) = self.observations.try_lock() else {
            return false;
        };
        if observed.get(slot) == Some(&Some(timing)) {
            return true;
        }
        if self.work.try_send(Work::Observe(slot, timing)).is_err() {
            return false;
        }
        changes::publish(&mut observed, slot, timing);
        self.ring();
        true
    }
}

fn serve(
    queue: &Receiver<Work>,
    handed_back: &HandBack,
    responder: &Responder,
    observations: Observations,
) {
    let mut pipeline = Pipeline {
        changes: Changes::new(observations),
        ..Default::default()
    };
    while let Ok(work) = queue.recv() {
        let _audit = plughost_core::audit::processing();
        match work {
            Work::Block {
                context,
                submission,
            } => {
                let processed = crate::events::with_pool(|| {
                    shared::process(&mut pipeline, &context, submission, responder)
                });
                // The connection closed; the reader thread ends the helper.
                if processed.is_err() {
                    return;
                }
            }
            Work::Observe(slot, timing) => pipeline.changes.observe(slot, timing),
            Work::Command(mut command) => {
                pipeline.apply(&mut command);
                let connected = if matches!(command, Command::Realtime(realtime::Realtime::Start)) {
                    realtime::run(&mut pipeline, command, queue, handed_back, responder)
                } else {
                    handed_back.send(command)
                };
                if !connected {
                    return;
                }
            }
        }
    }
}

/// A slot's audio thread for its plugin: the processing thread (see
/// [`plughost_formats::AudioThread`]).
pub(crate) struct AudioThread {
    processing: Arc<Processing>,
    slot: usize,
}

impl AudioThread {
    pub(crate) fn new(processing: &Arc<Processing>, slot: usize) -> Arc<AudioThread> {
        Arc::new(AudioThread {
            processing: Arc::clone(processing),
            slot,
        })
    }
}

impl plughost_formats::AudioThread for AudioThread {
    fn run(&self, call: &mut (dyn FnMut() + Send)) {
        if thread::current().id() == self.processing.thread {
            return call();
        }
        // SAFETY: `request` returns only after the processing thread has run the call.
        let call = unsafe { Call::new(call) };
        self.processing.request(Command::Run(self.slot, call));
    }
}

/// A call the main thread lends the processing thread while it waits for it.
pub(crate) struct Call(*mut (dyn FnMut() + Send + 'static));

// SAFETY: the call itself is `Send`, and its lender waits until it has run.
unsafe impl Send for Call {}

impl Call {
    /// # Safety
    ///
    /// The lender must not use or drop `call` until the processing thread has run it.
    unsafe fn new(call: &mut (dyn FnMut() + Send)) -> Call {
        // SAFETY: only the lifetime changes; the caller keeps `call` alive while it is lent.
        Call(unsafe {
            std::mem::transmute::<*mut (dyn FnMut() + Send + '_), *mut (dyn FnMut() + Send + 'static)>(
                call,
            )
        })
    }

    fn run(&mut self) {
        // SAFETY: the lender waits, so the call is alive and borrowed by no one else.
        unsafe { (*self.0)() }
    }
}
