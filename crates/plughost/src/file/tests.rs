use std::collections::VecDeque;

use super::*;
use crate::{BlockContext, Events, Tail, TailPolicy};

/// A processor that delays each channel by its latency and reports a fixed tail.
struct Delay {
    sample_rate: f64,
    channels: usize,
    latency: u32,
    tail: u32,
    lines: Vec<VecDeque<f32>>,
}

impl Delay {
    fn new(sample_rate: f64, channels: usize, latency: u32, tail: u32) -> Delay {
        Delay {
            sample_rate,
            channels,
            latency,
            tail,
            lines: vec![VecDeque::from(vec![0.0; latency as usize]); channels],
        }
    }
}

impl Process<f32> for Delay {
    type Error = Error;
    fn sample_rate(&self) -> f64 {
        self.sample_rate
    }
    fn max_block_size(&self) -> usize {
        512
    }
    fn input_channels(&self) -> usize {
        self.channels
    }
    fn output_channels(&self) -> usize {
        self.channels
    }
    fn latency(&self) -> Result<u32, Error> {
        Ok(self.latency)
    }
    fn tail(&self) -> Result<Tail, Error> {
        Ok(Tail::Samples(self.tail))
    }
    fn process(
        &mut self,
        _context: &BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        _automation: &[crate::AutomationEvent],
        _events: &Events,
        _produced: &mut Events,
    ) -> Result<(), Error> {
        for ((line, input), output) in self.lines.iter_mut().zip(input).zip(output.iter_mut()) {
            for (sample, out) in input.iter().zip(output.iter_mut()) {
                line.push_back(*sample);
                *out = line.pop_front().unwrap_or_default();
            }
        }
        Ok(())
    }
}

fn write(path: &Path, spec: hound::WavSpec, channels: &[Vec<f32>]) {
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..channels[0].len() {
        for channel in channels {
            match spec.sample_format {
                hound::SampleFormat::Float => writer.write_sample(channel[frame]).unwrap(),
                hound::SampleFormat::Int => writer
                    .write_sample((channel[frame] * 32768.0).round() as i16)
                    .unwrap(),
            }
        }
    }
    writer.finalize().unwrap();
}

/// A one-second 997 Hz burst at half scale, faded in and out so that resampling it rings only
/// at the resampler's own error.
fn burst(sample_rate: u32) -> Vec<f32> {
    let frames = sample_rate as usize;
    (0..frames)
        .map(|frame| {
            let time = frame as f64 / f64::from(sample_rate);
            let window = (std::f64::consts::PI * frame as f64 / frames as f64)
                .sin()
                .powi(2);
            (0.5 * window * (std::f64::consts::TAU * 997.0 * time).sin()) as f32
        })
        .collect()
}

#[test]
fn a_file_rendered_at_another_rate_comes_back_at_its_own_aligned_with_the_tail_after_it() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let left = burst(44_100);
    let right: Vec<f32> = left.iter().map(|sample| -sample).collect();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    write(&input, spec, &[left.clone(), right.clone()]);

    const TAIL: u32 = 4800;
    let mut delay = Delay::new(48_000.0, 2, 480, TAIL);
    let options = WavOptions {
        render: RenderOptions::new(TailPolicy::Reported, 1.0),
        ..WavOptions::default()
    };
    let rendered = render_with(&mut delay, &input, &output, &options).unwrap();

    let at_chain = (left.len() as u64 * 48_000).div_ceil(44_100);
    let frames = ((at_chain + u64::from(TAIL)) * 44_100).div_ceil(48_000);
    assert_eq!(
        rendered,
        WavRendered {
            frames,
            // The tail is what follows the input's frames, which end within a frame of the
            // output's rate.
            tail: frames - (at_chain * 44_100).div_ceil(48_000),
            sample_rate: 44_100,
            format: WavFormat::Float32,
            latency: 480,
            chain_rate: 48_000,
            status: RenderStatus::Complete,
            early_events: 0,
            events_left_out: 0,
        }
    );
    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.spec(), spec);
    let samples: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(samples.len() as u64, frames * 2);
    for (frame, pair) in samples.chunks(2).enumerate() {
        let expected = [
            left.get(frame).copied().unwrap_or_default(),
            right.get(frame).copied().unwrap_or_default(),
        ];
        for (sample, expected) in pair.iter().zip(expected) {
            assert!(
                (sample - expected).abs() < 1e-3,
                "frame {frame}: {sample} instead of {expected}"
            );
        }
    }
}

#[test]
fn a_mono_file_feeds_both_channels_and_can_be_rendered_over_itself_in_its_format() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mono.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let steps: Vec<i16> = (0..10_000)
        .map(|frame| (frame * 7 % 65_536 - 32_768) as i16)
        .collect();
    let mono: Vec<f32> = steps
        .iter()
        .map(|step| f32::from(*step) / 32768.0)
        .collect();
    write(&path, spec, &[mono]);

    let mut delay = Delay::new(48_000.0, 2, 64, 0);
    let options = WavOptions {
        channels: ChannelAdaptation::MonoToStereo,
        render: RenderOptions::new(TailPolicy::Reported, 0.0),
        ..WavOptions::default()
    };
    let rendered = render_with(&mut delay, &path, &path, &options).unwrap();

    assert_eq!(
        (rendered.frames, rendered.format),
        (10_000, WavFormat::Int16)
    );
    let mut reader = hound::WavReader::open(&path).unwrap();
    assert_eq!(
        reader.spec(),
        hound::WavSpec {
            channels: 2,
            ..spec
        }
    );
    let samples: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
    let expected: Vec<i16> = steps.iter().flat_map(|step| [*step, *step]).collect();
    assert_eq!(samples, expected);
}

#[test]
fn a_rate_and_layout_given_are_the_output_file_s() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let spec = hound::WavSpec {
        channels: 8,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    write(&input, spec, &vec![burst(48_000); 8]);
    // 7.1, the first layout of eight channels, which the output would have without one, names
    // its speakers; 5.1.2, whose top middle channels are not WAV speakers, names none.
    assert_eq!(Layout::for_channels(8), Some(Layout::Surround71));
    let mut delay = Delay::new(48_000.0, 8, 0, 0);
    let options = WavOptions {
        sample_rate: Some(44_100),
        layout: Some(Layout::Surround512),
        render: RenderOptions::new(TailPolicy::Reported, 0.0),
        ..WavOptions::default()
    };
    render_with(&mut delay, &input, &output, &options).unwrap();

    let info = wav_info(&output).unwrap();
    assert_eq!((info.sample_rate, info.layout), (44_100, None));
}

/// The bytes `render_with` writes for 101 frames of a ramp through a chain of `channels` channels
/// that passes them through, in `format` and `layout`.
fn rendered_bytes(channels: usize, layout: Option<Layout>, format: WavFormat) -> Vec<u8> {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let ramp: Vec<Vec<f32>> = (0..channels)
        .map(|channel| {
            (0..101)
                .map(|frame| ((frame * 37 + channel * 11) % 200) as f32 / 100.0 - 1.0)
                .collect()
        })
        .collect();
    let spec = hound::WavSpec {
        channels: channels as u16,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    write(&input, spec, &ramp);
    let mut delay = Delay::new(48_000.0, channels, 0, 0);
    let options = WavOptions {
        format: Some(format),
        layout,
        render: RenderOptions::new(TailPolicy::Reported, 0.0),
        ..WavOptions::default()
    };
    let rendered = render_with(&mut delay, &input, &output, &options).unwrap();
    assert_eq!(rendered.frames, 101);
    std::fs::read(&output).unwrap()
}

/// RIFF files of each header hound writes, one of them with data of odd length and its pad byte.
const RIFF: [(&str, usize, Option<Layout>, WavFormat); 4] = [
    ("riff-int8-mono.wav", 1, None, WavFormat::Int8),
    ("riff-int16-stereo.wav", 2, None, WavFormat::Int16),
    (
        "riff-int24-quad.wav",
        4,
        Some(Layout::Quad),
        WavFormat::Int24,
    ),
    (
        "riff-float32-surround71.wav",
        8,
        Some(Layout::Surround71),
        WavFormat::Float32,
    ),
];

#[test]
fn output_that_fits_riff_sizes_is_the_expected_riff_file() {
    // The RIFF files hound writes for these renders, with the pad byte after data of odd length.
    let expected: [&[u8]; 4] = [
        include_bytes!("corpus/wav/riff-int8-mono.wav"),
        include_bytes!("corpus/wav/riff-int16-stereo.wav"),
        include_bytes!("corpus/wav/riff-int24-quad.wav"),
        include_bytes!("corpus/wav/riff-float32-surround71.wav"),
    ];
    for ((name, channels, layout, format), expected) in RIFF.into_iter().zip(expected) {
        assert!(
            rendered_bytes(channels, layout, format) == expected,
            "{name}"
        );
    }
}

#[test]
fn riff_output_of_odd_length_ends_with_a_pad_byte_and_is_read_back() {
    // 101 frames of mono 8-bit and 24-bit samples: data of odd length.
    for (format, sample_bytes, scale) in [
        (WavFormat::Int8, 1, 128.0),
        (WavFormat::Int24, 3, 8_388_608.0),
    ] {
        let bytes = rendered_bytes(1, None, format);
        let data = 101 * sample_bytes;
        assert_eq!(bytes.last(), Some(&0), "{format:?}");
        let riff = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(riff as usize, bytes.len() - 8, "{format:?}");
        let data_size =
            u32::from_le_bytes(bytes[bytes.len() - data - 5..][..4].try_into().unwrap());
        assert_eq!(data_size as usize, data, "{format:?}");

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.wav");
        std::fs::write(&path, &bytes).unwrap();
        let hound: Vec<f32> = hound::WavReader::open(&path)
            .unwrap()
            .samples::<i32>()
            .map(|sample| sample.unwrap() as f32 / scale)
            .collect();
        assert_eq!(hound.len(), 101, "{format:?}");
        assert_eq!(read_wav(&path, 48_000).unwrap(), [hound], "{format:?}");
    }
}

#[test]
fn output_past_riff_sizes_is_written_as_rf64_and_read_back_whole() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    // Past the lowered limit in stereo 32-bit floats, in blocks that do not divide it.
    let frames = (wav::RIFF_DATA / 8 + 12_345) as usize;
    let left: Vec<f32> = (0..frames)
        .map(|frame| (frame % 1000) as f32 / 500.0 - 1.0)
        .collect();
    let right: Vec<f32> = left.iter().map(|sample| -sample).collect();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    write(&input, spec, &[left.clone(), right.clone()]);

    let mut delay = Delay::new(48_000.0, 2, 0, 0);
    let options = WavOptions {
        render: RenderOptions::new(TailPolicy::Reported, 0.0),
        ..WavOptions::default()
    };
    let rendered = render_with(&mut delay, &input, &output, &options).unwrap();

    assert_eq!(rendered.frames, frames as u64);
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(&bytes[..16], b"RF64\xff\xff\xff\xffWAVEds64");
    assert!(hound::WavReader::open(&output).is_err());
    let info = wav_info(&output).unwrap();
    assert_eq!(
        (info.channels, info.sample_rate, info.format, info.frames),
        (2, 48_000, WavFormat::Float32, frames as u64)
    );
    assert_eq!(read_wav(&output, 48_000).unwrap(), [left, right]);
}
