//! A session opened through the management API and joined by a WebRTC peer in place of a browser: the picture, the
//! control channel, the preview's sound, stored states and the management API's answers.
#![cfg(target_os = "macos")]

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use bytes::BytesMut;
use plughost::{HostIdentity, PluginFormat, PluginId, PluginRef, PluginState};
use plughost_remote_sender::{
    App, Ending, ListedPlugin, OpenedPreview, PreviewAudio, Problem, ProblemKind, RemoteSession,
    SenderConfig, SenderError,
};
use rtc::interceptor::Registry;
use rtc::peer_connection::configuration::RTCConfigurationBuilder;
use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_H264, MediaEngine};
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind};
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
};

mod delay {
    #![allow(
        dead_code,
        reason = "this test loads one of the delay fixture's variants"
    )]
    include!("../../../test-plugins/delay/variants.rs");
}

const KEY: &str = "management key";
const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
/// How long the test waits for anything the session sends.
const WAIT: Duration = Duration::from_secs(20);
/// The first byte of a preview block on the `audio` channel.
const AUDIO_BLOCK: u8 = 2;

fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
}

/// The application: it keeps the states it is given and the sessions' endings, and previews a second of a tone.
#[derive(Default)]
struct Stored {
    states: Mutex<Vec<(Value, Vec<u8>)>>,
    endings: Mutex<Vec<(u64, Ending)>>,
}

#[async_trait::async_trait]
impl App for Stored {
    async fn load_state(&self, _reference: &Value) -> Result<PluginState, Problem> {
        Err(Problem::new(ProblemKind::Missing, "no state".to_owned()))
    }

    async fn store_state(&self, reference: &Value, state: &[u8]) -> Result<(), Problem> {
        self.states
            .lock()
            .expect("the states")
            .push((reference.clone(), state.to_vec()));
        Ok(())
    }

    async fn open_preview(&self, _request: &Map<String, Value>) -> Result<OpenedPreview, Problem> {
        let tone: Vec<f32> = (0..48_000)
            .map(|frame| (frame as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.25)
            .collect();
        let audio = PreviewAudio::new("tone".to_owned(), 48_000, vec![tone.clone(), tone], 48_000)
            .expect("preview audio");
        Ok(OpenedPreview::new(audio, 1, Box::new(())))
    }

    async fn choose_file(&self, _session: Arc<RemoteSession>, _index: usize) -> Result<(), String> {
        Ok(())
    }

    fn ended(&self, session: u64, ending: &Ending) {
        self.endings
            .lock()
            .expect("the endings")
            .push((session, ending.clone()));
    }
}

/// What the viewer's peer takes in.
#[derive(Debug)]
enum Heard {
    Text(Value),
    Audio(BytesMut),
    /// A packet of the picture; whether it carries an SPS, which a key frame's packets do.
    Picture {
        sps: bool,
    },
    /// Text that is not JSON, which no wanted message is.
    Unreadable(String),
}

/// Whether an H.264 RTP payload carries an SPS: as its one NAL unit, among those a STAP-A aggregates, or as the
/// start of those a FU-A fragments.
fn carries_sps(payload: &[u8]) -> bool {
    const SPS: u8 = 7;
    const STAP_A: u8 = 24;
    const FU_A: u8 = 28;
    let kind = |header: &u8| header & 0x1f;
    match payload.first().map(kind) {
        Some(SPS) => true,
        Some(STAP_A) => {
            let mut units = &payload[1..];
            while let [high, low, rest @ ..] = units {
                let size = usize::from(u16::from_be_bytes([*high, *low]));
                if rest.first().map(kind) == Some(SPS) {
                    return true;
                }
                units = rest.get(size..).unwrap_or_default();
            }
            false
        }
        Some(FU_A) => payload.get(1).map(kind) == Some(SPS),
        _ => false,
    }
}

struct Viewer {
    heard: mpsc::UnboundedSender<Heard>,
    gathered: mpsc::UnboundedSender<()>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Viewer {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.send(());
        }
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let heard = self.heard.clone();
        tokio::spawn(async move {
            while let Some(event) = track.poll().await {
                if let TrackRemoteEvent::OnRtpPacket(packet) = event {
                    let sps = carries_sps(&packet.payload);
                    let _ = heard.send(Heard::Picture { sps });
                }
            }
        });
    }
}

fn listen(channel: Arc<dyn DataChannel>, heard: mpsc::UnboundedSender<Heard>) {
    tokio::spawn(async move {
        while let Some(event) = channel.poll().await {
            if let DataChannelEvent::OnMessage(message) = event {
                let _ = heard.send(if message.is_string {
                    serde_json::from_slice(&message.data).map_or_else(
                        |_| Heard::Unreadable(String::from_utf8_lossy(&message.data).into_owned()),
                        Heard::Text,
                    )
                } else {
                    Heard::Audio(message.data)
                });
            }
        }
    });
}

/// The browser's side: H.264 received, `control` and `audio` opened, offered with its candidates gathered.
async fn viewer() -> (
    Arc<dyn PeerConnection>,
    Arc<dyn DataChannel>,
    mpsc::UnboundedReceiver<Heard>,
    String,
) {
    let mut engine = MediaEngine::default();
    engine
        .register_codec(
            RTCRtpCodecParameters {
                rtp_codec: RTCRtpCodec {
                    mime_type: MIME_TYPE_H264.to_owned(),
                    clock_rate: 90_000,
                    channels: 0,
                    sdp_fmtp_line:
                        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                            .to_owned(),
                    rtcp_feedback: vec![],
                },
                payload_type: 106,
            },
            RtpCodecKind::Video,
        )
        .expect("H.264");
    let registry =
        register_default_interceptors(Registry::new(), &mut engine).expect("interceptors");
    let (heard, hearing) = mpsc::unbounded_channel();
    let (gathered, mut gathering) = mpsc::unbounded_channel();
    let peer: Arc<dyn PeerConnection> = Arc::new(
        PeerConnectionBuilder::new()
            .with_configuration(RTCConfigurationBuilder::new().build())
            .with_media_engine(engine)
            .with_interceptor_registry(registry)
            .with_handler(Arc::new(Viewer {
                heard: heard.clone(),
                gathered,
            }))
            .with_udp_addrs(vec![format!("{}:0", IpAddr::from(LOOPBACK))])
            .build()
            .await
            .expect("a peer"),
    );
    let control = peer
        .create_data_channel("control", None)
        .await
        .expect("control");
    let audio = peer
        .create_data_channel(
            "audio",
            Some(RTCDataChannelInit {
                ordered: false,
                max_retransmits: Some(0),
                ..Default::default()
            }),
        )
        .await
        .expect("audio");
    listen(Arc::clone(&control), heard.clone());
    listen(audio, heard);
    peer.add_transceiver_from_kind(
        RtpCodecKind::Video,
        Some(RTCRtpTransceiverInit {
            direction: RTCRtpTransceiverDirection::Recvonly,
            ..Default::default()
        }),
    )
    .await
    .expect("a video transceiver");
    let offer = peer.create_offer(None).await.expect("an offer");
    peer.set_local_description(offer)
        .await
        .expect("the offer set");
    tokio::time::timeout(WAIT, gathering.recv())
        .await
        .expect("candidates gathered");
    let sdp = peer.local_description().await.expect("the offer").sdp;
    (peer, control, hearing, sdp)
}

/// Waits for what the viewer hears until `wanted` takes something.
async fn until<T>(
    hearing: &mut mpsc::UnboundedReceiver<Heard>,
    what: &str,
    mut wanted: impl FnMut(Heard) -> Option<T>,
) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            let heard = hearing.recv().await.expect("the viewer's peer");
            if let Heard::Unreadable(text) = &heard {
                panic!("the viewer got text that is not JSON: {text}");
            }
            if let Some(found) = wanted(heard) {
                return found;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {what} within {WAIT:?}"))
}

/// Says why a test returns without judging, on the standard error itself, which the test harness
/// does not capture, so that every run shows it.
fn skipped(why: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "skipped: {why}");
}

#[tokio::test]
#[ignore = "opens a session on a session display, where there is one, and needs screen recording, the helper and the \
            test plugins"]
async fn a_viewer_sees_hears_and_works_a_session_the_application_opened_and_stores() {
    // The delay fixture's editor variant, a CLAP plugin with a 240 by 120 editor.
    let editor_clap = delay::Variant::Editor.clap_id();
    let editor = PluginRef::clap(
        target().join("test-plugins/plughost-test-editor.clap"),
        &editor_clap,
    );
    let plugin = PluginId::new(PluginFormat::Clap, &editor_clap);
    let panels = tempfile::tempdir().expect("a panel folder");
    let mut config = SenderConfig::new(
        target().join("helper/PlughostHelper.app/Contents/MacOS/plughost-helper"),
        HostIdentity::new("plughost tests", "plughost", "0"),
        KEY.to_owned(),
        vec![ListedPlugin {
            plugin: plugin.clone(),
            name: "Delay".to_owned(),
            vendor: "plughost".to_owned(),
            reference: editor,
        }],
        panels.path().to_owned(),
    );
    config.bind = Some(IpAddr::from(LOOPBACK));
    let app = Arc::new(Stored::default());
    let sender = match plughost_remote_sender::RemoteSender::new(
        config,
        Arc::clone(&app) as Arc<dyn App>,
    ) {
        Ok(sender) => sender,
        Err(SenderError::NoDisplays) => {
            skipped(
                "no session display, an active display that is neither built in nor the main one",
            );
            return;
        }
        Err(error) => panic!("no sender: {error}"),
    };
    let listener = tokio::net::TcpListener::bind((IpAddr::from(LOOPBACK), 0))
        .await
        .expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("its address"));
    let routes = sender.management(Router::new()).merge(sender.signaling());
    tokio::spawn(async move { axum::serve(listener, routes).await });
    let http = reqwest::Client::new();
    let management = |request: reqwest::RequestBuilder| request.bearer_auth(KEY).send();

    let plugins: Value = management(http.get(format!("{base}/plugins")))
        .await
        .expect("the plugins")
        .json()
        .await
        .expect("JSON");
    assert_eq!(plugins["plugins"][0]["name"], "Delay");
    let opened = management(http.post(format!("{base}/sessions")).json(&json!({
        "chain": { "slots": [{ "plugin": plugin, "bypass": false }] },
    })))
    .await
    .expect("an open");
    assert_eq!(opened.status(), 200, "{:?}", opened.text().await);
    let opened: Value = opened.json().await.expect("JSON");
    let session = opened["session"].as_u64().expect("the session's number");
    let admission: Value = management(http.post(format!("{base}/sessions/{session}/token")))
        .await
        .expect("a token")
        .json()
        .await
        .expect("JSON");
    let token = admission["token"].as_str().expect("the token").to_owned();

    let (peer, control, mut hearing, sdp) = viewer().await;
    let offer = json!({ "type": "offer", "sdp": sdp });
    let answer: Value = http
        .post(format!("{base}/rtc"))
        .bearer_auth(&token)
        .json(&offer)
        .send()
        .await
        .expect("an answer")
        .json()
        .await
        .expect("JSON");
    let answer = RTCSessionDescription::answer(answer["sdp"].as_str().expect("its SDP").to_owned())
        .expect("an answer");
    peer.set_remote_description(answer)
        .await
        .expect("the answer set");

    let hello = until(&mut hearing, "hello", |heard| match heard {
        Heard::Text(message) if message["t"] == "hello" => Some(message),
        _ => None,
    })
    .await;
    assert_eq!(hello["session"], session);
    assert_eq!(hello["plugins"], json!(["plughost Delay"]));
    until(&mut hearing, "key frame with its SPS", |heard| {
        matches!(heard, Heard::Picture { sps: true }).then_some(())
    })
    .await;
    control
        .send_text(r#"{"t":"play"}"#)
        .await
        .expect("play sent");
    let block = until(&mut hearing, "sound", |heard| match heard {
        Heard::Audio(block) => Some(block),
        _ => None,
    })
    .await;
    assert_eq!(block.first(), Some(&AUDIO_BLOCK));

    let again = http
        .post(format!("{base}/rtc"))
        .bearer_auth(&token)
        .json(&offer)
        .send()
        .await
        .expect("an answer");
    assert_eq!(again.status(), 401, "a token admits one offer");

    let confirmed: Value = management(
        http.post(format!("{base}/sessions/{session}/confirm"))
            .json(&json!({ "states": [{ "key": "editor" }] })),
    )
    .await
    .expect("a confirmation")
    .json()
    .await
    .expect("JSON");
    let stored = app.states.lock().expect("the states").clone();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].0, json!({ "key": "editor" }));
    assert_eq!(confirmed["states"][0]["bytes"], stored[0].1.len());

    let closed = management(http.delete(format!("{base}/sessions/{session}")))
        .await
        .expect("a close");
    assert!(closed.status().is_success(), "{}", closed.status());
    let ended = until(&mut hearing, "end", |heard| match heard {
        Heard::Text(message) if message["t"] == "ended" => Some(message),
        _ => None,
    })
    .await;
    assert_eq!(ended["reason"], "CLOSED");
    assert_eq!(
        *app.endings.lock().expect("the endings"),
        [(session, Ending::Closed)]
    );
    let sessions: Value = management(http.get(format!("{base}/sessions")))
        .await
        .expect("the sessions")
        .json()
        .await
        .expect("JSON");
    assert_eq!(sessions["sessions"], json!([]));
    peer.close().await.expect("the peer closed");
}
