//! The synthetic audio callback the realtime tests drive an endpoint with.
use std::time::Duration;

use plughost::{Chain, FallbackReason, RealtimeConfig, RealtimeEndpoint, RealtimeOutput};

pub const QUANTUM: usize = 128;
/// The delay fixture's latency, by which it passes its input through.
pub const LATENCY: usize = 480;
/// The time the manual driver leaves between callbacks.
pub const PACE: Duration = Duration::from_millis(10);
/// The process call the `stall-in-process` fixture holds up, counted from 0.
pub const STALL_AT: usize = 8;
/// The delay fixture's gain parameter.
pub const GAIN: u64 = 0;

pub const PRIMING: RealtimeOutput = RealtimeOutput::Fallback(FallbackReason::Priming);
pub const RESYNC: RealtimeOutput = RealtimeOutput::Fallback(FallbackReason::Resync);

pub type Stereo = [Vec<f32>; 2];

pub fn silence(frames: usize) -> Stereo {
    [vec![0.0; frames], vec![0.0; frames]]
}

/// Callback `index`'s input: a different sine on each channel.
pub fn sine(index: usize) -> Stereo {
    let channel = |offset: f32| {
        (0..QUANTUM)
            .map(|frame| (((index * QUANTUM + frame) as f32) * 0.01 + offset).sin() * 0.5)
            .collect()
    };
    [channel(0.0), channel(1.0)]
}

/// A started endpoint for the prepared chain.
pub fn started(chain: &mut Chain, config: &RealtimeConfig) -> RealtimeEndpoint {
    let endpoint = chain.realtime_endpoint(config).unwrap();
    chain.start_realtime().unwrap();
    endpoint
}
