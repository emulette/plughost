//! Apple AU behavior through the public application API and the signed helper.
#![cfg(target_os = "macos")]

use plughost::*;

mod support;

fn chain() -> Chain {
    support::spawn(&[PluginRef::audio_unit("6175667864656C796170706C")])
}

fn render_markers(chain: &mut Chain, layout: Layout) {
    let input: Vec<Vec<f32>> = (0..layout.channels())
        .map(|channel| vec![(channel + 1) as f32 / 10.0; 1024])
        .collect();
    let output = render(
        chain,
        &input.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        1024,
        &Events::new(),
        &RenderOptions::new(TailPolicy::Reported, 0.0),
    )
    .unwrap();
    assert_eq!(output.channels.len(), input.len());
    for (actual, expected) in output.channels.iter().zip(&input) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-4);
        }
    }
}

#[test]
#[ignore = "needs scripts/build-helper.sh"]
fn parameter_edits_refresh_tail_before_the_next_render() {
    for text_edit in [false, true] {
        let mut chain = chain();
        let config = chain
            .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        let previous_tail = chain.tail();
        if text_edit {
            assert_eq!(
                chain.parameter_text(0, 0, 0.0).unwrap_err().kind(),
                FailureKind::Unsupported
            );
            chain.set_parameter_text(0, 0, "0").unwrap();
        } else {
            chain.set_parameter(0, 0, 0.0).unwrap();
        }
        assert_ne!(chain.tail(), previous_tail);
        render_markers(&mut chain, Layout::Stereo);
    }
}

#[test]
#[ignore = "needs scripts/build-helper.sh"]
fn discrete_surround_routing_survives_reconfiguration_and_preset_restore() {
    let mut chain = chain();
    // Audio Units have no 7.0.2 layout.
    for layout in Layout::ALL
        .into_iter()
        .filter(|layout| layout.channels() > 2 && *layout != Layout::Surround702)
    {
        let bus = AudioBusConfig::new(0, layout, true);
        let config = RoutedChainConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            vec![layout],
            vec![SlotAudioConfig::new(
                vec![AudioInputRoute::new(bus, AudioSource::External { bus: 0 })],
                vec![bus],
            )],
        );
        let negotiated = chain.prepare_audio(&config).unwrap();
        assert_eq!(chain.audio_buses(0).unwrap(), negotiated[0]);
        assert!(negotiated[0].iter().all(|bus| bus.layout == Some(layout)));
        chain.set_parameter(0, 0, 0.0).unwrap();
        render_markers(&mut chain, layout);
        let preset = chain.export_preset(0).unwrap();
        chain.set_parameter(0, 0, 1.0).unwrap();
        chain.import_preset(0, &preset).unwrap();
        render_markers(&mut chain, layout);
        chain.reset().unwrap();
        render_markers(&mut chain, layout);
        assert!(
            chain
                .prepare_audio(&{
                    let mut value = config;
                    value.sample_format = SampleFormat::F64;
                    value
                })
                .is_err()
        );
        render_markers(&mut chain, layout);
    }
}

#[test]
#[ignore = "needs scripts/build-helper.sh and scripts/build-test-plugins.sh"]
fn a_render_quality_reaches_the_units_up_to_the_highest_and_those_loaded_later() {
    // The fixture's read-only parameter: its render quality, of up to 127, which starts at 64.
    const RENDER_QUALITY: u64 = 4;
    let cache = tempfile::tempdir().unwrap();
    let scanned = Scanner::new(&support::helper(), &cache.path().join("cache.json"))
        .inspect(&support::plugins().join("plughost-test-au-render-quality.component"))
        .unwrap();
    let plugins = scanned.plugins();
    let [(plugin, _)] = plugins.as_slice() else {
        panic!("expected one class, scanned {:?}", scanned.outcome);
    };
    let quality = |chain: &mut Chain| {
        (chain.parameter_value(0, RENDER_QUALITY).unwrap().unwrap() * 127.0).round() as u8
    };
    let mut chain = support::spawn(std::slice::from_ref(plugin));
    // A chain never given a quality leaves the unit its own.
    assert_eq!(quality(&mut chain), 64);
    assert!(matches!(
        chain.set_render_quality(MAX_RENDER_QUALITY + 1),
        Err(Error::Input {
            error: InputError::RenderQuality,
            ..
        })
    ));
    assert_eq!(quality(&mut chain), 64);
    for given in [MAX_RENDER_QUALITY, 0, 32] {
        chain.set_render_quality(given).unwrap();
        assert_eq!(quality(&mut chain), given);
    }
    // A restored state loads a fresh instance, which is given the quality too.
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    assert_eq!(quality(&mut chain), 32);
}
