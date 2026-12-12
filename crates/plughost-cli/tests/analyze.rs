//! `plughost analyze` on WAV files it writes and on the repository's test plugins, with the
//! command serving as its own helper. Build the test plugins with
//! `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

mod schema;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

fn analyze(arguments: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("analyze")
        .args(arguments)
        .arg("--json")
        .output()
        .unwrap()
}

fn analysis(arguments: &[&std::ffi::OsStr]) -> Value {
    let output = analyze(arguments);
    assert!(output.status.success(), "{output:?}");
    schema::parsed("analyze", &output.stdout)
}

/// Writes `channels` of `samples` as a 32-bit float WAV file at 48 kHz.
fn write(path: &Path, channels: &[Vec<f32>]) {
    let spec = hound::WavSpec {
        channels: channels.len() as u16,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..channels[0].len() {
        for channel in channels {
            writer.write_sample(channel[frame]).unwrap();
        }
    }
    writer.finalize().unwrap();
}

/// Two seconds of a 1 kHz sine at half scale.
fn sine() -> Vec<f32> {
    (0..96_000)
        .map(|frame| 0.5 * (std::f32::consts::TAU * 1000.0 * frame as f32 / 48_000.0).sin())
        .collect()
}

#[test]
fn a_file_s_peaks_and_its_difference_from_another_are_measured() {
    let directory = tempfile::tempdir().unwrap();
    let (file, same, other, mono) = (
        directory.path().join("file.wav"),
        directory.path().join("same.wav"),
        directory.path().join("other.wav"),
        directory.path().join("mono.wav"),
    );
    write(&file, &[sine(), sine()]);
    write(&same, &[sine(), sine()]);
    let mut changed = sine();
    changed[100] += 0.25;
    write(&other, &[sine(), changed]);
    write(&mono, &[sine()]);

    let measured = analysis(&[
        "--file".as_ref(),
        file.as_os_str(),
        "--against".as_ref(),
        same.as_os_str(),
    ]);
    assert_eq!(measured["schema"], 1);
    let sample_peak = measured["file"]["sample_peak"].as_f64().unwrap();
    assert!(
        (sample_peak - 20.0 * 0.5f64.log10()).abs() < 1e-3,
        "{measured:#}"
    );
    assert!(measured["file"]["true_peak"].as_f64().unwrap() >= sample_peak - 1e-3);
    // A half-scale 1 kHz sine on both channels, which the K-weighting passes nearly unchanged.
    let loudness = measured["file"]["loudness"].as_f64().unwrap();
    assert!((loudness + 6.0).abs() < 0.1, "{measured:#}");
    assert_eq!(measured["compared"]["null"], true);
    assert_eq!(measured["compared"]["difference_db"], Value::Null);

    let compared = analysis(&[
        "--file".as_ref(),
        file.as_os_str(),
        "--against".as_ref(),
        other.as_os_str(),
    ]);
    assert_eq!(compared["compared"]["null"], false);
    assert!((compared["compared"]["difference"].as_f64().unwrap() - 0.25).abs() < 1e-6);

    let output = analyze(&[
        "--file".as_ref(),
        file.as_os_str(),
        "--against".as_ref(),
        mono.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(schema::parsed("analyze", &output.stdout)["error"].is_object());
}

#[test]
fn a_short_file_has_no_loudness_and_one_past_another_s_end_differs_by_its_tail() {
    let directory = tempfile::tempdir().unwrap();
    let (short, longer) = (
        directory.path().join("short.wav"),
        directory.path().join("longer.wav"),
    );
    // 100 ms, shorter than the 400 ms that integrated loudness measures over.
    write(&short, &[sine()[..4800].to_vec()]);
    let mut tail = sine()[..4800].to_vec();
    tail.push(0.125);
    write(&longer, &[tail]);
    let measured = analysis(&[
        "--file".as_ref(),
        short.as_os_str(),
        "--against".as_ref(),
        longer.as_os_str(),
    ]);
    assert_eq!(measured["file"]["loudness"], Value::Null);
    assert_eq!(measured["compared"]["null"], false);
    assert_eq!(measured["compared"]["difference"], 0.125);
}

#[test]
fn a_file_with_nan_samples_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (file, nan) = (
        directory.path().join("file.wav"),
        directory.path().join("nan.wav"),
    );
    write(&file, &[sine()]);
    let mut broken = sine();
    broken[10] = f32::NAN;
    write(&nan, &[broken]);
    let output = analyze(&[
        "--file".as_ref(),
        file.as_os_str(),
        "--against".as_ref(),
        nan.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(schema::parsed("analyze", &output.stdout)["error"].is_object());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_effect_s_latency_is_reported_and_measured_and_an_instrument_s_reported() {
    // The delay reports 480 samples and delays its input by as many.
    let delay = analysis(&[plugins().join("plughost-test-delay.clap").as_os_str()]);
    assert_eq!(delay["latency"]["reported"], 480);
    assert_eq!(delay["latency"]["measured"], 480);
    let synth = analysis(&[plugins().join("plughost-test-synth.vst3").as_os_str()]);
    assert_eq!(synth["latency"]["measured"], Value::Null);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn aliasing_is_what_a_plugin_folds_back_of_two_high_tones() {
    let aliasing = |plugin: &str| {
        let target = plugins().join(plugin);
        analysis(&[target.as_os_str(), "--aliasing".as_ref()])["aliasing"].clone()
    };
    // The delay passes the tones, each at half scale, as they are.
    let delay = aliasing("plughost-test-delay.clap");
    assert_eq!(delay["tones_hz"], serde_json::json!([18_500, 19_500]));
    let tones = delay["tones_db"].as_f64().unwrap();
    assert!((tones - 10.0 * 0.5f64.log10()).abs() < 0.01, "{delay:#}");
    assert!(
        delay["folded_db"].as_f64().is_none_or(|db| db < -100.0),
        "{delay:#}"
    );

    // Squared, the tones give their second harmonics and their sum, at 37, 39 and 38 kHz, which
    // fold to 11, 9 and 10 kHz: a quarter of full scale at 10 kHz and an eighth at the others.
    let square = aliasing("plughost-test-square.clap");
    let close = |value: &Value, expected: f64| (value.as_f64().unwrap() - expected).abs() < 0.01;
    assert_eq!(square["loudest_folded_hz"], 10_000, "{square:#}");
    assert!(
        close(&square["loudest_folded_db"], 20.0 * 0.25f64.log10()),
        "{square:#}"
    );
    let power = 0.25f64.powi(2) + 2.0 * 0.125f64.powi(2);
    assert!(
        close(&square["folded_db"], 10.0 * power.log10()),
        "{square:#}"
    );

    // An instrument takes no tones.
    let synth = aliasing("plughost-test-synth.vst3");
    assert_eq!(synth["tones_db"], Value::Null);
    assert_eq!(synth["folded_db"], Value::Null);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn the_silence_after_a_signal_is_processed_with_subnormal_numbers_kept() {
    // The stereo fixture's level of its input, updated once a sample of each channel, decays
    // below the normal numbers within about a second of silence and stays there, and every block
    // it does it spins for 2 ms: about 420 of the silence's 469 blocks of 1024 frames.
    let target = plugins().join("plughost-test-subnormal-cost.clap");
    let measured = analysis(&[target.as_os_str(), "--silence".as_ref()]);
    let silence = &measured["silence"];
    assert_eq!(silence["seconds"], 10);
    assert!(
        silence["silence_ms"].as_f64().unwrap() >= 500.0,
        "{silence:#}"
    );
    assert!(silence["signal_ms"].as_f64().unwrap() > 0.0, "{silence:#}");
    assert!(silence["ratio"].as_f64().unwrap() > 0.0, "{silence:#}");
}

#[test]
fn aliasing_and_silence_need_a_plugin() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("file.wav");
    write(&file, &[sine()]);
    for measurement in ["--aliasing", "--silence"] {
        let output = analyze(&["--file".as_ref(), file.as_os_str(), measurement.as_ref()]);
        assert_eq!(output.status.code(), Some(2));
        assert!(schema::parsed("analyze", &output.stdout)["error"].is_object());
    }
}
