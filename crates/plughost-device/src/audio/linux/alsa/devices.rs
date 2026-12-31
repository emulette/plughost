//! The PCMs that are listed: the default one, and those of the sound cards.

use alsa::card::Card;
use alsa::ctl::{Ctl, DeviceIter};
use alsa::device_name::HintIter;
use alsa::{Direction as Way, card};

use super::pcm::probe;
use super::{DEFAULT, Quiet};
use crate::AudioError;
use crate::audio::Direction;
use crate::audio::device::{DeviceId, DeviceInfo};

/// The channels and the rate of one direction.
type Runs = (usize, f64);

/// The devices of the system, none where it has no sound.
pub(in crate::audio::linux) fn devices() -> Vec<DeviceInfo> {
    let mut devices = Vec::from_iter(default());
    devices.extend(cards(None));
    devices
}

/// The devices of the sound cards, or the one of them that has the ID `only`, each opened by itself.
pub(in crate::audio::linux) fn cards(only: Option<&str>) -> Vec<DeviceInfo> {
    let _quiet = Quiet::new();
    let mut devices = Vec::new();
    // A card that leaves while it is read is left out.
    for card in card::Iter::new().map_while(Result::ok) {
        let _ = add(&card, only, &mut devices);
    }
    devices
}

pub(in crate::audio::linux) fn default() -> Option<DeviceInfo> {
    let _quiet = Quiet::new();
    let named = || {
        let hints = HintIter::new(None, c"pcm").ok()?;
        let hint = hints
            .into_iter()
            .find(|hint| hint.name.as_deref() == Some(DEFAULT))?;
        Some(hint.desc?.lines().next()?.to_owned())
    };
    let [input, output] =
        [Direction::Input, Direction::Output].map(|direction| runs(DEFAULT, direction).ok());
    let device = info(DEFAULT.to_owned(), String::new(), input, output)?;
    Some(DeviceInfo {
        name: named().unwrap_or_else(|| "Default ALSA device".to_owned()),
        default_input: input.is_some(),
        default_output: output.is_some(),
        ..device
    })
}

/// Adds the PCM devices of `card`, or the one that has the ID `only`, to `devices`.
fn add(card: &Card, only: Option<&str>, devices: &mut Vec<DeviceInfo>) -> alsa::Result<()> {
    let control = Ctl::from_card(card, true)?;
    let about = control.card_info()?;
    let (card_id, card_name) = (about.get_id()?, about.get_name()?);
    for number in DeviceIter::new(&control).filter_map(|number| u32::try_from(number).ok()) {
        let id = format!("hw:CARD={card_id},DEV={number}");
        if only.is_some_and(|only| only != id) {
            continue;
        }
        let mut name = None;
        let [input, output] = [
            (Direction::Input, Way::Capture, 'c'),
            (Direction::Output, Way::Playback, 'p'),
        ]
        .map(|(direction, way, letter)| {
            // Fails for a direction the device does not have.
            let about = control.pcm_info(number, 0, way).ok()?;
            name = name.take().or(about.get_name().ok().map(str::to_owned));
            match runs(&id, direction) {
                Err(AudioError::Busy) => {
                    let card = card.get_index();
                    let setup =
                        format!("/proc/asound/card{card}/pcm{number}{letter}/sub0/hw_params");
                    installed(&std::fs::read_to_string(setup).ok()?)
                }
                runs => runs.ok(),
            }
        });
        let name = format!("{card_name}, {}", name.unwrap_or_default());
        devices.extend(info(id, name, input, output));
    }
    Ok(())
}

/// The device of `id`, at what it runs in its directions; `None` without either.
fn info(id: String, name: String, input: Option<Runs>, output: Option<Runs>) -> Option<DeviceInfo> {
    let (_, sample_rate) = output.or(input)?;
    let channels = |runs: Option<Runs>| runs.map_or(0, |(channels, _)| channels);
    Some(DeviceInfo {
        id: DeviceId::new(id),
        name,
        inputs: channels(input),
        outputs: channels(output),
        sample_rate,
        default_input: false,
        default_output: false,
    })
}

fn runs(name: &str, direction: Direction) -> Result<Runs, AudioError> {
    let has = probe(name, direction)?;
    Ok((has.channels as usize, f64::from(has.sample_rate)))
}

/// What a busy device runs at, from the kernel's description `setup` of it, whose lines are as
/// `channels: 2` and `rate: 48000 (48000/1)`.
fn installed(setup: &str) -> Option<Runs> {
    let number = |name: &str| -> Option<u32> {
        let value = setup.lines().find_map(|line| line.strip_prefix(name))?;
        value.split_whitespace().next()?.parse().ok()
    };
    Some((number("channels:")? as usize, f64::from(number("rate:")?)))
}
