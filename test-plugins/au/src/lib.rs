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
//! `pthg` hangs as it renders, and `ptkp` takes a state with values outside their ranges as it is,
//! keeping those values in its parameters. `ptmi`, registered as a MIDI processor (`aumi`), has no
//! audio input and a silent stereo output, and sends the MIDI it receives back on its MIDI output
//! as it renders, at the offsets it received it at; system exclusive messages, which arrive without
//! an offset, at the start of the render. `ptmf` is the working unit registered as a music effect
//! (`aumf`). `ptin` and `ptnb`, registered as instruments (`aumu`), have no audio input and play a
//! constant signal at their gain; `ptin` has `kAudioUnitProperty_BypassEffect`, and is silent while
//! bypassed, as `ptnb`, without it, cannot be. `ptnv` is the working unit without a Cocoa view, and
//! the view of `ptgr` grows from its first size once it is placed in another, as a view that
//! changes its size itself does. `ptwg` is the working unit with a render context observer
//! (`kAudioUnitProperty_RenderContextObserver`), which the system calls before a render in another
//! workgroup than the last; two read-only parameters say how many workgroups it was told of and
//! whether the last context had one. `ptrq` is the working unit with a render quality
//! (`kAudioUnitProperty_RenderQuality`), which a read-only parameter reads back and which scales its
//! output, from silence at 0 to its gain at the highest.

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
    KeepsOutOfRange,
    Midi,
    Instrument,
    InstrumentWithoutBypass,
    WithoutView,
    GrowingView,
    Workgroup,
    RenderQuality,
}

impl Variant {
    fn of(subtype: [u8; 4]) -> Variant {
        match &subtype {
            b"ptcr" => Variant::CrashInRender,
            b"pthg" => Variant::HangInRender,
            b"ptkp" => Variant::KeepsOutOfRange,
            b"ptmi" => Variant::Midi,
            b"ptin" => Variant::Instrument,
            b"ptnb" => Variant::InstrumentWithoutBypass,
            b"ptnv" => Variant::WithoutView,
            b"ptgr" => Variant::GrowingView,
            b"ptwg" => Variant::Workgroup,
            b"ptrq" => Variant::RenderQuality,
            _ => Variant::Working,
        }
    }

    /// Whether the unit has an audio input: the MIDI processor and the instruments have none.
    pub(crate) fn has_input(self) -> bool {
        !matches!(
            self,
            Variant::Midi | Variant::Instrument | Variant::InstrumentWithoutBypass
        )
    }

    /// Whether the unit takes MIDI through the music device calls.
    pub(crate) fn takes_midi(self) -> bool {
        !self.has_input()
    }

    /// Whether the unit plays a constant signal instead of processing an input.
    pub(crate) fn plays(self) -> bool {
        matches!(self, Variant::Instrument | Variant::InstrumentWithoutBypass)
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
