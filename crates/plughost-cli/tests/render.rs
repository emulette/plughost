//! `plughost render` on the repository's delay test plugin, with the command serving as its own
//! helper. Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

use std::path::PathBuf;
use std::process::Command;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_44_1_khz_file_rendered_at_48_khz_comes_back_at_44_1_khz_aligned_with_the_input() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    // A one-second 997 Hz burst at half scale, faded in and out so that resampling it rings only
    // at the resampler's own error, in 16-bit stereo.
    let frames: u32 = 44_100;
    let burst: Vec<i16> = (0..frames)
        .map(|frame| {
            let time = f64::from(frame) / 44_100.0;
            let window = (std::f64::consts::PI * time).sin().powi(2);
            (16_384.0 * window * (std::f64::consts::TAU * 997.0 * time).sin()).round() as i16
        })
        .collect();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for sample in &burst {
        writer.write_sample(*sample).unwrap();
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("render")
        .arg(plugins().join("plughost-test-delay.vst3"))
        .arg(&input)
        .arg(&output)
        .args(["--sample-rate", "48000", "--format", "float32"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        stdout.contains("through the plugin at 48000 Hz with its latency of 480 frames removed")
    );

    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(
        reader.spec(),
        hound::WavSpec {
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
            ..spec
        }
    );
    let samples: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    assert!(samples.len() >= burst.len() * 2);
    for (frame, pair) in samples.chunks(2).enumerate() {
        let expected = burst
            .get(frame)
            .map_or(0.0, |sample| f32::from(*sample) / 32_768.0);
        for sample in pair {
            assert!(
                (sample - expected).abs() < 1e-3,
                "frame {frame}: {sample} instead of {expected}"
            );
        }
    }
}
