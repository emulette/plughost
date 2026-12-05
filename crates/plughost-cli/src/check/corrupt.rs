//! The `corrupt state` item: a session file can break, and the plugin must refuse or survive the
//! state it holds, not take the application down. The payload is broken, not the serialized
//! state, which plughost itself would refuse before the plugin saw it.

#[cfg(target_os = "macos")]
use plughost::PluginFormat;
use plughost::{FailureKind, PluginInfo, PluginState, StatePurpose};

use super::items::{Outcome, RATE};
use super::session::{BLOCK, ItemError, Session, finite, prepare, process_blocks, tones};
use crate::errors::{CORRUPT_STATE, NON_FINITE};

/// The seed of the bytes flipped, so a failure can be reproduced.
const SEED: u64 = 0x2545_f491_4f6c_dd1d;

/// The ways a payload is broken.
#[derive(Clone, Copy)]
enum Break {
    Empty,
    Halved,
    Flipped,
}

impl Break {
    const ALL: [Break; 3] = [Break::Empty, Break::Halved, Break::Flipped];

    fn name(self) -> String {
        match self {
            Break::Empty => "emptied".to_owned(),
            Break::Halved => "cut in half".to_owned(),
            Break::Flipped => format!("with bytes flipped (seed {SEED:#x})"),
        }
    }

    fn apply(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Break::Empty => Vec::new(),
            Break::Halved => bytes[..bytes.len() / 2].to_vec(),
            Break::Flipped => flipped(bytes),
        }
    }
}

/// `bytes` with one in sixteen of them, and at least one, flipped at places drawn from [`SEED`].
fn flipped(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    if bytes.is_empty() {
        return bytes;
    }
    let mut state = SEED;
    for _ in 0..(bytes.len() / 16).max(1) {
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let index = (state % bytes.len() as u64) as usize;
        bytes[index] ^= 0xff;
    }
    bytes
}

/// The broken states to restore, each named for its report.
fn broken_states(info: &PluginInfo, state: &PluginState) -> Vec<(String, PluginState)> {
    let mut broken = Vec::new();
    for way in Break::ALL {
        #[cfg(target_os = "macos")]
        if info.id.format() == PluginFormat::AudioUnit {
            // An Audio Unit's payload is a property list a broken one would not even decode
            // from: the data values in it are broken instead.
            if let Some(component) = audio_unit::broken(state.component(), way)
                && component != state.component()
            {
                broken.push((
                    format!("property list data {}", way.name()),
                    PluginState::new(info, component, None),
                ));
            }
            continue;
        }
        let component = way.apply(state.component());
        if component != state.component() {
            broken.push((
                format!("component state {}", way.name()),
                PluginState::new(info, component, state.controller().map(<[u8]>::to_vec)),
            ));
        }
        if let Some(controller) = state.controller() {
            let broken_controller = way.apply(controller);
            // An empty controller state never reaches a VST3 controller, which plughost does not
            // pass on.
            if broken_controller != controller && !broken_controller.is_empty() {
                broken.push((
                    format!("controller state {}", way.name()),
                    PluginState::new(info, state.component().to_vec(), Some(broken_controller)),
                ));
            }
        }
    }
    broken
}

pub fn corrupt_state(session: &mut Session, info: &PluginInfo) -> Result<Outcome, ItemError> {
    let (buses, instrument) = (session.buses, session.instrument);
    let chain = session.prepare(RATE)?;
    let state = match chain.save_state(0, StatePurpose::Project) {
        Err(error) if error.kind() == FailureKind::Unsupported => {
            return Ok(Outcome::skipped(crate::describe(&error)));
        }
        result => result?,
    };
    let broken = broken_states(info, &state);
    if broken.is_empty() {
        return Ok(Outcome::skipped(
            "the saved state holds nothing to break".to_owned(),
        ));
    }
    let frames = RATE as usize / 2;
    let input = tones(buses.0.channels(), RATE, frames);
    let (mut refused, mut restored) = (0, 0);
    for (name, state) in &broken {
        let mut fresh = session.spawn()?;
        // An error the plugin returns, restoring the state or preparing or processing after it,
        // refuses the state; a crash or hang fails, naming the state so it can be reproduced.
        let processed = fresh
            .restore_state(0, state, StatePurpose::Project)
            .map_err(ItemError::from)
            .and_then(|()| prepare(&mut fresh, buses, RATE))
            .and_then(|()| {
                process_blocks(&mut fresh, buses, instrument, &input, frames, &[BLOCK])
                    .map_err(ItemError::from)
            });
        match processed {
            Ok(output) if finite(&output) => restored += 1,
            Ok(_) => {
                return Ok(Outcome::failed(format!(
                    "{NON_FINITE} after restoring the {name}"
                )));
            }
            Err(ItemError::Chain(error))
                if matches!(error.kind(), FailureKind::Crashed | FailureKind::TimedOut) =>
            {
                return Ok(Outcome::failed(format!(
                    "{CORRUPT_STATE} ({name}): {}",
                    crate::describe(&error)
                )));
            }
            Err(_) => refused += 1,
        }
    }
    Ok(Outcome::passed(format!(
        "{} broken states: {refused} refused, {restored} restored and processed",
        broken.len()
    )))
}

#[cfg(target_os = "macos")]
mod audio_unit {
    //! Breaking the data values of an Audio Unit's property list state.

    use std::io::Cursor;

    use plist::Value;

    use super::Break;

    /// The property list with each data value in it broken `way`, or `None` when it does not
    /// decode or holds no data.
    pub fn broken(payload: &[u8], way: Break) -> Option<Vec<u8>> {
        let mut value = Value::from_reader(Cursor::new(payload)).ok()?;
        if !break_data(&mut value, way) {
            return None;
        }
        let mut bytes = Vec::new();
        value.to_writer_binary(&mut bytes).ok()?;
        Some(bytes)
    }

    /// Breaks every data value in `value`, and tells whether there was one.
    fn break_data(value: &mut Value, way: Break) -> bool {
        match value {
            Value::Data(data) => {
                *data = way.apply(data);
                true
            }
            Value::Dictionary(dictionary) => break_all(dictionary.values_mut(), way),
            Value::Array(array) => break_all(array.iter_mut(), way),
            _ => false,
        }
    }

    /// Breaks every data value among `values`, not only the first, and tells whether there was
    /// one.
    fn break_all<'a>(values: impl Iterator<Item = &'a mut Value>, way: Break) -> bool {
        let mut found = false;
        for value in values {
            found |= break_data(value, way);
        }
        found
    }
}
