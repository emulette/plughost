//! What a call of the stream that takes too long costs.

use std::sync::mpsc;
use std::time::Instant;

use plughost_device::audio::{AudioBlock, DeviceChoice, StreamRequest};

use super::WAIT;

/// Plays silence on `output` in calls of about `frames` frames, and holds one of them up for each
/// number of periods in `cases`, which says whether that loses audio. The calls after it are at
/// least half a period apart.
pub fn loses_only_past_what_is_queued(
    output: &DeviceChoice,
    frames: usize,
    cases: [(f64, bool); 2],
) {
    /// The first call that may be held up, and how many are looked at from the held one on.
    const FROM: usize = 20;
    const SEEN: usize = 40;
    /// How far from a period after the call before it one that is held up may come. The system may
    /// take nothing at one tick and two periods at the next, as Windows now and then does for a
    /// Focusrite interface, and a call then begins with a period less to play.
    const ON_TIME: f64 = 0.2;
    for (periods, loses) in cases {
        let opened = StreamRequest::output(output.clone())
            .with_frames(frames)
            .open()
            .unwrap();
        let period = opened.format().frames.max() as f64 / opened.format().sample_rate;
        let (seen, blocks) = mpsc::sync_channel(SEEN);
        let mut calls = 0;
        let mut last = None;
        let mut held = false;
        let stream = opened
            .start(move |block: &mut AudioBlock<'_>| {
                // A block's own start is evened out.
                let began = Instant::now();
                calls += 1;
                let on_time = last.replace(began).is_some_and(|last: Instant| {
                    ((began - last).as_secs_f64() / period - 1.0).abs() < ON_TIME
                });
                if !held && calls >= FROM && on_time {
                    held = true;
                    while began.elapsed().as_secs_f64() < periods * period {
                        std::hint::spin_loop();
                    }
                }
                if held {
                    let _ = seen.try_send((began, block.is_discontinuity()));
                }
            })
            .unwrap();
        let blocks: Vec<_> = (0..SEEN)
            .map(|_| blocks.recv_timeout(WAIT).unwrap())
            .collect();
        drop(stream.stop());
        let lost = blocks.iter().filter(|(_, lost)| *lost).count();
        assert_eq!(lost > 0, loses, "{lost} losses after {periods} periods");
        for pair in blocks.windows(2) {
            let apart = (pair[1].0 - pair[0].0).as_secs_f64() / period;
            assert!(apart >= 0.45, "calls {apart} periods apart");
        }
    }
}
