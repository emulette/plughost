//! A version 2 Audio Unit effect written against the component API by hand, packaged as a
//! `.component` bundle. It has a stereo input and output, a gain, and a latency in samples by
//! which it delays its output and which it reports, announcing each change to its
//! `kAudioUnitProperty_Latency` listeners. Its state is its `kAudioUnitProperty_ClassInfo`
//! dictionary, and `kAudioUnitProperty_CocoaUI` names a view factory for its editor. It also has
//! what `auval` requires of an effect: render notifications, a present preset (a named user
//! preset; there are no factory presets), and a notification when the maximum block size changes.
//! An immediate gain change scheduled for a render takes effect at its offset into the render.
//!
//! One binary serves every bundle. A bundle's `Info.plist` registers the unit under one subtype,
//! and the subtype picks the variant: `ptau` is the working unit, `ptcr` crashes as it renders,
//! `pthg` hangs as it renders, and `ptkp` refuses a state with values outside their ranges but
//! keeps those values in its parameters. `ptmi`, registered as a MIDI processor (`aumi`), has no
//! audio input and a silent stereo output, and sends the MIDI it receives back on its MIDI output
//! as it renders, at the offsets it received it at; system exclusive messages, which arrive
//! without an offset, at the start of the render. `ptmf` is the working unit registered as a music
//! effect (`aumf`).

#![cfg(target_os = "macos")]

mod properties;
mod state;
mod unit;
mod view;

use std::ptr::NonNull;

use objc2_audio_toolbox::{AudioComponentDescription, AudioComponentPlugInInterface};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    Working,
    CrashInRender,
    HangInRender,
    KeepsRefusedValues,
    Midi,
}

impl Variant {
    fn of(subtype: [u8; 4]) -> Variant {
        match &subtype {
            b"ptcr" => Variant::CrashInRender,
            b"pthg" => Variant::HangInRender,
            b"ptkp" => Variant::KeepsRefusedValues,
            b"ptmi" => Variant::Midi,
            _ => Variant::Working,
        }
    }
}

/// The factory each bundle's `Info.plist` names in `factoryFunction`.
///
/// # Safety
///
/// `description` must point to the description of the component being instantiated, as the
/// system's component manager passes it.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn PlughostTestAUFactory(
    description: NonNull<AudioComponentDescription>,
) -> *mut AudioComponentPlugInInterface {
    // SAFETY: the caller passes a valid description.
    let description = unsafe { *description.as_ref() };
    let variant = Variant::of(description.componentSubType.to_be_bytes());
    unit::new(description, variant)
}
