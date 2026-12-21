//! The synthetic audio callback the realtime tests drive an endpoint with.
use std::thread;
use std::time::{Duration, Instant};

use plughost::{
    Chain, FallbackReason, RealtimeConfig, RealtimeEndpoint, RealtimeOutput, RealtimeStatus,
};

pub(crate) const QUANTUM: usize = 128;
/// The delay fixture's latency, by which it passes its input through.
pub(crate) const LATENCY: usize = 480;
/// The time the manual driver leaves between callbacks while another thread holds the chain in a
/// call, so that no status tells it how far the helper got, as an audio device's period does.
/// The tests that use it hold for any speed of the helper: a quantum it has not completed by then
/// plays a missed fallback.
pub(crate) const PACE: Duration = Duration::from_millis(10);
/// A quantum at the tests' 48 kHz, rounded up: the deadline of a quantum at one quantum's
/// latency, after which its completion counts as late.
pub(crate) const DEADLINE: Duration =
    Duration::from_nanos((QUANTUM as u64 * 1_000_000_000).div_ceil(48_000));
/// The process call the `stall-in-process` fixture holds up, counted from 0.
pub(crate) const STALL_AT: usize = 8;
/// The delay fixture's gain parameter.
pub(crate) const GAIN: u64 = 0;
/// How long a test waits for the helper to reach a state before it fails.
pub(crate) const WAIT: Duration = Duration::from_secs(30);
/// How often a waiting test reads the endpoint's status.
pub(crate) const POLL: Duration = Duration::from_millis(1);

pub(crate) const PRIMING: RealtimeOutput = RealtimeOutput::Fallback(FallbackReason::Priming);
pub(crate) const RESYNC: RealtimeOutput = RealtimeOutput::Fallback(FallbackReason::Resync);

pub(crate) type Stereo = [Vec<f32>; 2];

pub(crate) fn silence(frames: usize) -> Stereo {
    [vec![0.0; frames], vec![0.0; frames]]
}

/// Callback `index`'s input: a different sine on each channel.
pub(crate) fn sine(index: usize) -> Stereo {
    let channel = |offset: f32| {
        (0..QUANTUM)
            .map(|frame| (((index * QUANTUM + frame) as f32) * 0.01 + offset).sin() * 0.5)
            .collect()
    };
    [channel(0.0), channel(1.0)]
}

/// A started endpoint for the prepared chain.
pub(crate) fn started(chain: &mut Chain, config: &RealtimeConfig) -> RealtimeEndpoint {
    let endpoint = chain.realtime_endpoint(config).unwrap();
    chain.start_realtime().unwrap();
    endpoint
}

/// Polls the chain's endpoint status until `done` holds.
pub(crate) fn wait_for(chain: &Chain, done: impl Fn(&RealtimeStatus) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        let status = chain.realtime_status().unwrap();
        if done(&status) {
            return;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        thread::sleep(POLL);
    }
}

/// Waits until the helper has completed every quantum the endpoint submitted, which the manual
/// driver does before a callback that is to play its output, and before a control call that is
/// to apply from the next quantum on. The status shows no stall exactly when no submitted quantum
/// is outstanding, or the endpoint does not run.
pub(crate) fn settle(chain: &Chain) {
    if chain.realtime_status().is_some() {
        wait_for(chain, |status| status.stalled.is_zero());
    }
}
