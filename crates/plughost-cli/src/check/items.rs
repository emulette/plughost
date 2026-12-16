//! The items `plughost check` runs on one class. Each returns what it saw, or the error that
//! ended it.

use std::time::Instant;

use plughost_core::messages::{SOUND_AFTER_SLEEP, TAIL_WITHOUT_EXTENSION};

use plughost::{
    Chain, Error, Events, FailureKind, ParameterInfo, PluginFormat, PluginState, StatePurpose,
    Support, Tail,
};

use super::session::{
    ItemError, Session, difference, peak, prepare, render_events, render_input, render_output,
    stream, stream_finite, tones,
};
use crate::errors::{
    AUDIO_UNIT_BYPASS, BYPASS_CHANGED, BYPASS_NOT_REPORTED, BYPASS_NOT_RESTORED,
    EVENTS_NOT_DETERMINISTIC, NO_AUDIO, NO_EDIT_RESTORED, NO_NATIVE_BYPASS, NO_PROCESS_STATUS,
    NON_FINITE, NOT_CLEARED, NOT_DETERMINISTIC, PROCESS_STATUS_BROKEN, READ_BACK, STATE_CHANGED,
    STATE_NOT_RESTORED,
};
use crate::report::Status;

pub const RATES: [f64; 6] = [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0];
pub const RATE: f64 = 48_000.0;
/// The rates `rate changes` takes one instance through, in order, up and then down.
pub const RATE_CHANGES: [f64; 3] = [48_000.0, 96_000.0, 44_100.0];
/// The time `rate changes` processes at each rate, in seconds.
const RATE_CHANGE_SECONDS: f64 = 0.25;
/// Output peak after reset that still counts as cleared, -80 dBFS, unless the plugin's idle output
/// is louder. A plugin that keeps its audio through a reset plays on the tones it held, at up to
/// -12 dBFS, 68 dB above this; one that clears it plays its idle output, allowed twice over. With
/// that gap the value does not decide the outcome.
const RESIDUE_LIMIT: f64 = 1e-4;
/// How far the host-bypassed output may be from its input, -120 dBFS. The host copies the input, so
/// it is the same bit for bit; a conversion between sample formats on the way rounds the tones,
/// at most 0.25, by 2^-24 of that (1.5e-8), and this allows about 67 times as much.
const BYPASS_TOLERANCE: f64 = 1e-6;
/// The frames `determinism` renders: a second and 17. An LFO that reset leaves running at a whole
/// number of Hz would come back to its phase after a whole second, and with no latency to add
/// frames, render the same again; 17 shares no factor with 48,000, so after this many frames only
/// a rate that is a multiple of 48 kHz does.
const DETERMINISM_FRAMES: usize = 48_017;

pub struct Outcome {
    pub status: Status,
    pub detail: String,
}

impl Outcome {
    pub fn passed(detail: String) -> Outcome {
        Outcome {
            status: Status::Passed,
            detail,
        }
    }

    pub fn warning(detail: String) -> Outcome {
        Outcome {
            status: Status::Warning,
            detail,
        }
    }

    pub fn failed(detail: String) -> Outcome {
        Outcome {
            status: Status::Failed,
            detail,
        }
    }

    pub fn skipped(detail: String) -> Outcome {
        Outcome {
            status: Status::Skipped,
            detail,
        }
    }
}

pub fn tail(tail: Tail) -> String {
    match tail {
        Tail::Samples(samples) => format!("{samples} samples"),
        Tail::Infinite => "infinite".to_owned(),
        other => format!("{other:?}"),
    }
}

pub fn load(session: &mut Session) -> Result<Outcome, ItemError> {
    let (input, output) = session.load()?;
    Ok(Outcome::passed(format!(
        "main buses {input:?} in, {output:?} out"
    )))
}

pub fn process(session: &mut Session, sample_rate: f64) -> Result<Outcome, ItemError> {
    let buses = session.buses;
    let instrument = session.instrument;
    let events_only = session.events_only;
    let chain = session.prepare(sample_rate)?;
    let frames = sample_rate as usize;
    if events_only {
        let events = render_events(chain, frames)?;
        return Ok(Outcome::passed(format!(
            "latency {} samples, {} output events for a note{}",
            chain.latency(),
            events.len(),
            first_events(&events)
        )));
    }
    let input = tones(buses.0.channels(), sample_rate, frames);
    // Rendering fails on NaN or infinite output, so what it returns is finite.
    let output = render_input(chain, &input, frames, instrument)?;
    Ok(Outcome::passed(format!(
        "latency {} samples, tail {}, peak {:.4}",
        chain.latency(),
        tail(chain.tail()),
        peak(&output)
    )))
}

/// The first output events, as `: at <offset> <bytes>, ...`, or nothing for none.
fn first_events(events: &Events) -> String {
    const SHOWN: usize = 4;
    let shown: Vec<String> = events
        .iter()
        .take(SHOWN)
        .map(|event| match event.data.to_midi() {
            Some([status, first, second]) => {
                format!("at {} {status:02X} {first:02X} {second:02X}", event.offset)
            }
            None => format!("at {} {:?}", event.offset, event.data),
        })
        .collect();
    if shown.is_empty() {
        String::new()
    } else if events.len() > SHOWN {
        format!(": {}, ...", shown.join(", "))
    } else {
        format!(": {}", shown.join(", "))
    }
}

/// Whether a CLAP plugin keeps to the process status it returns: after `CLAP_PROCESS_SLEEP`, its
/// output stays as it was through blocks with no events while its input does not vary, and it
/// returns `CLAP_PROCESS_TAIL` only with the tail extension. The processor watches each block and
/// counts the blocks that break it in diagnostics of their own; this renders a second of sound,
/// as `process` does, and a second of silence after it, and reads those counts.
pub fn process_status(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.format() != PluginFormat::Clap {
        return Ok(Outcome::skipped(NO_PROCESS_STATUS.to_owned()));
    }
    let (buses, instrument, events_only) = (session.buses, session.instrument, session.events_only);
    let chain = session.prepare(RATE)?;
    let _ = chain.take_diagnostics()?;
    let frames = 2 * RATE as usize;
    if events_only {
        render_events(chain, frames)?;
    } else {
        let mut input = tones(buses.0.channels(), RATE, frames);
        for channel in &mut input {
            channel[frames / 2..].fill(0.0);
        }
        render_input(chain, &input, frames, instrument)?;
    }
    let broken: Vec<String> = chain
        .take_diagnostics()?
        .records
        .into_iter()
        .filter(|record| {
            [SOUND_AFTER_SLEEP, TAIL_WITHOUT_EXTENSION]
                .iter()
                .any(|prefix| record.message.starts_with(prefix))
        })
        .map(|record| record.message)
        .collect();
    Ok(if broken.is_empty() {
        Outcome::passed("kept to the process status it returned".to_owned())
    } else {
        Outcome::failed(format!("{PROCESS_STATUS_BROKEN}: {}", broken.join("; ")))
    })
}

/// The reported latency and tail, and a latency change the plugin reports while it processes,
/// which takes effect when the chain is prepared again.
pub fn latency(session: &mut Session) -> Result<Outcome, ItemError> {
    let (buses, instrument) = (session.buses, session.instrument);
    let chain = session.prepare(RATE)?;
    let reported = chain.latency();
    let reported_tail = tail(chain.tail());
    stream(chain, buses, instrument, RATE, 1.0, false)?;
    let changed = chain
        .take_changes()?
        .changes
        .iter()
        .any(|change| change.timing.latency_changed);
    if !changed {
        return Ok(Outcome::passed(format!(
            "latency {reported} samples, tail {reported_tail}, no change while processing"
        )));
    }
    chain.reprepare()?;
    Ok(Outcome::passed(format!(
        "latency {reported} samples, then {} as reported while processing, tail {reported_tail}",
        chain.latency()
    )))
}

/// Whether a plugin goes on through rate changes as an application makes them mid-stream: the
/// chain is prepared at each of [`RATE_CHANGES`] in turn, with no reset or render between, and
/// processes [`RATE_CHANGE_SECONDS`] of tones, or of a note started at each rate, at each. A chain
/// prepares a CLAP plugin, and one that saves no state, again on the same instance, and other
/// plugins on a fresh instance restored from the state before, so for those this checks a restore
/// at each rate. Its
/// output must stay finite. The latency and tail it reports at a rate it changed to should be
/// those a fresh instance reports at that rate; a plugin that keeps those of the rate before
/// warns. A plugin checked by its output events has no audio to check, only its timing.
pub fn rate_changes(session: &mut Session) -> Result<Outcome, ItemError> {
    let (buses, instrument) = (session.buses, session.instrument);
    let mut fresh = Vec::new();
    for &rate in &RATE_CHANGES[1..] {
        session.discard();
        let chain = session.prepare(rate)?;
        fresh.push((rate, chain.latency(), chain.tail()));
    }
    session.discard();
    let mut reported = Vec::new();
    let mut stale = Vec::new();
    for (index, &rate) in RATE_CHANGES.iter().enumerate() {
        let chain = session.prepare(rate)?;
        let timing = (chain.latency(), chain.tail());
        reported.push(format!("{} at {}", timing.0, khz(rate)));
        if let Some(&(_, latency, tail)) = fresh.iter().find(|(fresh, ..)| *fresh == rate)
            && (latency, tail) != timing
        {
            stale.push(format!(
                "at {} after {}: latency {} samples and tail {} where a fresh instance reports {} \
                 and {}",
                khz(rate),
                khz(RATE_CHANGES[index - 1]),
                timing.0,
                self::tail(timing.1),
                latency,
                self::tail(tail),
            ));
        }
        let frames = (rate * RATE_CHANGE_SECONDS) as usize;
        if !stream_finite(chain, buses, instrument, rate, frames)? {
            // Later items take a new instance rather than one whose output broke.
            session.discard();
            return Ok(Outcome::failed(format!(
                "{NON_FINITE} at {}{}",
                khz(rate),
                index
                    .checked_sub(1)
                    .map_or_else(String::new, |before| format!(
                        " after {}",
                        khz(RATE_CHANGES[before])
                    ))
            )));
        }
    }
    let reported = format!("latency {} samples", reported.join(", "));
    if stale.is_empty() {
        Ok(Outcome::passed(reported))
    } else {
        Ok(Outcome::warning(format!(
            "{reported}; {}",
            stale.join("; ")
        )))
    }
}

/// `rate` in kHz, as `96 kHz` or `44.1 kHz`.
fn khz(rate: f64) -> String {
    format!("{} kHz", rate / 1000.0)
}

fn value(parameters: &[(ParameterInfo, Option<f64>)], id: u64) -> Option<f64> {
    parameters
        .iter()
        .find(|(parameter, _)| parameter.id == id)
        .and_then(|(_, value)| *value)
}

/// How far a continuous parameter may read back from the value written: half a step of the
/// coarsest grid a plugin is taken to keep values on, a MIDI controller's 7 bits (127 steps over
/// the range), whose nearest point is at most 1/254 away. A plugin that ignores the write reads
/// back the value before, which [`edited_value`] put a quarter of the range or more away.
const HALF_STEP: f64 = 0.5 / 127.0;

/// How far a parameter may move through a save and a restore: a plugin that keeps its values in
/// `f32` rounds each by half an `f32` ulp, 2^-24 of the value, once as it saves and once as it
/// restores. On a linear range whose upper end is at most twice its width, as one from zero or
/// below is, that moves the normalized value by at most 2 · 2^-24 each time, 2.4e-7 in all, and a
/// logarithmic range moves it less; this allows about four times that.
const SAVE_ROUNDING: f64 = 1e-6;

/// Whether `read` is the value written, on the coarsest grid [`HALF_STEP`] allows.
fn holds(read: f64, written: f64) -> bool {
    (read - written).abs() <= HALF_STEP
}

/// A value away from `before`, on the parameter's steps.
pub fn edited_value(parameter: &ParameterInfo, before: Option<f64>) -> f64 {
    let requested = if before.is_some_and(|before| before > 0.5) {
        0.25
    } else {
        0.75
    };
    match parameter.step_count {
        0 => requested,
        steps => (requested * f64::from(steps)).round() / f64::from(steps),
    }
}

/// Parameters a user could edit, continuous ones first.
pub fn editable(
    parameters: Vec<(ParameterInfo, Option<f64>)>,
) -> Vec<(ParameterInfo, Option<f64>)> {
    let mut editable: Vec<_> = parameters
        .into_iter()
        .filter(|(parameter, _)| {
            let flags = &parameter.flags;
            flags.automatable
                && !flags.read_only
                && !flags.hidden
                && !flags.bypass
                && !flags.program_change
        })
        .collect();
    editable.sort_by_key(|(parameter, _)| parameter.step_count != 0);
    editable
}

/// Edits a parameter, saves the state for `purpose`, and restores it into a new instance, which
/// must have the edit: its value, or its output where the controller's value lags. A plugin may
/// keep any of its parameters in its state and not others, so it edits each parameter a user could
/// edit in turn until one is restored, and fails only a plugin that restores none. It edits one at
/// a time because an edit can move other parameters, as a macro or a linked control does.
pub fn state(session: &mut Session, purpose: StatePurpose) -> Result<Outcome, ItemError> {
    let (buses, shape) = (session.buses, session.shape());
    let chain = session.prepare(RATE)?;
    let unedited = match chain.save_state(0, purpose) {
        Err(error) if error.kind() == FailureKind::Unsupported => {
            return Ok(Outcome::skipped(crate::describe(&error)));
        }
        result => result?,
    };
    let candidates = editable(chain.parameters(0)?);
    let mut baseline = session.spawn()?;
    baseline.restore_state(0, &unedited, purpose)?;
    if candidates.is_empty() {
        return Ok(Outcome::passed(
            "saved and restored; no editable parameter".to_owned(),
        ));
    }
    prepare(&mut baseline, buses, RATE)?;
    let unedited_output = render_output(&mut baseline, shape, RATE)?;
    drop(baseline);
    for (parameter, before) in candidates {
        let expected = edited_value(&parameter, before);
        let chain = session.prepare(RATE)?;
        chain.set_parameter(0, parameter.id, expected)?;
        let state = chain.save_state(0, purpose)?;
        let mut fresh = session.spawn()?;
        fresh.restore_state(0, &state, purpose)?;
        // Some Audio Units list their parameters only once prepared.
        prepare(&mut fresh, buses, RATE)?;
        let restored = value(&fresh.parameters(0)?, parameter.id);
        if restored.is_some_and(|restored| holds(restored, expected)) {
            return Ok(Outcome::passed(format!(
                "\"{}\" restored at {expected:.3}",
                parameter.title
            )));
        }
        // The controller's value can lag: output that matches the edited instance and differs
        // from the unedited one also shows the edit was restored.
        let restored_output = render_output(&mut fresh, shape, RATE)?;
        let chain = session.prepare(RATE)?;
        let edited_output = render_output(chain, shape, RATE)?;
        if edited_output == restored_output && restored_output != unedited_output {
            return Ok(Outcome::passed(format!(
                "\"{}\" restored: the new instance sounds edited",
                parameter.title
            )));
        }
    }
    Ok(Outcome::failed(NO_EDIT_RESTORED.to_owned()))
}

/// Restores `state`, which an earlier build of the plugin saved, into a new instance, saves that
/// instance's state, and restores it into another, which must be the same: its parameters, or
/// where they differ by more than [`SAVE_ROUNDING`], its output.
pub fn state_file(session: &mut Session, state: &PluginState) -> Result<Outcome, ItemError> {
    let (buses, shape) = (session.buses, session.shape());
    let mut restored = session.spawn()?;
    if let Err(error) = restored.restore_state(0, state, StatePurpose::Project) {
        return Ok(Outcome::failed(format!(
            "{STATE_NOT_RESTORED}: {}",
            crate::describe(&error)
        )));
    }
    prepare(&mut restored, buses, RATE)?;
    let saved = restored.save_state(0, StatePurpose::Project)?;
    let mut again = session.spawn()?;
    again.restore_state(0, &saved, StatePurpose::Project)?;
    prepare(&mut again, buses, RATE)?;
    let values = again.parameters(0)?;
    let parameters: Vec<_> = restored
        .parameters(0)?
        .into_iter()
        .filter(|(parameter, _)| !parameter.flags.read_only)
        .collect();
    let differing: Vec<String> = parameters
        .iter()
        .filter(
            |(parameter, first)| match (*first, value(&values, parameter.id)) {
                (Some(first), Some(second)) => (first - second).abs() > SAVE_ROUNDING,
                (first, second) => first.is_some() != second.is_some(),
            },
        )
        .map(|(parameter, _)| format!("\"{}\"", parameter.title))
        .collect();
    if differing.is_empty() {
        return Ok(Outcome::passed(format!(
            "restored; {} parameters the same after saving and restoring again",
            parameters.len()
        )));
    }
    let first = render_output(&mut restored, shape, RATE)?;
    let second = render_output(&mut again, shape, RATE)?;
    let differing = differing.join(", ");
    Ok(if first == second {
        Outcome::passed(format!(
            "restored; {differing} differ after saving and restoring again, the output does not"
        ))
    } else {
        Outcome::failed(format!("{STATE_CHANGED}: {differing}"))
    })
}

/// Reset clears the audio the plugin holds, down to its own output for silence.
pub fn reset(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.events_only {
        return Ok(Outcome::skipped(NO_AUDIO.to_owned()));
    }
    let (buses, instrument) = (session.buses, session.instrument);
    // Some plugins make sound of their own with no input (analog noise emulation); a fresh
    // instance's output for silence is the floor reset is judged against, where one an earlier
    // item played may still sound. The blocks are not aligned for latency, so audio a delay line
    // holds shows.
    session.discard();
    let chain = session.prepare(RATE)?;
    let idle = stream(chain, buses, instrument, RATE, 0.5, true)?;
    stream(chain, buses, instrument, RATE, 1.0, false)?;
    let start = Instant::now();
    chain.reset()?;
    let milliseconds = start.elapsed().as_secs_f64() * 1000.0;
    let residue = stream(chain, buses, instrument, RATE, 0.5, true)?;
    let detail = format!("reset {milliseconds:.0} ms, residue {residue:.2e}, idle {idle:.2e}");
    Ok(if residue <= RESIDUE_LIMIT.max(2.0 * idle) {
        Outcome::passed(detail)
    } else {
        Outcome::failed(format!("{NOT_CLEARED}: {detail}"))
    })
}

/// The same second of tones, or of the instrument's note, rendered twice, each after a reset,
/// comes out the same in every bit. Each format's reset starts processing over, so output that
/// changes from one render to the next comes from unseeded random numbers, the clock, or state
/// such as an LFO's phase that reset leaves running. The render removes the latency and renders
/// no tail, so both outputs are as long as the input. A plugin checked by its events is judged by
/// the events it outputs for a note, which no latency moves. A reset that failed, as
/// `reset_failed` says, is left to `reset`, so it does not fail twice.
pub fn determinism(session: &mut Session, reset_failed: bool) -> Result<Outcome, ItemError> {
    if reset_failed {
        return Ok(Outcome::skipped(
            "reset failed, as the reset item reports".to_owned(),
        ));
    }
    let (buses, instrument) = (session.buses, session.instrument);
    let events_only = session.events_only;
    let chain = session.prepare(RATE)?;
    let frames = DETERMINISM_FRAMES;
    if events_only {
        let mut renders = Vec::new();
        for _ in 0..3 {
            chain.reset()?;
            renders.push(render_events(chain, frames)?);
        }
        let (first, second) = (&renders[1], &renders[2]);
        return Ok(if first == second {
            Outcome::passed(format!(
                "two renders after a reset output the same {} events",
                first.len()
            ))
        } else {
            Outcome::warning(format!(
                "{EVENTS_NOT_DETERMINISTIC}: {} events{}, then {} events{}",
                first.len(),
                first_events(first),
                second.len(),
                first_events(second)
            ))
        });
    }
    let input = tones(buses.0.channels(), RATE, frames);
    // The first render after preparing is the first audio since the plugin was activated and
    // started processing, which a plugin may fade in from; it is left out, so both compared
    // renders start from a reset alone.
    let mut renders = Vec::new();
    for _ in 0..3 {
        // A VST3 or Audio Unit reset also applies a latency the plugin announced while
        // processing, which the render removes. A CLAP plugin changes its latency only as it is
        // prepared again, so it asks for a restart, which fails the render.
        chain.reset()?;
        renders.push(render_input(chain, &input, frames, instrument)?);
    }
    renders.remove(0);
    let (first, second) = (&renders[0], &renders[1]);
    let differing: Vec<usize> = first
        .iter()
        .zip(second)
        .flat_map(|(a, b)| {
            a.iter()
                .zip(b)
                .enumerate()
                .filter(|(_, (a, b))| a.to_bits() != b.to_bits())
                .map(|(frame, _)| frame)
        })
        .collect();
    let samples: usize = first.iter().map(Vec::len).sum();
    let Some(&earliest) = differing.iter().min() else {
        return Ok(Outcome::passed(format!(
            "two renders after a reset are the same in all {samples} samples"
        )));
    };
    Ok(Outcome::warning(format!(
        "{NOT_DETERMINISTIC}: {} of {samples} samples differ, the first at frame {earliest}, by up to {:.2e}",
        differing.len(),
        difference(first, second)
    )))
}

/// With the host bypass on, the main output is the main input delayed by the latency, which a
/// render removes.
pub fn host_bypass(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.events_only {
        return Ok(Outcome::skipped(NO_AUDIO.to_owned()));
    }
    if session.instrument {
        return Ok(Outcome::skipped(
            "instruments have no main input".to_owned(),
        ));
    }
    let (input_layout, output_layout) = session.buses;
    let chain = session.prepare(RATE)?;
    chain.set_host_bypass(0, true)?;
    let frames = RATE as usize / 2;
    let input = tones(input_layout.channels(), RATE, frames);
    let output = render_input(chain, &input, frames, false)?;
    chain.set_host_bypass(0, false)?;
    if input_layout.channels() != output_layout.channels() {
        return Ok(Outcome::passed(format!(
            "processed {input_layout:?} into {output_layout:?}; output not compared"
        )));
    }
    let difference = difference(&output, &input);
    let detail = format!("largest difference from the input {difference:.2e}");
    Ok(if difference <= BYPASS_TOLERANCE {
        Outcome::passed(detail)
    } else {
        Outcome::failed(format!("{BYPASS_CHANGED}: {detail}"))
    })
}

/// Turns the plugin's own bypass on, saves its project state, and restores it into a new
/// instance, which must be bypassed: a session saved with a bypassed plugin opens with it
/// bypassed. Instruments and effects alike; a plugin without a bypass of its own is skipped, and
/// so is an Audio Unit, whose state does not hold its bypass. The VST3 validator tests the same,
/// but only where a project runs it; `check` runs on its own, and a session that opens with a
/// bypassed plugin playing is wrong in every host.
pub fn bypass_persistence(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.format() == PluginFormat::AudioUnit {
        return Ok(Outcome::skipped(AUDIO_UNIT_BYPASS.to_owned()));
    }
    let chain = session.prepare(RATE)?;
    let loaded = chain.bypass(0)?;
    if loaded.support == Support::Unsupported {
        return Ok(Outcome::skipped(NO_NATIVE_BYPASS.to_owned()));
    }
    // The items after this one play the plugin bypassed as it loaded.
    let loaded = loaded.enabled == Some(true);
    chain.set_bypass(0, true)?;
    let saved = match chain.save_state(0, StatePurpose::Project) {
        Err(error) if error.kind() == FailureKind::Unsupported => {
            chain.set_bypass(0, loaded)?;
            return Ok(Outcome::skipped(crate::describe(&error)));
        }
        result => result?,
    };
    chain.set_bypass(0, loaded)?;
    let mut fresh = session.spawn()?;
    fresh.restore_state(0, &saved, StatePurpose::Project)?;
    Ok(match fresh.bypass(0)?.enabled {
        Some(true) => Outcome::passed("bypassed after saving and restoring".to_owned()),
        Some(false) => Outcome::failed(BYPASS_NOT_RESTORED.to_owned()),
        None => Outcome::failed(BYPASS_NOT_REPORTED.to_owned()),
    })
}

/// Writes every automatable parameter, one at a time, and reads each back.
pub fn parameters(session: &mut Session) -> Result<Outcome, ItemError> {
    let chain = session.prepare(RATE)?;
    // A host may change an automatable parameter at any time; others, such as one that changes
    // the ranges of others, may take a value only while the plugin is inactive.
    let writable = editable(chain.parameters(0)?);
    if writable.is_empty() {
        return Ok(Outcome::skipped("no automatable parameter".to_owned()));
    }
    let mut differing = Vec::new();
    for (parameter, before) in &writable {
        if let Some(difference) = write_and_read(chain, parameter, *before)? {
            differing.push(format!("\"{}\" {difference}", parameter.title));
        }
    }
    Ok(if differing.is_empty() {
        Outcome::passed(format!(
            "{} parameters written and read back",
            writable.len()
        ))
    } else {
        Outcome::failed(format!("{READ_BACK}: {}", differing.join("; ")))
    })
}

/// Writes a value away from `before` and reads it back: how the read differs, or `None` when it
/// holds. A stepped parameter is written on a step whose text differs from the current value's
/// and read back by its text, because a plugin may show several steps as one value (choices
/// fewer than the steps around them, all past the last read as the last); comparing values would
/// fail such a plugin, and comparing texts of a step that already shows would pass a plugin that
/// ignores the write.
fn write_and_read(
    chain: &mut Chain,
    parameter: &ParameterInfo,
    before: Option<f64>,
) -> Result<Option<String>, ItemError> {
    let id = parameter.id;
    if parameter.step_count != 0 {
        let current = match before {
            Some(before) => text(chain, id, before)?,
            None => None,
        };
        if let Some(current) = current {
            let steps = f64::from(parameter.step_count);
            let edited = edited_value(parameter, before);
            // The edited step, then the ends: a plugin whose text tells none of them from the
            // current value has text that cannot tell a write, so its value is compared instead.
            for written in [edited, 0.0, 1.0] {
                let Some(written_text) = text(chain, id, written)? else {
                    break;
                };
                if written_text == current {
                    continue;
                }
                chain.set_parameter(0, id, written)?;
                let read = chain.parameter_value(0, id)?;
                let read_text = match read {
                    Some(read) => text(chain, id, read)?,
                    None => None,
                };
                return Ok((read_text.as_ref() != Some(&written_text)).then(|| {
                    format!(
                        "wrote step {} (\"{written_text}\"), read {read:.3?} ({read_text:?})",
                        (written * steps).round()
                    )
                }));
            }
        }
    }
    let written = edited_value(parameter, before);
    chain.set_parameter(0, id, written)?;
    let read = chain.parameter_value(0, id)?;
    Ok((!read.is_some_and(|read| holds(read, written)))
        .then(|| format!("wrote {written:.3}, read {read:.3?}")))
}

/// The plugin's text for `value`, or `None` when it gives none.
fn text(chain: &mut Chain, id: u64, value: f64) -> Result<Option<String>, ItemError> {
    match chain.parameter_text(0, id, value) {
        Ok(text) => Ok(Some(text)),
        Err(Error::Operation { .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::holds;

    #[test]
    fn a_read_holds_on_a_7_bit_grid_and_not_after_a_wrong_conversion() {
        for written in [0.25, 0.75] {
            assert!(holds((written * 127.0_f64).round() / 127.0, written));
            assert!(holds(written, written));
        }
        // Ignoring the write reads back the value before.
        assert!(!holds(0.2, 0.75));
        // A wrong conversion reads back another value nearer the write than the value before.
        assert!(!holds(0.5625, 0.75));
    }
}
