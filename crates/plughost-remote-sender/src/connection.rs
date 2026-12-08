//! The WebRTC transport: the session's H.264 as an RTP video track, notices and input on a reliable data channel
//! (`control`), and the preview on an unordered data channel that never retransmits (`audio`). The viewer offers once
//! with its candidates gathered and gets an answer with this side's; nothing trickles.
//!
//! RTP timestamps follow the frames' times on this machine; each frame's timestamp, with the input it followed, goes
//! out on the control channel first, so a viewer can time input to picture. Every packet tells the receiver to show
//! the frame as soon as it is decoded.

use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use rtc::interceptor::Registry;
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::RTCConfigurationBuilder;
use rtc::peer_connection::configuration::interceptor_registry;
use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_H264, MediaEngine};
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::peer_connection::transport::RTCIceServer;
use rtc::rtp::codec::h264::H264Payloader;
use rtc::rtp::extension::HeaderExtension;
use rtc::rtp::extension::playout_delay_extension::PlayoutDelayExtension;
use rtc::rtp::packetizer::Payloader;
use rtc::rtp::{Header, Packet};
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RTCRtpHeaderExtensionCapability, RtpCodecKind,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionState,
};
use webrtc::rtp_transceiver::RtpSender;
use webrtc::runtime::{self, Receiver, Sender};

use crate::errors::RtcError;
use crate::session::{Out, Session};
use crate::turn::IceServer;
use crate::video::encoder::Encoded;
use crate::wire::ToViewer;

const PAYLOAD_TYPE: u8 = 102;
/// Constrained Baseline, level 3.1, one NAL unit or a fragment of one a packet: what the encoder writes.
const H264_FORMAT: &str = "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f";
const CLOCK_RATE: u32 = 90_000;
/// Tells the receiver how long it may hold frames before showing them; 0 and 0 show each frame as soon as it is
/// decoded instead of Chrome's jitter buffer and smoothing.
const PLAYOUT_DELAY: &str = "http://www.webrtc.org/experiments/rtp-hdrext/playout-delay";
/// Room for RTP and SRTP headers under a path MTU of about 1280.
const MTU: usize = 1200;
/// How long the answer waits for this side's candidates, TURN relay included.
const GATHERING: Duration = Duration::from_secs(5);
/// How often a viewer gets the encoder's totals.
const STATS_EVERY: Duration = Duration::from_secs(1);
const START_CODE: [u8; 4] = [0, 0, 0, 1];
/// An address the default route leads to; nothing is sent to it.
const ROUTE_PROBE: &str = "1.1.1.1:80";

fn h264() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_H264.to_owned(),
        clock_rate: CLOCK_RATE,
        channels: 0,
        sdp_fmtp_line: H264_FORMAT.to_owned(),
        rtcp_feedback: vec![],
    }
}

/// What a session description is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum DescriptionKind {
    Offer,
    Answer,
}

/// A session description as a viewer offers it and is answered: its kind and its SDP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Description {
    #[serde(rename = "type")]
    pub kind: DescriptionKind,
    pub sdp: String,
}

/// This Mac's address on the network the default route leaves by: the host candidate a viewer in the office reaches,
/// and the one the TURN relay sees.
pub fn local_ip() -> IpAddr {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect(ROUTE_PROBE)?;
            socket.local_addr()
        })
        .map_or(IpAddr::from([0, 0, 0, 0]), |address| address.ip())
}

#[derive(Clone)]
struct Handler {
    gathered: Sender<()>,
    channels: Sender<Arc<dyn DataChannel>>,
    ended: Sender<()>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.try_send(());
        }
    }

    async fn on_data_channel(&self, channel: Arc<dyn DataChannel>) {
        let _ = self.channels.try_send(channel);
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if matches!(
            state,
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed
        ) {
            let _ = self.ended.try_send(());
        }
    }
}

fn media_engine() -> Result<MediaEngine, RtcError> {
    let mut engine = MediaEngine::default();
    engine.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: h264(),
            payload_type: PAYLOAD_TYPE,
        },
        RtpCodecKind::Video,
    )?;
    engine.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: PLAYOUT_DELAY.to_owned(),
        },
        RtpCodecKind::Video,
        None,
    )?;
    Ok(engine)
}

/// Answers the viewer's offer with this side's candidates at `address`, and starts sending the session to it.
pub async fn answer(
    session: Arc<Session>,
    offer: &Description,
    ice: Vec<IceServer>,
    address: IpAddr,
) -> Result<Description, RtcError> {
    let offer = RTCSessionDescription::offer(offer.sdp.clone())?;
    let mut engine = media_engine()?;
    let registry =
        interceptor_registry::register_default_interceptors(Registry::new(), &mut engine)?;
    let ice_servers: Vec<RTCIceServer> = ice
        .into_iter()
        .map(|server| RTCIceServer {
            urls: server.urls,
            username: server.username,
            credential: server.credential,
        })
        .collect();
    let config = RTCConfigurationBuilder::new()
        .with_ice_servers(ice_servers)
        .build();
    let (gathered, mut gathering) = runtime::channel::<()>(1);
    let (channels, channel_events) = runtime::channel::<Arc<dyn DataChannel>>(4);
    let (ended, end) = runtime::channel::<()>(1);
    let peer: Arc<dyn PeerConnection> = Arc::new(
        PeerConnectionBuilder::new()
            .with_configuration(config)
            .with_media_engine(engine)
            .with_interceptor_registry(registry)
            .with_handler(Arc::new(Handler {
                gathered,
                channels,
                ended,
            }))
            .with_udp_addrs(vec![format!("{address}:0")])
            .build()
            .await?,
    );
    let ssrc = getrandom::u32().map_err(|_| RtcError::Random)?;
    let track = Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
        "plughost".to_owned(),
        "editor".to_owned(),
        "editor".to_owned(),
        RtpCodecKind::Video,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(ssrc),
                ..Default::default()
            },
            codec: h264(),
            ..Default::default()
        }],
    )));
    let sender = peer
        .add_track(Arc::clone(&track) as Arc<dyn TrackLocal>)
        .await?;
    peer.set_remote_description(offer).await?;
    let answer = peer.create_answer(None).await?;
    peer.set_local_description(answer).await?;
    // An answer made when the wait runs out carries the candidates gathered until then.
    let _ = tokio::time::timeout(GATHERING, gathering.recv()).await;
    let local = peer.local_description().await.ok_or(RtcError::NoAnswer)?;
    let connection = Connection {
        session,
        peer,
        track,
        sender,
        ssrc,
    };
    tokio::spawn(connection.run(channel_events, end));
    Ok(Description {
        kind: DescriptionKind::Answer,
        sdp: local.sdp,
    })
}

/// An encoded frame's NAL units in Annex B, behind the SPS and PPS of its `avcC` record when it is a key frame.
fn annex_b(encoded: &Encoded) -> Option<Bytes> {
    let avcc = encoded.avcc.as_deref().unwrap_or_default();
    let mut out = BytesMut::with_capacity(encoded.data.len() + avcc.len() + 32);
    if !avcc.is_empty() {
        // avcC: 5 header bytes, the SPS count, each SPS behind a 16-bit length, the PPS count, each PPS likewise.
        let mut at = 5;
        for _ in 0..2 {
            let count = usize::from(*avcc.get(at)? & 0x1f);
            at += 1;
            for _ in 0..count {
                let length = usize::from(u16::from_be_bytes([*avcc.get(at)?, *avcc.get(at + 1)?]));
                out.extend_from_slice(&START_CODE);
                out.extend_from_slice(avcc.get(at + 2..at + 2 + length)?);
                at += 2 + length;
            }
        }
    }
    let mut data = encoded.data.as_slice();
    while let Some((length, rest)) = data.split_first_chunk::<4>() {
        let length = u32::from_be_bytes(*length) as usize;
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(rest.get(..length)?);
        data = &rest[length..];
    }
    Some(out.freeze())
}

/// Reads one data channel's events for as long as it is open. The stack hands each channel's events over one at a
/// time and waits until they are taken, so a channel nobody reads, or a reader that waits on a send of its own,
/// stalls the whole connection: video, input and all. Messages on `control` are input and requests; replies go out
/// from a task of their own.
fn listen(session: Arc<Session>, channel: Arc<dyn DataChannel>) {
    tokio::spawn(async move {
        while let Some(event) = channel.poll().await {
            if let DataChannelEvent::OnMessage(message) = event
                && message.is_string
                && let Ok(text) = std::str::from_utf8(&message.data)
                && let Some(reply) = session.apply(text)
            {
                let channel = Arc::clone(&channel);
                tokio::spawn(async move {
                    let _ = channel.send_text(&reply).await;
                });
            }
        }
    });
}

/// One viewer's connection to a session.
struct Connection {
    session: Arc<Session>,
    peer: Arc<dyn PeerConnection>,
    track: Arc<TrackLocalStaticRTP>,
    sender: Arc<dyn RtpSender>,
    ssrc: u32,
}

/// What a connection sends with: the channels the viewer opened and where the RTP stream stands.
struct Sending {
    control: Option<Arc<dyn DataChannel>>,
    audio: Option<Arc<dyn DataChannel>>,
    payloader: H264Payloader,
    payload_type: u8,
    sequence: u16,
    started: Instant,
}

impl Sending {
    async fn text(&self, text: &str) {
        if let Some(control) = &self.control {
            // A viewer that left is noticed by the connection's state, not by this send.
            let _ = control.send_text(text).await;
        }
    }
}

impl Connection {
    /// Sends the session to the viewer until either ends.
    async fn run(self, mut channel_events: Receiver<Arc<dyn DataChannel>>, mut end: Receiver<()>) {
        let mut events = self.session.subscribe();
        let mut sending = Sending {
            control: None,
            audio: None,
            payloader: H264Payloader::default(),
            payload_type: PAYLOAD_TYPE,
            sequence: 0,
            started: Instant::now(),
        };
        let mut stats = tokio::time::interval(STATS_EVERY);
        loop {
            tokio::select! {
                Some(channel) = channel_events.recv() => self.opened(channel, &mut sending).await,
                event = events.recv() => match event {
                    Ok(Out::Text(text)) => sending.text(&text).await,
                    Ok(Out::Audio(block)) => {
                        if let Some(audio) = &sending.audio {
                            // Late sound is useless: a full channel drops the block.
                            let _ = audio.try_send(BytesMut::from(&block[..])).await;
                        }
                    }
                    Ok(Out::Video(encoded)) => {
                        if sending.control.is_some() {
                            self.send_frame(&encoded, &mut sending).await;
                        }
                    }
                    // A viewer that fell behind lost frames: a key frame lets it decode again.
                    Err(RecvError::Lagged(_)) => self.session.key_frame(),
                    Ok(Out::Ended) | Err(RecvError::Closed) => break,
                },
                _ = stats.tick() => sending.text(&self.session.stats().to_text()).await,
                _ = end.recv() => break,
            }
        }
        if let Err(error) = self.peer.close().await {
            tracing::debug!(session = self.session.id, %error, "a viewer's connection did not close cleanly");
        }
    }

    /// Takes a data channel the viewer opened. `control` gets the session's current state and a key frame.
    async fn opened(&self, channel: Arc<dyn DataChannel>, sending: &mut Sending) {
        match channel.label().await.as_deref() {
            Ok("control") => {
                for message in self.session.welcome() {
                    let _ = channel.send_text(&message.to_text()).await;
                }
                listen(Arc::clone(&self.session), Arc::clone(&channel));
                sending.control = Some(channel);
                let negotiated = self.sender.get_parameters().await.ok();
                let codec = negotiated
                    .and_then(|parameters| parameters.rtp_parameters.codecs.first().cloned());
                if let Some(codec) = codec {
                    sending.payload_type = codec.payload_type;
                }
                self.session.key_frame();
            }
            Ok("audio") => {
                listen(Arc::clone(&self.session), Arc::clone(&channel));
                sending.audio = Some(channel);
            }
            _ => {}
        }
    }

    /// Sends one frame: its timestamp and the input it followed on `control`, then its packets.
    async fn send_frame(&self, encoded: &Encoded, sending: &mut Sending) {
        let Some(frame) = annex_b(encoded) else {
            return;
        };
        let ticks = sending.started.elapsed().as_micros() * u128::from(CLOCK_RATE) / 1_000_000;
        // RTP timestamps wrap.
        let timestamp = ticks as u32;
        let meta = frame_message(timestamp, encoded.input, encoded.took);
        sending.text(&meta.to_text()).await;
        let Ok(payloads) = sending.payloader.payload(MTU, &frame) else {
            return;
        };
        let last = payloads.len().saturating_sub(1);
        for (index, payload) in payloads.into_iter().enumerate() {
            let header = Header {
                version: 2,
                marker: index == last,
                payload_type: sending.payload_type,
                sequence_number: sending.sequence,
                timestamp,
                ssrc: self.ssrc,
                ..Default::default()
            };
            sending.sequence = sending.sequence.wrapping_add(1);
            let extensions = [HeaderExtension::PlayoutDelay(PlayoutDelayExtension {
                min_delay: 0,
                max_delay: 0,
            })];
            let written = self
                .track
                .write_rtp_with_extensions(Packet { header, payload }, &extensions)
                .await;
            if let Err(error) = written {
                tracing::warn!(session = self.session.id, %error, "an RTP packet was not written");
                return;
            }
        }
    }
}

/// The `frame` message sent before a frame's packets: its RTP timestamp, the last input it shows and how long it took
/// to encode.
fn frame_message(timestamp: u32, input: u64, took: Duration) -> ToViewer {
    ToViewer::Frame {
        ts: timestamp,
        input,
        encode_micros: u64::try_from(took.as_micros()).unwrap_or(u64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::contract;

    fn encoded(avcc: Option<Vec<u8>>) -> Encoded {
        Encoded {
            data: vec![0, 0, 0, 2, 0x65, 0x88, 0, 0, 0, 1, 0x06],
            avcc,
            input: 0,
            took: Duration::ZERO,
        }
    }

    #[test]
    fn a_frame_becomes_its_units_behind_start_codes() {
        assert_eq!(
            annex_b(&encoded(None)).as_deref(),
            Some(&[0, 0, 0, 1, 0x65, 0x88, 0, 0, 0, 1, 0x06][..])
        );
    }

    #[test]
    fn a_key_frame_carries_its_parameter_sets_first() {
        let avcc = vec![1, 66, 0xc0, 31, 0xff, 0xe1, 0, 2, 0x67, 0x42, 1, 0, 1, 0x68];

        let frame = annex_b(&encoded(Some(avcc))).expect("a frame");

        assert_eq!(frame[..11], [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68]);
    }

    #[test]
    fn a_unit_longer_than_the_frame_is_refused() {
        let cut = Encoded {
            data: vec![0, 0, 0, 9, 0x65],
            ..encoded(None)
        };

        assert_eq!(annex_b(&cut), None);
    }

    #[test]
    fn the_frame_message_is_a_server_message_of_the_contract() {
        let told = contract::json(&frame_message(90_000, 12, Duration::from_micros(800)));

        contract::assert_matches(&contract::viewer("serverMessage"), &told);
        assert_eq!(told["encodeMicros"], json!(800));
    }
}
