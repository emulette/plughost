//! Additional application heap used while sending caller-owned state to a native helper.
use plughost::{PluginFormat, StatePurpose};

#[path = "../../../test-support/allocator.rs"]
mod allocator;
mod support;

use allocator::{Heap, measure};

fn transfer(payload: usize) -> [Heap; 2] {
    let mut chain = support::spawn(&[support::delay(PluginFormat::Clap)]);
    chain.set_parameter(0, 0, 0.375).unwrap();
    let saved = chain.save_state(0, StatePurpose::Project).unwrap();
    // This fixture reads the initial gain and ignores the remaining native state bytes.
    let mut component = saved.component().to_vec();
    component.resize(payload, 42);
    let state = plughost::PluginState::new(&chain.plugins()[0], component, None);
    let (_, restore) = measure(|| {
        chain
            .restore_state(0, &state, StatePurpose::Project)
            .unwrap()
    });
    assert_eq!(chain.parameters(0).unwrap()[0].1, Some(0.375));
    let slot = plughost::ChainSlot::new(support::delay(PluginFormat::Clap)).with_state(state);
    let (mut recovered, recover) = measure(|| chain.recover(std::slice::from_ref(&slot)).unwrap());
    assert_eq!(recovered.parameters(0).unwrap()[0].1, Some(0.375));
    [restore, recover]
}

#[test]
#[ignore = "needs helper and native delay fixture"]
fn state_transfer_releases_large_scratch() {
    const PAYLOAD: usize = 8 << 20;
    for heap in transfer(PAYLOAD) {
        assert!(heap.bytes < 1 << 20, "retained {}", heap.bytes);
        // One encoded copy of the state; a second copy of the payload would exceed this.
        assert!(
            heap.peak < (PAYLOAD + PAYLOAD / 2) as isize,
            "peak {}",
            heap.peak
        );
    }
}
