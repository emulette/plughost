//! MIDI input and output through CoreMIDI and ALSA virtual ports the test makes, which need no
//! hardware.
//! Windows has no virtual ports; the queues and the time conversion have tests without a device.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::sync::mpsc;
use std::time::{Duration, Instant};

use midir::os::unix::{VirtualInput, VirtualOutput};
use plughost_device::{Error, MidiInput, MidiOutput, PortChange, input_ports, output_ports};

/// How long a test waits for what it expects before it fails.
const WAIT: Duration = Duration::from_secs(10);

/// The name of the clients that make the ports.
const CLIENT: &str = "test";

/// A port name no other test or process uses, as the system lists it: ALSA puts the client's name
/// before the port's.
fn unique(name: &str) -> String {
    let client = if cfg!(target_os = "linux") {
        format!("{CLIENT}:")
    } else {
        String::new()
    };
    format!("{client}plughost-device {name} {}", std::process::id())
}

/// The name to make a port with for the system to list it as `listed`.
fn own(listed: &str) -> &str {
    listed
        .strip_prefix(CLIENT)
        .and_then(|name| name.strip_prefix(':'))
        .unwrap_or(listed)
}

/// A virtual source, which the system lists as the input port `name`.
fn source(name: &str) -> midir::MidiOutputConnection {
    midir::MidiOutput::new(CLIENT)
        .unwrap()
        .create_virtual(own(name))
        .unwrap()
}

/// A virtual destination, which the system lists as the output port `name`, and the messages it receives
/// with when each came.
fn destination(
    name: &str,
) -> (
    midir::MidiInputConnection<()>,
    mpsc::Receiver<(Instant, Vec<u8>)>,
) {
    let (received, receiving) = mpsc::channel();
    let connection = midir::MidiInput::new(CLIENT)
        .unwrap()
        .create_virtual(
            own(name),
            move |_, bytes, ()| {
                let _ = received.send((Instant::now(), bytes.to_vec()));
            },
            (),
        )
        .unwrap();
    (connection, receiving)
}

#[test]
fn input_takes_a_source_s_messages_with_their_arrival() {
    let name = unique("input");
    let mut sending = source(&name);
    assert!(input_ports().unwrap().contains(&name));
    let (input, mut receiver) = MidiInput::open(&name).unwrap();
    assert_eq!(input.port(), name);
    // ALSA has the connection as a port that takes messages.
    let own = "plughost:plughost".to_owned();
    assert!(!output_ports().unwrap().contains(&own));
    let sent = Instant::now();
    sending.send(&[0x90, 60, 100]).unwrap();
    sending.send(&[0xF0, 0x7D, 0x01, 0xF7]).unwrap();
    sending.send(&[0xC0, 5]).unwrap();
    let mut messages = Vec::new();
    let deadline = Instant::now() + WAIT;
    while messages.len() < 2 {
        assert!(Instant::now() < deadline, "{messages:?}");
        messages.extend(receiver.pop_before(Instant::now()));
        std::thread::yield_now();
    }
    let taken = Instant::now();
    let bytes: Vec<&[u8]> = messages.iter().map(|message| message.bytes()).collect();
    // System exclusive messages are not received.
    assert_eq!(bytes, [&[0x90, 60, 100][..], &[0xC0, 5]]);
    for message in &messages {
        assert!(sent <= message.arrival() && message.arrival() <= taken);
    }
    assert!(messages[0].arrival() <= messages[1].arrival());
    assert_eq!(input.dropped(), 0);
}

#[test]
fn output_sends_each_message_once_it_is_due() {
    let name = unique("output");
    let (_destination, received) = destination(&name);
    assert!(output_ports().unwrap().contains(&name));
    let (output, mut sender) = MidiOutput::open(&name).unwrap();
    assert_eq!(output.port(), name);
    let start = Instant::now();
    let times = [
        start + Duration::from_millis(30),
        start + Duration::from_millis(60),
    ];
    assert!(sender.send(times[0], &[0x90, 60, 100]));
    assert!(sender.send(times[1], &[0x80, 60, 0]));
    for (time, bytes) in times.iter().zip([[0x90, 60, 100], [0x80, 60, 0]]) {
        let (arrival, message) = received.recv_timeout(WAIT).unwrap();
        assert_eq!(message, bytes);
        assert!(arrival >= *time, "{:?} early", *time - arrival);
    }
    assert_eq!(output.dropped(), 0);
}

/// The port comes back once it was missed, and then at once, where ALSA gives it the address it had.
#[test]
fn input_tells_when_its_port_leaves_and_comes_back() {
    let name = unique("input reconnect");
    let mut sending = source(&name);
    let (input, mut receiver) = MidiInput::open(&name).unwrap();
    assert_eq!(input.next_change(Duration::ZERO), None);
    for at_once in [false, true] {
        drop(sending);
        if !at_once {
            assert_eq!(input.next_change(WAIT), Some(PortChange::Disconnected));
        }
        sending = source(&name);
        if at_once {
            assert_eq!(input.next_change(WAIT), Some(PortChange::Disconnected));
        }
        assert_eq!(input.next_change(WAIT), Some(PortChange::Connected));
        sending.send(&[0x90, 64, 1]).unwrap();
        let deadline = Instant::now() + WAIT;
        let message = loop {
            if let Some(message) = receiver.pop_before(Instant::now()) {
                break message;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(message.bytes(), [0x90, 64, 1]);
    }
}

#[test]
fn output_tells_when_its_port_leaves_and_comes_back() {
    let name = unique("output reconnect");
    let (receiving, _) = destination(&name);
    let (output, mut sender) = MidiOutput::open(&name).unwrap();
    drop(receiving);
    assert_eq!(output.next_change(WAIT), Some(PortChange::Disconnected));
    // Due while the port is away: dropped.
    assert!(sender.send(Instant::now(), &[0x90, 60, 100]));
    let deadline = Instant::now() + WAIT;
    while output.dropped() == 0 {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let (receiving, received) = destination(&name);
    assert_eq!(output.next_change(WAIT), Some(PortChange::Connected));
    assert!(sender.send(Instant::now(), &[0x90, 62, 100]));
    assert_eq!(received.recv_timeout(WAIT).unwrap().1, [0x90, 62, 100]);
    // Back at once, where ALSA gives it the address it had.
    drop(receiving);
    let (_destination, received) = destination(&name);
    assert_eq!(output.next_change(WAIT), Some(PortChange::Disconnected));
    assert_eq!(output.next_change(WAIT), Some(PortChange::Connected));
    assert!(sender.send(Instant::now(), &[0x90, 64, 100]));
    assert_eq!(received.recv_timeout(WAIT).unwrap().1, [0x90, 64, 100]);
}

/// A port that leaves may have its place in the system taken by another before it comes back.
#[test]
fn input_and_output_leave_a_port_that_took_the_place_of_theirs_alone() {
    let (name, other) = (unique("replaced"), unique("replacing"));
    let sending = source(&name);
    let (input, mut receiver) = MidiInput::open(&name).unwrap();
    drop(sending);
    let mut others: Vec<_> = (0..4).map(|_| source(&other)).collect();
    assert_eq!(input.next_change(WAIT), Some(PortChange::Disconnected));
    let mut sending = source(&name);
    assert_eq!(input.next_change(WAIT), Some(PortChange::Connected));
    for other in &mut others {
        other.send(&[0x90, 1, 1]).unwrap();
    }
    sending.send(&[0x90, 64, 1]).unwrap();
    let deadline = Instant::now() + WAIT;
    let message = loop {
        if let Some(message) = receiver.pop_before(Instant::now()) {
            break message;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert_eq!(message.bytes(), [0x90, 64, 1]);

    let (receiving, _) = destination(&name);
    let (output, mut sender) = MidiOutput::open(&name).unwrap();
    drop(receiving);
    let others: Vec<_> = (0..4).map(|_| destination(&other)).collect();
    assert_eq!(output.next_change(WAIT), Some(PortChange::Disconnected));
    let (_destination, received) = destination(&name);
    assert_eq!(output.next_change(WAIT), Some(PortChange::Connected));
    assert!(sender.send(Instant::now(), &[0x90, 62, 100]));
    assert_eq!(received.recv_timeout(WAIT).unwrap().1, [0x90, 62, 100]);
    assert!(
        others
            .iter()
            .all(|(_, received)| received.try_recv().is_err())
    );
}

#[test]
fn a_port_that_is_not_there_is_an_error_that_lists_those_there_are() {
    let name = unique("listed");
    let _source = source(&name);
    let Err(Error::NoPort {
        name: asked, ports, ..
    }) = MidiInput::open(&unique("absent"))
    else {
        panic!("opened a port that is not there");
    };
    assert_eq!(asked, unique("absent"));
    assert!(ports.contains(&name));
    assert!(matches!(MidiOutput::open(&name), Err(Error::NoPort { .. })));
}

#[test]
fn an_interrupted_output_ends_only_its_held_notes_and_pedals_and_forgets_future_messages() {
    let name = unique("output release");
    let (_destination, received) = destination(&name);
    let (mut output, mut sender) = MidiOutput::open(&name).unwrap();
    let now = Instant::now();
    for message in [
        [0x91, 59, 90],
        [0x91, 59, 0],
        [0x92, 62, 90],
        [0xB2, 64, 127],
        [0x92, 62, 100],
    ] {
        assert!(sender.send(now, &message));
        assert_eq!(received.recv_timeout(WAIT).unwrap().1, message);
    }
    // A queued note must neither sound nor delay the next run's note.
    assert!(sender.send(now + 2 * WAIT, &[0x93, 65, 90]));
    output.release_notes();
    output.release_notes();
    assert!(sender.send(Instant::now(), &[0x94, 67, 100]));
    for message in [[0xB2, 64, 0], [0x82, 62, 0], [0x82, 62, 0], [0x94, 67, 100]] {
        assert_eq!(received.recv_timeout(WAIT).unwrap().1, message);
    }
    assert_eq!(output.dropped(), 0);
}
