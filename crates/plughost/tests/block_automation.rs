//! Exact block automation through real native fixtures and the isolated chain.
use plughost::*;
mod support;

use support::{routing as reference, spawn};

/// How far an output below 1 may be from its exact value: the fixtures compute in `f64`, and the
/// output passes through `f32` at most twice, once per slot, each time rounding by at most half an
/// ulp, which is 2^-24 for a value below 1.
const F32_ROUNDING: f64 = f32::EPSILON as f64;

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
                    (f64::from(sample) - expected).abs() <= F32_ROUNDING,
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

#[test]
#[ignore = "needs helper and routing CLAP fixture"]
fn ramps_a_slot_does_not_take_as_segments_still_go_as_points() {
    let ramps = [
        AutomationRamp::new(0, 0, 0, 8191, 0.0, 1.0),
        AutomationRamp::new(1, 0, 100, 3000, 1.0, 0.0),
    ];
    let input = vec![1.0f32; 8192];
    let render = |schedule: &RenderSchedule<'_>| {
        let mut chain = spawn(&[reference(PluginFormat::Clap), reference(PluginFormat::Clap)]);
        let config = chain
            .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo; 2])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        render_with_schedule(
            &mut chain,
            &[&input, &input],
            input.len(),
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
            schedule,
        )
    };
    let schedule = RenderSchedule::default().with_ramps(&ramps);
    assert_eq!(
        render(&schedule.with_native_ramps(true)).unwrap().channels,
        render(&schedule).unwrap().channels
    );
    // A segment reaches only a slot that took its ramp, a CLAP plugin's none; the chain refuses
    // one that does not fit the block, or that comes before an earlier one.
    let mut chain = spawn(&[reference(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(48_000.0, 64, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let mut process = |segments: &[AutomationRamp]| {
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        Process::<f32>::process_ramped(
            &mut chain,
            &BlockContext::new(64),
            &[&[0.0; 64], &[0.0; 64]],
            &mut [&mut left, &mut right],
            BlockAutomation::new(&[], segments),
            &Events::new(),
            &mut Events::for_block(),
        )
    };
    let segment = |start, end| AutomationRamp::new(0, 0, start, end, 0.0, 1.0);
    assert!(matches!(
        process(&[segment(0, 63)]),
        Err(Error::Input {
            slot: Some(0),
            error: InputError::Automation
        })
    ));
    for segments in [&[segment(0, 64)][..], &[segment(10, 20), segment(0, 5)]] {
        assert!(matches!(
            process(segments),
            Err(Error::Input {
                slot: None,
                error: InputError::Automation
            })
        ));
    }
    // A ramp of a slot the chain does not have is refused, not taken.
    let missing = [AutomationRamp::new(2, 0, 0, 10, 0.0, 1.0)];
    assert!(matches!(
        render(
            &RenderSchedule::default()
                .with_ramps(&missing)
                .with_native_ramps(true)
        ),
        Err(Error::Input {
            slot: Some(2),
            error: InputError::Slot
        })
    ));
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
                    f64::from((actual - expected).abs()) <= F32_ROUNDING,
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
        // A gain of 1 or 0.5 times an input of 1 is exact in `f32`.
        assert_eq!(f64::from(sample), expected, "sample {frame}");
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

#[test]
#[ignore = "needs helper and the routing-ramps fixture (.ps1 or .sh build scripts)"]
fn a_vst3_plugin_takes_a_ramp_as_one_segment_per_block_and_follows_it_exactly() {
    let plugin = support::fixture(
        PluginFormat::Vst3,
        "plughost-test-routing-ramps",
        "706C7567686F7374526F7574696E6701",
    );
    let ramp = [AutomationRamp::new(0, 0, 100, 4095, 0.2, 0.9)];
    let input = vec![1.0f32; 4096];
    // The gain holds its value until the ramp jumps from another.
    let gain = |frame: usize| match frame {
        0..100 => 0.5,
        _ => 0.2 + 0.7 * (frame as f64 - 100.0) / 3995.0,
    };
    for native in [true, false] {
        let mut chain = spawn(std::slice::from_ref(&plugin));
        let config = chain
            .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        chain.set_parameter(0, 0, 0.5).unwrap();
        let result = render_with_schedule(
            &mut chain,
            &[&input, &input],
            input.len(),
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
            &RenderSchedule::default()
                .with_ramps(&ramp)
                .with_native_ramps(native),
        )
        .unwrap();
        for channel in &result.channels {
            for (frame, &sample) in channel.iter().enumerate() {
                assert!(
                    (f64::from(sample) - gain(frame)).abs() <= F32_ROUNDING,
                    "native {native}, frame {frame}: {sample} != {}",
                    gain(frame)
                );
            }
        }
        // The last block brought the segment's two ends, or a point at each of its 512 samples;
        // the fixture reports the count in hundredths, which a normalized value holds up to 1.
        let points = chain
            .parameters(0)
            .unwrap()
            .into_iter()
            .find(|(parameter, _)| parameter.id == 2)
            .unwrap()
            .1
            .unwrap();
        // The fixture divides the count by 100 in `f64`, as the literal 0.02 is rounded, and the
        // host clamps 5.12 to 1.
        let expected = if native { 0.02 } else { 1.0 };
        assert_eq!(points, expected, "native {native}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and AU test bundle fixture"]
fn au_schedules_native_segments_only_for_parameters_that_can_ramp() {
    let mut chain = spawn(&[PluginRef::audio_unit_bundle(
        support::plugins().join("plughost-test-au.component"),
        "6175667870746175506C6768",
    )]);
    support::prepare(&mut chain);
    let gain = AutomationRamp::new(0, 0, 2, 10, 0.25, 0.75);
    let latency = AutomationRamp::new(0, 1, 2, 10, 0.25, 0.75);
    let mut taken = [false; 2];
    Process::<f32>::take_ramps(&mut chain, &[gain, latency], &mut taken).unwrap();
    assert_eq!(taken, [true, false]);
    let input = [0.5f32; 12];
    let mut process = |points: &[AutomationEvent], ramps: &[AutomationRamp]| {
        let (mut left, mut right) = ([0.0f32; 12], [0.0f32; 12]);
        Process::<f32>::process_ramped(
            &mut chain,
            &BlockContext::new(12),
            &[&input, &input],
            &mut [&mut left, &mut right],
            BlockAutomation::new(points, ramps),
            &Events::new(),
            &mut Events::for_block(),
        )?;
        assert_eq!(left, right);
        Ok::<_, Error>(left)
    };
    assert!(matches!(
        process(&[], &[latency]),
        Err(Error::Input {
            slot: Some(0),
            error: InputError::Automation
        })
    ));
    // The unit interpolates in two steps. With gain ranging from 0 to 2, an input of 0.5
    // produces the normalized gain itself. An immediate change follows the ramp.
    let samples = process(&[point(0, 0, 11, 0.125)], &[gain]).unwrap();
    assert_eq!(&samples[..2], &[0.5; 2]);
    assert_eq!(&samples[2..6], &[0.25; 4]);
    assert_eq!(&samples[6..10], &[0.5; 4]);
    assert_eq!(&samples[10..], &[0.75, 0.125]);
    assert_eq!(process(&[], &[]).unwrap(), [0.125; 12]);
    let single = AutomationRamp::new(0, 0, 4, 4, 0.375, 0.375);
    let samples = process(&[], &[single]).unwrap();
    assert_eq!(&samples[..4], &[0.125; 4]);
    assert_eq!(&samples[4..], &[0.375; 8]);

    // Split a ramp across the 512-frame boundary. A native continuation must start at
    // the value on frame 512, not the value left by the first segment on frame 511.
    let input = [0.5f32; 520];
    for native in [true, false] {
        let result = render_with_schedule(
            &mut chain,
            &[&input, &input],
            input.len(),
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
            &RenderSchedule::default()
                .with_ramps(&[AutomationRamp::new(0, 0, 508, 516, 0.25, 0.75)])
                .with_native_ramps(native),
        )
        .unwrap();
        for channel in result.channels {
            assert_eq!(channel[508], 0.25);
            assert_eq!(channel[511], 0.4375);
            assert_eq!(channel[512], 0.5);
            assert_eq!(channel[513], if native { 0.5 } else { 0.5625 });
            assert_eq!(channel[516], 0.75);
        }
    }
}
