//! The `output` item: output that harms speakers and ears, beyond the NaN and infinite samples a
//! render refuses: a peak far above full scale, a DC offset, and output that goes on after the
//! reported tail.

use plughost::{Event, Events, RenderOptions, Tail, TailPolicy, render};

use plughost_core::internal::SILENCE;

use super::items::{Outcome, RATE, tail};
use super::session::{BLOCK, ItemError, Session, finite, peak, prepare, process_blocks, tones};
use crate::errors::{DC_OFFSET, ENDLESS_OUTPUT, NO_AUDIO, NON_FINITE, TOO_LOUD};

/// The peak that fails, +24 dBFS: 36 dB above the tones' -12 dBFS, more gain than a plugin gives
/// on purpose, so what reaches it is unstable or applies a wrong gain. It stays a level rather than
/// a check that the output is finite, which a render already makes, to catch those before they
/// overflow.
const LOUDEST: f64 = 15.848_931_924_611_133;
/// The mean of a channel's output that counts as a DC offset, -40 dBFS. The tones hold whole
/// periods in their second, so their mean is 0, and a plugin without an offset moves its output's
/// mean only by the transients where they start and end, far below this; an offset of 1% of full
/// scale is one a speaker carries.
const DC_LIMIT: f64 = 0.01;
/// The longest reported tail rendered; output after a longer one is not looked at.
const MAX_TAIL_SECONDS: f64 = 10.0;
/// The silence processed after the reported tail.
const AFTER_TAIL_SECONDS: f64 = 1.0;
/// How far below the output's peak a reported tail ends, 60 dB: the decay of a reverb's RT60, the
/// longest that plugins report a tail by. A decay is at its loudest where the tail ends, so the
/// second after it stays below this, and never below -96 dBFS, rendering's silence.
const TAIL_DECAY: f64 = 1e-3;

fn dbfs(level: f64) -> f64 {
    20.0 * level.log10()
}

pub fn output(session: &mut Session) -> Result<Outcome, ItemError> {
    if session.events_only {
        return Ok(Outcome::skipped(NO_AUDIO.to_owned()));
    }
    let (buses, instrument) = (session.buses, session.instrument);
    // A new instance, so audio an earlier item left in it is not taken for output of its own.
    let mut chain = session.spawn()?;
    prepare(&mut chain, buses, RATE)?;
    let reported = chain.tail();
    let rendered_tail = match reported {
        Tail::Samples(samples) if f64::from(samples) / RATE <= MAX_TAIL_SECONDS => {
            Some(f64::from(samples) / RATE)
        }
        _ => None,
    };
    let frames = RATE as usize;
    let input = tones(buses.0.channels(), RATE, frames);
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let notes = if instrument {
        Events::from_iter([
            Event::note_on(0, 0, 60, 100),
            Event::note_off(frames / 2, 0, 60, 0),
        ])
    } else {
        Events::new()
    };
    let options = RenderOptions::new(TailPolicy::Reported, rendered_tail.unwrap_or(0.0));
    // Rendering fails on NaN or infinite output, so what it returns is finite.
    let output = render(&mut chain, &inputs, frames, &notes, &options)?.channels;
    let loudest = peak(&output);
    if loudest >= LOUDEST {
        return Ok(Outcome::failed(format!(
            "{TOO_LOUD}: peak {loudest:.1} ({:+.1} dBFS)",
            dbfs(loudest)
        )));
    }
    let offsets: Vec<f64> = output
        .iter()
        .map(|channel| {
            channel.iter().map(|sample| f64::from(*sample)).sum::<f64>() / channel.len() as f64
        })
        .collect();
    let largest_offset = offsets
        .iter()
        .map(|offset| offset.abs())
        .fold(0.0, f64::max);
    let mut details = vec![format!(
        "peak {:+.1} dBFS, largest channel mean {largest_offset:.2e}",
        dbfs(loudest)
    )];
    let mut warnings = Vec::new();
    if largest_offset >= DC_LIMIT {
        let offsets: Vec<_> = offsets
            .iter()
            .map(|offset| format!("{offset:+.3}"))
            .collect();
        warnings.push(format!("{DC_OFFSET}: channel means {}", offsets.join(", ")));
    }
    match rendered_tail {
        Some(_) => {
            let frames = (RATE * AFTER_TAIL_SECONDS) as usize;
            let silence = vec![vec![0.0; frames]; buses.0.channels()];
            let output = process_blocks(&mut chain, buses, false, &silence, frames, &[BLOCK], &[])?;
            if !finite(&output) {
                return Ok(Outcome::failed(format!("{NON_FINITE} after its tail")));
            }
            let after = peak(&output);
            if after >= LOUDEST {
                return Ok(Outcome::failed(format!(
                    "{TOO_LOUD} after its tail: peak {after:.1} ({:+.1} dBFS)",
                    dbfs(after)
                )));
            }
            if after > (TAIL_DECAY * loudest).max(SILENCE) {
                warnings.push(format!(
                    "{ENDLESS_OUTPUT}: peak {after:.2e} in the {AFTER_TAIL_SECONDS} s of silence after its tail of {}",
                    tail(reported)
                ));
            } else {
                details.push(format!("silent after its tail of {}", tail(reported)));
            }
        }
        None => details.push(format!(
            "tail {}; output after it not looked at",
            tail(reported)
        )),
    }
    Ok(if warnings.is_empty() {
        Outcome::passed(details.join(", "))
    } else {
        Outcome::warning(warnings.join("; "))
    })
}
