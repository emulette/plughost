use super::*;
use plughost_core::{Events, FactoryPresetId};

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn factory_programs_reach_the_processor_and_survive_immediate_state_save() {
    let _serial = support::serial();
    let mut original = plugin("plughost-test-delay");
    assert_eq!(original.info().metadata.url, "https://example.org/delay");
    assert_eq!(original.info().metadata.email, "delay@example.org");
    assert!(original.parameter_details(9).unwrap().info.flags.wrapping);
    assert!(!original.parameter_details(0).unwrap().info.flags.wrapping);
    let presets = original.factory_presets().unwrap();
    assert_eq!(
        presets.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["Unity", "Quarter", "Half"]
    );
    assert_eq!(presets[1].group.as_deref(), Some("Factory delay"));
    assert_eq!(presets[1].creator.as_deref(), Some("Écho"));
    assert_eq!(presets[1].description.as_deref(), Some("Quarter gain"));
    assert_eq!(presets[1].instrument.as_deref(), Some("Guitar|Electric"));
    assert_eq!(presets[1].style.as_deref(), Some("Jazz"));
    assert_eq!(presets[1].characters, ["Soft", "Warm"]);
    assert_eq!(presets[2].creator, None);
    assert!(presets[2].characters.is_empty());
    assert_eq!(
        presets[1].id,
        FactoryPresetId::Vst3 {
            unit_id: 7,
            list_id: 100,
            program_index: 1
        }
    );
    assert_eq!(
        original
            .select_factory_preset(&presets[1].id)
            .unwrap_err()
            .kind(),
        FailureKind::NotPrepared
    );
    original
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    original.set_parameter(0, 0.75).unwrap();
    original.select_factory_preset(&presets[1].id).unwrap();
    assert_eq!(original.parameter_value(0).unwrap(), Some(0.25));
    let saved = original
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(
        f64::from_le_bytes(saved.component().try_into().unwrap()),
        0.25
    );
    let mut restored = plugin("plughost-test-delay");
    restored
        .restore_state(&saved, plughost_core::StatePurpose::Project)
        .unwrap();
    restored
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let input = vec![1.0f32; 512];
    let mut output = vec![0.0f32; 512];
    let mut right = output.clone();
    restored
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[&input, &input],
            &mut [&mut output, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(output[..480].iter().all(|&value| value == 0.0));
    assert!(output[480..].iter().all(|&value| value == 0.25));
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn invalid_factory_program_identity_does_not_edit_the_current_state() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(0, 0.75).unwrap();
    let saved = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    for id in [
        FactoryPresetId::AudioUnit { number: 1 },
        FactoryPresetId::Vst3 {
            unit_id: 0,
            list_id: 100,
            program_index: 1,
        },
        FactoryPresetId::Vst3 {
            unit_id: 7,
            list_id: -1,
            program_index: 1,
        },
        FactoryPresetId::Vst3 {
            unit_id: 7,
            list_id: 100,
            program_index: -1,
        },
        FactoryPresetId::Vst3 {
            unit_id: 7,
            list_id: 100,
            program_index: 3,
        },
    ] {
        assert_eq!(
            plugin.select_factory_preset(&id).unwrap_err().kind(),
            FailureKind::InvalidInput
        );
        assert_eq!(
            plugin
                .save_state(plughost_core::StatePurpose::Project)
                .unwrap(),
            saved
        );
    }
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn a_prepared_plugin_refuses_program_data() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    let program = plugin.factory_presets().unwrap()[1].id.clone();
    assert_eq!(
        plugin.program_data(&program).unwrap(),
        0.25f64.to_le_bytes()
    );
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    // VST3 gives a program's data only of a plugin that is not prepared.
    assert_eq!(
        plugin.program_data(&program).unwrap_err().kind(),
        FailureKind::InvalidInput
    );
    assert_eq!(
        plugin
            .set_program_data(&program, &0.5f64.to_le_bytes())
            .unwrap_err()
            .kind(),
        FailureKind::InvalidInput
    );
}
