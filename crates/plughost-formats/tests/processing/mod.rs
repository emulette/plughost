//! Calls a [`BlockProcessor`] in the precision of the sample type a generic test uses.
#![allow(
    dead_code,
    reason = "every test target that declares this module uses a different part of it"
)]
use plughost_core::{BlockContext, Events, MAX_BLOCK_EVENTS, ParameterChange, Sample};
use plughost_formats::{BlockProcessor, Error};

pub(crate) trait ProcessSample: Sample {
    fn process(
        processor: &dyn BlockProcessor,
        context: &BlockContext,
        input: &[&[Self]],
        output: &mut [&mut [Self]],
        automation: &[ParameterChange],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error>;
}

impl ProcessSample for f32 {
    fn process(
        processor: &dyn BlockProcessor,
        context: &BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[ParameterChange],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error> {
        processor.process_audio_f32(context, input, output, automation, events, produced)
    }
}

impl ProcessSample for f64 {
    fn process(
        processor: &dyn BlockProcessor,
        context: &BlockContext,
        input: &[&[f64]],
        output: &mut [&mut [f64]],
        automation: &[ParameterChange],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error> {
        processor.process_audio_f64(context, input, output, automation, events, produced)
    }
}

/// Where a routing fixture's sidechain input and second output sit among a block's channels: the
/// formats order their buses apart.
#[derive(Clone, Copy)]
pub(crate) enum Buses {
    /// The main input and output alone, two channels each.
    Main,
    /// A mono sidechain before the main input, and a second stereo output before the main one.
    AuxFirst,
    /// The main input before a mono sidechain, and the main output before a second stereo one.
    AuxLast,
}

/// Processes blocks of every size through a routing fixture prepared for `buses`, on the calling
/// thread, asserting that each block after the first asks nothing of the heap and that the fixture
/// copies its main input to its main output and the input's first channel to the second output's
/// first channel.
pub(crate) fn blocks<S: ProcessSample>(processor: &dyn BlockProcessor, buses: Buses, value: S) {
    // Starting native processing, COM interface tables and thread-local runtime state may
    // initialize on the first call, outside the steady-state measurement.
    for (index, frames) in [512, 512, 1, 127, 0, 511, 512].into_iter().enumerate() {
        let key = vec![S::default(); frames];
        let input = vec![value; frames];
        let inputs = match buses {
            Buses::Main => vec![input.as_slice(); 2],
            Buses::AuxFirst => vec![key.as_slice(), &input, &input],
            Buses::AuxLast => vec![input.as_slice(), &input, &key],
        };
        let channels = if matches!(buses, Buses::Main) { 2 } else { 4 };
        let mut output = vec![vec![S::default(); frames]; channels];
        let mut outputs: Vec<_> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let changes = vec![
            ParameterChange::new(0, frames.saturating_sub(1), 1.0);
            if frames == 0 { 0 } else { MAX_BLOCK_EVENTS }
        ];
        let mut produced = Events::for_block();
        let (result, requests) = crate::support::heap_requests(|| {
            S::process(
                processor,
                &BlockContext::new(frames),
                &inputs,
                &mut outputs,
                &changes,
                &Events::new(),
                &mut produced,
            )
        });
        result.unwrap();
        if index != 0 {
            assert_eq!(requests, 0);
        }
        let (main, aux) = match buses {
            Buses::Main => (&output[..], &output[..0]),
            Buses::AuxFirst => (&output[2..], &output[..2]),
            Buses::AuxLast => (&output[..2], &output[2..]),
        };
        let is =
            |channel: &[S], expected: f64| channel.iter().all(|sample| sample.to_f64() == expected);
        for channel in main {
            assert!(is(channel, value.to_f64()));
        }
        if let [first, second] = aux {
            assert!(is(first, value.to_f64()));
            assert!(is(second, 0.0));
        }
        assert!(is(&input, value.to_f64()));
    }
}
