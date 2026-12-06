//! A WAV file rendered through a real helper process into another WAV file, converted to the
//! chain's rate and back. Build the helper and the test plugins first (see `support`).

use plughost::file::{WavOptions, render_wav};
use plughost::{Layout, PluginFormat, RenderOptions, RenderStatus, Tail, TailPolicy};

mod support;

use support::{delay, spawn};

/// The latency the delay fixture reports at 48 kHz, and the tail its tail parameter sets at 1.
const LATENCY: u32 = 480;
const TAIL: u32 = 32;

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_44_1_khz_file_through_a_48_khz_delay_comes_back_at_44_1_khz_aligned_with_its_tail() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    // A one-second 997 Hz burst at half scale on the left, inverted on the right, faded in and
    // out so that resampling it rings only at the resampler's own error.
    let frames: u32 = 44_100;
    let left: Vec<f64> = (0..frames)
        .map(|frame| {
            let time = f64::from(frame) / 44_100.0;
            let window = (std::f64::consts::PI * time).sin().powi(2);
            0.5 * window * (std::f64::consts::TAU * 997.0 * time).sin()
        })
        .collect();
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for sample in &left {
        let step = (sample * 8_388_608.0).round() as i32;
        writer.write_sample(step).unwrap();
        writer.write_sample(-step).unwrap();
    }
    writer.finalize().unwrap();

    let mut chain = spawn(&[delay(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let tail = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.title == "Tail samples")
        .unwrap()
        .0
        .id;
    chain.set_parameter(0, tail, 1.0).unwrap();
    assert_eq!(chain.tail(), Tail::Samples(TAIL));
    let mut options = WavOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 1.0);
    let rendered = render_wav(&mut chain, &input, &output, &options).unwrap();

    let at_chain = (u64::from(frames) * 48_000).div_ceil(44_100);
    let expected = ((at_chain + u64::from(TAIL)) * 44_100).div_ceil(48_000);
    assert_eq!(rendered.frames, expected);
    assert_eq!(rendered.sample_rate, 44_100);
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(rendered.status, RenderStatus::Complete);
    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.spec(), spec);
    let samples: Vec<i32> = reader.samples::<i32>().map(Result::unwrap).collect();
    assert_eq!(samples.len() as u64, expected * 2);
    for (frame, pair) in samples.chunks(2).enumerate() {
        let expected = left.get(frame).copied().unwrap_or_default();
        for (sample, expected) in pair.iter().zip([expected, -expected]) {
            let sample = f64::from(*sample) / 8_388_608.0;
            assert!(
                (sample - expected).abs() < 1e-3,
                "frame {frame}: {sample} instead of {expected}"
            );
        }
    }
}
