#![no_main]
use libfuzzer_sys::fuzz_target;
use plughost_core::PluginState;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(state) = PluginState::from_bytes(bytes) {
        assert_eq!(PluginState::from_bytes(&state.to_bytes()).unwrap(), state);
    }
});
