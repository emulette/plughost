use plughost::*;
mod support;

use support::{block, delay, delay_variant, prepare, spawn};

fn spawn_delay() -> Chain {
    spawn(&[delay(PluginFormat::Vst3)])
}

/// The program's values reach the chain's parameter events and its values, as formats' tests see
/// them reach the plugin.
#[test]
#[ignore = "needs helper and test plugins"]
fn a_selected_factory_program_tells_the_chain_its_values_changed() {
    let mut chain = spawn_delay();
    prepare(&mut chain);
    let presets = chain.factory_presets(0).unwrap();
    chain.set_parameter(0, 0, 0.75).unwrap();
    chain.select_factory_preset(0, &presets[1].id).unwrap();
    let events = chain.take_parameter_events(0).unwrap();
    assert!(events.resync_required);
    assert!(events.events.contains(&ParameterEvent::MetadataChanged));
    assert!(events.events.contains(&ParameterEvent::ValuesChanged));
    assert!(!events.events.iter().any(|event| matches!(event,
        ParameterEvent::Value { id: 0, normalized } if *normalized == 0.75)));
    let parameters = chain.parameters(0).unwrap();
    assert_eq!(
        parameters.iter().find(|(info, _)| info.id == 0).unwrap().1,
        Some(0.25)
    );
}

#[test]
#[ignore = "needs helper and test plugins"]
fn failed_factory_program_selection_preserves_live_delay_history() {
    let mut chain = spawn_delay();
    prepare(&mut chain);
    chain.set_parameter(0, 0, 0.75).unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.75; 32]);
    let invalid = FactoryPresetId::Vst3 {
        unit_id: 0,
        list_id: 100,
        program_index: 1,
    };
    assert_eq!(
        chain.select_factory_preset(0, &invalid).unwrap_err().kind(),
        FailureKind::InvalidInput
    );
    assert_eq!(block(&mut chain, 64, 0.0), vec![0.75; 64]);
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_factory_program_is_selected_when_the_controller_refuses_every_write() {
    // The controller answers `kResultFalse` to every `setParamNormalized`; the program change
    // still reaches the processor.
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "refuse-writes")]);
    prepare(&mut chain);
    let presets = chain.factory_presets(0).unwrap();
    assert_eq!(presets[1].name, "Quarter");
    chain.select_factory_preset(0, &presets[1].id).unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.25; 32]);
}

#[test]
#[ignore = "needs helper and test plugins"]
fn an_explicit_program_edit_applies_latency_and_a_refusal_keeps_the_live_program() {
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "semantics")]);
    prepare(&mut chain);
    let presets = chain.factory_presets(0).unwrap();
    assert_eq!(chain.latency(), 480);
    // The controller enables low latency only on an explicit selection of Quarter.
    chain.select_factory_preset(0, &presets[1].id).unwrap();
    assert_eq!(chain.latency(), 120);
    let samples = block(&mut chain, 512, 1.0);
    assert_eq!(&samples[..120], &[0.0; 120]);
    assert_eq!(&samples[120..], &[0.25; 392]);
    // The same controller refuses Half, leaving Quarter and its audio history intact.
    assert_eq!(
        chain
            .select_factory_preset(0, &presets[2].id)
            .unwrap_err()
            .kind(),
        FailureKind::State
    );
    assert_eq!(chain.latency(), 120);
    assert_eq!(block(&mut chain, 64, 0.0), vec![0.25; 64]);
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_program_s_data_set_back_after_a_change_gives_its_sound_again() {
    let mut chain = spawn_delay();
    prepare(&mut chain);
    let presets = chain.factory_presets(0).unwrap();
    let (unity, half) = (&presets[0].id, &presets[2].id);
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[1.0; 32]);
    // The test delay's program data is its gain, which takes effect at once for the selected
    // program, Unity, and which its state keeps.
    let saved = chain.program_data(0, unity).unwrap();
    assert_eq!(saved, 1.0f64.to_le_bytes());
    chain
        .set_program_data(0, unity, &0.75f64.to_le_bytes())
        .unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.75; 32]);
    assert_eq!(chain.program_data(0, unity).unwrap(), 0.75f64.to_le_bytes());
    assert_eq!(chain.program_data(0, half).unwrap(), 0.5f64.to_le_bytes());
    // Selecting another program leaves the project's edit of Unity in place.
    chain.select_factory_preset(0, half).unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.5; 32]);
    chain.select_factory_preset(0, unity).unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[0.75; 32]);
    chain.set_program_data(0, unity, &saved).unwrap();
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[1.0; 32]);
    // Refused data leaves the active instance as it was.
    assert_eq!(
        chain.set_program_data(0, unity, &[]).unwrap_err().kind(),
        FailureKind::State
    );
    assert_eq!(&block(&mut chain, 512, 1.0)[480..], &[1.0; 32]);
    let unlisted = FactoryPresetId::Vst3 {
        unit_id: 0,
        list_id: 100,
        program_index: 1,
    };
    // A program of another format is one the plugin does not list either, as it is for the
    // plugin hosted in process.
    for program in [unlisted, FactoryPresetId::AudioUnit { number: 0 }] {
        assert_eq!(
            chain.program_data(0, &program).unwrap_err().kind(),
            FailureKind::InvalidInput
        );
        assert_eq!(
            chain
                .set_program_data(0, &program, &saved)
                .unwrap_err()
                .kind(),
            FailureKind::InvalidInput
        );
    }
    let mut clap = spawn(&[delay(PluginFormat::Clap)]);
    assert_eq!(
        clap.program_data(0, unity).unwrap_err().kind(),
        FailureKind::Unsupported
    );
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_plugin_that_keeps_no_user_presets_lists_none_and_is_given_none() {
    let mut chain = spawn_delay();
    assert!(chain.user_presets(0).unwrap().is_empty());
    assert_eq!(
        chain.select_user_preset(0, -1).unwrap_err().kind(),
        FailureKind::Unsupported
    );
}
