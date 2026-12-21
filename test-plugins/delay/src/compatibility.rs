//! The `compatibility` variant replaces two earlier classes: its factory has a compatibility class
//! whose `IPluginCompatibility` lists them, and its controller's `IRemapParamID` gives the gain in
//! place of [`OLD_GAIN`] of the first. The other variants list nothing and remap nothing.
use super::*;
use vst3::Steinberg::Vst::IRemapParamIDTrait;
use vst3::Steinberg::{IPluginCompatibility, IPluginCompatibilityTrait};

/// The classes the variant replaces, by the words of their class IDs: as a VST2 plugin's ID reads
/// as a VST3 class ID, and an earlier VST3 class.
pub(crate) const OLD_CLASSES: [[u32; 4]; 2] = [
    [0x56535432, 0x706C6768, 0x64656C61, 0x79000000],
    [0x706C7567, 0x686F7374, 0x44656C61, 0x790000FF],
];
/// The parameter of the first replaced class whose place the gain takes.
pub(crate) const OLD_GAIN: ParamID = 7;

/// The compatibility class's ID.
pub(crate) fn class_id() -> TUID {
    uid(0x706C7567, 0x686F7374, 0x436F6D70, variant().id())
}

/// The class ID as the 32 hexadecimal digits the JSON names classes by.
fn text([a, b, c, d]: [u32; 4]) -> String {
    format!("{a:08X}{b:08X}{c:08X}{d:08X}")
}

/// The variant's compatibility class: it lists the classes the audio class replaces.
pub(crate) struct Compatibility;

impl Class for Compatibility {
    type Interfaces = (IPluginCompatibility,);
}

impl IPluginCompatibilityTrait for Compatibility {
    unsafe fn getCompatibilityJSON(&self, stream: *mut IBStream) -> tresult {
        // SAFETY: the host passes a live stream, or null, for the duration of the call.
        let Some(stream) = (unsafe { ComRef::from_raw(stream) }) else {
            return kInvalidArgument;
        };
        let new = text([0x706C7567, 0x686F7374, 0x44656C61, variant().id()]);
        let old: Vec<String> = OLD_CLASSES
            .iter()
            .map(|&words| format!("\"{}\"", text(words)))
            .collect();
        let json = format!("[{{\"New\": \"{new}\", \"Old\": [{}]}}]", old.join(", "));
        let mut written = 0;
        // SAFETY: the stream is live, and it only reads `json`, whose length is passed.
        unsafe {
            stream.write(
                json.as_ptr().cast_mut().cast(),
                json.len() as int32,
                &mut written,
            )
        }
    }
}

impl<L: Learn> IRemapParamIDTrait for Delay<L> {
    unsafe fn getCompatibleParamID(
        &self,
        plugin_to_replace: *const TUID,
        old: ParamID,
        new: *mut ParamID,
    ) -> tresult {
        // SAFETY: the host passes a 16-byte class ID.
        let replaced = unsafe { *plugin_to_replace };
        let [a, b, c, d] = OLD_CLASSES[0];
        if variant() != Variant::Compatibility || replaced != uid(a, b, c, d) || old != OLD_GAIN {
            return kResultFalse;
        }
        // SAFETY: the host passes a valid ParamID to fill.
        unsafe { *new = GAIN };
        kResultOk
    }
}
