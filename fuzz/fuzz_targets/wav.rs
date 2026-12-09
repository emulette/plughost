#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    // A file read whole yields every frame its header gives.
    if let Some((frames, read)) = plughost::fuzz::wav(bytes) {
        assert_eq!(frames, read);
    }
});
