//! The `block sizes` and `block automation` items: the same input processed in blocks of different
//! sizes, each in a new instance, must come out the same, as a host's varying blocks expect; for
//! `block automation`, with a parameter changing within blocks, which a plugin that splits its
//! blocks at events processes in other pieces.

use plughost::{AutomationEvent, ParameterChange};

use super::items::{Outcome, RATE, editable, edited_value};
use super::session::{
    ItemError, Session, difference, finite, peak, prepare, process_blocks, tones,
};
use crate::errors::{
    AUTOMATION_BLOCK_DEPENDENT, BLOCK_SIZE_DEPENDENT, NO_AUDIO, NON_FINITE, SEQUENCES_NOT_EMPTY,
};

/// The block sizes processed, each over and over: the prepared largest, a small one, and sizes
/// that change at every block, odd and single frames among them, and lengths from 1 to 512, all
/// but the last odd.
const SEQUENCES: [(&str, &[usize]); 4] = [
    ("1024", &[1024]),
    ("64", &[64]),
    ("irregular", &[1, 17, 333, 1024, 5, 128, 999, 2, 640, 31]),
    ("1 to 512", &[1, 3, 7, 13, 37, 113, 257, 512]),
];

/// The largest difference from blocks of 1024, relative to their peak, that float rounding alone
/// makes. A 32-bit float rounds to 2^-24 of a level, and a recursive path amplifies a rounding that
/// differs at a block boundary by up to the sum of its impulse response's magnitudes: 2^12 covers
/// a two-pole resonance at 1 kHz with a pole radius of 0.998 (about 2,400).
pub const BLOCK_ROUNDING: f64 = 1.0 / 4096.0;

/// The frames at which `block automation` changes its parameter, away from the edges of blocks of
/// 1024 and of 64.
const CHANGES: [usize; 2] = [12_345, 34_567];

/// What processing every sequence came to.
enum Comparison {
    /// A sequence failed or output NaN or infinite samples.
    Failed(Outcome),
    /// The latency changed while processing the named sequence, so the outputs do not line up.
    LatencyChanged(&'static str),
    /// Whether every sequence came out within [`BLOCK_ROUNDING`] of blocks of 1024, and the largest
    /// difference of each.
    Compared { within: bool, detail: String },
}

pub fn block_sizes(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.events_only {
        return Ok(Outcome::skipped(NO_AUDIO.to_owned()));
    }
    Ok(match compare(session, &[]) {
        Comparison::Failed(outcome) => outcome,
        Comparison::LatencyChanged(name) => Outcome::passed(format!(
            "processed every block size; the latency changed while processing blocks of {name}, so the outputs are not compared"
        )),
        Comparison::Compared {
            within: true,
            detail,
        } => Outcome::passed(detail),
        Comparison::Compared { detail, .. } => {
            Outcome::warning(format!("{BLOCK_SIZE_DEPENDENT}: {detail}"))
        }
    })
}

/// The block sizes of `block sizes`, with the first parameter a user could edit, continuous ones
/// first, changed twice within blocks. Output that already depends on the block sizes without
/// a change, as `block_size_dependent` says, is left to `block sizes`, so it does not warn twice.
pub fn block_automation(
    session: &mut Session,
    block_size_dependent: bool,
) -> Result<Outcome, ItemError> {
    if session.events_only {
        return Ok(Outcome::skipped(NO_AUDIO.to_owned()));
    }
    if block_size_dependent {
        return Ok(Outcome::skipped(
            "the output depends on the block sizes without a parameter change, as block sizes reports"
                .to_owned(),
        ));
    }
    let chain = session.prepare(RATE)?;
    let Some((parameter, before)) = editable(chain.parameters(0)?).into_iter().next() else {
        return Ok(Outcome::skipped("no automatable parameter".to_owned()));
    };
    let edited = edited_value(&parameter, before);
    let values = [edited, edited_value(&parameter, Some(edited))];
    let automation: Vec<_> = CHANGES
        .iter()
        .zip(values)
        .map(|(&frame, value)| {
            AutomationEvent::new(0, ParameterChange::new(parameter.id, frame, value))
        })
        .collect();
    let title = &parameter.title;
    Ok(match compare(session, &automation) {
        Comparison::Failed(outcome) => outcome,
        Comparison::LatencyChanged(name) => Outcome::passed(format!(
            "changed \"{title}\" within every block size; the latency changed while processing blocks of {name}, so the outputs are not compared"
        )),
        Comparison::Compared {
            within: true,
            detail,
        } => Outcome::passed(format!("changed \"{title}\" within blocks; {detail}")),
        Comparison::Compared { detail, .. } => Outcome::warning(format!(
            "{AUTOMATION_BLOCK_DEPENDENT}: changed \"{title}\"; {detail}"
        )),
    })
}

/// Processes a second of tones, or of an instrument's note, with `automation`, in each of
/// [`SEQUENCES`], and compares the outputs with blocks of 1024.
fn compare(session: &mut Session, automation: &[AutomationEvent]) -> Comparison {
    let (buses, instrument) = (session.buses, session.instrument);
    let frames = RATE as usize;
    let input = tones(buses.0.channels(), RATE, frames);
    let mut outputs = Vec::new();
    let mut latency_changed = None;
    for (name, sizes) in SEQUENCES {
        // A new instance each time: reset is left out, so a fault of its own does not show here.
        let processed = session
            .spawn()
            .map_err(ItemError::from)
            .and_then(|mut chain| {
                prepare(&mut chain, buses, RATE)?;
                let output = process_blocks(
                    &mut chain, buses, instrument, &input, frames, sizes, automation,
                )?;
                let changed = chain
                    .take_changes()?
                    .changes
                    .iter()
                    .any(|change| change.timing.latency_changed);
                Ok((output, changed))
            });
        let (output, changed) = match processed {
            Ok(processed) => processed,
            Err(error) => {
                return Comparison::Failed(Outcome::failed(format!(
                    "blocks of {name}: {}",
                    error.describe()
                )));
            }
        };
        if !finite(&output) {
            return Comparison::Failed(Outcome::failed(format!(
                "{NON_FINITE} in blocks of {name}"
            )));
        }
        if changed {
            latency_changed.get_or_insert(name);
        }
        outputs.push((name, output));
    }
    // The outputs are compared without aligning latency, which holds while it stays.
    if let Some(name) = latency_changed {
        return Comparison::LatencyChanged(name);
    }
    let ((_, reference), others) = outputs.split_first().expect(SEQUENCES_NOT_EMPTY);
    let limit = BLOCK_ROUNDING * peak(reference);
    let differences: Vec<_> = others
        .iter()
        .map(|(name, output)| (name, difference(reference, output)))
        .collect();
    let detail = differences
        .iter()
        .map(|(name, difference)| format!("blocks of {name} {difference:.2e}"))
        .collect::<Vec<_>>()
        .join(", ");
    Comparison::Compared {
        within: differences
            .iter()
            .all(|(_, difference)| *difference <= limit),
        detail: format!("largest difference from blocks of 1024: {detail}"),
    }
}
