//! Routed audio is exercised through real native plugins and the supervised helper.
use plughost::*;
mod support;

use support::{routing, spawn};

fn chain(format: PluginFormat, slots: usize) -> Chain {
    spawn(&vec![routing(format); slots])
}
fn ids(format: PluginFormat) -> (u64, u64, u64, u64) {
    match format {
        PluginFormat::Vst3 => (0, 1, 0, 1),
        PluginFormat::Clap => (20, 21, 30, 31),
        _ => unreachable!(),
    }
}
fn bus(id: u64, layout: Layout) -> AudioBusConfig {
    AudioBusConfig::new(id, layout, true)
}
fn route(
    id: u64,
    layout: Layout,
    source: AudioSource,
    adaptation: ChannelAdaptation,
) -> AudioInputRoute {
    AudioInputRoute::new(bus(id, layout), source).with_adaptation(adaptation)
}
fn config(format: PluginFormat, precision: SampleFormat) -> RoutedChainConfig {
    let (key, main, auxiliary, out) = ids(format);
    RoutedChainConfig::new(
        48_000.0,
        16,
        precision,
        vec![Layout::Mono, Layout::Stereo],
        vec![{
            let mut value = SlotAudioConfig::new(
                vec![
                    route(
                        key,
                        Layout::Mono,
                        AudioSource::External { bus: 0 },
                        ChannelAdaptation::Exact,
                    ),
                    route(
                        main,
                        Layout::Stereo,
                        AudioSource::External { bus: 1 },
                        ChannelAdaptation::Exact,
                    ),
                ],
                vec![bus(auxiliary, Layout::Stereo), bus(out, Layout::Stereo)],
            );
            value.configuration = (format == PluginFormat::Clap).then_some(101);
            value
        }],
    )
}
fn options() -> RenderOptions {
    RenderOptions::new(TailPolicy::Reported, 0.0)
}
fn input(frames: usize) -> Vec<Vec<f64>> {
    vec![
        vec![0.25; frames],
        vec![0.123456789123; frames],
        vec![0.765432198765; frames],
    ]
}
fn run(chain: &mut Chain, input: &[Vec<f64>]) -> Vec<Vec<f64>> {
    render(
        chain,
        &input.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        input[0].len(),
        &Events::new(),
        &options(),
    )
    .unwrap()
    .channels
}
fn assert_audio(format: PluginFormat, actual: &[Vec<f64>], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    let mut expected = expected.to_vec();
    if format == PluginFormat::Clap && expected.len() == 4 {
        expected.rotate_left(2);
    }
    for (channel, expected) in actual.iter().zip(expected) {
        assert!(
            channel
                .iter()
                .all(|sample| (sample - expected).abs() < 1e-14),
            "{channel:?} != {expected}"
        );
    }
}

#[test]
#[ignore = "needs helper and native routing fixtures"]
fn native_bus_identity_f64_sidechain_render_and_bypass() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = chain(format, 1);
        let buses = chain.audio_buses(0).unwrap();
        let main = buses
            .iter()
            .find(|bus| bus.direction == AudioDirection::Input && bus.role == AudioBusRole::Main)
            .unwrap();
        assert_eq!(main.index, u32::from(format == PluginFormat::Vst3));
        assert_eq!(main.id, ids(format).1);
        let configurations = chain.audio_configurations(0).unwrap();
        if format == PluginFormat::Clap {
            assert!(
                configurations
                    .iter()
                    .any(|configuration| configuration.id == 101)
            );
        }
        let negotiated = chain
            .prepare_audio(&config(format, SampleFormat::F64))
            .unwrap();
        assert_eq!(negotiated.len(), 1);
        assert_eq!(negotiated[0].len(), 4);
        let mut empty = [Vec::<f64>::new(), Vec::new(), Vec::new(), Vec::new()];
        chain
            .process_audio_f64(
                &BlockContext::new(0),
                &[&[], &[], &[]],
                &mut empty.iter_mut().map(Vec::as_mut_slice).collect::<Vec<_>>(),
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        assert!(empty.iter().all(Vec::is_empty));
        let audio = input(37);
        assert_audio(
            format,
            &run(&mut chain, &audio),
            &[audio[1][0], 0.25, audio[1][0] * 0.75, audio[2][0] * 0.75],
        );
        assert_eq!(chain.bypass(0).unwrap().enabled, Some(false));
        chain.set_bypass(0, true).unwrap();
        assert_eq!(chain.bypass(0).unwrap().enabled, Some(true));
        assert_audio(
            format,
            &run(&mut chain, &audio),
            &[audio[1][0], 0.25, audio[1][0], audio[2][0]],
        );
    }
}

#[test]
#[ignore = "needs helper and native routing fixtures"]
fn routed_state_reset_recovery_and_failed_reprepare_preserve_contract() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = chain(format, 1);
        let valid = config(format, SampleFormat::F64);
        chain.prepare_audio(&valid).unwrap();
        chain.set_parameter(0, 0, 0.5).unwrap();
        let state = chain
            .save_state(0, plughost::StatePurpose::Project)
            .unwrap();
        let audio = input(17);
        let expected = [audio[1][0], 0.25, audio[1][0] * 0.375, audio[2][0] * 0.375];
        let mut rejected = valid.clone();
        rejected.sample_rate = 12_345.0;
        assert!(chain.prepare_audio(&rejected).is_err());
        assert_audio(format, &run(&mut chain, &audio), &expected);
        chain.reprepare().unwrap();
        assert_audio(format, &run(&mut chain, &audio), &expected);
        chain.reset().unwrap();
        assert_audio(format, &run(&mut chain, &audio), &expected);
        chain.set_parameter(0, 0, 1.0).unwrap();
        chain
            .restore_state(0, &state, plughost::StatePurpose::Project)
            .unwrap();
        assert_audio(format, &run(&mut chain, &audio), &expected);
        chain = chain.recover(&support::initial(&chain)).unwrap();
        assert_audio(
            format,
            &run(&mut chain, &audio),
            &[audio[1][0], 0.25, audio[1][0] * 0.75, audio[2][0] * 0.75],
        );
        chain
            .restore_state(0, &state, plughost::StatePurpose::Project)
            .unwrap();
        assert_audio(format, &run(&mut chain, &audio), &expected);
    }
}

#[test]
#[ignore = "needs helper and native routing fixtures"]
fn precision_rejection_preserves_output_and_f32_legacy_entry_uses_routing() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = chain(format, 1);
        chain
            .prepare_audio(&config(format, SampleFormat::F64))
            .unwrap();
        let mut output = vec![vec![99.0f32; 4]; 4];
        let result = chain.process_audio_f32(
            &BlockContext::new(4),
            &[&[0.25; 4], &[0.5; 4], &[0.75; 4]],
            &mut output.iter_mut().map(Vec::as_mut_slice).collect::<Vec<_>>(),
            &[],
            &Events::new(),
            &mut Events::for_block(),
        );
        assert!(matches!(
            result,
            Err(Error::Input {
                error: InputError::AudioSampleFormat,
                ..
            })
        ));
        assert_eq!(output, vec![vec![99.0; 4]; 4]);
        chain
            .prepare_audio(&config(format, SampleFormat::F32))
            .unwrap();
        chain
            .process_audio_f32(
                &BlockContext::new(4),
                &[&[0.25; 4], &[0.5; 4], &[0.75; 4]],
                &mut output.iter_mut().map(Vec::as_mut_slice).collect::<Vec<_>>(),
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        let mut expected = vec![vec![0.5; 4], vec![0.25; 4], vec![0.375; 4], vec![0.5625; 4]];
        if format == PluginFormat::Clap {
            expected.rotate_left(2);
        }
        assert_eq!(output, expected);
        let wrong = render(
            &mut chain,
            &[&[0.0f64; 0], &[0.0f64; 0], &[0.0f64; 0]],
            0,
            &Events::new(),
            &options(),
        );
        assert!(matches!(
            wrong,
            Err(Error::Input {
                error: InputError::AudioSampleFormat,
                ..
            })
        ));
        let config = chain
            .main_bus_config(48_000.0, 16, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        chain.reprepare().unwrap();
        let legacy = render(
            &mut chain,
            &[&[0.5f32; 4], &[0.75f32; 4]],
            4,
            &Events::new(),
            &options(),
        )
        .unwrap();
        assert_eq!(legacy.channels, vec![vec![0.5; 4], vec![0.75; 4]]);
    }
}

#[test]
#[ignore = "needs helper and native routing fixtures"]
fn serial_previous_bus_and_explicit_mono_stereo_adaptation() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = chain(format, 2);
        let (key, main, _, out) = ids(format);
        let routed = RoutedChainConfig::new(
            48_000.0,
            16,
            SampleFormat::F64,
            vec![Layout::Mono, Layout::Stereo],
            vec![
                {
                    let mut value = SlotAudioConfig::new(
                        vec![route(
                            main,
                            Layout::Mono,
                            AudioSource::External { bus: 0 },
                            ChannelAdaptation::Exact,
                        )],
                        vec![bus(out, Layout::Mono)],
                    );
                    value.configuration = (format == PluginFormat::Clap).then_some(100);
                    value
                },
                {
                    let mut value = SlotAudioConfig::new(
                        vec![
                            route(
                                key,
                                Layout::Mono,
                                AudioSource::External { bus: 1 },
                                ChannelAdaptation::StereoToMono,
                            ),
                            route(
                                main,
                                Layout::Stereo,
                                AudioSource::Previous { bus: out },
                                ChannelAdaptation::MonoToStereo,
                            ),
                        ],
                        vec![bus(out, Layout::Stereo)],
                    );
                    value.configuration = (format == PluginFormat::Clap).then_some(101);
                    value
                },
            ],
        );
        chain.prepare_audio(&routed).unwrap();
        let audio = vec![vec![0.123456789123; 33], vec![0.25; 33], vec![0.5; 33]];
        assert_audio(format, &run(&mut chain, &audio), &[audio[0][0] * 0.625; 2]);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and the VST3 SDK example fixtures"]
fn replacing_a_slot_instance_keeps_its_bypass_unless_the_change_sets_it() {
    use plughost::StatePurpose::Project;
    // Apple's AUMatrixReverb, 'aufx' 'mrev' 'appl', which has factory presets. Audio Unit bypass
    // is a property outside the state.
    let reverb = PluginRef::audio_unit("617566786D7265766170706C");
    let mut chain = spawn(&[reverb]);
    support::prepare(&mut chain);
    chain.set_bypass(0, true).unwrap();
    let saved = chain.save_state(0, Project).unwrap();
    chain.restore_state(0, &saved, Project).unwrap();
    assert_eq!(chain.bypass(0).unwrap().enabled, Some(true));
    let presets = chain.factory_presets(0).unwrap();
    chain.select_factory_preset(0, &presets[0].id).unwrap();
    assert_eq!(chain.bypass(0).unwrap().enabled, Some(true));
    // AGain keeps its bypass parameter in its state, so a restored state sets it.
    let mut chain = spawn(&[support::fixture(
        PluginFormat::Vst3,
        "again",
        "84E8DE5F92554F5396FAE4133C935A18",
    )]);
    support::prepare(&mut chain);
    let active = chain.save_state(0, Project).unwrap();
    chain.set_bypass(0, true).unwrap();
    let bypassed = chain.save_state(0, Project).unwrap();
    chain.restore_state(0, &active, Project).unwrap();
    assert_eq!(chain.bypass(0).unwrap().enabled, Some(false));
    chain.restore_state(0, &bypassed, Project).unwrap();
    assert_eq!(chain.bypass(0).unwrap().enabled, Some(true));
}

#[test]
#[ignore = "needs helper and native routing fixtures"]
fn plugins_process_with_subnormal_numbers_flushed_to_zero_unless_the_chain_keeps_them() {
    // The delay fixtures multiply each delayed sample by their unit gain.
    let subnormal = f32::MIN_POSITIVE / 2.0;
    assert!(subnormal.is_subnormal());
    let passes = |chain: &mut Chain, input: f32, expected: f32| {
        let channel = vec![input; 2048];
        let options = RenderOptions::new(TailPolicy::Reported, 0.0);
        let rendered = render(chain, &[&channel, &channel], 2048, &Events::new(), &options);
        chain.reset().unwrap();
        rendered
            .unwrap()
            .channels
            .iter()
            .all(|channel| channel.iter().all(|&sample| sample == expected))
    };
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        for keep in [false, true] {
            let mut options = SpawnOptions::default();
            options.keep_subnormals = keep;
            // An entry of the caller's for the helper's own variable does not decide it.
            options.environment = vec![(
                plughost_core::ipc::KEEP_SUBNORMALS_VARIABLE.into(),
                if keep { "0" } else { "1" }.into(),
            )];
            let slots = [ChainSlot::new(support::delay(format))];
            let mut chain = Chain::spawn(&support::helper(), &slots, &options).unwrap();
            support::prepare(&mut chain);
            let expected = if keep { subnormal } else { 0.0 };
            assert!(passes(&mut chain, 0.25, 0.25), "{format:?}");
            assert!(
                passes(&mut chain, subnormal, expected),
                "{format:?}, kept: {keep}"
            );
            let mut recovered = chain.recover(&slots).unwrap();
            assert!(
                passes(&mut recovered, subnormal, expected),
                "{format:?}, kept: {keep}, recovered"
            );
        }
    }
}
