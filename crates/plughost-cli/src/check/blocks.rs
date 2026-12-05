//! The `block sizes` item: the same input processed in blocks of different sizes, each in a new
//! instance, must come out the same, as a host's varying blocks expect.

use super::items::{BYPASS_TOLERANCE, Outcome, RATE};
use super::session::{ItemError, Session, difference, finite, prepare, process_blocks, tones};
use crate::errors::{BLOCK_SIZE_DEPENDENT, NON_FINITE};

/// The block sizes processed, each over and over: the prepared largest, a small one, and sizes
/// that change at every block, odd and single frames among them.
const SEQUENCES: [(&str, &[usize]); 3] = [
    ("1024", &[1024]),
    ("64", &[64]),
    ("irregular", &[1, 17, 333, 1024, 5, 128, 999, 2, 640, 31]),
];

pub fn block_sizes(session: &mut Session) -> Result<Outcome, ItemError> {
    let (buses, instrument) = (session.buses, session.instrument);
    let frames = RATE as usize;
    let input = tones(buses.0.channels(), RATE, frames);
    let mut outputs = Vec::new();
    for (name, sizes) in SEQUENCES {
        // A new instance each time: reset is left out, so a fault of its own does not show here.
        let mut chain = session.spawn()?;
        prepare(&mut chain, buses, RATE)?;
        let output = process_blocks(&mut chain, buses, instrument, &input, frames, sizes)?;
        if !finite(&output) {
            return Ok(Outcome::failed(format!("{NON_FINITE} in blocks of {name}")));
        }
        // The outputs are compared without aligning latency, which holds while it stays.
        if chain
            .take_changes()?
            .changes
            .iter()
            .any(|change| change.timing.latency_changed)
        {
            return Ok(Outcome::passed(format!(
                "the latency changed while processing blocks of {name}; outputs not compared"
            )));
        }
        outputs.push((name, output));
    }
    let ((_, reference), others) = outputs.split_first().expect("SEQUENCES is not empty");
    let differences: Vec<_> = others
        .iter()
        .map(|(name, output)| (name, difference(reference, output)))
        .collect();
    let detail = differences
        .iter()
        .map(|(name, difference)| format!("blocks of {name} {difference:.2e}"))
        .collect::<Vec<_>>()
        .join(", ");
    let detail = format!("largest difference from blocks of 1024: {detail}");
    Ok(
        if differences
            .iter()
            .all(|(_, difference)| *difference <= BYPASS_TOLERANCE)
        {
            Outcome::passed(detail)
        } else {
            Outcome::warning(format!("{BLOCK_SIZE_DEPENDENT}: {detail}"))
        },
    )
}
