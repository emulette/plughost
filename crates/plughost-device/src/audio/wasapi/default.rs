//! Tells a stream when the system's default device of a direction is no longer the one it opened.

use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, eConsole,
};
use windows::core::{ComObject, PCWSTR, Result, implement};

use super::{default_id, enumerator, flow};
use crate::audio::backend::Reporter;
use crate::audio::{Direction, StreamChange};

#[implement(IMMNotificationClient)]
struct Listener {
    direction: Direction,
    /// The ID of the endpoint opened as the default, or of the default told of since.
    last: Mutex<String>,
    reporter: Reporter,
}

impl Listener {
    /// Tells of the default endpoint `id`, unless it is the last one. An empty ID is no other
    /// device: the one that left is told of as [`StreamChange::Disconnected`].
    fn tell(&self, id: String) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if !id.is_empty() && *last != id {
            *last = id;
            self.reporter
                .change(StreamChange::DefaultChanged(self.direction));
        }
    }
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDefaultDeviceChanged(&self, its: EDataFlow, role: ERole, id: &PCWSTR) -> Result<()> {
        if its == flow(self.direction) && role == eConsole && !id.is_null() {
            // SAFETY: the system's string is valid during the call and ends with a zero.
            self.tell(String::from_utf16_lossy(unsafe { id.as_wide() }));
        }
        Ok(())
    }

    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// Tells of the default device of a direction until it is dropped.
pub(super) struct DefaultWatch {
    enumerator: IMMDeviceEnumerator,
    listener: IMMNotificationClient,
}

impl DefaultWatch {
    /// Watches the default of `direction` for a stream that opened the endpoint `opened` as it.
    pub(super) fn new(
        direction: Direction,
        opened: String,
        reporter: Reporter,
    ) -> Result<DefaultWatch> {
        let watched = ComObject::new(Listener {
            direction,
            last: Mutex::new(opened),
            reporter,
        });
        let watch = DefaultWatch {
            enumerator: enumerator()?,
            listener: watched.to_interface(),
        };
        // SAFETY: the listener lives until it is taken off, as `watch` is dropped.
        unsafe { (watch.enumerator).RegisterEndpointNotificationCallback(&watch.listener) }?;
        // The default may have changed after the stream opened, before anything listened.
        watched.tell(default_id(&watch.enumerator, direction));
        Ok(watch)
    }
}

impl Drop for DefaultWatch {
    fn drop(&mut self) {
        // SAFETY: takes the listener off this enumerator, which refuses one it does not have.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.listener)
        };
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::{eCapture, eCommunications, eRender};
    use windows::core::w;

    use super::*;
    use crate::audio::driver::Driver;
    use crate::audio::{AudioBlock, BufferFrames, ChannelFormat, StreamFormat};

    #[test]
    fn another_default_is_told_of_once_for_its_direction_and_role_alone() {
        let output = Some(ChannelFormat::new(2, 480));
        let format = StreamFormat::new(48_000.0, BufferFrames::Fixed(480), None, output).unwrap();
        let (driver, _, changes) = Driver::new(&format, Box::new(|_: &mut AudioBlock<'_>| {}));
        let listener: IMMNotificationClient = Listener {
            direction: Direction::Output,
            last: Mutex::new("opened".into()),
            reporter: driver.reporter(),
        }
        .into();
        let told = StreamChange::DefaultChanged(Direction::Output);
        for (flow, role, id, change) in [
            (eRender, eConsole, w!("opened"), None),
            (eCapture, eConsole, w!("other"), None),
            (eRender, eCommunications, w!("other"), None),
            (eRender, eConsole, PCWSTR::null(), None),
            (eRender, eConsole, w!(""), None),
            (eRender, eConsole, w!("other"), Some(told)),
            (eRender, eConsole, w!("other"), None),
            (eRender, eConsole, w!("opened"), Some(told)),
        ] {
            // SAFETY: the ID is null or a constant that ends with a zero.
            unsafe { listener.OnDefaultDeviceChanged(flow, role, id) }.unwrap();
            assert_eq!(changes.try_recv().ok(), change, "{flow:?} {role:?} {id:?}");
        }
    }
}
