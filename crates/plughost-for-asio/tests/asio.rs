//! ASIO drivers as devices. What plays on a driver is silence.
#![cfg(windows)]

use plughost_device::AudioError;
use plughost_device::audio::{DeviceChoice, DeviceId, StreamRequest};
use plughost_for_asio::open;

#[test]
fn a_request_that_names_no_driver_is_for_the_system() {
    let id = |id: &str| DeviceChoice::Id(DeviceId::new(id));
    let none = "asio:{00000000-0000-0000-0000-000000000000}";
    let endpoint = "{0.0.0.00000000}.{b3f8fa53-0004-438e-9003-51a46e139bfc}";
    for request in [
        StreamRequest::output(DeviceChoice::Default),
        StreamRequest::output(id(endpoint)),
        StreamRequest::input(id(none)),
        StreamRequest::output(id(none)).with_input(DeviceChoice::Default),
    ] {
        let error = open(&request).unwrap_err();
        assert_eq!(error, AudioError::NoDevice, "{request:?}");
    }
}

mod asio_driver {
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use plughost_device::audio::{AudioBlock, AudioCallback};
    use plughost_for_asio::devices;

    use super::*;

    /// How long a test waits for what it expects before it fails.
    const WAIT: Duration = Duration::from_secs(10);
    /// Calls listened to: enough for a gap between two to show.
    const CALLS: usize = 20;

    /// The driver `PLUGHOST_TEST_ASIO` names by its ID, for one test at a time, as a process has one
    /// stream.
    fn driver() -> (DeviceId, MutexGuard<'static, ()>) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let id = std::env::var("PLUGHOST_TEST_ASIO").expect("a driver's ID in PLUGHOST_TEST_ASIO");
        (DeviceId::new(id), alone)
    }

    /// Tells of each call, and leaves the output silent.
    struct Listener(SyncSender<(u64, usize, bool)>);

    impl AudioCallback for Listener {
        fn process(&mut self, block: &mut AudioBlock<'_>) {
            let call = (block.position(), block.frames(), block.is_discontinuity());
            let _ = self.0.try_send(call);
        }
    }

    #[test]
    #[ignore = "needs an ASIO driver, named by PLUGHOST_TEST_ASIO"]
    fn a_driver_calls_without_a_gap_alone_in_its_process_and_opens_again() {
        let (id, _alone) = driver();
        let device = (devices().unwrap().into_iter())
            .find(|device| device.id == id)
            .unwrap();
        let mut request = StreamRequest::output(DeviceChoice::Id(id.clone()));
        if device.inputs > 0 {
            request = request.with_input(DeviceChoice::Id(id));
        }
        let (told, calls) = mpsc::sync_channel(CALLS);
        let mut listener = Listener(told);
        // The second stream gets the callback of the first.
        for _ in 0..2 {
            let opened = open(&request).unwrap();
            let format = *opened.format();
            assert_eq!(
                format.output.map(|output| output.channels),
                Some(device.outputs)
            );
            let stream = opened.start(listener).unwrap();
            let mut next = 0;
            for call in 0..CALLS {
                let (position, frames, discontinuity) = calls.recv_timeout(WAIT).unwrap();
                assert_eq!(frames, format.frames.max());
                assert_eq!((position, discontinuity), (next, false), "call {call}");
                next += frames as u64;
            }
            assert_eq!(open(&request).unwrap_err(), AudioError::Busy);
            assert_eq!(devices().unwrap(), std::slice::from_ref(&device));
            listener = stream.stop();
            calls.try_iter().for_each(drop);
        }
    }

    #[test]
    #[ignore = "needs an ASIO driver, named by PLUGHOST_TEST_ASIO"]
    fn frames_no_driver_has_open_as_what_it_can_do() {
        let (id, _alone) = driver();
        for frames in [1, 1 << 24] {
            let request = StreamRequest::output(DeviceChoice::Id(id.clone())).with_frames(frames);
            let opened = open(&request).unwrap();
            assert_ne!(opened.format().frames.max(), frames);
        }
    }
}
