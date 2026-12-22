//! The WebRTC transport: the session's H.264 as an RTP video track, notices and input on a reliable data channel
//! (`control`), and the preview on an unordered data channel that never retransmits (`audio`). The viewer offers once
//! with its candidates gathered and gets an answer with this side's; nothing trickles.
//!
//! RTP timestamps follow the frames' times on this machine; each frame's timestamp, with the input it followed, goes
//! out on the control channel first, so a viewer can time input to picture. Every packet tells the receiver to show
//! the frame as soon as it is decoded.

use std::io;
use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use rtc::interceptor::Registry;
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::RTCConfigurationBuilder;
use rtc::peer_connection::configuration::interceptor_registry;
use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_H264, MediaEngine};
use rtc::peer_connection::configuration::setting_engine::{
    SctpMaxMessageSize, SettingEngineBuilder,
};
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
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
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
use crate::ice::IceServer;
use crate::session::{Out, RemoteSession};
use crate::video::encoder::Encoded;
use crate::wire::ToViewer;

/// The payload type the codec is registered at; the answer takes the number the viewer's offer gives the format.
const PAYLOAD_TYPE: u8 = 102;
/// Constrained Baseline, one NAL unit or a fragment of one a packet: what the encoder writes. The level, 3.1 here, is
/// what browsers offer for the profile; the stream's SPS carries the level VideoToolbox picks.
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
/// The longest data channel message, in bytes: what browsers take and the most the WebRTC stack sends, over its default
/// of 64 KiB, which a menu of several hundred presets exceeds. The stack refuses a longer one.
pub(crate) const MESSAGE_MOST: u32 = SctpMaxMessageSize::MAX_MESSAGE_SIZE;
/// The most preview sound, in bytes, the `audio` channel may hold unsent before a block is dropped: 100 ms of 16-bit
/// stereo at 48 kHz. Late sound is useless, and a path slower than the sound would otherwise queue it without end.
const AUDIO_QUEUED_MOST: usize = 48_000 * 2 * 2 / 10;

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
pub(crate) enum DescriptionKind {
    Offer,
    Answer,
}

/// A session description as a viewer offers it and is answered: its kind and its SDP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Description {
    #[serde(rename = "type")]
    pub kind: DescriptionKind,
    pub sdp: String,
}

/// This Mac's address on the network the default route leaves by: the host candidate a viewer in the office reaches,
/// and the one the TURN relay sees. Fails without a default route, as on a network without a router.
pub(crate) fn local_ip() -> Result<IpAddr, RtcError> {
    address_towards(ROUTE_PROBE).map_err(RtcError::NoAddress)
}

/// This Mac's address on the network that leads to `destination`; nothing is sent.
fn address_towards(destination: &str) -> io::Result<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.connect(destination)?;
    Ok(socket.local_addr()?.ip())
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
        // Channels past the few a viewer opens are not the connection's, but unread they would stall it.
        if self.channels.try_send(Arc::clone(&channel)).is_err() {
            drain(channel);
        }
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

/// Answers the viewer's offer with this side's candidates at `address`, and starts sending the session to it from
/// `events`, the session's messages since before the answer. The task sends until the viewer or the session ends.
pub(crate) async fn answer(
    session: Arc<RemoteSession>,
    events: broadcast::Receiver<Out>,
    offer: &Description,
    ice: Vec<IceServer>,
    address: IpAddr,
) -> Result<(Description, JoinHandle<()>), RtcError> {
    let answered = answered(offer, ice, address).await?;
    let connection = Connection {
        session,
        peer: answered.peer,
        track: answered.track,
        sender: answered.sender,
        ssrc: answered.ssrc,
    };
    let running = tokio::spawn(connection.run(events, answered.channel_events, answered.end));
    Ok((answered.answer, running))
}

/// A peer that answered a viewer's offer and sends nothing yet.
struct Answered {
    peer: Arc<dyn PeerConnection>,
    track: Arc<TrackLocalStaticRTP>,
    sender: Arc<dyn RtpSender>,
    ssrc: u32,
    channel_events: Receiver<Arc<dyn DataChannel>>,
    end: Receiver<()>,
    answer: Description,
}

/// A peer answering the viewer's offer with this side's candidates at `address` and one H.264 picture track.
async fn answered(
    offer: &Description,
    ice: Vec<IceServer>,
    address: IpAddr,
) -> Result<Answered, RtcError> {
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
    let settings = SettingEngineBuilder::new()
        .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(MESSAGE_MOST))
        .build();
    let (gathered, mut gathering) = runtime::channel::<()>(1);
    let (channels, channel_events) = runtime::channel::<Arc<dyn DataChannel>>(4);
    let (ended, end) = runtime::channel::<()>(1);
    let peer: Arc<dyn PeerConnection> = Arc::new(
        PeerConnectionBuilder::new()
            .with_configuration(config)
            .with_media_engine(engine)
            .with_setting_engine(settings)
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
    Ok(Answered {
        peer,
        track,
        sender,
        ssrc,
        channel_events,
        end,
        answer: Description {
            kind: DescriptionKind::Answer,
            sdp: local.sdp,
        },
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

/// Reads the `control` channel's events for as long as it is open: input and requests, whose replies go out from a
/// task of their own. The stack hands each channel's events over one at a time and waits until they are taken, so a
/// channel nobody reads, or a reader that waits on a send of its own, stalls the whole connection: video, input and
/// all.
fn listen(session: Arc<RemoteSession>, channel: Arc<dyn DataChannel>) {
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

/// Reads and drops a channel's events for as long as it is open: `audio` only goes to the viewer, and a channel of
/// another label carries nothing the sender reads, but either stalls the connection unread.
fn drain(channel: Arc<dyn DataChannel>) {
    tokio::spawn(async move { while channel.poll().await.is_some() {} });
}

/// One viewer's connection to a session.
struct Connection {
    session: Arc<RemoteSession>,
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
    async fn run(
        self,
        mut events: broadcast::Receiver<Out>,
        mut channel_events: Receiver<Arc<dyn DataChannel>>,
        mut end: Receiver<()>,
    ) {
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
                        if let Some(audio) = &sending.audio
                            && audio.outstanding_bytes().await.unwrap_or(0) < AUDIO_QUEUED_MOST
                        {
                            let _ = audio.send(BytesMut::from(&block[..])).await;
                        }
                    }
                    Ok(Out::Video(encoded)) => {
                        if sending.control.is_some() {
                            self.send_frame(&encoded, &mut sending).await;
                        }
                    }
                    // A viewer that fell behind lost messages and frames: the session's state again replaces what
                    // it holds, and a key frame lets it decode again.
                    Err(RecvError::Lagged(_)) => {
                        if sending.control.is_some() {
                            for message in self.session.welcome() {
                                sending.text(&message.to_text()).await;
                            }
                        }
                        self.session.key_frame();
                    }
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
                drain(Arc::clone(&channel));
                sending.audio = Some(channel);
            }
            _ => drain(channel),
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

    fn encoded(avcc: Option<Vec<u8>>) -> Encoded {
        Encoded {
            data: vec![0, 0, 0, 2, 0x65, 0x88, 0, 0, 0, 1, 0x06],
            avcc,
            input: 0,
            took: Duration::ZERO,
        }
    }

    /// An offer as Chrome's receiver makes it: data channels, and a video track it only receives in VP8 or one of
    /// several H.264 formats, each with its retransmission format, numbered as Chrome numbers them.
    fn browser_offer() -> Description {
        let media = "c=IN IP4 0.0.0.0\r\n\
            a=ice-ufrag:abcd\r\n\
            a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
            a=ice-options:trickle\r\n\
            a=fingerprint:sha-256 AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB\r\n\
            a=setup:actpass\r\n";
        let h264 = [
            (
                102,
                103,
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f",
            ),
            (
                104,
                105,
                "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f",
            ),
            (
                106,
                107,
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            ),
            (
                108,
                109,
                "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f",
            ),
            (
                127,
                125,
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=4d001f",
            ),
            (
                112,
                113,
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f",
            ),
        ];
        let formats: Vec<String> = h264
            .iter()
            .flat_map(|(format, rtx, _)| [format.to_string(), rtx.to_string()])
            .collect();
        let codecs: String = h264
            .iter()
            .map(|(format, rtx, fmtp)| {
                format!(
                    "a=rtpmap:{format} H264/90000\r\n\
                    a=rtcp-fb:{format} nack\r\n\
                    a=fmtp:{format} {fmtp}\r\n\
                    a=rtpmap:{rtx} rtx/90000\r\n\
                    a=fmtp:{rtx} apt={format}\r\n"
                )
            })
            .collect();
        let sdp = format!(
            "v=0\r\n\
            o=- 4611731400430051336 2 IN IP4 127.0.0.1\r\n\
            s=-\r\n\
            t=0 0\r\n\
            a=group:BUNDLE 0 1\r\n\
            a=msid-semantic: WMS\r\n\
            m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n\
            {media}\
            a=mid:0\r\n\
            a=sctp-port:5000\r\n\
            a=max-message-size:262144\r\n\
            m=video 9 UDP/TLS/RTP/SAVPF 96 97 {formats}\r\n\
            {media}\
            a=rtcp:9 IN IP4 0.0.0.0\r\n\
            a=mid:1\r\n\
            a=extmap:5 {PLAYOUT_DELAY}\r\n\
            a=recvonly\r\n\
            a=rtcp-mux\r\n\
            a=rtcp-rsize\r\n\
            a=rtpmap:96 VP8/90000\r\n\
            a=rtcp-fb:96 nack\r\n\
            a=rtpmap:97 rtx/90000\r\n\
            a=fmtp:97 apt=96\r\n\
            {codecs}",
            formats = formats.join(" "),
        );
        Description {
            kind: DescriptionKind::Offer,
            sdp,
        }
    }

    #[tokio::test]
    async fn the_picture_goes_as_the_offers_constrained_baseline_shown_as_soon_as_it_is_decoded() {
        let answered = answered(&browser_offer(), Vec::new(), IpAddr::from([127, 0, 0, 1]))
            .await
            .expect("an answer");
        let sdp = answered.answer.sdp;
        let _ = answered.peer.close().await;

        let video = sdp.split("m=video").nth(1).expect("a video section");
        assert!(video.starts_with(" 9 UDP/TLS/RTP/SAVPF 106\r\n"), "{video}");
        assert!(video.contains("a=rtpmap:106 H264/90000\r\n"), "{video}");
        assert!(
            video.contains(&format!("a=fmtp:106 {H264_FORMAT}\r\n")),
            "{video}"
        );
        assert!(
            video.contains(&format!("a=extmap:5 {PLAYOUT_DELAY}\r\n")),
            "{video}"
        );
        assert!(video.contains("a=sendonly\r\n"), "{video}");
        assert!(video.contains("a=msid:plughost editor\r\n"), "{video}");
    }

    #[tokio::test]
    async fn the_data_channels_take_messages_as_long_as_the_browser_does() {
        let answered = answered(&browser_offer(), Vec::new(), IpAddr::from([127, 0, 0, 1]))
            .await
            .expect("an answer");
        let _ = answered.peer.close().await;

        let sdp = answered.answer.sdp;
        assert!(sdp.contains("a=max-message-size:262144\r\n"), "{sdp}");
    }

    #[test]
    fn a_destination_without_a_route_is_an_error_rather_than_an_unspecified_address() {
        // The socket is IPv4, so no machine has a route from it to an IPv6 address.
        assert!(address_towards("[::1]:80").is_err());
        assert_eq!(
            address_towards("127.0.0.1:80").expect("the loopback address"),
            IpAddr::from([127, 0, 0, 1])
        );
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
    fn the_frame_message_tells_the_encode_time_in_microseconds() {
        let told =
            serde_json::to_value(frame_message(90_000, 12, Duration::from_micros(800))).unwrap();

        assert_eq!(told["encodeMicros"], json!(800));
    }
}
