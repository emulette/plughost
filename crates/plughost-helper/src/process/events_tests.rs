use super::*;
use plughost_core::EventData;

/// Passes `events` through `delay` in a block of `frames`, returning what came out and how many
/// found no room.
fn block(delay: &mut EventDelay, frames: usize, events: &[Event<'_>]) -> (Events, u64) {
    let mut out = Events::with_room(2 * MAX_BLOCK_EVENTS, MAX_BLOCK_SYSEX_BYTES);
    let mut sent = NoteLedger::new();
    let lost = delay.pass(
        events.iter().copied(),
        frames,
        Some((&mut out, &mut sent)),
        MAX_BLOCK_EVENTS,
    );
    (out, lost)
}

#[test]
fn events_come_out_late_by_the_delay_across_blocks() {
    // Longer than a block, so events wait through one and come out in the next or the one after.
    let mut delay = EventDelay::new(300, 128);
    let (out, _) = block(
        &mut delay,
        128,
        &[
            Event::note_on(10, 0, 60, 100),
            Event::note_on(100, 0, 62, 100),
        ],
    );
    assert_eq!(out, []);
    // Blocks may be shorter than the largest.
    let (out, _) = block(&mut delay, 64, &[Event::note_off(5, 0, 60, 0)]);
    assert_eq!(out, []);
    let (out, _) = block(&mut delay, 128, &[]);
    assert_eq!(out, [Event::note_on(118, 0, 60, 100)]);
    let (out, _) = block(&mut delay, 128, &[]);
    assert_eq!(
        out,
        [
            Event::note_on(80, 0, 62, 100),
            Event::note_off(113, 0, 60, 0)
        ]
    );
}

#[test]
fn events_past_the_waiting_room_are_refused_and_releases_keep_their_room() {
    // A latency within a block waits in one block's room.
    let mut delay = EventDelay::new(100, 128);
    let mut events = vec![Event::note_on(50, 0, 60, 100)];
    events.extend((0..MAX_BLOCK_EVENTS).map(|_| Event::control_change(50, 0, 1, 0)));
    let (out, lost) = block(&mut delay, 128, &events);
    assert_eq!(out, []);
    // Room for the release of the note is kept: one event fewer than the rest got in.
    assert_eq!(lost, 2);
    let (out, lost) = block(&mut delay, 128, &[Event::note_off(0, 0, 60, 0)]);
    assert_eq!(lost, 0);
    assert_eq!(out.len(), MAX_BLOCK_EVENTS);
    assert_eq!(out.get(0), Some(Event::note_on(22, 0, 60, 100)));
    assert_eq!(
        out.get(MAX_BLOCK_EVENTS - 1),
        Some(Event::note_off(100, 0, 60, 0))
    );
}

#[test]
fn without_a_block_to_go_to_the_due_events_are_dropped_uncounted() {
    let mut delay = EventDelay::new(100, 128);
    let lost = delay.pass(
        [Event::note_on(60, 0, 60, 100)].into_iter(),
        128,
        None,
        MAX_BLOCK_EVENTS,
    );
    assert_eq!(lost, 0);
    // The event of the latency before the block that goes on still comes out in it.
    let (out, _) = block(&mut delay, 128, &[]);
    assert_eq!(out, [Event::note_on(32, 0, 60, 100)]);
}

#[test]
fn a_retimed_line_moves_what_waits_by_the_change_and_no_earlier_than_the_next_block() {
    let mut old = EventDelay::new(300, 128);
    block(
        &mut old,
        128,
        &[
            Event::note_on(10, 0, 60, 100),
            Event::note_on(120, 0, 62, 100),
        ],
    );
    // 182 and 292 frames from the next block's start, 200 frames sooner on the shorter line,
    // which has too little room for them: they move in the line they wait in.
    let (mut lines, mut new) = ([Some(old)], [Some(EventDelay::new(100, 128))]);
    retime(&mut lines, &mut new, &[100]);
    let [Some(line)] = &mut lines else {
        unreachable!()
    };
    assert_eq!(line.delay, 100);
    let (out, _) = block(line, 128, &[]);
    assert_eq!(
        out,
        [
            Event::note_on(0, 0, 60, 100),
            Event::note_on(92, 0, 62, 100)
        ]
    );
    // Lengthened, they move later, into the new line.
    let mut old = EventDelay::new(100, 128);
    block(&mut old, 128, &[Event::note_on(60, 0, 60, 100)]);
    let (mut lines, mut new) = ([Some(old)], [Some(EventDelay::new(200, 128))]);
    retime(&mut lines, &mut new, &[200]);
    let [Some(line)] = &mut lines else {
        unreachable!()
    };
    assert_eq!(block(line, 128, &[]).0, []);
    assert_eq!(
        block(line, 128, &[]).0,
        [Event::note_on(60 + 200 - 256, 0, 60, 100)]
    );
    // A line that no longer delays keeps what waits in it until it is due.
    let mut old = EventDelay::new(100, 128);
    block(&mut old, 128, &[Event::note_on(60, 0, 60, 100)]);
    let (mut lines, mut new) = ([Some(old)], [None]);
    retime(&mut lines, &mut new, &[0]);
    let [Some(line)] = &mut lines else {
        unreachable!()
    };
    assert_eq!(block(line, 128, &[]).0, [Event::note_on(0, 0, 60, 100)]);
}

#[test]
fn a_line_one_block_long_carries_full_blocks_one_after_another() {
    let mut delay = EventDelay::new(128, 128);
    let full: Vec<_> = (0..MAX_BLOCK_EVENTS)
        .map(|_| Event::control_change(10, 0, 1, 0))
        .collect();
    let (out, lost) = block(&mut delay, 128, &full);
    assert_eq!((out.len(), lost), (0, 0));
    for _ in 0..2 {
        let (out, lost) = block(&mut delay, 128, &full);
        assert_eq!((out.len(), lost), (MAX_BLOCK_EVENTS, 0));
        assert_eq!(out.get(0), Some(Event::control_change(10, 0, 1, 0)));
    }
}

#[test]
fn a_retimed_line_keeps_what_waits_where_the_new_line_has_too_little_system_exclusive_room() {
    let bytes = vec![0xF0; MAX_BLOCK_SYSEX_BYTES / 4 * 3];
    let mut old = EventDelay::new(600, 512);
    block(&mut old, 512, &[Event::new(500, EventData::SysEx(&bytes))]);
    block(&mut old, 512, &[Event::new(0, EventData::SysEx(&bytes))]);
    // Two messages wait, more than the one block's room of the shorter line holds.
    let (mut lines, mut new) = ([Some(old)], [Some(EventDelay::new(300, 512))]);
    retime(&mut lines, &mut new, &[300]);
    let [Some(line)] = &mut lines else {
        unreachable!()
    };
    let mut out = Events::with_room(MAX_BLOCK_EVENTS, 2 * MAX_BLOCK_SYSEX_BYTES);
    let mut sent = NoteLedger::new();
    for _ in 0..2 {
        line.pass(
            std::iter::empty(),
            512,
            Some((&mut out, &mut sent)),
            MAX_BLOCK_EVENTS,
        );
    }
    assert_eq!(out.len(), 2);
}
