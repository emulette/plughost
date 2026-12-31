use super::*;
use vst3::Steinberg::Vst::{IMidiMapping, ViewType};

#[test]
fn only_editor_open_requests_are_accepted_and_taken_once() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner.as_com_ref::<IComponentHandler2>().unwrap();
    assert!(!owner.take_editor_requested());
    // SAFETY: the names are static C strings.
    unsafe {
        assert_eq!(handler.requestOpenEditor(c"other".as_ptr()), kResultFalse);
        assert_eq!(handler.requestOpenEditor(ViewType::kEditor), kResultOk);
    }
    assert!(owner.take_editor_requested());
    assert!(!owner.take_editor_requested());
}

#[test]
fn host_advertises_the_plugin_interfaces_it_calls() {
    let host = ComWrapper::new(HostApplication::new(
        String::new(),
        #[cfg(target_os = "linux")]
        std::sync::Arc::default(),
    ));
    let support = host.as_com_ref::<IPlugInterfaceSupport>().unwrap();
    let iid = |id: [u8; 16]| id.map(|b| b as std::ffi::c_char);
    // SAFETY: the IDs are locals.
    unsafe {
        assert_eq!(
            support.isPlugInterfaceSupported(&iid(IMidiMapping::IID)),
            kResultOk
        );
        assert_eq!(
            support.isPlugInterfaceSupported(&iid(IComponentHandler2::IID)),
            kResultFalse
        );
    }
}

#[test]
fn edits_past_the_range_clamp_or_resync() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner.as_com_ref::<IComponentHandler>().unwrap();
    // SAFETY: the calls take plain values.
    unsafe {
        assert_eq!(handler.performEdit(3, 1.000_000_1), kResultOk);
        assert_eq!(handler.performEdit(4, 1.5), kInvalidArgument);
    }
    assert_eq!(owner.take_pending(), [(3, 1.0)]);
    assert_eq!(
        owner.events.take().events,
        [
            ParameterEvent::Value {
                id: 3,
                normalized: 1.0
            },
            ParameterEvent::ValuesChanged
        ]
    );
}

/// The edits the next call would send, settled as delivered.
fn deliver(owner: &ComponentHandler, audio: bool) -> Vec<(ParamID, ParamValue)> {
    let mut sent = Vec::new();
    let taken = owner.copy_pending(&mut sent, audio);
    owner.settle_delivered(&sent, taken, audio);
    sent
}

#[test]
fn a_block_repeats_the_edits_a_call_without_audio_carried_unless_they_are_outdated() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner.as_com_ref::<IComponentHandler>().unwrap();
    // SAFETY: the calls take plain values.
    let edit = |id, value| assert_eq!(unsafe { handler.performEdit(id, value) }, kResultOk);
    for (id, value) in [(1, 0.1), (2, 0.2), (3, 0.3)] {
        edit(id, value);
    }
    assert_eq!(deliver(&owner, false).len(), 3);
    assert!(!owner.has_pending());
    // A newer edit replaces the one sent, and the processor changed the value of another.
    edit(2, 0.5);
    owner.forget_flushed(3);
    assert_eq!(deliver(&owner, false), [(2, 0.5)]);
    assert_eq!(deliver(&owner, true), [(1, 0.1), (2, 0.5)]);
    assert_eq!(deliver(&owner, true), []);

    // The plugin changed its values itself after the first edit was sent.
    edit(1, 0.1);
    deliver(&owner, false);
    edit(2, 0.2);
    // SAFETY: the call takes plain values.
    unsafe { handler.restartComponent(RestartFlags_::kParamValuesChanged) };
    assert_eq!(deliver(&owner, true), [(2, 0.2)]);
}

#[test]
fn edits_a_call_without_audio_carried_leave_room_for_new_ones() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner.as_com_ref::<IComponentHandler>().unwrap();
    let capacity = plughost_core::MAX_BLOCK_EVENTS as ParamID;
    // SAFETY: the calls take plain values.
    let edit = |id| unsafe { handler.performEdit(id, 0.5) };
    for id in 0..capacity {
        assert_eq!(edit(id), kResultOk);
    }
    assert!(!owner.can_edit(capacity));
    assert_eq!(edit(capacity), kResultFalse);
    deliver(&owner, false);
    assert!(owner.can_edit(capacity));
    assert_eq!(edit(capacity), kResultOk);
    assert_eq!(deliver(&owner, false), [(capacity, 0.5)]);
}

#[test]
fn progress_ids_are_independent_and_only_live_tasks_accept_updates() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner.as_com_ref::<IProgress>().unwrap();
    let kind = IProgress_::ProgressType_::AsyncStateRestoration;
    let mut first = 0;
    let mut second = 0;
    // SAFETY: null means an omitted description. Valid output slots are locals. The handler
    // checks the null output before writing it.
    unsafe {
        assert_eq!(
            handler.start(kind, std::ptr::null(), std::ptr::null_mut()),
            kInvalidArgument
        );
        assert_eq!(handler.start(kind, std::ptr::null(), &mut first), kResultOk);
        assert_eq!(
            handler.start(kind, std::ptr::null(), &mut second),
            kResultOk
        );
        assert_ne!(first, second);
        assert_eq!(handler.update(first, f64::NAN), kInvalidArgument);
        assert_eq!(handler.update(first, 1.01), kInvalidArgument);
        assert_eq!(handler.finish(first), kResultOk);
        assert_eq!(handler.finish(first), kResultFalse);
        assert_eq!(handler.update(first, 0.25), kResultFalse);
        for _ in 0..plughost_core::PARAMETER_EVENT_CAPACITY {
            assert_eq!(handler.update(second, 0.25), kResultOk);
        }
        assert_eq!(handler.update(second, 1.0), kResultOk);
        assert_eq!(handler.finish(second), kResultOk);
    }
    let batch = owner.events.take();
    assert!(!batch.resync_required);
    let start = |id| ParameterEvent::ProgressStarted {
        id,
        state_restoration: true,
        description: String::new(),
    };
    assert_eq!(
        batch.events,
        [
            start(first),
            start(second),
            ParameterEvent::ProgressFinished { id: first },
            ParameterEvent::ProgressUpdated {
                id: second,
                normalized: 1.0
            },
            ParameterEvent::ProgressFinished { id: second },
        ]
    );
}

#[test]
fn invalid_bus_activation_requests_never_reach_the_application() {
    let owner = ComWrapper::new(ComponentHandler::default());
    let handler = owner
        .as_com_ref::<IComponentHandlerBusActivation>()
        .unwrap();
    let input = super::super::int32(BusDirections_::kInput);
    let event = super::super::int32(MediaTypes_::kEvent);
    let audio = super::super::int32(MediaTypes_::kAudio);
    // SAFETY: the calls take plain values.
    unsafe {
        for (media, direction, index) in [
            (-1, input, 0),
            (event, -1, 0),
            (audio, input, -1),
            (event, input, plughost_core::MAX_EVENT_PORTS as i32),
            (audio, input, plughost_core::MAX_AUDIO_BUSES as i32),
        ] {
            assert_eq!(
                handler.requestBusActivation(media, direction, index, 1),
                kInvalidArgument
            );
        }
        assert_eq!(handler.requestBusActivation(event, input, 1, 1), kResultOk);
    }
    assert_eq!(
        owner.events.take().events,
        [ParameterEvent::BusActivationRequested {
            direction: AudioDirection::Input,
            id: 1,
            active: true,
            event_bus: true,
        }]
    );
}
