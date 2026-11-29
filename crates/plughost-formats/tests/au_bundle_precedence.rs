//! A unit of the repository's `.component` test bundle is the one made even when another unit
//! with its class ID is registered first, as an installed copy would be. The stand-in is
//! registered before the bundle, in this test's own process. Build the bundle with
//! `scripts/build-test-plugins.sh` first.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::ptr::NonNull;

use objc2_audio_toolbox::{
    AudioComponentDescription, AudioComponentPlugInInterface, AudioComponentRegister,
    kAudioUnitType_Effect,
};
use objc2_core_foundation::CFString;
use plughost_core::{HostIdentity, PluginRef};

/// 'aufx' 'ptau' 'Plgh'
const CLASS_ID: &str = "6175667870746175506C6768";

fn bundle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-au.component")
}

#[test]
fn the_bundle_unit_is_made_in_place_of_another_registered_with_its_class_id() {
    unsafe extern "C-unwind" fn nothing(
        _: NonNull<AudioComponentDescription>,
    ) -> *mut AudioComponentPlugInInterface {
        std::ptr::null_mut()
    }
    let mut description = AudioComponentDescription {
        componentType: kAudioUnitType_Effect,
        componentSubType: u32::from_be_bytes(*b"ptau"),
        componentManufacturer: u32::from_be_bytes(*b"Plgh"),
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    // A unit with the same class ID, as an installed copy would be, whose factory makes nothing:
    // loading fails if it is the one made.
    // SAFETY: the description and name are valid, and the factory has the factory's signature.
    unsafe {
        AudioComponentRegister(
            NonNull::from(&mut description),
            &CFString::from_str("plughost: installed test AU"),
            1,
            Some(nothing),
        )
    };
    let plugin = PluginRef::audio_unit_bundle(bundle(), CLASS_ID);
    // SAFETY: the tests load only the repository's fixtures.
    let loaded = unsafe { plughost_formats::load(&plugin, &HostIdentity::default()) }.unwrap();
    assert_eq!(loaded.info().name, "test AU");
}
