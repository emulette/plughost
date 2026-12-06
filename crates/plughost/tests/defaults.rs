use plughost::{HostIdentity, PluginFormat, StatePurpose, Timeouts};
use std::time::Duration;

mod support;

use support::{block, delay, prepare, spawn_with};

#[test]
#[ignore = "needs scripts/build-helper.ps1 and scripts/build-test-plugins.ps1 (or .sh)"]
fn timeouts_too_long_for_a_deadline_wait_without_one() {
    let mut timeouts = Timeouts::default();
    timeouts.load = Duration::MAX;
    timeouts.control = Duration::MAX;
    timeouts.process = Duration::MAX;
    let mut chain = spawn_with(
        &[delay(PluginFormat::Vst3)],
        &HostIdentity::default(),
        timeouts,
    );
    prepare(&mut chain);
    block(&mut chain, 64, 0.5);
    let _ = chain.take_changes().unwrap();
    chain.save_state(0, StatePurpose::Project).unwrap();
}
