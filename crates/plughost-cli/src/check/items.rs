//! The items `plughost check` runs on one class. Each returns what it saw, or the error that
//! ended it.

use plughost::{Events, FailureKind, ParameterInfo, PluginState, ProcessMode, StatePurpose, Tail};

use super::session::{
    ItemError, Session, peak, render_events, render_input, render_output, stream, tones,
};
use crate::report::Status;

pub(super) const RATES: [f64; 6] = [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0];

pub(super) struct Outcome {
    pub status: Status,
    pub detail: String,
}

impl Outcome {
    pub(super) fn passed(detail: String) -> Outcome {
        Outcome {
            status: Status::Passed,
            detail,
        }
    }

    pub(super) fn warning(detail: String) -> Outcome {
        Outcome {
            status: Status::Warning,
            detail,
        }
    }

    pub(super) fn failed(detail: String) -> Outcome {
        Outcome {
            status: Status::Failed,
            detail,
        }
    }

    pub(super) fn skipped(detail: String) -> Outcome {
        Outcome {
            status: Status::Skipped,
            detail,
        }
    }
}

pub(super) fn tail(tail: Tail) -> String {
    match tail {
        Tail::Samples(samples) => format!("{samples} samples"),
        Tail::Infinite => "infinite".to_owned(),
        other => format!("{other:?}"),
    }
}

pub(super) fn load(session: &mut Session) -> Result<Outcome, ItemError> {
    let (input, output) = session.load()?;
    Ok(Outcome::passed(format!(
        "main buses {input:?} in, {output:?} out"
    )))
}

/// Renders a second at `sample_rate`, and has the items after it run at that rate where it is the
/// first the plugin takes, or 48 kHz. Skipped at a rate the plugin refuses: one that takes only some
/// rates works at those, and one that takes none fails the other items.
pub(super) fn process(session: &mut Session, sample_rate: f64) -> Result<Outcome, ItemError> {
    let buses = session.buses;
    let instrument = session.instrument;
    let events_only = session.events_only;
    let chain = match session.prepare(sample_rate) {
        Err(ItemError::Chain(error)) if error.refused_slot().is_some() => {
            return Ok(Outcome::skipped(format!(
                "the plugin refuses this sample rate: {}",
                crate::describe(&error)
            )));
        }
        prepared => prepared?,
    };
    let frames = sample_rate as usize;
    let mut detail = if events_only {
        let events = render_events(chain, frames)?;
        format!(
            "latency {} samples, {} output events for a note{}",
            chain.latency(),
            events.len(),
            first_events(&events)
        )
    } else {
        let input = tones(buses.0.channels(), sample_rate, frames);
        // Rendering fails on NaN or infinite output, so what it returns is finite.
        let output = render_input(chain, &input, frames, instrument)?;
        format!(
            "latency {} samples, tail {}, peak {:.4}",
            chain.latency(),
            tail(chain.tail()),
            peak(&output)
        )
    };
    if session.mode == ProcessMode::Realtime {
        detail.push_str("; prepared for realtime, as the plugin does not run offline");
    }
    Ok(Outcome::passed(detail))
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

/// The reported latency and tail, and a latency change the plugin reports while it processes,
/// which takes effect when the chain is prepared again.
pub(super) fn latency(session: &mut Session) -> Result<Outcome, ItemError> {
    let (buses, instrument) = (session.buses, session.instrument);
    let rate = session.rate();
    let chain = session.prepare(rate)?;
    let reported = chain.latency();
    let reported_tail = tail(chain.tail());
    stream(chain, buses, instrument, rate, 1.0, false)?;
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
pub(super) fn edited_value(parameter: &ParameterInfo, before: Option<f64>) -> f64 {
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
pub(super) fn editable(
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
pub(super) fn state(session: &mut Session, purpose: StatePurpose) -> Result<Outcome, ItemError> {
    let (shape, rate) = (session.shape(), session.rate());
    let chain = session.prepare(rate)?;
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
    session.prepare_instance(&mut baseline, rate)?;
    let unedited_output = render_output(&mut baseline, shape, rate)?;
    drop(baseline);
    for (parameter, before) in candidates {
        let expected = edited_value(&parameter, before);
        let chain = session.prepare(rate)?;
        chain.set_parameter(0, parameter.id, expected)?;
        let state = chain.save_state(0, purpose)?;
        let mut fresh = session.spawn()?;
        fresh.restore_state(0, &state, purpose)?;
        // Some Audio Units list their parameters only once prepared.
        session.prepare_instance(&mut fresh, rate)?;
        let restored = value(&fresh.parameters(0)?, parameter.id);
        if restored.is_some_and(|restored| holds(restored, expected)) {
            return Ok(Outcome::passed(format!(
                "\"{}\" restored at {expected:.3}",
                parameter.title
            )));
        }
        // The controller's value can lag: output that matches the edited instance and differs
        // from the unedited one also shows the edit was restored.
        let restored_output = render_output(&mut fresh, shape, rate)?;
        let chain = session.prepare(rate)?;
        let edited_output = render_output(chain, shape, rate)?;
        if edited_output == restored_output && restored_output != unedited_output {
            return Ok(Outcome::passed(format!(
                "\"{}\" restored: the new instance sounds edited",
                parameter.title
            )));
        }
    }
    Ok(Outcome::failed(
        "no edited parameter was restored".to_owned(),
    ))
}

/// Restores `state`, which an earlier build of the plugin saved, into a new instance, saves that
/// instance's state, and restores it into another, which must be the same: its parameters, or
/// where they differ by more than [`SAVE_ROUNDING`], its output.
pub(super) fn state_file(session: &mut Session, state: &PluginState) -> Result<Outcome, ItemError> {
    let (shape, rate) = (session.shape(), session.rate());
    let mut restored = session.spawn()?;
    if let Err(error) = restored.restore_state(0, state, StatePurpose::Project) {
        return Ok(Outcome::failed(format!(
            "the plugin could not restore the state file: {}",
            crate::describe(&error)
        )));
    }
    session.prepare_instance(&mut restored, rate)?;
    let saved = restored.save_state(0, StatePurpose::Project)?;
    let mut again = session.spawn()?;
    again.restore_state(0, &saved, StatePurpose::Project)?;
    session.prepare_instance(&mut again, rate)?;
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
    let first = render_output(&mut restored, shape, rate)?;
    let second = render_output(&mut again, shape, rate)?;
    let differing = differing.join(", ");
    Ok(if first == second {
        Outcome::passed(format!(
            "restored; {differing} differ after saving and restoring again, the output does not"
        ))
    } else {
        Outcome::failed(format!(
            "the restored state changed when saved and restored again, in its parameters and its output: {differing}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
