//! The tools that play, on a virtual device, with the test plugins in the helper that
//! `scripts/build-helper.sh` and `scripts/build-test-plugins.sh` (`.ps1` on Windows) build.

use super::*;
use crate::playback::tests::{LEVEL, QUANTUM, Running, WAIT, file, level, session};

const HANDLE: u64 = 1;

/// A server with a session of the delay as [`HANDLE`].
fn server() -> (Server, Arc<Shared>) {
    let server = Server::new(PathBuf::new());
    let shared = Arc::new(Shared {
        turn: Mutex::new(()),
        session: Mutex::new(Some(session("plughost-test-delay.clap"))),
    });
    lock(&server.sessions)
        .open
        .insert(HANDLE, Arc::clone(&shared));
    (server, shared)
}

fn request(more: Value) -> PlayRequest {
    let mut request = json!({"handle": HANDLE});
    let fields = more.as_object().unwrap().clone();
    request.as_object_mut().unwrap().extend(fields);
    serde_json::from_value(request).unwrap()
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_handle_whose_device_stopped_plays_again_where_it_played() {
    let (running, dc) = (Running::new(), file(false));
    let (_server, shared) = server();
    let quantum = 2 * QUANTUM;
    let first = request(json!({"file": dc.path(), "quantum": quantum}));
    let playing = play(&shared, &first, running.opener()).unwrap();
    assert!(playing.playing);
    running.wait_for(QUANTUM, level(LEVEL));

    // A source alone changes what plays, and one that does not open changes nothing.
    let input = request(json!({"source": "input"}));
    play(&shared, &input, running.opener()).unwrap_err();
    running.wait_for(QUANTUM, level(LEVEL));

    running.device.disconnect();
    let until = Instant::now() + WAIT;
    let stopped = loop {
        let now = on(&shared, HANDLE, |session| super::playing(session, HANDLE)).unwrap();
        if !now.playing {
            break now;
        }
        assert!(Instant::now() < until, "{now:?}");
        std::thread::park_timeout(Duration::from_millis(50));
    };
    assert!(stopped.device_stopped.is_some());
    // While it is away, a call says so, and a build is taken as by a handle that does not play.
    play(&shared, &request(json!({})), running.opener()).unwrap_err();
    let reloaded = on(&shared, HANDLE, |session| {
        let built = session.rebuild()?.open();
        Ok(session.take(built))
    })
    .unwrap();
    assert_eq!((reloaded.generation, reloaded.from), (2, None));

    running.device.connect();
    let again = play(&shared, &request(json!({})), running.opener()).unwrap();
    assert!(again.playing && again.device_stopped.is_none(), "{again:?}");
    assert_eq!(again.quantum, playing.quantum);
    running.wait_for(QUANTUM, level(LEVEL));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_chain_worked_on_as_the_client_leaves_is_saved_once_it_is_not() {
    let (running, (server, shared)) = (Running::new(), server());
    play(&shared, &request(json!({})), running.opener()).unwrap();
    let state = state_file(HANDLE, 0);
    let (locked, ready) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            let _session = lock(&shared.session);
            locked.send(()).unwrap();
            // Until the sessions were taken to be closed.
            while !lock(&server.sessions).open.is_empty() {
                std::thread::park_timeout(Duration::from_millis(1));
            }
        });
        ready.recv().unwrap();
        end(&server.sessions, None, WAIT);
    });
    assert!(lock(&shared.session).is_none());
    assert!(state.exists());
    std::fs::remove_file(state).unwrap();
}

#[tokio::test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
async fn a_tool_has_its_handle_to_itself_until_it_ends() {
    let (server, _) = server();
    let result = server
        .with(OUTPUT, HANDLE, |shared| {
            // As between the two times a tool that waits takes the session.
            let session = shared.session.try_lock().is_ok();
            Ok(json!({"free": session, "turn": shared.turn.try_lock().is_err()}))
        })
        .await;
    let told = result.structured_content.unwrap();
    assert!(told["free"] == true && told["turn"] == true, "{told}");
}

#[test]
fn an_open_that_unwinds_returns_its_place() {
    let sessions = Mutex::new(Sessions::default());
    let failed = std::panic::catch_unwind(|| {
        let _ = open(&sessions, || panic!("load failed"), || false);
    });
    assert!(failed.is_err());
    assert_eq!(lock(&sessions).pending, 0);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_cancelled_open_leaves_no_chain_or_reservation() {
    let sessions = Mutex::new(Sessions::default());
    assert!(
        open(
            &sessions,
            || Ok(session("plughost-test-delay.clap")),
            || true
        )
        .is_err()
    );
    let sessions = lock(&sessions);
    assert_eq!(sessions.pending, 0);
    assert!(sessions.open.is_empty());
}
