use plughost::*;

mod support;

use support::{block, delay as reference, prepared_delay as chain, spawn};

#[test]
#[ignore = "needs helper and test plugins"]
fn native_metadata_and_helper_metadata_preserve_ranges_defaults_and_groups() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut native = support::native(&reference(format));
        let mut chain = chain(format);
        assert_eq!(&chain.plugins()[0], native.info());
        assert_eq!(
            chain.parameter_details(0, 9).unwrap(),
            native.parameter_details(9).unwrap()
        );
        if format == PluginFormat::Vst3 {
            assert_eq!(
                chain.factory_presets(0).unwrap(),
                native.factory_presets().unwrap()
            );
        }
        let details = native.parameter_details(0).unwrap();
        assert_eq!(chain.parameter_details(0, 0).unwrap(), details);
        assert_eq!(details.info.default_value, Some(1.0));
        assert_eq!(details.plain_at_zero, 0.0);
        assert_eq!(
            details.plain_at_one,
            if format == PluginFormat::Vst3 {
                100.0
            } else {
                1.0
            }
        );
        assert!(!details.info.flags.discrete);
        assert_eq!(details.value, Some(details.plain_at_one));
        if format == PluginFormat::Vst3 {
            assert_eq!(details.info.units, "units");
            assert_eq!(chain.parameter_to_plain(0, 0, 0.5).unwrap(), 25.0);
        }
        chain.set_parameter(0, 0, 0.25).unwrap();
        assert_eq!(
            chain.parameter_details(0, 0).unwrap().value,
            Some(if format == PluginFormat::Vst3 {
                6.25
            } else {
                0.25
            })
        );
        let before = chain
            .save_state(0, plughost::StatePurpose::Project)
            .unwrap();
        assert_eq!(
            chain.parameter_details(0, 0).unwrap().info.default_value,
            Some(1.0)
        );
        assert_eq!(
            chain
                .save_state(0, plughost::StatePurpose::Project)
                .unwrap(),
            before
        );
        assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.25; 32]);
    }
}

#[test]
#[ignore = "needs helper and test plugins"]
fn paged_native_choice_labels_do_not_edit_parameters() {
    for (format, id, names) in [
        (PluginFormat::Vst3, 2, ["Volume", "Expression"]),
        (PluginFormat::Clap, 1, ["Normal", "Double"]),
    ] {
        let mut native = support::native(&reference(format));
        let mut chain = chain(format);
        let original = chain
            .save_state(0, plughost::StatePurpose::Project)
            .unwrap();
        for start in 0..2 {
            let page = chain.parameter_choices(0, id, start, 1).unwrap();
            assert_eq!(native.parameter_choices(id, start, 1).unwrap(), page);
            assert_eq!(page.total, 2);
            assert_eq!(
                page.choices,
                vec![ParameterChoice::new(
                    start,
                    start as f64,
                    start as f64,
                    names[start as usize].into()
                )]
            );
        }
        assert!(
            chain
                .parameter_choices(0, id, 2, 1)
                .unwrap()
                .choices
                .is_empty()
        );
        for (start, count) in [(3, 1), (0, 0), (0, 257), (u64::MAX, 1)] {
            assert_eq!(
                chain
                    .parameter_choices(0, id, start, count)
                    .unwrap_err()
                    .kind(),
                FailureKind::InvalidInput
            );
            assert_eq!(
                native
                    .parameter_choices(id, start, count)
                    .unwrap_err()
                    .kind(),
                FailureKind::InvalidInput
            );
        }
        assert_eq!(
            chain.parameter_choices(0, 0, 0, 1).unwrap_err().kind(),
            FailureKind::Unsupported
        );
        assert_eq!(
            chain.parameter_details(0, u64::MAX).unwrap_err().kind(),
            FailureKind::InvalidInput
        );
        assert_eq!(
            chain.parameter_details(5, 0).unwrap_err().kind(),
            FailureKind::InvalidInput
        );
        assert_eq!(
            chain
                .save_state(0, plughost::StatePurpose::Project)
                .unwrap(),
            original
        );
    }
}

#[test]
#[ignore = "needs helper and CLAP test plugin"]
fn constant_discrete_and_large_choice_lists_are_bounded_without_losing_values() {
    let mut chain = chain(PluginFormat::Clap);
    let details = chain.parameter_details(0, 13).unwrap();
    assert!(details.info.flags.discrete && details.info.flags.read_only && details.info.flags.list);
    assert_eq!(details.plain_at_zero, 5.0);
    assert_eq!(details.plain_at_one, 5.0);
    assert_eq!(details.info.default_value, Some(0.0));
    assert_eq!(details.groups, Some(vec![]));
    let page = chain.parameter_choices(0, 13, 0, 256).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(
        page.choices,
        vec![ParameterChoice::new(0, 0.0, 5.0, "5.000".into())]
    );
    let mut collected = Vec::new();
    for start in [0, 256, 512, 768] {
        let page = chain.parameter_choices(0, 14, start, 256).unwrap();
        assert_eq!(page.total, 1000);
        assert!(page.choices.len() <= 256);
        collected.extend(page.choices);
    }
    assert_eq!(collected.len(), 1000);
    for (index, choice) in collected.iter().enumerate() {
        assert_eq!(choice.index, index as u64);
        assert_eq!(choice.plain, index as f64);
        assert_eq!(choice.text, format!("Item {index}"));
        assert_eq!(choice.normalized, index as f64 / 999.0);
    }
}

#[test]
#[ignore = "needs helper and CLAP test plugin"]
fn clap_metadata_refresh_reads_the_new_native_range_and_default() {
    let mut native = support::native(&reference(PluginFormat::Clap));
    assert_eq!(native.parameter_details(0).unwrap().plain_at_one, 1.0);
    native.set_parameter(1, 1.0).unwrap();
    native.save_state(plughost::StatePurpose::Project).unwrap();
    let updated = native.parameter_details(0).unwrap();
    assert_eq!(updated.plain_at_one, 2.0);
    assert_eq!(updated.info.default_value, Some(0.5));
    // Inactive CLAP range changes are delivered by control flush, not an audio callback.
    let mut isolated = spawn(&[reference(PluginFormat::Clap)]);
    isolated.set_parameter(0, 1, 1.0).unwrap();
    isolated
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    assert_eq!(isolated.parameter_details(0, 0).unwrap(), updated);
}

#[test]
#[ignore = "needs helper and the semantics fixture (.ps1 or .sh build scripts)"]
fn the_parameter_named_for_low_latency_mode_lowers_the_latency() {
    /// The latency the `semantics` variant takes with its low latency mode on, and without.
    const LOW: u32 = 120;
    const NORMAL: u32 = 480;
    let mut chain = spawn(&[support::delay_variant(PluginFormat::Vst3, "semantics")]);
    support::prepare(&mut chain);
    assert_eq!(chain.latency(), NORMAL);
    let id = chain
        .parameter_for_function(0, ParameterFunction::LowLatencyMode)
        .unwrap()
        .unwrap();
    assert_eq!(
        chain
            .parameter_for_function(0, ParameterFunction::DryWetMix)
            .unwrap(),
        None
    );
    chain.set_parameter(0, id, 1.0).unwrap();
    chain.reset().unwrap();
    assert_eq!(chain.latency(), LOW);
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_plugin_without_parameter_function_names_gives_none() {
    let mut chain = spawn(&[reference(PluginFormat::Vst3)]);
    for &function in ParameterFunction::ALL {
        assert_eq!(
            chain.parameter_for_function(0, function).unwrap(),
            None,
            "{function:?}"
        );
    }
}

#[test]
#[ignore = "needs helper and the semantics fixture (.ps1 or .sh build scripts)"]
fn remote_control_pages_are_read_in_order_and_again_after_the_plugin_changes_them() {
    let page = |section: &str, id, name: &str, parameters, for_preset| {
        RemoteControlPage::new(section.into(), id, name.into(), parameters, for_preset)
    };
    let levels = page(
        "Main",
        10,
        "Levels",
        [Some(0), Some(1), None, None, None, None, None, None],
        false,
    );
    let sparse = page(
        "Main",
        11,
        "Sparse",
        [None, None, None, Some(1), None, None, None, None],
        false,
    );
    let preset = page(
        "Preset",
        12,
        "Loaded",
        [Some(0), None, None, None, None, None, None, None],
        true,
    );
    let plugin = support::delay_variant(PluginFormat::Clap, "semantics");
    let mut chain = spawn(std::slice::from_ref(&plugin));
    assert_eq!(
        chain.remote_control_pages(0).unwrap(),
        [levels.clone(), sparse.clone()]
    );
    let _ = chain.take_parameter_events(0).unwrap();
    // The fixture adds a page for the preset once the host writes a parameter while it is
    // inactive, or a state is loaded.
    chain.set_parameter(0, 0, 0.5).unwrap();
    let events = chain.take_parameter_events(0).unwrap().events;
    assert!(
        events.contains(&ParameterEvent::RemoteControlsChanged),
        "{events:?}"
    );
    let all = [levels.clone(), sparse.clone(), preset];
    assert_eq!(chain.remote_control_pages(0).unwrap(), all);

    // A state restores into a fresh instance, whose pages the chain says to read again.
    let mut fresh = spawn(&[plugin]);
    let state = chain.save_state(0, StatePurpose::Preset).unwrap();
    let _ = fresh.take_parameter_events(0).unwrap();
    fresh
        .restore_state(0, &state, StatePurpose::Preset)
        .unwrap();
    let events = fresh.take_parameter_events(0).unwrap().events;
    assert!(
        events.contains(&ParameterEvent::RemoteControlsChanged),
        "{events:?}"
    );
    assert_eq!(fresh.remote_control_pages(0).unwrap(), all);
}

#[test]
#[ignore = "needs helper and the compatibility fixture (.ps1 or .sh build scripts)"]
fn a_parameter_of_a_replaced_class_maps_to_the_one_the_plugin_names() {
    let first = PluginId::new(PluginFormat::Vst3, "56535432706C676864656C6179000000");
    let second = PluginId::new(PluginFormat::Vst3, "706C7567686F737444656C61790000FF");
    let mut chain = spawn(&[support::delay_variant(PluginFormat::Vst3, "compatibility")]);
    // The gain, parameter 0, takes the place of parameter 7 of the first class only.
    assert_eq!(chain.compatible_parameter(0, &first, 7).unwrap(), Some(0));
    assert_eq!(chain.compatible_parameter(0, &first, 8).unwrap(), None);
    assert_eq!(chain.compatible_parameter(0, &second, 7).unwrap(), None);
}

#[test]
#[ignore = "needs helper and test plugins"]
fn optional_meter_queries_distinguish_missing_features_and_bad_arguments() {
    let mut chain = spawn(&[reference(PluginFormat::Vst3), reference(PluginFormat::Clap)]);
    for slot in 0..2 {
        for error in [
            chain.gain_adjustment_db(slot).unwrap_err(),
            chain.mini_curves(slot, MAX_MINI_CURVE_POINTS).unwrap_err(),
            chain.mini_curves_changed(slot).unwrap_err(),
            chain.stop_observing_mini_curves(slot).unwrap_err(),
            chain
                .frequency_response(slot, &[0.0; MAX_RESPONSE_FREQUENCIES])
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), FailureKind::Unsupported);
        }
    }
    for points in [0, MAX_MINI_CURVE_POINTS + 1] {
        assert!(matches!(
            chain.mini_curves(0, points),
            Err(Error::Input {
                slot: Some(0),
                error: InputError::MiniCurvePoints
            })
        ));
    }
    for hz in [
        &[][..],
        &[-1.0],
        &[f64::NAN],
        &[f64::INFINITY],
        &[100.0; MAX_RESPONSE_FREQUENCIES + 1],
    ] {
        assert!(matches!(
            chain.frequency_response(0, hz),
            Err(Error::Input {
                slot: Some(0),
                error: InputError::ResponseFrequencies
            })
        ));
    }
    assert!(matches!(
        chain.mini_curves_changed(2),
        Err(Error::Input {
            slot: Some(2),
            error: InputError::Slot
        })
    ));
    assert!(!chain.parameters(0).unwrap().is_empty());
}

#[test]
#[ignore = "needs helper and synth CLAP fixture"]
fn clap_voice_info_describes_the_active_patch_and_changes_are_forwarded() {
    let plugin = support::synth(PluginFormat::Clap);
    let mut chain = spawn(&[plugin]);
    assert_eq!(chain.voice_info(0).unwrap(), None);
    let _ = chain.take_parameter_events(0).unwrap();
    let config = chain
        .main_bus_config(48_000.0, 128, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let events = chain.take_parameter_events(0).unwrap();
    assert!(
        events.events.contains(&ParameterEvent::VoiceInfoChanged),
        "{events:?}"
    );
    assert_eq!(
        chain.voice_info(0).unwrap(),
        Some(VoiceInfo {
            count: 16,
            capacity: 16,
            supports_overlapping_notes: true,
        })
    );
    assert_eq!(chain.hovered_parameter(0).unwrap(), None);
    assert!(matches!(
        chain.voice_info(1),
        Err(Error::Input {
            error: InputError::Slot,
            ..
        })
    ));
}

#[test]
#[ignore = "needs helper and CLAP fixture"]
fn a_project_path_is_checked_even_for_an_effect_without_these_extensions() {
    let plugin = reference(PluginFormat::Clap);
    let mut chain = spawn(std::slice::from_ref(&plugin));
    let mut track = ProjectElement::new(ProjectElementKind::Track);
    track.track = Some(ProjectTrackKind::Audio);
    track.name = Some("대사".into());
    track.index = Some(0);
    track.color = Some(TrackColor::rgb(1, 2, 3));
    chain
        .set_project_location(0, std::slice::from_ref(&track))
        .unwrap();
    chain.set_middle_c_octave(0, -1).unwrap();
    track.name = Some("a\0b".into());
    assert!(matches!(
        chain.set_project_location(0, &[track]),
        Err(Error::Input {
            error: InputError::ProjectLocation,
            ..
        })
    ));
    assert!(matches!(
        chain.set_middle_c_octave(1, 4),
        Err(Error::Input {
            error: InputError::Slot,
            ..
        })
    ));
    chain
        .insert_slot(0, &ChainSlot::from(plugin.clone()))
        .unwrap();
    chain.move_slot(1, 0).unwrap();
    chain.remove_slot(1).unwrap();
    let mut recovered = chain.recover(&[ChainSlot::from(plugin)]).unwrap();
    recovered.set_project_location(0, &[]).unwrap();
    let config = recovered
        .main_bus_config(48_000.0, 128, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    recovered.prepare_audio(&config).unwrap();
    assert_eq!(recovered.voice_info(0).unwrap(), None);
    assert_eq!(recovered.hovered_parameter(0).unwrap(), None);
}
