//! Exact block automation through real native fixtures and the isolated chain.
use plughost::*;
mod support;

use support::{routing as reference, spawn};

fn point(slot: usize, id: u64, offset: usize, value: f64) -> AutomationEvent {
    AutomationEvent::new(slot, ParameterChange::new(id, offset, value))
}

#[test]
#[ignore = "needs helper and routing VST3/CLAP fixtures"]
fn overlapping_ramps_points_and_duplicates_keep_samples() {
    let ramps = [
        AutomationRamp::new(0, 0, 0, 8191, 0.0, 1.0),
        AutomationRamp::new(1, 0, 0, 8191, 1.0, 0.0),
    ];
    let points = [
        point(1, 1, 3000, 0.51),
        point(1, 1, 5000, 0.49),
        point(0, 0, 8192, 0.25),
        point(0, 0, 8192, 0.75),
        point(1, 0, 8192, 0.2),
        point(1, 0, 8192, 0.8),
    ];
    let input = vec![1.0f32; 8200];
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        for block in [127, 4096] {
            let mut chain = spawn(&[reference(format), reference(format)]);
            let config = chain
                .main_bus_config(48_000.0, block, Layout::Stereo, &[Layout::Stereo; 2])
                .unwrap();
            chain.prepare_audio(&config).unwrap();
            let result = render_with_schedule(
                &mut chain,
                &[&input, &input],
                input.len(),
                &Events::new(),
                &RenderOptions::new(TailPolicy::Reported, 0.0),
                &RenderSchedule::default()
                    .with_automation(&points)
                    .with_ramps(&ramps),
            )
            .unwrap();
            assert_eq!(result.channels.len(), 2);
            assert_eq!(result.channels[0].len(), input.len());
            for (frame, &sample) in result.channels[0].iter().enumerate() {
                let gain = frame as f64 / 8191.0;
                let expected = if frame >= 8192 {
                    0.6
                } else if (3000..5000).contains(&frame) {
                    gain
                } else {
                    gain * (1.0 - gain)
                };
                assert!(
                    (f64::from(sample) - expected).abs() < 1e-6,
                    "{format:?}, block {block}, sample {frame}: {sample} != {expected}"
                );
            }
            assert_eq!(result.channels[0], result.channels[1]);
            assert_eq!(
                chain
                    .parameters(0)
                    .unwrap()
                    .iter()
                    .find(|(p, _)| p.id == 0)
                    .unwrap()
                    .1,
                Some(0.75)
            );
            assert_eq!(
                chain
                    .parameters(1)
                    .unwrap()
                    .iter()
                    .find(|(p, _)| p.id == 0)
                    .unwrap()
                    .1,
                Some(0.8)
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the helper and Apple AUDelay"]
fn apple_ramp_matches_independent_control_edits() {
    let reference = PluginRef::audio_unit("6175667864656C796170706C");
    let ramp = [AutomationRamp::new(0, 0, 0, 256, 0.25, 0.75)];
    let input = vec![0.25f32; 257];
    // An independent oracle: explicit native control edits, one sample at a time. This path
    // never constructs a ramp, submits block automation, or calls the render scheduler.
    let mut control = support::native(&reference);
    control
        .prepare(&plughost_core::ProcessConfig::new(
            48_000.0,
            1,
            plughost::SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    control.set_parameter(1, 0.5).unwrap();
    let processor = control.processor();
    let expected: Vec<_> = (0..input.len())
        .map(|frame| {
            control
                .set_parameter(0, 0.25 + 0.5 * frame as f64 / 256.0)
                .unwrap();
            let (mut left, mut right) = ([0.0f32], [0.0f32]);
            processor
                .process_audio_f32(
                    &BlockContext::new(1),
                    &[&[0.25], &[0.25]],
                    &mut [&mut left, &mut right],
                    &[],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
            assert_eq!(left, right);
            left[0]
        })
        .collect();
    assert!(expected.first().unwrap() - expected.last().unwrap() > 0.08);
    for block in [1, 128] {
        let mut chain = spawn(std::slice::from_ref(&reference));
        let config = chain
            .main_bus_config(48_000.0, block, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        chain.set_parameter(0, 1, 0.5).unwrap();
        chain.set_parameter(0, 0, 0.25).unwrap();
        // Apply control edits and refresh native tail metadata before opening the render.
        let silence = vec![0.0f32; block];
        let (mut left, mut right) = (silence.clone(), silence.clone());
        chain
            .process_audio_f32(
                &BlockContext::new(block),
                &[&silence, &silence],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        let result = render_with_schedule(
            &mut chain,
            &[&input, &input],
            input.len(),
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
            &RenderSchedule::default().with_ramps(&ramp),
        )
        .unwrap();
        assert_eq!(result.channels.len(), 2);
        for channel in &result.channels {
            assert_eq!(channel.len(), input.len());
            for (frame, actual) in channel.iter().enumerate() {
                let expected = expected[frame];
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "block {block}, frame {frame}: {actual} != {expected}"
                );
            }
        }
    }
}

#[test]
#[ignore = "needs helper and the modulation fixture (.ps1 or .sh build scripts)"]
fn a_modulation_moves_a_clap_plugin_s_output_from_its_offset_and_leaves_the_value() {
    let mut chain = spawn(&[support::delay_variant(PluginFormat::Clap, "modulation")]);
    let gain = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(parameter, _)| parameter.id == 0)
        .unwrap()
        .0;
    assert!(gain.flags.modulatable);
    // The gain's range doubles, from 0 to 2, so that an amount is shown in the range's units.
    chain.set_parameter(0, 1, 1.0).unwrap();
    support::prepare(&mut chain);
    chain.set_parameter(0, 0, 0.5).unwrap();
    let modulations = [
        AutomationEvent::new(0, ParameterChange::modulation(0, 3000, -0.25)),
        AutomationEvent::new(0, ParameterChange::modulation(0, 5000, 0.0)),
    ];
    let input = vec![1.0f32; 8000];
    let result = render_with_schedule(
        &mut chain,
        &[&input, &input],
        input.len(),
        &Events::new(),
        &RenderOptions::new(TailPolicy::Reported, 0.0),
        &RenderSchedule::default().with_automation(&modulations),
    )
    .unwrap();
    // The fixture applies its gain after its delay, which the render takes off its output.
    let latency = chain.latency() as usize;
    for (frame, &sample) in result.channels[0].iter().enumerate() {
        let expected = if (3000 - latency..5000 - latency).contains(&frame) {
            0.5
        } else {
            1.0
        };
        assert!(
            (f64::from(sample) - expected).abs() < 1e-6,
            "sample {frame}: {sample} != {expected}"
        );
    }
    assert_eq!(chain.parameter_value(0, 0).unwrap(), Some(0.5));
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_parameter_that_takes_no_modulation_refuses_it() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = spawn(&[support::delay(format)]);
        support::prepare(&mut chain);
        let modulation = [AutomationEvent::new(
            0,
            ParameterChange::modulation(0, 0, 0.5),
        )];
        let error = render_with_schedule(
            &mut chain,
            &[&[0.0f32; 64], &[0.0f32; 64]],
            64,
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
            &RenderSchedule::default().with_automation(&modulation),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                Error::Input {
                    error: InputError::NotModulatable { id: 0 },
                    ..
                }
            ),
            "{format:?}: {error:?}"
        );
    }
}
