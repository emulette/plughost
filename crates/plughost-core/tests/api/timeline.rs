use plughost_core::render::*;
use plughost_core::{
    AutomationEvent, BlockContext, Event, Events, FailureKind, InputError, ParameterChange,
    RenderError, Transport,
};
use std::cell::Cell;

struct Instrument {
    block: usize,
    gain: f64,
    processed: usize,
    contexts: Vec<BlockContext>,
    midi: Events,
}
impl Instrument {
    fn new(block: usize) -> Self {
        Self {
            block,
            gain: 1.0,
            processed: 0,
            contexts: vec![],
            midi: Events::new(),
        }
    }
}
impl Process<f32> for Instrument {
    type Error = RenderError;
    fn sample_rate(&self) -> f64 {
        100.0
    }
    fn max_block_size(&self) -> usize {
        self.block
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, RenderError> {
        Ok(0)
    }
    fn tail(&self) -> Result<Tail, RenderError> {
        Ok(Tail::Samples(0))
    }
    fn validate_automation(&mut self, events: &[AutomationEvent]) -> Result<(), RenderError> {
        if events.iter().any(|e| e.slot != 0 || e.change.id != 0) {
            return Err(RenderError::Input(InputError::Automation));
        }
        Ok(())
    }
    fn process(
        &mut self,
        context: &BlockContext,
        _: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[AutomationEvent],
        midi: &Events,
        _produced: &mut Events,
    ) -> Result<(), RenderError> {
        self.contexts.push(*context);
        if automation.len() + midi.len() > plughost_core::MAX_BLOCK_EVENTS {
            return Err(RenderError::Input(InputError::EventCapacity));
        }
        for event in midi {
            self.midi
                .push(event.at(event.offset + self.processed))
                .unwrap();
        }
        let mut points = automation.iter().peekable();
        for (offset, sample) in output[0].iter_mut().enumerate() {
            while points
                .peek()
                .is_some_and(|point| point.change.offset == offset)
            {
                self.gain = points.next().unwrap().change.value;
            }
            *sample = context.transport.map_or(self.gain as f32, |time| {
                time.advanced(offset, 100.0)
                    .unwrap()
                    .beat_position
                    .unwrap_or(-1.0) as f32
                    * self.gain as f32
            });
        }
        self.processed += context.frames;
        Ok(())
    }
}
fn options() -> RenderOptions {
    RenderOptions::new(TailPolicy::Reported, 0.0)
}
fn transport(beat: f64, tempo: f64, playing: bool) -> Transport {
    {
        let mut transport = Transport::new(0, playing);
        transport.beat_position = Some(beat);
        transport.tempo = Some(tempo);
        transport
    }
}

#[test]
fn tempo_stop_seek_points_and_ramps_are_block_size_independent() {
    let timeline = [
        TransportChange::new(0, Some(transport(0.0, 60.0, true))),
        TransportChange::new(5, Some(transport(0.05, 120.0, true))),
        TransportChange::new(12, Some(transport(0.19, 120.0, false))),
        TransportChange::new(17, Some(transport(-2.0, 60.0, true))),
    ];
    let points = [AutomationEvent::new(0, ParameterChange::new(0, 8, 0.5))];
    let ramps = [AutomationRamp::new(0, 0, 19, 23, 0.5, 1.0)];
    let schedule = RenderSchedule::default()
        .with_transport(&timeline)
        .with_automation(&points)
        .with_ramps(&ramps);
    let mut reference: Option<Vec<f32>> = None;
    for block in [1, 7, 16, 64] {
        let mut processor = Instrument::new(block);
        let output = render_with_schedule(
            &mut processor,
            &[],
            30,
            &Events::new(),
            &options(),
            &schedule,
        )
        .unwrap();
        if let Some(expected) = &reference {
            for (a, b) in output.channels[0].iter().zip(expected) {
                assert!((a - b).abs() < 1e-6);
            }
        } else {
            reference = Some(output.channels[0].clone());
        }
        assert_eq!(output.channels[0][12], output.channels[0][16]);
        assert_eq!(output.channels[0][17], -1.0);
        assert!(
            processor
                .contexts
                .iter()
                .all(|context| context.frames <= block)
        );
    }
}

#[test]
fn malformed_schedule_is_rejected_before_processing() {
    let mut processor = Instrument::new(16);
    let automation = [AutomationEvent::new(1, ParameterChange::new(0, 29, 1.0))];
    let schedule = RenderSchedule::default().with_automation(&automation);
    assert!(
        render_with_schedule(
            &mut processor,
            &[],
            30,
            &Events::new(),
            &options(),
            &schedule
        )
        .is_err()
    );
    assert_eq!(processor.processed, 0);
    let timeline = [TransportChange::new(
        0,
        Some(transport(0.0, f64::NAN, true)),
    )];
    assert!(
        render_with_schedule(
            &mut processor,
            &[],
            30,
            &Events::new(),
            &options(),
            &RenderSchedule::default().with_transport(&timeline)
        )
        .is_err()
    );
    assert_eq!(processor.processed, 0);
}

#[test]
fn streaming_is_bounded_and_cancellation_stops_at_a_block_boundary() {
    let mut processor = Instrument::new(17);
    let mut frames = 0;
    let mut largest = 0;
    let result = render_stream(
        &mut processor,
        RenderInput::new(&[], 100_000, &Events::new()),
        &options(),
        |block| {
            largest = largest.max(block.audio[0].len());
            frames += block.audio[0].len();
        },
        || false,
    )
    .unwrap();
    assert_eq!(frames, 100_000);
    assert_eq!(largest, 17);
    assert_eq!(result.output_frames, frames);
    let blocks = Cell::new(0);
    let result = render_stream(
        &mut processor,
        RenderInput::new(&[], 10_000, &Events::new()),
        &options(),
        |_| blocks.set(blocks.get() + 1),
        || blocks.get() == 5,
    )
    .unwrap();
    assert_eq!(result.status, RenderStatus::Cancelled);
    assert_eq!(result.processed_frames, 85);
    assert_eq!(result.output_frames, 85);

    // A ramp is submitted block by block too, so cancelling stops before the next block.
    let mut processor = Instrument::new(64);
    let ramps = [AutomationRamp::new(0, 0, 0, 1023, 0.0, 1.0)];
    let delivered = Cell::new(0);
    let result = render_stream(
        &mut processor,
        RenderInput::new(&[], 1024, &Events::new())
            .with_schedule(RenderSchedule::default().with_ramps(&ramps)),
        &options(),
        |block| delivered.set(delivered.get() + block.audio[0].len()),
        || delivered.get() > 0,
    )
    .unwrap();
    assert_eq!(result.status, RenderStatus::Cancelled);
    assert_eq!(result.processed_frames, 64);
    assert_eq!(delivered.get(), 64);
}

#[test]
fn session_continues_transport_and_rejects_calls_after_finish_or_cancel() {
    let mut processor = Instrument::new(7);
    let mut session = RenderSession::new(&mut processor).unwrap();
    let timeline = [TransportChange::new(0, Some(transport(0.0, 60.0, true)))];
    let mut output = vec![];
    for index in 0..3 {
        session
            .push(
                RenderInput::new(&[], 10, &Events::new()).with_schedule(
                    RenderSchedule::default().with_transport(if index == 0 {
                        &timeline
                    } else {
                        &[]
                    }),
                ),
                |block| output.extend_from_slice(block.audio[0]),
                || false,
            )
            .unwrap();
    }
    session
        .finish(&options(), |_| panic!("no tail"), || false)
        .unwrap();
    assert_eq!(session.state(), SessionState::Finished);
    let closed = session.finish(&options(), |_| {}, || false).unwrap_err();
    assert_eq!(closed, RenderError::SessionClosed);
    assert_eq!(closed.kind(), FailureKind::Closed);
    for (index, sample) in output.iter().enumerate() {
        assert!((sample - index as f32 / 100.0).abs() < 1e-6);
    }
    let mut session = RenderSession::new(&mut processor).unwrap();
    session
        .push(
            RenderInput::new(&[], 10, &Events::new()),
            |_| panic!("cancel before first block"),
            || true,
        )
        .unwrap();
    assert_eq!(session.state(), SessionState::Cancelled);
    let closed = session.finish(&options(), |_| {}, || false).unwrap_err();
    assert_eq!(closed.kind(), FailureKind::Closed);
}

#[test]
fn long_ramp_and_midi_are_batched_without_splitting_same_sample_events() {
    let mut processor = Instrument::new(8192);
    let ramps = [AutomationRamp::new(0, 0, 0, 8191, 0.0, 1.0)];
    let midi = Events::from_iter([
        Event::note_on(4095, 0, 60, 100),
        Event::note_off(4095, 0, 60, 0),
    ]);
    let output = render_with_schedule(
        &mut processor,
        &[],
        8192,
        &midi,
        &options(),
        &RenderSchedule::default().with_ramps(&ramps),
    )
    .unwrap();
    assert_eq!(
        processor
            .contexts
            .iter()
            .map(|c| c.frames)
            .collect::<Vec<_>>(),
        [4095, 4094, 3]
    );
    assert_eq!(processor.midi, midi);
    for (index, sample) in output.channels[0].iter().enumerate() {
        assert_eq!(*sample, (index as f64 / 8191.0) as f32);
    }
}

#[test]
fn points_hold_values_and_preserve_duplicate_order_inside_one_block() {
    let mut processor = Instrument::new(16);
    let points: Vec<_> = [(3, 0.25), (3, 0.75), (5, 0.5)]
        .into_iter()
        .map(|(offset, value)| AutomationEvent::new(0, ParameterChange::new(0, offset, value)))
        .collect();
    let output = render_with_schedule(
        &mut processor,
        &[],
        8,
        &Events::new(),
        &options(),
        &RenderSchedule::default().with_automation(&points),
    )
    .unwrap();
    assert_eq!(
        output.channels[0],
        [1.0, 1.0, 1.0, 0.75, 0.75, 0.5, 0.5, 0.5]
    );
    assert_eq!(processor.contexts.len(), 1);
}

#[test]
fn excessive_same_sample_events_are_rejected_before_any_audio_advances() {
    let mut processor = Instrument::new(8);
    let ramps = [AutomationRamp::new(0, 0, 10, 20, 0.0, 1.0)];
    let midi = Events::from_iter([Event::note_off(12, 0, 60, 0); plughost_core::MAX_BLOCK_EVENTS]);
    let error = render_with_schedule(
        &mut processor,
        &[],
        24,
        &midi,
        &options(),
        &RenderSchedule::default().with_ramps(&ramps),
    )
    .unwrap_err();
    assert_eq!(error, RenderError::Input(InputError::EventCapacity));
    assert_eq!(processor.processed, 0);
}

#[test]
fn ramps_reach_exact_endpoints_without_leaving_the_normalized_range() {
    for (from, to, end) in [(0.08, 1.0, 10), (0.01, 0.0, 57), (1.0, 0.08, 10)] {
        for block in [1, 7, 64] {
            let mut processor = Instrument::new(block);
            let ramps = [AutomationRamp::new(0, 0, 0, end, from, to)];
            let result = render_with_schedule(
                &mut processor,
                &[],
                end + 1,
                &Events::new(),
                &options(),
                &RenderSchedule::default().with_ramps(&ramps),
            )
            .unwrap();
            assert_eq!(result.channels[0].len(), end + 1);
            assert_eq!(result.channels[0][0], from as f32);
            assert_eq!(processor.gain, to);
            assert!(
                result.channels[0]
                    .iter()
                    .all(|value| (0.0..=1.0).contains(value))
            );
        }
    }
}

#[test]
fn a_modulation_may_fall_inside_a_ramp_of_its_parameter_where_a_value_may_not() {
    let ramps = [AutomationRamp::new(0, 0, 0, 7, 0.0, 1.0)];
    let render = |change| {
        let automation = [AutomationEvent::new(0, change)];
        render_with_schedule(
            &mut Instrument::new(16),
            &[],
            8,
            &Events::new(),
            &options(),
            &RenderSchedule::default()
                .with_ramps(&ramps)
                .with_automation(&automation),
        )
    };
    assert!(render(ParameterChange::modulation(0, 3, -0.5)).is_ok());
    assert!(render(ParameterChange::new(0, 3, 0.5)).is_err());
}

/// Records each block's points and the segments of the ramps it takes: those of the parameters in
/// `takes`.
struct Segments {
    block: usize,
    takes: Vec<u64>,
    asked: bool,
    blocks: Vec<(usize, Vec<AutomationEvent>, Vec<AutomationRamp>)>,
}
impl Segments {
    fn new(block: usize, takes: &[u64]) -> Self {
        Self {
            block,
            takes: takes.to_vec(),
            asked: false,
            blocks: Vec::new(),
        }
    }
}
impl Process<f32> for Segments {
    type Error = RenderError;
    fn sample_rate(&self) -> f64 {
        100.0
    }
    fn max_block_size(&self) -> usize {
        self.block
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, RenderError> {
        Ok(0)
    }
    fn tail(&self) -> Result<Tail, RenderError> {
        Ok(Tail::Samples(0))
    }
    fn validate_automation(&mut self, _: &[AutomationEvent]) -> Result<(), RenderError> {
        Ok(())
    }
    fn process(
        &mut self,
        _: &BlockContext,
        _: &[&[f32]],
        _: &mut [&mut [f32]],
        _: &[AutomationEvent],
        _: &Events,
        _: &mut Events,
    ) -> Result<(), RenderError> {
        unreachable!("blocks go through process_ramped")
    }
    fn take_ramps(
        &mut self,
        ramps: &[AutomationRamp],
        taken: &mut [bool],
    ) -> Result<(), RenderError> {
        self.asked = true;
        for (ramp, taken) in ramps.iter().zip(taken) {
            *taken = self.takes.contains(&ramp.id);
        }
        Ok(())
    }
    fn process_ramped(
        &mut self,
        context: &BlockContext,
        _: &[&[f32]],
        _: &mut [&mut [f32]],
        automation: BlockAutomation<'_>,
        _: &Events,
        _: &mut Events,
    ) -> Result<(), RenderError> {
        self.blocks.push((
            context.frames,
            automation.points.to_vec(),
            automation.ramps.to_vec(),
        ));
        Ok(())
    }
}

fn render_segments(
    processor: &mut Segments,
    frames: usize,
    ramps: &[AutomationRamp],
    native: bool,
) -> Result<Rendered<f32>, RenderError> {
    render_with_schedule(
        processor,
        &[],
        frames,
        &Events::new(),
        &options(),
        &RenderSchedule::default()
            .with_ramps(ramps)
            .with_native_ramps(native),
    )
}

#[test]
fn a_ramp_the_processor_takes_reaches_it_as_one_segment_per_block_with_exact_ends() {
    let mut processor = Segments::new(64, &[0]);
    let taken = AutomationRamp::new(0, 0, 10, 100, 0.2, 0.8);
    let points = AutomationRamp::new(0, 1, 0, 3, 0.0, 0.3);
    render_segments(&mut processor, 128, &[taken, points], true).unwrap();
    let value = |time: f64| 0.2 + (0.8 - 0.2) * (time - 10.0) / 90.0;
    let [(64, first_points, first), (64, second_points, second)] = processor.blocks.as_slice()
    else {
        panic!("expected two whole blocks, got {:?}", processor.blocks);
    };
    // The ramp the processor does not take still comes as a point at each sample.
    assert_eq!(
        first_points
            .iter()
            .map(|point| (point.change.id, point.change.offset))
            .collect::<Vec<_>>(),
        [(1, 0), (1, 1), (1, 2), (1, 3)]
    );
    assert!(second_points.is_empty());
    assert_eq!(
        first.as_slice(),
        [AutomationRamp::new(0, 0, 10, 63, 0.2, value(63.0))]
    );
    assert_eq!(
        second.as_slice(),
        [AutomationRamp::new(0, 0, 0, 36, value(64.0), 0.8)]
    );
}

#[test]
fn ramps_go_as_points_and_the_processor_is_not_asked_unless_the_schedule_asks_for_segments() {
    let mut processor = Segments::new(64, &[0]);
    render_segments(
        &mut processor,
        8,
        &[AutomationRamp::new(0, 0, 0, 3, 0.0, 0.3)],
        false,
    )
    .unwrap();
    assert!(!processor.asked);
    assert_eq!(processor.blocks[0].1.len(), 4);
    assert!(processor.blocks[0].2.is_empty());
}

#[test]
fn segments_take_the_room_of_their_two_ends_and_leave_blocks_whole() {
    let all = |count: u64| -> Vec<_> {
        (0..count)
            .map(|id| AutomationRamp::new(0, id, 0, 8191, 0.0, 1.0))
            .collect()
    };
    let fitting = plughost_core::MAX_BLOCK_EVENTS as u64 / 2;
    let takes: Vec<u64> = (0..=fitting).collect();
    let mut processor = Segments::new(8192, &takes);
    render_segments(&mut processor, 8192, &all(fitting), true).unwrap();
    let [(8192, _, segments)] = processor.blocks.as_slice() else {
        panic!("expected one whole block");
    };
    assert_eq!(segments.len(), fitting as usize);
    let mut processor = Segments::new(8192, &takes);
    assert_eq!(
        render_segments(&mut processor, 8192, &all(fitting + 1), true).unwrap_err(),
        RenderError::Input(InputError::EventCapacity)
    );
    assert!(processor.blocks.is_empty());
}

/// [`Instrument`], taking every ramp as segments without processing them itself.
struct Taking(Instrument);
impl Process<f32> for Taking {
    type Error = RenderError;
    fn sample_rate(&self) -> f64 {
        self.0.sample_rate()
    }
    fn max_block_size(&self) -> usize {
        self.0.max_block_size()
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, RenderError> {
        Ok(0)
    }
    fn tail(&self) -> Result<Tail, RenderError> {
        Ok(Tail::Samples(0))
    }
    fn validate_automation(&mut self, events: &[AutomationEvent]) -> Result<(), RenderError> {
        self.0.validate_automation(events)
    }
    fn process(
        &mut self,
        context: &BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[AutomationEvent],
        midi: &Events,
        produced: &mut Events,
    ) -> Result<(), RenderError> {
        self.0
            .process(context, input, output, automation, midi, produced)
    }
    fn take_ramps(&mut self, _: &[AutomationRamp], taken: &mut [bool]) -> Result<(), RenderError> {
        taken.fill(true);
        Ok(())
    }
}

#[test]
fn a_processor_that_takes_segments_without_processing_them_fails_the_render() {
    let ramps = [AutomationRamp::new(0, 0, 3, 40, 0.1, 0.9)];
    let mut processor = Taking(Instrument::new(16));
    let error = render_with_schedule(
        &mut processor,
        &[],
        48,
        &Events::new(),
        &options(),
        &RenderSchedule::default()
            .with_ramps(&ramps)
            .with_native_ramps(true),
    )
    .unwrap_err();
    assert_eq!(error, RenderError::Input(InputError::Automation));
}

#[test]
fn a_block_is_cut_before_a_segment_it_has_no_room_for_even_one_sample_after_the_last_check() {
    // Taken ramps that fill the room up to the last two events, ending at once, then two more,
    // starting at the next two samples, which no point or event marks.
    let full = plughost_core::MAX_BLOCK_EVENTS as u64 / 2 - 1;
    let mut ramps: Vec<_> = (0..full)
        .map(|id| AutomationRamp::new(0, id, 0, 1, 0.0, 1.0))
        .collect();
    ramps.push(AutomationRamp::new(0, full, 2, 100, 0.0, 1.0));
    ramps.push(AutomationRamp::new(0, full + 1, 3, 100, 0.0, 1.0));
    let takes: Vec<u64> = (0..full + 2).collect();
    let mut processor = Segments::new(8192, &takes);
    render_segments(&mut processor, 200, &ramps, true).unwrap();
    for (_, points, segments) in &processor.blocks {
        assert!(points.len() + 2 * segments.len() <= plughost_core::MAX_BLOCK_EVENTS);
    }
    let shape: Vec<_> = processor
        .blocks
        .iter()
        .map(|(frames, _, segments)| (*frames, segments.len()))
        .collect();
    assert_eq!(shape, [(3, full as usize + 1), (197, 2)]);
    // The ramp left out of the cut block starts the next one.
    assert_eq!(
        processor.blocks[1].2[1],
        AutomationRamp::new(0, full + 1, 0, 97, 0.0, 1.0)
    );
}

#[test]
fn a_ramp_starting_at_a_block_s_end_is_a_segment_of_the_next_block_only() {
    let mut processor = Segments::new(64, &[0]);
    render_segments(
        &mut processor,
        128,
        &[AutomationRamp::new(0, 0, 64, 70, 0.5, 0.2)],
        true,
    )
    .unwrap();
    let segments: Vec<_> = processor
        .blocks
        .iter()
        .map(|(_, _, segments)| segments.as_slice())
        .collect();
    assert_eq!(
        segments,
        [&[][..], &[AutomationRamp::new(0, 0, 0, 6, 0.5, 0.2)][..]]
    );
}

#[test]
fn a_session_asks_for_segments_on_each_push_and_gives_each_push_its_own() {
    let mut processor = Segments::new(64, &[0]);
    let mut session = RenderSession::new(&mut processor).unwrap();
    for ramp in [
        AutomationRamp::new(0, 0, 2, 5, 0.0, 1.0),
        AutomationRamp::new(0, 0, 1, 3, 1.0, 0.5),
    ] {
        session
            .push(
                RenderInput::new(&[], 8, &Events::new()).with_schedule(
                    RenderSchedule::default()
                        .with_ramps(&[ramp])
                        .with_native_ramps(true),
                ),
                |_| {},
                || false,
            )
            .unwrap();
    }
    drop(session);
    let segments: Vec<_> = processor
        .blocks
        .iter()
        .flat_map(|(_, _, segments)| segments.iter().copied())
        .collect();
    assert_eq!(
        segments,
        [
            AutomationRamp::new(0, 0, 2, 5, 0.0, 1.0),
            AutomationRamp::new(0, 0, 1, 3, 1.0, 0.5)
        ]
    );
}
