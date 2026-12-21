//! A plugin's latency is read as it activates and holds until the chain is prepared again or
//! reset, through real helper processes: a latency change the plugin announces while it
//! processes is reported, and rendering keeps one alignment. Its tail is read again whenever the
//! timing is. Build the helper and the test plugins first.

use std::time::{Duration, Instant};

use plughost::{
    Error, Events, FailureKind, ParameterEvent, PluginFormat, PluginState, RenderError,
    RenderOptions, StatePurpose, Tail, TailPolicy, render,
};

mod support;

use support::{block, delay, delay_variant, prepare, spawn};

/// The latency the delay fixture reports, and the one its `latency-change` variant announces
/// after it processed 2,400 frames.
const LATENCY: u32 = 480;
const CHANGED: u32 = 960;
const FRAMES: usize = 9600;

#[test]
#[ignore = "needs helper and the latency-change fixture (.ps1 or .sh build scripts)"]
fn a_latency_change_takes_effect_when_the_chain_is_reset() {
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "latency-change")]);
    prepare(&mut chain);
    assert_eq!(chain.latency(), LATENCY);
    let _ = chain.take_parameter_events(0).unwrap();
    let input: Vec<f32> = (0..FRAMES).map(|i| (i as f32 * 0.01).sin()).collect();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    // The plugin announces its new latency halfway through the render and keeps its delay until
    // it activates again, so the whole render keeps the alignment it started with. Its latency
    // and tail getters answer wrong values on any thread but the one that created it.
    let rendered = render(
        &mut chain,
        &[&input, &input],
        FRAMES,
        &Events::new(),
        &options,
    )
    .unwrap();
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(rendered.channels, [input.clone(), input.clone()]);
    let timing = chain.take_changes().unwrap().snapshot[0].unwrap();
    assert_eq!((timing.latency, timing.latency_changed), (LATENCY, true));
    let events = chain.take_parameter_events(0).unwrap().events;
    assert!(
        events.contains(&ParameterEvent::LatencyChanged),
        "{events:?}"
    );
    assert_eq!(chain.latency(), LATENCY);
    // Many plugins delay by their new latency at once; a render does not start on the old one.
    assert!(matches!(
        render(
            &mut chain,
            &[&input, &input],
            FRAMES,
            &Events::new(),
            &options
        ),
        Err(Error::Render(RenderError::LatencyNotApplied))
    ));

    // Reset activates the plugin again, which applies the latency it announced.
    chain.reset().unwrap();
    assert_eq!(chain.latency(), CHANGED);
    let timing = chain.take_changes().unwrap().snapshot[0].unwrap();
    assert_eq!((timing.latency, timing.latency_changed), (CHANGED, false));
    let rendered = render(
        &mut chain,
        &[&input, &input],
        FRAMES,
        &Events::new(),
        &options,
    )
    .unwrap();
    assert_eq!(rendered.latency, CHANGED);
    assert_eq!(rendered.channels, [input.clone(), input]);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_clap_restart_request_between_blocks_is_told_without_a_block() {
    /// The CLAP delay fixture's parameter whose edit makes it ask for a restart, and its latency
    /// after the restart at half of the parameter's range.
    const RESTART_MODE: u64 = 10;
    const RESTARTED: u32 = LATENCY + 32;
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    // Flushed between blocks, the edit has the plugin ask for the restart from its main thread
    // after the edit's own timing read.
    let told = |chain: &mut plughost::Chain| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !chain.take_changes().unwrap().snapshot[0]
            .unwrap()
            .restart_required
        {
            assert!(
                Instant::now() < deadline,
                "the restart request was not told"
            );
            #[expect(
                clippy::disallowed_methods,
                reason = "polls until the deadline; nothing signals the change"
            )]
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    chain.set_parameter(0, RESTART_MODE, 0.5).unwrap();
    told(&mut chain);
    // The same instance activates again, with the latency it chose while it was active, which a
    // fresh instance restored from its state would not have.
    chain.reprepare_slot(0).unwrap();
    let timing = chain.take_changes().unwrap().snapshot[0].unwrap();
    assert_eq!(
        (timing.latency, timing.restart_required),
        (RESTARTED, false)
    );
    assert_eq!(chain.latency(), RESTARTED);
    // So does the whole chain prepared again.
    prepare(&mut chain);
    assert_eq!(chain.latency(), RESTARTED);
    // A request after the restart is told too.
    chain.set_parameter(0, RESTART_MODE, 0.0).unwrap();
    told(&mut chain);
    chain.reprepare_slot(0).unwrap();
    assert_eq!(chain.latency(), LATENCY);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_clap_slot_is_not_prepared_again_while_another_asks_for_a_restart() {
    const RESTART_MODE: u64 = 10;
    let mut chain = spawn(&[delay(PluginFormat::Clap), delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    chain.set_parameter(1, RESTART_MODE, 0.5).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !chain.take_changes().unwrap().snapshot[1]
        .unwrap()
        .restart_required
    {
        assert!(
            Instant::now() < deadline,
            "the restart request was not told"
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        std::thread::sleep(Duration::from_millis(20));
    }
    // The chain cannot be retimed for one slot while another no longer matches it, and it stays
    // prepared with both as they were.
    let error = chain.reprepare_slot(0).unwrap_err();
    assert_eq!(error.kind(), FailureKind::RestartRequired);
    chain.reprepare_slot(1).unwrap();
    assert_eq!(block(&mut chain, 512, 1.0).len(), 512);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_clap_slot_that_does_not_activate_again_goes_on_as_a_fresh_instance() {
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    // At gain 43 the delay fixture activates once per instance.
    let state = PluginState::new(&chain.plugins()[0], 43f64.to_le_bytes().to_vec(), None);
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    prepare(&mut chain);
    // The fixture plays its input at the gain once its latency passed: the fresh instances keep
    // the state.
    chain.reprepare_slot(0).unwrap();
    assert_eq!(block(&mut chain, 512, 1.0).last(), Some(&43.0));
    prepare(&mut chain);
    assert_eq!(block(&mut chain, 512, 1.0).last(), Some(&43.0));
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_tail_changed_between_blocks_is_read_with_the_timing() {
    tail_edit(PluginFormat::Clap);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn vst3_tail_edits_reach_the_processor_before_reading_timing() {
    tail_edit(PluginFormat::Vst3);
}

fn tail_edit(format: PluginFormat) {
    let mut chain = spawn(&[delay(format)]);
    prepare(&mut chain);
    let tail = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.title == "Tail samples")
        .unwrap()
        .0
        .id;
    // 16 of the parameter's 0 to 32 samples. The edit must reach the plugin before timing is
    // reported, without requiring a parameter read, reset or audio block first.
    chain.set_parameter(0, tail, 0.5).unwrap();
    assert_eq!(chain.tail(), Tail::Samples(16));
    let timing = chain.take_changes().unwrap().snapshot[0].unwrap();
    assert_eq!(timing.tail, Tail::Samples(16));

    let input = vec![0.0f32; FRAMES];
    let options = RenderOptions::new(TailPolicy::Reported, 1.0);
    let rendered = render(
        &mut chain,
        &[&input, &input],
        FRAMES,
        &Events::new(),
        &options,
    )
    .unwrap();
    assert_eq!(rendered.tail, 16);
}
