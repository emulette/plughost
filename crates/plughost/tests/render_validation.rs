//! Render validation rejects bad input before any fixture processes audio, and late invalid
//! targets before earlier edits reach DSP.
use plughost::*;

mod support;

fn point(slot: usize, id: u64, offset: usize) -> AutomationEvent {
    AutomationEvent::new(slot, ParameterChange::new(id, offset, 0.25))
}

#[test]
#[ignore = "needs helper and routing VST3/CLAP fixtures"]
fn late_invalid_render_targets_leave_earlier_plugin_state_untouched() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = support::spawn(&[support::routing(format)]);
        let config = chain
            .main_bus_config(48_000.0, 32, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        for (slot, id, expected) in [
            (0, u64::MAX, InputError::UnknownParameter { id: u64::MAX }),
            (1, 0, InputError::Slot),
        ] {
            let automation = [point(0, 0, 0), point(0, 0, 64), point(slot, id, 95)];
            let input = [1.0f32; 96];
            let result = render_with_schedule(
                &mut chain,
                &[&input, &input],
                input.len(),
                &Events::new(),
                &RenderOptions::new(TailPolicy::Reported, 0.0),
                &RenderSchedule::default().with_automation(&automation),
            );
            assert!(
                matches!(result, Err(Error::Input { slot: Some(s), error })
                if s == slot && error == expected),
                "{format:?}, {slot}, {id}"
            );
            let gain = chain
                .parameters(0)
                .unwrap()
                .into_iter()
                .find(|(p, _)| p.id == 0)
                .unwrap()
                .1;
            assert_eq!(gain, Some(1.0), "preflight advanced an earlier block");
        }
    }
}

#[test]
#[ignore = "needs helper and CLAP delay fixture"]
fn writable_nonautomatable_parameters_reject_block_and_render_automation() {
    let mut chain = support::spawn(&[support::delay(PluginFormat::Clap)]);
    let details = chain.parameter_details(0, 1).unwrap();
    assert!(!details.info.flags.read_only && !details.info.flags.automatable);
    chain.set_parameter(0, 1, 1.0).unwrap();
    assert_eq!(
        chain
            .parameters(0)
            .unwrap()
            .iter()
            .find(|(p, _)| p.id == 1)
            .unwrap()
            .1,
        Some(1.0)
    );
    let config = chain
        .main_bus_config(48_000.0, 16, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let input = [1.0f32; 96];
    let edits = [point(0, 0, 0), point(0, 1, 95)];
    let error = render_with_schedule(
        &mut chain,
        &[&input, &input],
        96,
        &Events::new(),
        &RenderOptions::new(TailPolicy::Reported, 0.0),
        &RenderSchedule::default().with_automation(&edits),
    )
    .unwrap_err();
    let rejected = |error| {
        assert!(matches!(
            error,
            Error::Input {
                slot: Some(0),
                error: InputError::NotAutomatable { id: 1 }
            }
        ))
    };
    rejected(error);
    let edits = [point(0, 0, 0), point(0, 1, 15)];
    let (mut left, mut right) = ([7.0; 16], [7.0; 16]);
    rejected(
        chain
            .process_audio_f32(
                &BlockContext::new(16),
                &[&input[..16], &input[..16]],
                &mut [&mut left, &mut right],
                &edits,
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap_err(),
    );
    assert_eq!(left, [7.0; 16]);
    assert_eq!(right, left);
    let parameters = chain.parameters(0).unwrap();
    let value = |id| parameters.iter().find(|(info, _)| info.id == id).unwrap().1;
    assert_eq!(
        value(0),
        Some(0.5),
        "the earlier gain edit must not be applied"
    );
    assert_eq!(value(8), Some(0.0), "no native sample may be processed");
}

fn options() -> RenderOptions {
    RenderOptions::new(TailPolicy::Reported, 0.0)
}

#[test]
#[ignore = "needs helper and delay fixtures"]
fn unprepared_render_reports_not_prepared_for_both_precisions() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = support::spawn(&[support::delay(format)]);
        for channels in [0, 2] {
            let input32 = [0.0f32; 32];
            let input64 = [0.0f64; 32];
            assert!(matches!(
                render(
                    &mut chain,
                    &vec![&input32[..]; channels],
                    32,
                    &Events::new(),
                    &options()
                ),
                Err(Error::NotPrepared)
            ));
            assert!(matches!(
                render(
                    &mut chain,
                    &vec![&input64[..]; channels],
                    32,
                    &Events::new(),
                    &options()
                ),
                Err(Error::NotPrepared)
            ));
        }
        assert!(matches!(
            RenderSession::<f32, _>::new(&mut chain),
            Err(Error::NotPrepared)
        ));
        // Direct preflight calls check preparation and precision as render does.
        let automation = [AutomationEvent::new(0, ParameterChange::new(0, 0, 0.5))];
        assert!(matches!(
            Process::<f32>::validate_automation(&mut chain, &automation),
            Err(Error::NotPrepared)
        ));
        let config = chain
            .main_bus_config(48_000.0, 16, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        assert!(matches!(
            Process::<f64>::validate_automation(&mut chain, &automation),
            Err(Error::Input {
                slot: None,
                error: InputError::AudioSampleFormat
            })
        ));
    }
}

#[test]
#[ignore = "needs helper and delay fixtures"]
fn late_invalid_event_port_leaves_dsp_untouched_in_render_and_session() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = support::spawn(&[support::delay(format)]);
        let config = chain
            .main_bus_config(48_000.0, 16, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        let input = [1.0f32; 32];
        let audio = [&input[..], &input[..]];
        let events =
            Events::from_iter([Event::note_on(24, 0, 60, 100).on_port(config.event_inputs)]);
        let invalid_port = |result: Result<(), Error>| {
            assert!(matches!(
                result,
                Err(Error::Input { slot: None, error: InputError::EventPort { port } })
                    if port == config.event_inputs
            ));
        };
        invalid_port(render(&mut chain, &audio, 32, &events, &options()).map(|_| ()));
        {
            let mut session = RenderSession::new(&mut chain).unwrap();
            invalid_port(
                session
                    .push(
                        RenderInput::new(&audio, 32, &events),
                        |_| panic!("invalid input must not deliver audio"),
                        || false,
                    )
                    .map(|_| ()),
            );
        }
        let clock = if format == PluginFormat::Vst3 { 5 } else { 8 };
        assert_eq!(
            chain
                .parameters(0)
                .unwrap()
                .iter()
                .find(|(p, _)| p.id == clock)
                .unwrap()
                .1,
            Some(0.0),
            "invalid render must not advance the fixture's processing clock"
        );
        // A rejected render must leave the chain ready for a valid block.
        assert_eq!(support::block(&mut chain, 16, 1.0), [0.0; 16]);
    }
}
