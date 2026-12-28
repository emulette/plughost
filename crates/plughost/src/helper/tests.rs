use super::*;
use plughost_core::ipc::shared::{Descriptor, SharedAudio, SlotConfig};
use plughost_core::{
    AudioBusConfig, AudioInputRoute, AudioSource, Layout, RoutedChainConfig, SampleFormat,
    SlotAudioConfig,
};

#[test]
#[ignore = "needs scripts/build-helper.sh or scripts/build-helper.ps1"]
fn transferring_to_an_exited_helper_reports_its_exit() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    #[cfg(target_os = "windows")]
    let path = target.join("helper/plughost-helper.exe");
    #[cfg(target_os = "macos")]
    let path = target.join("helper/PlughostHelper.app/Contents/MacOS/plughost-helper");
    #[cfg(target_os = "linux")]
    let path = target.join("helper/plughost-helper");
    let mut helper = Helper::spawn(&path, Mode::Host, &[]).unwrap();
    helper
        .send(Request::Shutdown, Duration::from_secs(5))
        .unwrap();
    helper
        .monitor()
        .wait_for_exit(Duration::from_secs(5))
        .unwrap();
    let memory = memory(1);
    let result = prepare(&mut helper, &memory, stereo(), Duration::from_secs(1));
    assert!(matches!(result, Err(Error::Crashed { .. })), "{result:?}");
}

/// Stereo through the main buses of one VST3 slot, whose bus IDs are their indices.
fn stereo() -> RoutedChainConfig {
    let bus = AudioBusConfig::new(0, Layout::Stereo, true);
    RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        vec![Layout::Stereo],
        vec![SlotAudioConfig::new(
            vec![AudioInputRoute::new(bus, AudioSource::External { bus: 0 })],
            vec![bus],
        )],
    )
}

fn memory(generation: u64) -> SharedAudio {
    SharedAudio::new(Descriptor {
        generation,
        config: SlotConfig {
            sample_format: plughost_core::SampleFormat::F32,
            max_frames: 512,
            input_channels: 2,
            output_channels: 2,
            event_slots: 0,
        },
    })
    .unwrap()
}

fn prepare(
    helper: &mut Helper,
    memory: &SharedAudio,
    config: RoutedChainConfig,
    timeout: Duration,
) -> Result<Response, Error> {
    let descriptor = memory.descriptor();
    helper.prepare_shared(
        memory,
        |handle| Request::PrepareAudio {
            config,
            memory: descriptor,
            handle,
        },
        timeout,
    )
}

#[test]
#[ignore = "needs helper and native delay fixture"]
fn editing_controls_return_timing_in_their_own_response() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let path = target.join(if cfg!(target_os = "macos") {
        "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
    } else if cfg!(target_os = "windows") {
        "helper/plughost-helper.exe"
    } else {
        "helper/plughost-helper"
    });
    let timeout = Duration::from_secs(10);
    let mut helper = Helper::spawn(&path, Mode::Host, &[]).unwrap();
    helper
        .load(
            &HostIdentity::default(),
            &[PluginRef::clap(
                target.join("test-plugins/plughost-test-delay.clap"),
                "com.studio.plughost.test-delay.79000001",
            )],
            timeout,
        )
        .unwrap();
    let memory = memory(1);
    prepare(&mut helper, &memory, stereo(), timeout).unwrap();
    let Response::Parameters(parameters) = helper
        .request(Request::Parameters { slot: 0 }, timeout)
        .unwrap()
    else {
        panic!("expected parameters")
    };
    let id = parameters
        .iter()
        .find(|(info, _)| info.title == "Tail samples")
        .unwrap()
        .0
        .id;
    let Response::ParameterText(text) = helper
        .request(
            Request::ParameterText {
                slot: 0,
                id,
                value: 0.25,
            },
            timeout,
        )
        .unwrap()
    else {
        panic!("expected parameter text")
    };
    for (request, tail) in [
        (
            Request::SetParameter {
                slot: 0,
                id,
                value: 0.5,
            },
            16,
        ),
        (Request::SetParameterText { slot: 0, id, text }, 8),
        (Request::Reset, 8),
    ] {
        assert_eq!(
            helper.request(request, timeout).unwrap(),
            Response::Timing {
                latency: 480,
                tail: plughost_core::render::Tail::Samples(tail),
                latency_changed: false,
            }
        );
    }
}

/// The application gives each message the whole load timeout, so a chain has the timeout per
/// plugin only if the helper reports each plugin it is done with.
#[test]
#[ignore = "needs helper and native delay fixture"]
fn the_helper_reports_each_plugin_it_loads_and_prepares() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let path = target.join(if cfg!(target_os = "macos") {
        "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
    } else if cfg!(target_os = "windows") {
        "helper/plughost-helper.exe"
    } else {
        "helper/plughost-helper"
    });
    // Each message arrives when its plugin is done; only a hang takes this long.
    let timeout = Duration::from_secs(60);
    let mut helper = Helper::spawn(&path, Mode::Host, &[]).unwrap();
    let answer = |helper: &mut Helper| {
        let mut reports = 0;
        loop {
            match helper.receive(timeout).unwrap() {
                Response::Progress => reports += 1,
                response => return (reports, response),
            }
        }
    };

    let clap = PluginRef::clap(
        target.join("test-plugins/plughost-test-delay.clap"),
        "com.studio.plughost.test-delay.79000001",
    );
    let vst3 = PluginRef::vst3(
        target.join("test-plugins/plughost-test-delay.vst3"),
        "706C7567686F737444656C6179000001",
    );
    let plugins = vec![clap.clone(), vst3, clap];
    let count = plugins.len();
    helper.shared.as_mut().unwrap().slots = count;
    let activity = helper
        .transfer(|sender, activity, child| sender.send_activity(activity, child))
        .unwrap();
    let load = Request::Load {
        host: HostIdentity::default(),
        plugins,
        activity,
    };
    helper.send(load, timeout).unwrap();
    let (reports, response) = answer(&mut helper);
    assert!(matches!(&response, Response::Loaded(plugins) if plugins.len() == count));
    assert!(reports >= count, "{reports}");

    let bus = AudioBusConfig::new(0, Layout::Stereo, true);
    let slot = |source| SlotAudioConfig::new(vec![AudioInputRoute::new(bus, source)], vec![bus]);
    let mut config = stereo();
    config
        .slots
        .resize(count, slot(AudioSource::Previous { bus: 0 }));
    // The first preparation has only the plugins as loaded to prepare. The next one stages a new
    // instance of a VST3 plugin and prepares a CLAP plugin in place, and reports both.
    for (generation, least) in [(1, 0), (2, count)] {
        let memory = memory(generation);
        let handle = helper
            .transfer(|sender, _, child| sender.send(&memory, child))
            .unwrap();
        let prepare = Request::PrepareAudio {
            config: config.clone(),
            memory: memory.descriptor(),
            handle,
        };
        helper.send(prepare, timeout).unwrap();
        let (reports, response) = answer(&mut helper);
        assert!(
            matches!(response, Response::AudioPrepared { .. }),
            "{response:?}"
        );
        assert!(reports >= least, "generation {generation}: {reports}");
    }
}

/// The fixture's OS timer runs only while the helper pumps a native event loop, which the Linux
/// helper does not have.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
#[ignore = "needs the helper and timers CLAP fixture"]
fn main_thread_ticks_during_queued_requests() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    #[cfg(target_os = "windows")]
    let path = target.join("helper/plughost-helper.exe");
    #[cfg(target_os = "macos")]
    let path = target.join("helper/PlughostHelper.app/Contents/MacOS/plughost-helper");
    let mut helper = Helper::spawn(&path, Mode::Host, &[]).unwrap();
    helper
        .load(
            &HostIdentity::default(),
            &[PluginRef::clap(
                target.join("test-plugins/plughost-test-timers.clap"),
                "com.studio.plughost.test-delay.7900000d",
            )],
            Duration::from_secs(30),
        )
        .unwrap();

    // Fill the main-thread queue before reading responses. The IPC reader can enqueue the
    // entire burst even while the main thread is waiting for response-buffer space. A host
    // that ticks only after recv_timeout has no idle interval inside this backlog.
    const REQUESTS: usize = 30_000;
    let timeout = Duration::from_secs(10);
    helper
        .send(Request::Parameters { slot: 0 }, timeout)
        .unwrap();
    for _ in 0..REQUESTS {
        helper.send(Request::Bypass { slot: 0 }, timeout).unwrap();
    }
    helper
        .send(Request::Parameters { slot: 0 }, timeout)
        .unwrap();
    let value = |response: Response, id| {
        let Response::Parameters(values) = response else {
            panic!("{response:?}");
        };
        values
            .into_iter()
            .find(|(info, _)| info.id == id)
            .unwrap()
            .1
            .unwrap()
    };
    let before = value(helper.receive(timeout).unwrap(), 17);
    for _ in 0..REQUESTS {
        let response = helper.receive(timeout).unwrap();
        assert!(matches!(response, Response::Bypass(_)), "{response:?}");
    }
    let after = value(helper.receive(timeout).unwrap(), 17);
    assert!(
        after > before,
        "timer did not run during queued requests: {before} -> {after}"
    );
}

#[test]
fn a_helper_that_greets_and_exits_before_its_connection_is_seen_reports_its_hello() {
    use plughost_core::ipc::{Hello, MessageWriter};
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    let status = std::process::ExitStatus::from_raw(0);
    let token = 0x5eed;
    let timeout = Duration::from_secs(5);
    let listener = || listener::Listener::new().unwrap();
    // The helper connected, wrote its hello and closed its end as it exited.
    let greeted = |protocol: &str, token_sent| {
        let listener = listener();
        let client = listener::connect(listener.name()).unwrap();
        MessageWriter::new(&client)
            .write(&Hello {
                protocol: protocol.to_owned(),
                token: token_sent,
            })
            .unwrap();
        drop(client);
        exited(listener, token, status, timeout)
    };
    let crashed = |error: &Error| match error {
        Error::Crashed {
            slot: None,
            status: Some(exit),
        } => *exit == status,
        _ => false,
    };

    let error = greeted("0.0.0", token);
    assert!(
        matches!(
            &error,
            Error::ProtocolVersion { application, helper }
                if application == PROTOCOL_VERSION && helper == "0.0.0"
        ),
        "{error:?}"
    );
    let error = greeted(PROTOCOL_VERSION, token ^ 1);
    assert!(matches!(error, Error::Handshake), "{error:?}");
    // A helper that greeted correctly and exited still crashed, as did one that never connected.
    let error = greeted(PROTOCOL_VERSION, token);
    assert!(crashed(&error), "{error:?}");
    let error = exited(listener(), token, status, timeout);
    assert!(crashed(&error), "{error:?}");
}

#[cfg(unix)]
#[test]
fn a_helper_is_given_its_token_on_standard_input_and_not_in_its_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("helper");
    // Records its arguments and the first 8 bytes of its standard input, which in host mode is a
    // socket that does not end, then exits without connecting.
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.arguments\"\nhead -c 8 > \"$0.input\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    for mode in [Mode::Scan, Mode::Host] {
        let error = Helper::spawn(&script, mode, &[]).err().unwrap();
        assert!(matches!(error, Error::Crashed { .. }), "{error:?}");
        let arguments = std::fs::read_to_string(directory.path().join("helper.arguments")).unwrap();
        let arguments: Vec<_> = arguments.lines().collect();
        // The mode, the socket's path and this process's ID: no token.
        assert_eq!(arguments.len(), 3, "{arguments:?}");
        assert_eq!(arguments[2], std::process::id().to_string());
        let input = std::fs::read(directory.path().join("helper.input")).unwrap();
        assert_eq!(input.len(), 8);
    }
}
