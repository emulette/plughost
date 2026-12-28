//! The `compare` item: the checked class and another build of the plugin, as a rule in another
//! format, given the same input from the same state, should report the same latency and give the
//! same output, as an application that loads one format in place of the other expects.

use plughost::{Chain, ParameterInfo, PluginInfo, PluginRef, PluginState, StatePurpose};

use super::items::Outcome;
use super::session::{ItemError, Session, difference, peak, render_input, tones};

/// The largest difference between the outputs, relative to their peak, that float rounding alone
/// makes. A 32-bit float rounds to 2^-24 of a level, and a recursive path amplifies a rounding by
/// up to the sum of its impulse response's magnitudes: 2^12 covers a two-pole resonance at 1 kHz
/// with a pole radius of 0.998 (about 2,400).
const ROUNDING: f64 = 1.0 / 4096.0;

/// Renders a second of tones, or of an instrument's note, through the session's class and through
/// `plugin`, each in a new instance, and compares their latencies and outputs, with the latency
/// removed. Each class takes the state file of `states` that belongs to it; without one for
/// either, both start from their default state and `plugin` takes the values of the session's
/// parameters with the same titles.
pub(super) fn compare(
    session: &mut Session,
    plugin: &PluginRef,
    info: &PluginInfo,
    states: &[PluginState],
) -> Result<Outcome, ItemError> {
    let with = format!(
        "with {} {}",
        crate::json::format_name(plugin.id().format()),
        info.id.class_id()
    );
    if session.events_only {
        return Ok(Outcome::skipped(
            "the plugin makes no audio to check; it is checked by its output events".to_owned(),
        ));
    }
    let mut other = session.of(plugin, info.kind);
    other.load().map_err(compared)?;
    if other.events_only {
        return Ok(Outcome::skipped(format!(
            "{with}: the class compared with makes no audio to compare"
        )));
    }
    let (ours, theirs) = (
        described(session.buses, session.instrument),
        described(other.buses, other.instrument),
    );
    if ours != theirs {
        return Ok(Outcome::warning(format!(
            "the classes take and give different audio: {with}: {ours} against {theirs}"
        )));
    }
    let (buses, instrument) = (session.buses, session.instrument);
    let rate = session.rate();
    let mut reference = session.spawn()?;
    session.prepare_instance(&mut reference, rate)?;
    let compared_chain = other
        .prepare(rate)
        .map_err(|error| ItemError::Compared(Box::new(error)))?;
    let state_of = |plugin: &PluginRef| states.iter().find(|state| state.id() == plugin.id());
    let (our_state, their_state) = (state_of(session.plugin()), state_of(plugin));
    let start = if our_state.is_none() && their_state.is_none() {
        let unmatched = match_parameters(&mut reference, compared_chain)?;
        // A VST3 plugin takes a latency a value changed at its next activation, and a CLAP plugin
        // asks to be activated again, as a host that loaded those values would have it.
        let restart = compared_chain
            .take_changes()
            .map_err(compared)?
            .changes
            .iter()
            .any(|change| change.timing.latency_changed || change.timing.restart_required);
        if restart {
            compared_chain.reprepare().map_err(compared)?;
        }
        if unmatched.is_empty() {
            String::new()
        } else {
            format!(
                "; parameters without one of the same title to take the value of: {}",
                unmatched.join(", ")
            )
        }
    } else {
        if let Some(state) = our_state {
            reference.restore_state(0, state, StatePurpose::Project)?;
        }
        if let Some(state) = their_state {
            compared_chain
                .restore_state(0, state, StatePurpose::Project)
                .map_err(compared)?;
        }
        "; from the state files given".to_owned()
    };
    let latencies = (reference.latency(), compared_chain.latency());
    let frames = rate as usize;
    let input = tones(buses.0.channels(), rate, frames);
    let ours = render_input(&mut reference, &input, frames, instrument)?;
    let theirs = render_input(compared_chain, &input, frames, instrument).map_err(compared)?;
    let (largest, loudest) = (difference(&ours, &theirs), peak(&ours));
    let detail = format!(
        "{with}: latencies {} and {} samples, largest difference {largest:.2e} at a peak of {loudest:.2e}{start}",
        latencies.0, latencies.1
    );
    let mut differences = Vec::new();
    if latencies.0 != latencies.1 {
        differences.push("the classes report different latencies");
    }
    if largest > ROUNDING * loudest {
        differences.push(
            "the outputs differ by more than float rounding amplified by a recursive path can make",
        );
    }
    Ok(if differences.is_empty() {
        Outcome::passed(detail)
    } else {
        Outcome::warning(format!("{}: {detail}", differences.join("; ")))
    })
}

fn compared(error: impl Into<ItemError>) -> ItemError {
    ItemError::Compared(Box::new(error.into()))
}

/// What a class takes and gives, in words.
fn described(buses: (plughost::Layout, plughost::Layout), instrument: bool) -> String {
    if instrument {
        format!("an instrument giving {}", buses.1)
    } else {
        format!("{} in, {} out", buses.0, buses.1)
    }
}

/// Gives each parameter of `compared` the value of the parameter of `reference` with its title, and
/// returns the titles of those, on either side, that have none to match or more than one: the
/// formats name their parameters alike but number them as each likes.
fn match_parameters(reference: &mut Chain, other: &mut Chain) -> Result<Vec<String>, ItemError> {
    let ours = settable(reference.parameters(0)?);
    let theirs = settable(other.parameters(0).map_err(compared)?);
    let titled = |parameters: &[(ParameterInfo, Option<f64>)], title: &str| {
        parameters
            .iter()
            .filter(|(parameter, _)| parameter.title == title)
            .count()
    };
    let mut unmatched = Vec::new();
    for (parameter, value) in &ours {
        let title = &parameter.title;
        let partner = theirs.iter().find(|(other, _)| other.title == *title);
        match (value, partner) {
            (Some(value), Some((partner, current)))
                if titled(&ours, title) == 1 && titled(&theirs, title) == 1 =>
            {
                // Each write is a round trip and may ask for a restart, so equal values stay.
                if *current != Some(*value) {
                    other
                        .set_parameter(0, partner.id, *value)
                        .map_err(compared)?;
                }
            }
            _ => push_once(&mut unmatched, format!("\"{title}\" (checked)")),
        }
    }
    for (parameter, _) in &theirs {
        if titled(&ours, &parameter.title) == 0 {
            push_once(
                &mut unmatched,
                format!("\"{}\" (compared)", parameter.title),
            );
        }
    }
    Ok(unmatched)
}

/// Adds `title` to `titles` unless it is there already, as for two parameters that share it.
fn push_once(titles: &mut Vec<String>, title: String) {
    if !titles.contains(&title) {
        titles.push(title);
    }
}

/// The parameters a user could set, as the values of a session restore them.
fn settable(parameters: Vec<(ParameterInfo, Option<f64>)>) -> Vec<(ParameterInfo, Option<f64>)> {
    parameters
        .into_iter()
        .filter(|(parameter, _)| {
            let flags = &parameter.flags;
            !flags.read_only && !flags.hidden && !flags.bypass && !flags.program_change
        })
        .collect()
}
