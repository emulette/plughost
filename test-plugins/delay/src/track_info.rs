//! The `track-info` variant: it keeps the track the host told it of, in both formats, and gives
//! it as every parameter's text, `name|rrggbbaa|kind`, with `-` for what it was not told, or
//! [`UNTOLD`] before the host told it a track.

use clack_extensions::track_info::{
    HostTrackInfo, PluginTrackInfoImpl, TrackInfoBuffer, TrackInfoFlags,
};
use vst3::ComRef;
use vst3::Steinberg::Vst::ChannelContext::{IInfoListenerTrait, kChannelColorKey, kChannelNameKey};
use vst3::Steinberg::Vst::{IAttributeList, IAttributeListTrait, TChar};
use vst3::Steinberg::{kInvalidArgument, kResultOk, kResultTrue, tresult};

use crate::Delay;
use crate::clap::MainThread;
use crate::midi_learn::Learn;

/// The text before the host told a track.
pub(crate) const UNTOLD: &str = "untold";

/// The text for a track: its name, its color as red, green, blue and alpha, and its kind.
fn describe(name: Option<&str>, color: Option<[u8; 4]>, kind: &str) -> String {
    let color = color.map_or_else(
        || "-".to_owned(),
        |color| color.iter().map(|byte| format!("{byte:02x}")).collect(),
    );
    format!("{}|{color}|{kind}", name.unwrap_or("-"))
}

impl PluginTrackInfoImpl for MainThread<'_> {
    fn changed(&self) {
        let mut host = self.host;
        let mut buffer = TrackInfoBuffer::new();
        let text = match host
            .get_extension::<HostTrackInfo>()
            .and_then(|extension| extension.get(&mut host, &mut buffer))
        {
            Some(track) => {
                let flags = track.flags();
                let kind = if flags.contains(TrackInfoFlags::IS_FOR_RETURN_TRACK) {
                    "return"
                } else if flags.contains(TrackInfoFlags::IS_FOR_BUS) {
                    "bus"
                } else if flags.contains(TrackInfoFlags::IS_FOR_MASTER) {
                    "master"
                } else {
                    "track"
                };
                let name = track.name().map(String::from_utf8_lossy);
                let color = track
                    .color()
                    .map(|color| [color.red, color.green, color.blue, color.alpha]);
                describe(name.as_deref(), color, kind)
            }
            None => UNTOLD.to_owned(),
        };
        *self.shared.track.lock().unwrap() = text;
    }
}

impl<L: Learn> IInfoListenerTrait for Delay<L> {
    unsafe fn setChannelContextInfos(&self, list: *mut IAttributeList) -> tresult {
        // SAFETY: the host passes a list live for the call, or null, which gives `None`.
        let Some(list) = (unsafe { ComRef::from_raw(list) }) else {
            return kInvalidArgument;
        };
        let mut name: [TChar; 256] = [0; 256];
        // SAFETY: the key is the SDK's NUL-terminated constant, and `name` holds the bytes given.
        let named = unsafe {
            list.getString(
                kChannelNameKey,
                name.as_mut_ptr(),
                size_of_val(&name) as u32,
            )
        } == kResultOk;
        let name = named.then(|| {
            let end = name
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(name.len());
            String::from_utf16_lossy(&name[..end])
        });
        let mut argb = 0;
        // SAFETY: the key is the SDK's NUL-terminated constant, and `argb` is the int64 to fill.
        let colored = unsafe { list.getInt(kChannelColorKey, &mut argb) } == kResultOk;
        let color = colored.then(|| {
            let [alpha, red, green, blue] = (argb as u32).to_be_bytes();
            [red, green, blue, alpha]
        });
        *self.track.lock().unwrap() = describe(name.as_deref(), color, "-");
        kResultTrue
    }
}
