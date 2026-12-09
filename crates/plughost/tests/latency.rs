//! A plugin's latency is read as it activates and holds until the chain is prepared again or
//! reset, through real helper processes: a latency change the plugin announces while it
//! processes is reported, and rendering keeps one alignment. Its tail is read again whenever the
//! timing is. Build the helper and the test plugins first (see `support`).

use plughost::{
    Error, Events, ParameterEvent, PluginFormat, RenderError, RenderOptions, Tail, TailPolicy,
    render,
};

mod support;

use support::{delay, delay_variant, prepare, spawn};

/// The latency the delay fixture reports, and the one its `latency-change` variant announces
/// after it processed 2,400 frames.
const LATENCY: u32 = 480;
const CHANGED: u32 = 960;
const FRAMES: usize = 9600;

#[test]
#[ignore = "needs helper and the latency-change fixture (.ps1 or .sh build scripts)"]
fn a_latency_change_takes_effect_when_the_chain_is_reset() {
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "latency-change", 0xE)]);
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
