use plughost::*;

mod support;

use support::{block, prepared_delay as chain};

#[test]
#[ignore = "needs helper and test plugins"]
fn native_edit_notifications_survive_helper_transport_and_overflow() {
    let mut clap = chain(PluginFormat::Clap);
    let _ = clap.take_parameter_events(0).unwrap();
    for _ in 0..100 {
        clap.set_parameter(0, 0, 0.5).unwrap();
        block(&mut clap, 4, 1.0);
    }
    let batch = clap.take_parameter_events(0).unwrap();
    // The helper's queue overflowed, which the batch tells across the connection; how it counts
    // what it dropped is plughost-core's to test.
    assert_eq!(batch.events.len(), plughost_core::PARAMETER_EVENT_CAPACITY);
    assert!(batch.dropped > 0);
    assert!(batch.resync_required);
    assert_eq!(
        &batch.events[batch.events.len() - 3..],
        &[
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.5
            },
            ParameterEvent::EndEdit { id: 0 },
        ]
    );
    assert!(clap.take_parameter_events(0).unwrap().events.is_empty());
    assert_eq!(
        clap.parameters(0)
            .unwrap()
            .iter()
            .find(|(info, _)| info.id == 0)
            .unwrap()
            .1,
        Some(0.5)
    );
}

#[test]
#[ignore = "needs helper and test plugins"]
fn dynamic_flags_refresh_process_validation_without_consuming_app_events() {
    let mut vst3 = chain(PluginFormat::Vst3);
    let _ = vst3.take_parameter_events(0).unwrap();
    assert!(!vst3.parameter_details(0, 0).unwrap().info.flags.read_only);
    vst3.set_parameter(0, 7, 1.0).unwrap();
    let input = [0.0f32; 4];
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    let automation = [AutomationEvent::new(0, ParameterChange::new(0, 0, 0.75))];
    assert!(matches!(
        <Chain as plughost_core::render::Process<f32>>::validate_automation(&mut vst3, &automation),
        Err(Error::Input {
            slot: Some(0),
            error: InputError::ReadOnlyParameter { id: 0 }
        })
    ));
    let error = vst3
        .process_audio_f32(
            &BlockContext::new(4),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &automation,
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Input {
            slot: Some(0),
            error: InputError::ReadOnlyParameter { id: 0 }
        }
    ));
    let batch = vst3.take_parameter_events(0).unwrap();
    assert!(batch.events.contains(&ParameterEvent::MetadataChanged));
    assert!(
        batch
            .events
            .contains(&ParameterEvent::Dirty { dirty: true })
    );
    assert!(batch.events.windows(3).any(|events| events
        == [
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.25
            },
            ParameterEvent::EndEdit { id: 0 }
        ]));
    assert!(vst3.parameter_details(0, 0).unwrap().info.flags.read_only);
    vst3.set_parameter(0, 7, 0.0).unwrap();
    vst3.process_audio_f32(
        &BlockContext::new(4),
        &[&input, &input],
        &mut [&mut left, &mut right],
        &automation,
        &Events::new(),
        &mut Events::for_block(),
    )
    .unwrap();
    assert!(!vst3.parameter_details(0, 0).unwrap().info.flags.read_only);
    assert!(
        vst3.take_parameter_events(0)
            .unwrap()
            .events
            .contains(&ParameterEvent::MetadataChanged)
    );
    // Reset clears audio only; the controller still reports the gain as read-only.
    vst3.set_parameter(0, 7, 1.0).unwrap();
    vst3.reset().unwrap();
    assert!(vst3.take_parameter_events(0).unwrap().resync_required);
    assert!(vst3.parameter_details(0, 0).unwrap().info.flags.read_only);
    assert!(matches!(
        vst3.process_audio_f32(
            &BlockContext::new(4),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &automation,
            &Events::new(),
            &mut Events::for_block(),
        ),
        Err(Error::Input {
            slot: Some(0),
            error: InputError::ReadOnlyParameter { id: 0 }
        })
    ));
    vst3.set_parameter(0, 7, 0.0).unwrap();
    vst3.process_audio_f32(
        &BlockContext::new(4),
        &[&input, &input],
        &mut [&mut left, &mut right],
        &automation,
        &Events::new(),
        &mut Events::for_block(),
    )
    .unwrap();
}

#[test]
#[ignore = "needs helper and test plugins"]
fn replacing_slot_state_invalidates_the_consumer_parameter_view() {
    let mut chain = chain(PluginFormat::Clap);
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    let _ = chain.take_parameter_events(0).unwrap();
    chain
        .restore_state(0, &state, plughost::StatePurpose::Project)
        .unwrap();
    let batch = chain.take_parameter_events(0).unwrap();
    assert!(batch.resync_required);
    assert_eq!(batch.dropped, 0);
    assert!(batch.events.contains(&ParameterEvent::MetadataChanged));
    assert!(batch.events.contains(&ParameterEvent::ValuesChanged));
}

#[test]
#[ignore = "needs helper and the meters CLAP fixture"]
fn a_flood_of_meter_values_does_not_make_the_helper_read_the_parameters_again() {
    // 200 meters report their values every block; small blocks come many times between two
    // helper ticks. The fixture counts the parameter value reads it serves.
    const VALUE_READS: u64 = 15;
    let mut chain = support::spawn(&[support::delay_variant(PluginFormat::Clap, "meters")]);
    support::prepare(&mut chain);
    let reads = |chain: &mut Chain| {
        let (_, value) = chain
            .parameters(0)
            .unwrap()
            .into_iter()
            .find(|(info, _)| info.id == VALUE_READS)
            .unwrap();
        chain
            .parameter_to_plain(0, VALUE_READS, value.unwrap())
            .unwrap()
            .round() as u64
    };
    let one_read = {
        let before = reads(&mut chain);
        reads(&mut chain) - before
    };
    let before = reads(&mut chain);
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(300) {
        block(&mut chain, 64, 1.0);
    }
    // Only this read; the helper read none for the values the meters reported.
    assert_eq!(reads(&mut chain) - before, one_read);
}

#[test]
#[ignore = "needs helper and the routing-restart-on-activate CLAP fixture"]
fn a_preparation_that_fails_keeps_the_parameter_events_of_activation() {
    // The fixture reports changed values as it activates, then asks to be restarted from every
    // activation, which fails the preparation once the activations it allows ran out.
    let mut chain = support::spawn(&[support::fixture(
        PluginFormat::Clap,
        "plughost-test-routing-restart-on-activate",
        "com.studio.plughost.test-routing",
    )]);
    let _ = chain.take_parameter_events(0).unwrap();
    let config = support::stereo_config(&mut chain);
    let error = chain.prepare_audio(&config).unwrap_err();
    assert_eq!(error.kind(), FailureKind::Configuration, "{error}");
    let batch = chain.take_parameter_events(0).unwrap();
    assert!(
        batch.events.contains(&ParameterEvent::ValuesChanged),
        "{batch:?}"
    );
}

#[test]
#[ignore = "needs helper and semantics VST3 fixture"]
fn vst3_controller_notices_refresh_names_without_changing_live_routing() {
    let mut chain = support::spawn(&[support::delay_variant(PluginFormat::Vst3, "semantics")]);
    let buses = chain.audio_buses(0).unwrap();
    assert_eq!(buses[0].default_active, Some(true));
    assert_eq!(buses[0].control_voltage, Some(false));
    assert_eq!(buses[1].default_active, Some(false));
    assert_eq!(buses[1].control_voltage, Some(true));
    assert_eq!(buses[1].active, None);
    support::prepare(&mut chain);
    let mut prepared = chain.audio_buses(0).unwrap();
    assert_eq!(prepared[1].name, "Output");
    assert_eq!(prepared[1].active, Some(true));
    let mut ports = chain.event_ports(0).unwrap();
    assert_eq!(ports[1].name, "Notes");
    let _ = chain.take_parameter_events(0).unwrap();

    chain.set_parameter(0, 7, 1.0).unwrap();
    // Process before reading the notification to exercise independent restart-flag consumers.
    block(&mut chain, 4, 1.0);
    let batch = chain.take_parameter_events(0).unwrap();
    assert!(!batch.resync_required);
    assert!(batch.events.windows(5).any(|group| group
        == [
            ParameterEvent::BeginGroupEdit,
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.25
            },
            ParameterEvent::EndEdit { id: 0 },
            ParameterEvent::EndGroupEdit,
        ]));
    assert!(batch.events.windows(3).any(|task| matches!(task, [
        ParameterEvent::ProgressStarted { id, state_restoration: false, description },
        ParameterEvent::ProgressUpdated { id: updated, normalized: 0.5 },
        ParameterEvent::ProgressFinished { id: finished },
    ] if id == updated && id == finished && description == "Envelope Δ")));
    assert!(
        batch
            .events
            .contains(&ParameterEvent::BusActivationRequested {
                direction: AudioDirection::Output,
                id: 0,
                active: false,
                event_bus: false,
            })
    );
    assert!(batch.events.contains(&ParameterEvent::BusTitlesChanged));
    // The controller-only MIDI input has no native event bus whose name could be queried.
    ports[1].name = "Triggers".into();
    assert_eq!(chain.event_ports(0).unwrap(), ports);
    // The first block also publishes the output's silence flags.
    assert_eq!(prepared[1].output_mask, None);
    prepared[1].output_mask = Some(0);
    prepared[1].name = "Envelope".into();
    assert_eq!(chain.audio_buses(0).unwrap(), prepared);
    chain.set_parameter(0, 7, 0.0).unwrap();
    prepared[1].name = "Output".into();
    assert_eq!(chain.audio_buses(0).unwrap(), prepared);
    ports[1].name = "Notes".into();
    assert_eq!(chain.event_ports(0).unwrap(), ports);
}

#[test]
#[ignore = "needs helper and semantics VST3 fixture"]
fn resynchronization_preserves_requests_from_the_activated_instance() {
    let check = |chain: &mut Chain| {
        let batch = chain.take_parameter_events(0).unwrap();
        assert!(batch.resync_required);
        assert!(batch.events.contains(&ParameterEvent::MetadataChanged));
        assert!(
            batch
                .events
                .contains(&ParameterEvent::BusActivationRequested {
                    direction: AudioDirection::Output,
                    id: 0,
                    active: true,
                    event_bus: true,
                })
        );
        assert!(batch.events.windows(3).any(|events| matches!(events, [
            ParameterEvent::ProgressStarted { id, state_restoration: true, .. },
            ParameterEvent::ProgressUpdated { id: updated, normalized: 0.25 },
            ParameterEvent::ProgressFinished { id: finished },
        ] if id == updated && id == finished)));
        assert!(chain.take_parameter_events(0).unwrap().events.is_empty());
    };
    let mut chain = support::spawn(&[support::delay_variant(PluginFormat::Vst3, "semantics")]);
    support::prepare(&mut chain);
    check(&mut chain);
    chain.reset().unwrap();
    check(&mut chain);
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    check(&mut chain);

    // Selecting a program activates the candidate before the plugin can refuse the program.
    // A refused candidate's requests must not displace or join the live instance's edit.
    chain.set_parameter(0, 7, 1.0).unwrap();
    let invalid = FactoryPresetId::Vst3 {
        unit_id: 0,
        list_id: 100,
        program_index: 1,
    };
    assert_eq!(
        chain.select_factory_preset(0, &invalid).unwrap_err().kind(),
        FailureKind::InvalidInput
    );
    let batch = chain.take_parameter_events(0).unwrap();
    assert!(!batch.resync_required);
    assert!(batch.events.contains(&ParameterEvent::EndGroupEdit));
    assert!(!batch.events.iter().any(|event| matches!(
        event,
        ParameterEvent::BusActivationRequested {
            event_bus: true,
            ..
        } | ParameterEvent::ProgressStarted {
            state_restoration: true,
            ..
        }
    )));
}
