//! `--events`: a chain that passes a full block of events through every format's event callbacks.
//! On macOS the Audio Unit MIDI processor sends the chain's events back on its MIDI output, and
//! the routing fixture as VST3, then as CLAP, sends on unchanged the notes that reach its third
//! event input. Each slot's collected output feeds the next slot; the earlier slots' outputs also
//! reach the application, and the last slot's are the chain's event outputs.

use plughost::{
    AudioBusConfig, AudioBusRole, AudioDirection, AudioInputRoute, AudioSource, Chain, Event,
    EventInputRoute, EventSource, Events, Layout, MAX_BLOCK_EVENTS, PluginRef, RoutedChainConfig,
    SampleFormat, SlotAudioConfig, SlotEventConfig,
};
use std::path::Path;

use crate::errors::{self, Result};

/// The routing fixture's event input that sends notes on unchanged.
const UNCHANGED_PORT: u32 = 2;

/// The chain's plugins.
pub(crate) fn plugins(assets: &Path) -> Vec<PluginRef> {
    let mut plugins = Vec::new();
    if cfg!(target_os = "macos") {
        // 'aumi' 'ptmi' 'Plgh'
        plugins.push(PluginRef::audio_unit_bundle(
            assets.join("plughost-test-au-midi.component"),
            "61756D6970746D69506C6768",
        ));
    }
    plugins.push(PluginRef::vst3(
        assets.join("plughost-test-routing.vst3"),
        "706C7567686F7374526F7574696E6701",
    ));
    plugins.push(PluginRef::clap(
        assets.join("plughost-test-routing.clap"),
        "com.studio.plughost.test-routing",
    ));
    plugins
}

/// The slot of the first routing fixture, whose gain `--automation` moves.
pub(crate) fn first_routing_slot() -> usize {
    usize::from(cfg!(target_os = "macos"))
}

fn port(chain: &mut Chain, slot: usize, direction: AudioDirection, index: u32) -> Result<u64> {
    chain
        .event_ports(slot)?
        .into_iter()
        .find(|port| port.direction == direction && port.index == index)
        .map(|port| port.id)
        .ok_or_else(|| errors::fail(errors::EVENT_PORTS))
}

fn main_bus(chain: &mut Chain, slot: usize, direction: AudioDirection) -> Result<u64> {
    chain
        .audio_buses(slot)?
        .into_iter()
        .find(|bus| bus.direction == direction && bus.role == AudioBusRole::Main)
        .map(|bus| bus.id)
        .ok_or_else(|| errors::fail(errors::EVENT_PORTS))
}

/// Stereo through the routing fixtures, and events through every slot.
pub(crate) fn config(chain: &mut Chain, rate: f64, quantum: usize) -> Result<RoutedChainConfig> {
    let count = chain.plugins().len();
    let first = first_routing_slot();
    let mut slots = Vec::with_capacity(count);
    let mut events = EventSource::External { port: 0 };
    let mut audio = AudioSource::External { bus: 0 };
    for slot in 0..count {
        let output = port(chain, slot, AudioDirection::Output, 0)?;
        let (input, audio_config) = if slot < first {
            let input = port(chain, slot, AudioDirection::Input, 0)?;
            (input, SlotAudioConfig::new(Vec::new(), Vec::new()))
        } else {
            let input = port(chain, slot, AudioDirection::Input, UNCHANGED_PORT)?;
            let main_input = main_bus(chain, slot, AudioDirection::Input)?;
            let main_output = main_bus(chain, slot, AudioDirection::Output)?;
            let config = SlotAudioConfig::new(
                vec![AudioInputRoute::new(
                    AudioBusConfig::new(main_input, Layout::Stereo, true),
                    audio,
                )],
                vec![AudioBusConfig::new(main_output, Layout::Stereo, true)],
            );
            audio = AudioSource::Previous { bus: main_output };
            (input, config)
        };
        slots.push(audio_config.with_events(SlotEventConfig::new(
            vec![EventInputRoute::new(input, events)],
            vec![output],
        )));
        events = EventSource::Previous { port: output };
    }
    Ok(RoutedChainConfig::new(
        rate,
        quantum,
        SampleFormat::F32,
        vec![Layout::Stereo],
        slots,
    )
    .with_event_inputs(1)
    .with_event_output_slots((0..count - 1).collect()))
}

/// The most events a quantum with `points` automation points takes: the block budget's rest.
pub(crate) fn most(points: usize) -> usize {
    MAX_BLOCK_EVENTS - points
}

/// `count` events of a quantum, rounded down to an even number: notes on and off in pairs across
/// the quantum. A note ends before its key sounds again, so that no slot's output exceeds its
/// input.
pub(crate) fn load(quantum: usize, count: usize) -> Events {
    let pairs = count / 2;
    (0..pairs)
        .flat_map(|pair| {
            let offset = pair * quantum / pairs;
            let key = 36 + (pair % 64) as u8;
            [
                Event::note_on(offset, 0, key, 100),
                Event::note_off(offset, 0, key, 0),
            ]
        })
        .collect()
}
