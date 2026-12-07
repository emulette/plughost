//! A block that runs while the host reads the controller's values after it restored a state.
//! Restoring a component state whose gain is `SEED_PROBE_GAIN` makes the controller's next read
//! of the gain wait until a block that brings a gain point has run. Blocks without one that run
//! meanwhile output `READING` on the main bus, which tells the host that the read waits.
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use super::lock;

pub(super) const SEED_PROBE_GAIN: f64 = 0.375;
pub(super) const READING: f64 = -1.0;
/// Long enough for any block, so that a host that never runs one still gets its value.
const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Armed,
    Reading,
    Processed,
}

static STAGE: Mutex<Stage> = Mutex::new(Stage::Idle);
static CHANGED: Condvar = Condvar::new();

/// Arms the probe when the controller took a component state whose gain is `SEED_PROBE_GAIN`.
pub(super) fn arm(gain: f64) {
    if gain == SEED_PROBE_GAIN {
        *lock(&STAGE) = Stage::Armed;
    }
}

/// The controller reads the gain: once armed, waits for a block that brings a gain point.
pub(super) fn reading() {
    let mut stage = lock(&STAGE);
    if *stage != Stage::Armed {
        return;
    }
    *stage = Stage::Reading;
    CHANGED.notify_all();
    let (mut stage, _) = CHANGED
        .wait_timeout_while(stage, WAIT, |stage| *stage == Stage::Reading)
        .unwrap_or_else(|error| error.into_inner());
    *stage = Stage::Idle;
}

/// A block runs: whether it outputs `READING`, as one without a gain point does while the
/// controller's read waits. One with a gain point ends the wait.
pub(super) fn block(gain_point: bool) -> bool {
    let mut stage = lock(&STAGE);
    if *stage != Stage::Reading {
        return false;
    }
    if gain_point {
        *stage = Stage::Processed;
        CHANGED.notify_all();
        return false;
    }
    true
}
