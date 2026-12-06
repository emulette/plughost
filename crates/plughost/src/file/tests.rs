use std::collections::VecDeque;

use super::*;
use crate::{BlockContext, Tail, TailPolicy};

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
            sample_rate: 44_100,
            format: WavFormat::Float32,
            latency: 480,
            status: RenderStatus::Complete,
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
