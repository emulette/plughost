//! Recovering a realtime endpoint in a new helper after its helper crashed or hung, through real
//! helper processes and a synthetic audio callback that keeps the same endpoint throughout. The
//! manual driver calls back once the helper has completed every quantum submitted before, except
//! where the helper is gone or held up. Build the helper and the test plugins first.

use std::thread;
use std::time::{Duration, Instant};

use plughost::{
    BlockContext, Chain, ChainCanceller, Error, Events, FallbackReason, InputError, PluginFormat,
    PluginRef, RealtimeConfig, RealtimeEndpoint, RealtimeOutput, Timeouts,
};

mod support;

use support::realtime::{
    DEADLINE, GAIN, POLL, PRIMING, QUANTUM, RESYNC, STALL_AT, Stereo, WAIT, settle, silence, sine,
    wait_for,
};
use support::{delay, delay_variant, prepare, prepared_delay, routing, spawn, spawn_with};

/// How long the application in these tests waits for a stalled helper before recovering.
const HANG: Duration = Duration::from_millis(100);

/// One callback of the manual driver, with callback `index`'s input, once the chain's helper has
/// completed the quanta submitted before.
fn callback(
    chain: &Chain,
    endpoint: &mut RealtimeEndpoint,
    index: usize,
) -> (RealtimeOutput, Stereo) {
    settle(chain);
    serve(endpoint, index)
}

/// One callback with callback `index`'s input.
fn serve(endpoint: &mut RealtimeEndpoint, index: usize) -> (RealtimeOutput, Stereo) {
    let input = sine(index);
    let mut output = silence(QUANTUM);
    let [left, right] = &mut output;
    let played = endpoint
        .process_audio_f32(
            &BlockContext::new(QUANTUM),
            &[&input[0], &input[1]],
            &mut [left, right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    (played, output)
}

/// The output of a chain recovered from `states` for `callbacks` sine quanta from callback
/// `first`'s on, processed offline, one block each.
fn offline(slots: &[plughost::ChainSlot], first: usize, callbacks: usize) -> Vec<Stereo> {
    let plugins: Vec<PluginRef> = slots.iter().map(|slot| slot.plugin.clone()).collect();
    let mut base = spawn(&plugins);
    prepare(&mut base);
    let mut chain = base.recover(slots).unwrap();
    (first..first + callbacks)
        .map(|index| {
            let input = sine(index);
            let mut output = silence(QUANTUM);
            let [left, right] = &mut output;
            chain
                .process_audio_f32(
                    &BlockContext::new(QUANTUM),
                    &[&input[0], &input[1]],
                    &mut [left, right],
                    &[],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
            output
        })
        .collect()
}

fn terminate(pid: u32) {
    #[cfg(target_os = "macos")]
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid as i32).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    // SAFETY: the process handle is checked and closed once; the calls take only it and a PID.
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
        let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!process.is_null());
        assert_ne!(TerminateProcess(process, 17), 0);
        CloseHandle(process);
    }
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn clap_endpoint_recovers_from_a_crashed_helper() {
    crash_recovery(delay(PluginFormat::Clap));
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn vst3_endpoint_recovers_from_a_crashed_helper() {
    crash_recovery(delay(PluginFormat::Vst3));
}

/// The callback goes on in its own thread while its helper is killed and the endpoint recovered
/// from a snapshot taken while it ran. The same endpoint then plays the recovered chain's output
/// after priming, exactly as offline processing of the same input does.
fn crash_recovery(plugin: PluginRef) {
    const PROCESSED: usize = 8;
    let mut chain = spawn(std::slice::from_ref(&plugin));
    prepare(&mut chain);
    chain.set_parameter(0, GAIN, 0.25).unwrap();
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    for index in 0..4 {
        callback(&chain, &mut endpoint, index);
    }
    let snapshot = chain.snapshot().unwrap();
    assert_eq!(snapshot.slots.len(), 1);
    // The snapshot does not hold up the endpoint, and an edit after it is not recovered.
    chain.set_parameter(0, GAIN, 0.75).unwrap();
    for index in 4..6 {
        assert_eq!(
            callback(&chain, &mut endpoint, index).0,
            RealtimeOutput::Processed
        );
    }

    let monitor = chain.helper_monitor();
    terminate(monitor.process_id());
    assert!(monitor.wait_for_exit(Duration::from_secs(10)).is_some());
    let mut index = 6;
    while !chain.realtime_status().unwrap().resync {
        assert!(index < 20, "the endpoint did not resync");
        serve(&mut endpoint, index);
        index += 1;
    }
    let status = chain.realtime_status().unwrap();
    assert!(
        status.running && status.stalled > Duration::ZERO,
        "{status:?}"
    );
    assert_eq!(status.overflows, 1);
    // The killed helper completes no more.
    let completed = status.completions;

    // The callback goes on until the recovered chain starts the new generation, which submits
    // the first quantum to the new helper.
    let first = index;
    let (mut recovered, mut played) = thread::scope(|scope| {
        let driver = scope.spawn(|| {
            let mut played = Vec::new();
            let deadline = Instant::now() + WAIT;
            for index in first.. {
                assert!(Instant::now() < deadline, "the endpoint did not recover");
                let (output, samples) = serve(&mut endpoint, index);
                played.push((index, output, samples));
                if output == PRIMING {
                    break;
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "paces the callbacks as an audio device does"
                )]
                thread::sleep(POLL);
            }
            played
        });
        let recovered = chain.recover_realtime(&snapshot.slots).unwrap();
        (recovered, driver.join().unwrap())
    });
    let next = played.last().unwrap().0 + 1;
    for index in next..next + PROCESSED {
        let (output, samples) = callback(&recovered, &mut endpoint, index);
        played.push((index, output, samples));
    }
    // The endpoint moved: the old chain no longer has it.
    assert_eq!(chain.realtime_status(), None);
    assert!(matches!(
        chain.recover_realtime(&snapshot.slots),
        Err(Error::NotPrepared)
    ));
    drop(chain);

    // Until the new generation starts, the endpoint plays its fallback.
    let start = played
        .iter()
        .position(|&(_, output, _)| output == PRIMING)
        .unwrap();
    assert!(
        played[..start]
            .iter()
            .all(|&(_, output, _)| output == RESYNC)
    );
    assert_eq!(played[start].2, silence(QUANTUM));
    let expected = offline(&snapshot.slots, played[start].0, PROCESSED);
    for (offset, (index, output, samples)) in played[start + 1..].iter().enumerate() {
        assert_eq!(*output, RealtimeOutput::Processed, "callback {index}");
        assert_eq!(*samples, expected[offset], "callback {index}");
    }
    // The comparison covers the delayed signal, not only the delay line's initial silence.
    assert!(
        expected
            .iter()
            .flatten()
            .flatten()
            .any(|&sample| sample != 0.0)
    );

    // The recovered helper completes the last quantum submitted to it, and nothing is outstanding.
    let submitted = played.len()
        - played
            .iter()
            .position(|&(_, output, _)| output == PRIMING)
            .unwrap();
    wait_for(&recovered, |status| {
        status.completions >= completed + submitted as u64
    });
    let status = recovered.realtime_status().unwrap();
    assert!(status.running && !status.resync, "{status:?}");
    assert_eq!(status.stalled, Duration::ZERO);
    assert_eq!(status.callbacks, played.last().unwrap().0 as u64 + 1);
    recovered.stop_realtime().unwrap();
    assert_eq!(
        serve(&mut endpoint, 0).0,
        RealtimeOutput::Fallback(FallbackReason::Stopped)
    );
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn recovery_keeps_counting_late_completions_from_the_old_helper_on() {
    let mut stall = support::stall::Stall::new();
    let plugin = delay_variant(PluginFormat::Clap, "stall-in-process");
    let mut chain = spawn_with(
        std::slice::from_ref(&plugin),
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    let snapshot = chain.snapshot().unwrap();
    for index in 0..=STALL_AT {
        callback(&chain, &mut endpoint, index);
    }
    // Released after its deadline, the held quantum completes late.
    stall.wait_until_entered();
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the quantum past its deadline; the delay is the case"
    )]
    thread::sleep(DEADLINE);
    drop(stall);
    wait_for(&chain, |status| status.late > 0);
    let before = chain.realtime_status().unwrap();

    let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();
    assert!(recovered.realtime_status().unwrap().late >= before.late);
    recovered.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn a_hung_helper_shows_as_stalled_and_is_recovered_while_it_still_runs() {
    let mut stall = support::stall::Stall::new();
    let plugin = delay_variant(PluginFormat::Clap, "stall-in-process");
    let mut chain = spawn_with(
        std::slice::from_ref(&plugin),
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    assert_eq!(chain.realtime_status().unwrap().stalled, Duration::ZERO);
    chain.start_realtime().unwrap();
    for index in 0..STALL_AT {
        callback(&chain, &mut endpoint, index);
    }
    let snapshot = chain.snapshot().unwrap();
    // The helper completed every quantum submitted, so nothing is outstanding.
    wait_for(&chain, |status| status.completions >= STALL_AT as u64);
    assert_eq!(chain.realtime_status().unwrap().stalled, Duration::ZERO);

    // The helper holds up the next quantum; the time since its last completion grows.
    callback(&chain, &mut endpoint, STALL_AT);
    stall.wait_until_entered();
    let stalled = chain.realtime_status().unwrap().stalled;
    assert!(stalled > Duration::ZERO);
    wait_for(&chain, |status| status.stalled >= HANG);
    assert!(chain.realtime_status().unwrap().stalled > stalled);
    let mut index = STALL_AT + 1;
    while !chain.realtime_status().unwrap().resync {
        assert!(index < 20, "the endpoint did not resync");
        serve(&mut endpoint, index);
        index += 1;
    }
    let before = chain.realtime_status().unwrap();
    assert!(before.stalled >= HANG);

    // Recovery does not need the hung helper, which goes on stalling.
    let old = chain.helper_monitor();
    let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();
    assert_eq!(old.exit_status(), None);
    let first = index;
    let expected = offline(&snapshot.slots, first, 4);
    let check = |index: usize, endpoint: &mut RealtimeEndpoint| {
        let (output, samples) = callback(&recovered, endpoint, index);
        if index == first {
            assert_eq!(output, PRIMING);
        } else {
            assert_eq!(output, RealtimeOutput::Processed, "callback {index}");
            assert_eq!(samples, expected[index - first - 1], "callback {index}");
        }
    };
    for index in first..first + 3 {
        check(index, &mut endpoint);
    }
    // Released, the old helper completes the quanta it held in its own shared memory only, and
    // whatever it does is done once it has exited.
    drop(stall);
    drop(chain);
    assert!(old.wait_for_exit(Duration::from_secs(10)).is_some());
    for index in first + 3..first + 5 {
        check(index, &mut endpoint);
    }
    let status = recovered.realtime_status().unwrap();
    assert!(!status.resync && status.failures == 0, "{status:?}");
    assert_eq!(status.missed, before.missed);
    recovered.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn dropping_the_chain_a_recovery_replaced_does_not_wait_for_its_hung_helper() {
    let mut stall = support::stall::Stall::new();
    let plugin = delay_variant(PluginFormat::Clap, "stall-in-process");
    let mut chain = spawn_with(
        std::slice::from_ref(&plugin),
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    for index in 0..STALL_AT {
        callback(&chain, &mut endpoint, index);
    }
    let snapshot = chain.snapshot().unwrap();
    callback(&chain, &mut endpoint, STALL_AT);
    stall.wait_until_entered();
    let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();

    // The hung helper does not take the shutdown, so it ends only as it is terminated, which
    // the drop leaves to another thread.
    let old = chain.helper_monitor();
    drop(chain);
    assert_eq!(old.exit_status(), None);
    assert!(old.wait_for_exit(Duration::from_secs(10)).is_some());
    drop(stall);
    recovered.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_failed_recovery_leaves_the_endpoint_with_its_chain() {
    let mut chain = prepared_delay(PluginFormat::Clap);
    let snapshot = chain.snapshot().unwrap();
    // Recovery needs the chain's endpoint.
    assert!(matches!(
        chain.recover_realtime(&snapshot.slots),
        Err(Error::NotPrepared)
    ));
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    for index in 0..3 {
        callback(&chain, &mut endpoint, index);
    }
    // One slot more than the chain's configuration routes.
    let mut wrong = snapshot.slots.clone();
    wrong.push(snapshot.slots[0].clone());
    assert!(matches!(
        chain.recover_realtime(&wrong),
        Err(Error::Input {
            error: InputError::AudioSlotCount,
            ..
        })
    ));
    // The endpoint plays its fallback with its chain, which restarts it as after a resync.
    assert_eq!(callback(&chain, &mut endpoint, 3).0, RESYNC);
    let status = chain.realtime_status().unwrap();
    assert!(status.running && status.resync, "{status:?}");
    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.start_realtime().unwrap();
    assert_eq!(callback(&chain, &mut endpoint, 4).0, PRIMING);
    assert_eq!(
        callback(&chain, &mut endpoint, 5).0,
        RealtimeOutput::Processed
    );

    // The application may try again.
    let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();
    assert_eq!(callback(&recovered, &mut endpoint, 6).0, PRIMING);
    assert_eq!(
        callback(&recovered, &mut endpoint, 7).0,
        RealtimeOutput::Processed
    );
    recovered.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_cancelled_recovery_leaves_the_endpoint_with_its_chain() {
    let mut chain = prepared_delay(PluginFormat::Clap);
    let snapshot = chain.snapshot().unwrap();
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    for index in 0..3 {
        callback(&chain, &mut endpoint, index);
    }
    let canceller = ChainCanceller::new();
    canceller.cancel();
    assert!(matches!(
        chain.recover_realtime_with_canceller(&snapshot.slots, &canceller),
        Err(Error::Cancelled { slot: None })
    ));
    // The endpoint plays its fallback with its chain, as after any failed recovery.
    assert_eq!(callback(&chain, &mut endpoint, 3).0, RESYNC);
    assert!(chain.realtime_status().unwrap().resync);

    let mut recovered = chain
        .recover_realtime_with_canceller(&snapshot.slots, &ChainCanceller::new())
        .unwrap();
    assert_eq!(chain.realtime_status(), None);
    assert_eq!(callback(&recovered, &mut endpoint, 4).0, PRIMING);
    assert_eq!(
        callback(&recovered, &mut endpoint, 5).0,
        RealtimeOutput::Processed
    );
    recovered.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the routing fixture (.ps1 or .sh build scripts)"]
fn recovery_applies_the_snapshot_bypass() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = spawn(&[routing(format)]);
        prepare(&mut chain);
        let _endpoint = chain
            .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
            .unwrap();
        chain.start_realtime().unwrap();
        chain.set_bypass(0, true).unwrap();
        let snapshot = chain.snapshot().unwrap();
        assert_eq!(snapshot.slots[0].bypass, Some(true), "{format:?}");
        let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();
        assert_eq!(
            recovered.bypass(0).unwrap().enabled,
            Some(true),
            "{format:?}"
        );
    }
}
