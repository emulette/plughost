//! `plughost devices`: lists the audio devices and the MIDI ports, and finds the device a command
//! names.

use std::fmt::Write as _;
use std::io::Write;

use plughost_device::audio::{
    self, DeviceChoice, DeviceId, DeviceInfo, Direction, OpenStream, StreamRequest, backend,
};
use plughost_device::{AudioError, Error, input_ports, output_ports};
use serde::Serialize;

use crate::errors::{DEVICES, WRITE};
use crate::json::{self, Output};
use crate::{Exit, ToolError};

/// The schema of `devices --json`'s output, counted apart from the other commands' schemas, and
/// whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

#[derive(clap::Args)]
pub(crate) struct Arguments {
    /// Print the devices as JSON
    #[arg(long)]
    pub json: bool,
}

/// The devices of the system.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Listing {
    /// The audio devices, in the system's order, and after them the ASIO drivers, in a build that
    /// has the feature for them.
    audio: Vec<Device>,
    /// The MIDI input ports, by the names `run --midi-input` takes.
    midi_inputs: Vec<String>,
    /// The MIDI output ports, by the names `run --midi-output` takes.
    midi_outputs: Vec<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Device {
    /// What names the device from one run to the next.
    id: String,
    /// The name the system shows people, which several devices may share.
    name: String,
    /// Input channels; 0 for a device that only plays.
    inputs: usize,
    /// Output channels; 0 for a device that only records.
    outputs: usize,
    /// The rate the device is set to, in Hz.
    sample_rate: f64,
    /// Whether it is the system's default input.
    default_input: bool,
    /// Whether it is the system's default output.
    default_output: bool,
}

/// The devices there are now.
pub(crate) fn listing() -> Result<Listing, ToolError> {
    let mut audio = devices(audio::devices())?;
    audio.extend(devices(drivers())?);
    Ok(Listing {
        audio,
        midi_inputs: ports(input_ports())?,
        midi_outputs: ports(output_ports())?,
    })
}

/// The MIDI ports `listed`; none where the system has no MIDI service, as in a container.
fn ports(listed: Result<Vec<String>, Error>) -> Result<Vec<String>, ToolError> {
    match listed {
        Err(Error::Unavailable) => Ok(Vec::new()),
        _ => listed.map_err(|error| ToolError::new("could not list the MIDI ports", &error)),
    }
}

/// The ASIO drivers whose hardware is there. Each is loaded to ask it, which takes a moment.
#[cfg(all(windows, feature = "asio"))]
fn drivers() -> Result<Vec<DeviceInfo>, AudioError> {
    plughost_for_asio::devices()
}

#[cfg(not(all(windows, feature = "asio")))]
fn drivers() -> Result<Vec<DeviceInfo>, AudioError> {
    Ok(Vec::new())
}

/// Opens the devices of `request`: an ASIO driver where it names one, the system's otherwise.
pub(crate) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    #[cfg(all(windows, feature = "asio"))]
    match plughost_for_asio::open(request) {
        Err(AudioError::NoDevice) => {}
        opened => return opened,
    }
    request.open()
}

fn devices(listed: Result<Vec<DeviceInfo>, AudioError>) -> Result<Vec<Device>, ToolError> {
    let devices = listed.map_err(|error| ToolError::new(DEVICES, &error))?;
    Ok((devices.into_iter())
        .map(|device| Device {
            id: device.id.to_string(),
            name: device.name,
            inputs: device.inputs,
            outputs: device.outputs,
            sample_rate: device.sample_rate,
            default_input: device.default_input,
            default_output: device.default_output,
        })
        .collect())
}

pub(crate) fn list(arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
    let listing = listing()?;
    let written = if arguments.json {
        json::write(OUTPUT, &listing, out)
    } else {
        write!(out, "{}", listing.text())
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

impl Listing {
    fn text(&self) -> String {
        let mut text = String::new();
        for device in &self.audio {
            let defaults = match (device.default_input, device.default_output) {
                (true, true) => ", default input and output",
                (true, false) => ", default input",
                (false, true) => ", default output",
                (false, false) => "",
            };
            let _ = writeln!(
                text,
                "{} | {} in, {} out at {} Hz{defaults} | {}",
                device.name, device.inputs, device.outputs, device.sample_rate, device.id
            );
        }
        if self.audio.is_empty() {
            text.push_str("no audio devices\n");
        }
        for (direction, ports) in [("input", &self.midi_inputs), ("output", &self.midi_outputs)] {
            for port in ports {
                let _ = writeln!(text, "MIDI {direction} {port:?}");
            }
        }
        text
    }
}

/// The name of the system's default device where a command takes a device's.
const DEFAULT: &str = "default";
/// What the ID of an ASIO driver begins with.
const DRIVER: &str = "asio:";
/// The name of what other programs play where a command takes an input device's.
const SYSTEM: &str = "system";
/// It is heard through the plugin alone, except on Windows, which cannot mute it and refuses to open
/// it muted.
pub(crate) const SYSTEM_SOUND: DeviceChoice = DeviceChoice::SystemSound {
    muted: !cfg!(windows),
};

/// The device `name` names, by its ID or its name, among those that have the direction; the
/// system's default without one or as `default`, and what other programs play as the input
/// `system`.
pub(crate) fn choice(name: Option<&str>, input: bool) -> Result<DeviceChoice, ToolError> {
    match name {
        Some(SYSTEM) if input => Ok(SYSTEM_SOUND),
        Some(name) if name != DEFAULT => {
            let mut there = devices(audio::devices())?;
            if !there.iter().any(|device| device.id == name) {
                there.extend(devices(drivers())?);
            }
            find(&there, name, input)
        }
        _ => Ok(DeviceChoice::Default),
    }
}

/// Whether `choice` is an ASIO driver.
pub(crate) fn is_driver(choice: &DeviceChoice) -> bool {
    matches!(choice, DeviceChoice::Id(id) if id.as_str().starts_with(DRIVER))
}

/// The name people know the device of `choice` by, while it is there.
pub(crate) fn name(choice: &DeviceChoice, input: bool) -> Option<String> {
    if *choice == SYSTEM_SOUND {
        return Some(SYSTEM.to_owned());
    }
    // Asked for again and again while it plays, when a driver's crate knows it without loading any.
    let device = if is_driver(choice) {
        (drivers().ok()?.into_iter())
            .find(|device| matches!(choice, DeviceChoice::Id(id) if device.id == *id))
    } else {
        let direction = if input {
            Direction::Input
        } else {
            Direction::Output
        };
        backend::device(choice, direction).ok()?
    };
    device.map(|device| device.name)
}

fn find(devices: &[Device], name: &str, input: bool) -> Result<DeviceChoice, ToolError> {
    let direction = if input { "input" } else { "output" };
    let there: Vec<&Device> = (devices.iter())
        .filter(|device| {
            let channels = if input { device.inputs } else { device.outputs };
            channels > 0
        })
        .collect();
    let listed = |devices: &[&Device]| {
        (devices.iter())
            .map(|device| format!("{:?} ({})", device.name, device.id))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let with = |is: &dyn Fn(&Device) -> bool| -> Vec<&Device> {
        there.iter().copied().filter(|device| is(device)).collect()
    };
    let mut found = with(&|device| device.id == name);
    if found.is_empty() {
        found = with(&|device| device.name == name);
    }
    Err(ToolError::message(match found.as_slice() {
        [device] => return Ok(DeviceChoice::Id(DeviceId::new(&device.id))),
        [] if there.is_empty() => {
            format!("no {direction} device is named {name:?}; there are none")
        }
        [] => format!(
            "no {direction} device is named {name:?}; the devices are {}",
            listed(&there)
        ),
        several => format!(
            "several {direction} devices are named {name:?}; give the ID of one: {}",
            listed(several)
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, inputs: usize, outputs: usize) -> Device {
        Device {
            id: id.to_owned(),
            name: name.to_owned(),
            inputs,
            outputs,
            sample_rate: 48_000.0,
            default_input: false,
            default_output: false,
        }
    }

    #[test]
    fn a_system_without_a_midi_service_has_no_ports() {
        let refused = Error::Thread(std::io::ErrorKind::OutOfMemory.into());
        for (listed, found) in [
            (Ok(vec!["Keyboard".to_owned()]), Some(1)),
            (Err(Error::Unavailable), Some(0)),
            (Err(refused), None),
        ] {
            assert_eq!(ports(listed).ok().map(|ports| ports.len()), found);
        }
    }

    #[test]
    fn a_device_is_found_by_its_id_or_by_a_name_it_alone_has_in_the_direction() {
        let devices = [
            device("a", "Interface", 2, 2),
            device("b", "Headset", 1, 0),
            device("c", "Headset", 0, 2),
            device("d", "Speakers", 0, 2),
            device("e", "Speakers", 0, 2),
        ];
        let id = |id: &str| DeviceChoice::Id(DeviceId::new(id));
        for (name, input, found) in [
            ("Interface", true, Some("a")),
            ("a", false, Some("a")),
            ("Headset", true, Some("b")),
            ("Headset", false, Some("c")),
            ("e", false, Some("e")),
            ("Speakers", false, None),
            ("b", false, None),
            ("Missing", true, None),
        ] {
            let choice = find(&devices, name, input).ok();
            assert_eq!(choice, found.map(id), "{name}, input {input}");
        }
    }
}
