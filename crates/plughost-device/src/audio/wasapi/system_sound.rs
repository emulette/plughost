//! What the system's other programs play, as WASAPI's process loopback records it.

use std::mem::ManuallyDrop;
use std::sync::mpsc::{self, SyncSender};
use std::time::Duration;

use windows::Win32::Foundation::{E_NOINTERFACE, ERROR_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioClient, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, HRESULT, Interface, Ref, Result, implement};

use super::client::{Client, mix};
use super::{find, refused};
use crate::AudioError;
use crate::audio::{DeviceChoice, Direction};

/// How long the system may take to make the client: far more than the milliseconds it does.
const ACTIVATION_WAIT: Duration = Duration::from_secs(5);
/// The frames per second without an output device whose own it could be.
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completed(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completed_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// A client of what every process plays but this one and those it started, at `sample_rate`, or at
/// the default output's.
pub(super) fn open(sample_rate: Option<u32>) -> std::result::Result<Client, AudioError> {
    let sample_rate = sample_rate
        .or_else(|| {
            let output = find(&DeviceChoice::Default, Direction::Output).ok()?;
            Some(mix(&output).ok()?.1)
        })
        .unwrap_or(SAMPLE_RATE);
    let block = CHANNELS * size_of::<f32>() as u16;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: (sample_rate.checked_mul(u32::from(block))).ok_or(AudioError::Format)?,
        nBlockAlign: block,
        wBitsPerSample: 8 * size_of::<f32>() as u16,
        cbSize: 0,
    };
    let client = activate().map_err(|error| refused(&error))?;
    // SAFETY: the format outlives the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            0,
            0,
            &raw const format,
            None,
        )
    }
    .map_err(|error| refused(&error))?;
    Client::ready(client, None, Direction::Input, CHANNELS, sample_rate, None)
}

fn activate() -> Result<IAudioClient> {
    let wanted = Box::into_raw(Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    }));
    let blob = BLOB {
        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        pBlobData: wanted.cast(),
    };
    // Not dropped as a `PROPVARIANT`, which would free the blob as memory of COM's.
    let parameters = Box::into_raw(Box::new(ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 { blob },
                ..Default::default()
            }),
        },
    })));
    let (done, completed) = mpsc::sync_channel(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Completed(done).into();
    // SAFETY: the parameters live until the handler has run, or for good when it does not in time.
    let started = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(parameters.cast::<PROPVARIANT>()),
            &handler,
        )
    };
    if started.is_ok() && completed.recv_timeout(ACTIVATION_WAIT).is_err() {
        // The system may still read the parameters, so they are not freed.
        return Err(ERROR_TIMEOUT.to_hresult().into());
    }
    // SAFETY: both came from `Box::into_raw`, and the system is done with them.
    drop(unsafe { (Box::from_raw(parameters), Box::from_raw(wanted)) });
    let (mut result, mut client) = (HRESULT(0), None);
    // SAFETY: the places outlive the call.
    unsafe { started?.GetActivateResult(&raw mut result, &raw mut client) }?;
    result.ok()?;
    client
        .ok_or_else(|| Error::from_hresult(E_NOINTERFACE))?
        .cast()
}
