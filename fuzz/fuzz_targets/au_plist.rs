#![no_main]
#[cfg(not(target_os = "macos"))]
compile_error!("The AU property-list target requires macOS.");
use libfuzzer_sys::fuzz_target;
use plughost_core::{PluginFormat, PluginId, PluginInfo, PluginKind, PluginState};
use plughost_formats::preset::{decode, encode};

fuzz_target!(|bytes: &[u8]| {
    objc2::rc::autoreleasepool(|_| {
        if let Ok(decoded) = decode(PluginFormat::AudioUnit, bytes) {
            let id = PluginId::new(PluginFormat::AudioUnit, decoded.info.class_id.clone());
            let info = PluginInfo::new(id, "", PluginKind::Effect);
            let state = PluginState::new(&info, decoded.component, None);
            if let Ok(xml) = encode(&state) {
                assert_eq!(decode(PluginFormat::AudioUnit, &xml).unwrap().info, decoded.info);
            }
        }
    });
});
