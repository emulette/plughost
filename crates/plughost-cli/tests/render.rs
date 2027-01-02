//! `plughost render` on the repository's delay and synth test plugins, with the command serving as
//! its own helper. Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows)
//! first.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod schema;
#[cfg(unix)]
mod signals;
mod support;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// Type 0, 96 ticks a quarter note, at the default 120 a minute: a note of velocity 127 on
/// channel 2 from tick 96, half a second in, to tick 192.
fn note_file(path: &Path) {
    let mut file = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0C".to_vec();
    file.extend_from_slice(&[
        0x60, 0x91, 69, 127, 0x60, 0x81, 69, 0, 0x00, 0xFF, 0x2F, 0x00,
    ]);
    std::fs::write(path, &file).unwrap();
}

fn render(plugin: &str, input: &Path, output: &Path, options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("render")
        .arg(plugins().join(plugin))
        .arg(input)
        .arg(output)
        .args(options)
        .output()
        .unwrap()
}

/// The left channel of a stereo integer WAV file, after checking its spec.
fn left(path: &Path, spec: hound::WavSpec) -> Vec<i32> {
    let mut reader = hound::WavReader::open(path).unwrap();
    assert_eq!(reader.spec(), spec);
    reader
        .samples::<i32>()
        .step_by(2)
        .map(Result::unwrap)
        .collect()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_file_rendered_at_another_rate_is_written_at_its_own_in_the_format_given() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..2 * 4_410 {
        writer.write_sample(8_192_i16).unwrap();
    }
    writer.finalize().unwrap();

    let result = render(
        "plughost-test-delay.vst3",
        &input,
        &output,
        &["--sample-rate", "48000", "--format", "float32"],
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        hound::WavReader::open(&output).unwrap().spec(),
        hound::WavSpec {
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
            ..spec
        }
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn the_json_output_gives_the_rates_the_frames_and_the_tail() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 2);
    let options = [
        "--sample-rate",
        "96000",
        "--output-rate",
        "44100",
        "--format",
        "int24",
    ];
    let result = render(
        "plughost-test-delay.vst3",
        &input,
        &output,
        &[&options[..], &["--json"]].concat(),
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // Standard output holds the JSON alone.
    let json: serde_json::Value = schema::parsed("render", &result.stdout);

    assert_eq!(
        json["target"],
        plugins()
            .join("plughost-test-delay.vst3")
            .display()
            .to_string()
    );
    let class = &json["class"];
    assert_eq!(
        (&class["format"], &class["kind"]),
        (&"vst3".into(), &"effect".into())
    );
    assert!(class["version"].is_string());
    assert_eq!(json["input"], input.display().to_string());
    assert_eq!(
        (&json["sample_rate"], &json["layout"], &json["format"]),
        (&96_000.into(), &"stereo".into(), &"int24".into())
    );
    assert_eq!(json["tail_cut"], false);
    let frames = json["frames"].as_u64().unwrap();
    assert_eq!(
        u64::from(hound::WavReader::open(&output).unwrap().duration()),
        frames
    );
    // The input's 4800 frames at 48 kHz are 9600 at the plugin's rate and 4410 at the output's;
    // the tail is the frames after them.
    assert_eq!(json["tail"].as_u64().unwrap(), frames - 4_410);
    assert_eq!(json["output"], output.display().to_string());
    assert_eq!(json["output_rate"], 44_100);
}

#[test]
fn a_failure_with_json_is_an_error_object_on_standard_output() {
    let directory = tempfile::tempdir().unwrap();
    let result = render(
        "plughost-test-delay.clap",
        &directory.path().join("missing.mid"),
        &directory.path().join("song.wav"),
        &["--json"],
    );
    assert_eq!(result.status.code(), Some(2));
    let json: serde_json::Value = schema::parsed("render", &result.stdout);
    let message = json["error"]["message"].as_str().unwrap();
    // People still read it on standard error.
    assert!(String::from_utf8_lossy(&result.stderr).contains(message));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_render_whose_report_cannot_be_written_fails() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    note_file(&input);
    // Every write to a pipe with no reader fails.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let result = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("render")
        .arg(plugins().join("plughost-test-synth.clap"))
        .arg(&input)
        .arg(directory.path().join("song.wav"))
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_midi_file_plays_through_an_instrument_at_44_1_khz_in_24_bits() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    note_file(&input);

    let result = render("plughost-test-synth.clap", &input, &output, &[]);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let left = left(
        &output,
        hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        },
    );
    // The note's first sample is its velocity, full scale.
    assert_eq!(left[22_049], 0);
    assert_eq!(left[22_050], 8_388_607);
    assert!(left[..22_050].iter().all(|sample| *sample == 0));
    assert!(left[44_100..].iter().all(|sample| *sample == 0));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_midi_file_of_any_case_plays_at_the_rate_and_in_the_format_given() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("SONG.MID");
    let output = directory.path().join("song.wav");
    note_file(&input);

    let result = render(
        "plughost-test-synth.clap",
        &input,
        &output,
        &["--sample-rate", "48000", "--format", "int16"],
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // The output is at the plugin's rate unless `--output-rate` says otherwise.
    let left = left(
        &output,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    );
    assert_eq!(left[24_000], 32_767);
    assert!(left[..24_000].iter().all(|sample| *sample == 0));
    assert!(left[48_000..].iter().all(|sample| *sample == 0));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn the_events_a_midi_file_s_instrument_outputs_are_written_by_its_division() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    note_file(&input);

    let result = render(
        "plughost-test-synth.clap",
        &input,
        &output,
        &["--events", events.to_str().unwrap(), "--json"],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let json: serde_json::Value = schema::parsed("render", &result.stdout);
    assert_eq!(json["events"], events.display().to_string());
    assert!(output.exists());
    // A type 1 file of 96 ticks a quarter note with the input's tempo map, which is empty, and
    // no track of events: the synth has no event output.
    let written = std::fs::read(&events).unwrap();
    assert_eq!(
        written,
        b"MThd\0\0\0\x06\0\x01\0\x01\0\x60\
          MTrk\0\0\0\x04\0\xFF\x2F\0"
    );
}

#[test]
fn events_and_mpe_are_not_taken_from_a_wav_file() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 2);

    for (options, message) in [
        (
            &["--events", "events.mid"][..],
            "--events writes the events a plugin outputs while it plays a .mid",
        ),
        (
            &["--mpe"][..],
            "--mpe takes the MPE of a .mid or .midi file",
        ),
    ] {
        let result = render("plughost-test-delay.clap", &input, &output, options);
        assert_eq!(result.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(message), "{stderr}");
        assert!(!output.exists());
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn with_mpe_a_midi_file_s_bend_tunes_its_note_by_the_member_range() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    // The note of `note_file`, on the lower zone's first member channel, bent up by a quarter
    // of the range as it starts.
    let mut file = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x10".to_vec();
    file.extend_from_slice(&[
        0x60, 0x91, 69, 127, 0x00, 0xE1, 0x00, 0x50, 0x60, 0x81, 69, 0, 0x00, 0xFF, 0x2F, 0x00,
    ]);
    std::fs::write(&input, &file).unwrap();
    let rendered = |options: &[&str], name: &str| {
        let output = directory.path().join(name);
        let result = render("plughost-test-synth.vst3", &input, &output, options);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        std::fs::read(&output).unwrap()
    };
    // With `--mpe` the bend reaches the note as its tuning, and otherwise the plugin's mapped
    // bend parameter, which bends it less.
    assert_ne!(rendered(&["--mpe"], "mpe.wav"), rendered(&[], "plain.wav"));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_midi_file_does_not_play_through_an_effect() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    note_file(&input);
    let result = render(
        "plughost-test-delay.clap",
        &input,
        &directory.path().join("song.wav"),
        &[],
    );
    assert_eq!(result.status.code(), Some(2));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_missing_midi_file_is_an_input_error() {
    let directory = tempfile::tempdir().unwrap();
    let result = render(
        "plughost-test-delay.clap",
        &directory.path().join("missing.mid"),
        &directory.path().join("song.wav"),
        &[],
    );
    assert_eq!(result.status.code(), Some(2));
}

/// A 16-bit WAV file of `channels` channels at 48 kHz, a tenth of a second of a half-scale square
/// wave in every channel.
fn multichannel_file(path: &Path, channels: u16) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..4_800 {
        for _ in 0..channels {
            writer
                .write_sample(if frame % 48 < 24 { 16_384_i16 } else { -16_384 })
                .unwrap();
        }
    }
    writer.finalize().unwrap();
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_six_channel_file_renders_through_a_plugin_in_5_1() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 6);

    let result = render("plughost-test-routing.clap", &input, &output, &[]);
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.spec().channels, 6);
    assert!(reader.duration() >= 4_800);
    let mut peaks = [0_i32; 6];
    for (index, sample) in reader.samples::<i32>().enumerate() {
        let peak = &mut peaks[index % 6];
        *peak = (*peak).max(sample.unwrap().abs());
    }
    assert!(peaks.iter().all(|peak| *peak > 8_000), "{peaks:?}");
}

/// The channel mask of a WAVEFORMATEXTENSIBLE file as hound writes it: its `fmt ` chunk first.
fn channel_mask(path: &Path) -> u32 {
    let header = std::fs::read(path).unwrap();
    assert_eq!(&header[12..16], b"fmt ");
    assert_eq!(u16::from_le_bytes([header[20], header[21]]), 0xfffe);
    u32::from_le_bytes(header[40..44].try_into().unwrap())
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_quad_render_names_its_back_speakers() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 4);

    let result = render(
        "plughost-test-routing.clap",
        &input,
        &output,
        &["--layout", "quad"],
    );
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    // Front left and right, back left and right; hound alone writes front center and LFE for the
    // last two.
    assert_eq!(channel_mask(&input), 0xf);
    assert_eq!(channel_mask(&output), 0x33);
}

#[test]
fn a_file_the_layout_does_not_take_is_refused_before_the_plugin_loads() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 6);

    let result = render(
        "plughost-test-routing.clap",
        &input,
        &output,
        &["--layout", "stereo"],
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(
            "the layout does not take the input file's channels: stereo has 2, the file 6"
        ),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!output.exists());
}

#[test]
fn a_layout_without_channels_is_not_a_layout_to_render_in() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    multichannel_file(&input, 2);

    let result = render(
        "plughost-test-routing.clap",
        &input,
        &output,
        &["--layout", "none"],
    );
    assert_eq!(result.status.code(), Some(2));
    // The failure names the layouts the plugin takes.
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("mono") && stderr.contains("stereo"),
        "{stderr}"
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_render_job_plays_a_midi_effect_into_an_instrument_found_in_the_scan_cache() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    for bundle in [
        "plughost-test-routing-note-effect.clap",
        "plughost-test-synth.clap",
    ] {
        support::copy(&plugins().join(bundle), &folder.join(bundle));
    }
    let cache = directory.path().join("scan-cache.json");
    let plughost = |arguments: &[&std::ffi::OsStr]| {
        let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
            .args(arguments)
            .arg("--folder")
            .arg(&folder)
            .arg("--cache")
            .arg(&cache)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    plughost(&["scan".as_ref()]);
    note_file(&directory.path().join("note.mid"));
    std::fs::write(
        directory.path().join("job.json"),
        r#"{
            // The effect plays the note an octave up into the synth.
            schema: 1,
            chain: {schema: 1, slots: [
                {plugin: {format: "clap", class_id: "com.studio.plughost.test-routing"}},
                {plugin: {format: "clap", class_id: "com.studio.plughost.test-synth"}},
            ]},
            midi: "note.mid",
            output: "out.wav",
            events: {file: "events.mid", slot: 0},
        }"#,
    )
    .unwrap();
    let job = directory.path().join("job.json");
    let stdout = plughost(&[
        "render".as_ref(),
        "--json".as_ref(),
        "--job".as_ref(),
        job.as_os_str(),
    ]);
    let result: serde_json::Value = schema::parsed("render", &stdout);
    let kinds: Vec<&str> = result["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|class| class["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["midi-effect", "instrument"]);
    assert_eq!(result["sample_rate"], 44_100);
    let mut reader = hound::WavReader::open(directory.path().join("out.wav")).unwrap();
    // The note sounds from half a second in.
    let first = reader
        .samples::<i32>()
        .map(Result::unwrap)
        .position(|sample| sample != 0)
        .unwrap();
    assert_eq!(first / 2, 22_050);
    let events = std::fs::read(directory.path().join("events.mid")).unwrap();
    assert!(events.windows(3).any(|bytes| bytes == [0x91, 81, 127]));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_render_job_plays_its_input_events_and_renders_them_alike_each_time() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    let bundle = "plughost-test-synth.clap";
    support::copy(&plugins().join(bundle), &folder.join(bundle));
    let cache = directory.path().join("scan-cache.json");
    let plughost = |arguments: &[&std::ffi::OsStr]| {
        let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
            .args(arguments)
            .arg("--folder")
            .arg(&folder)
            .arg("--cache")
            .arg(&cache)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    plughost(&["scan".as_ref()]);
    // A note at the second beat, half a second in, without a MIDI file: a MIDI 2.0 note on and a
    // note off.
    std::fs::write(
        directory.path().join("job.json"),
        r#"{
            schema: 2,
            chain: {schema: 1, slots: [
                {plugin: {format: "clap", class_id: "com.studio.plughost.test-synth"}},
            ]},
            input_events: [
                {beat: 2, kind: "note_off", key: 69, velocity: 0},
                {beat: 1, kind: "ump", words: [0x40904500, 0xFFFF0000]},
            ],
            output: "out.wav",
        }"#,
    )
    .unwrap();
    let job = directory.path().join("job.json");
    let mut renders = Vec::new();
    for _ in 0..2 {
        plughost(&["render".as_ref(), "--job".as_ref(), job.as_os_str()]);
        renders.push(std::fs::read(directory.path().join("out.wav")).unwrap());
    }
    assert_eq!(renders[0], renders[1]);
    let mut reader = hound::WavReader::open(directory.path().join("out.wav")).unwrap();
    let samples: Vec<i32> = reader.samples::<i32>().map(Result::unwrap).collect();
    let first = samples.iter().position(|sample| *sample != 0).unwrap();
    assert_eq!(first / 2, 22_050);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_audio_unit_renders_at_the_render_quality_given() {
    // The unit scales its output by its render quality, which starts at 64: silent at 0.
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    multichannel_file(&input, 2);
    let spec = hound::WavReader::open(&input).unwrap().spec();
    let output = directory.path().join("out.wav");
    let result = render(
        "plughost-test-au-render-quality.component",
        &input,
        &output,
        &["--render-quality", "0"],
    );
    assert!(result.status.success(), "{result:?}");
    assert!(left(&output, spec).iter().all(|&sample| sample == 0));
    assert!(left(&input, spec).iter().any(|&sample| sample != 0));
}

#[cfg(unix)]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_render_ended_by_a_signal_leaves_the_output_as_it_was() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    std::fs::write(&output, b"earlier").unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 8,
        sample_format: hound::SampleFormat::Int,
    };
    // The fixture takes a millisecond for each block, so ten minutes render for a while.
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..600 * spec.sample_rate {
        writer.write_sample(0_i8).unwrap();
    }
    writer.finalize().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("render")
        .arg(plugins().join("plughost-test-busy-process.clap"))
        .args([&input, &output])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let files = || std::fs::read_dir(directory.path()).unwrap().count();
    // The file being written is beside the two.
    while files() < 3 {
        assert!(child.try_wait().unwrap().is_none(), "the render ended");
        std::thread::yield_now();
    }
    signals::terminate(child.id());
    assert_eq!(child.wait().unwrap().code(), Some(2));
    assert_eq!(files(), 2);
    assert_eq!(std::fs::read(&output).unwrap(), b"earlier");
}
