//! Sorting a block's events happens on the processing thread, which must not allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use plughost_core::{Event, Events, MAX_BLOCK_EVENTS};

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// The system allocator, counting the allocations of each thread.
struct Counting;

// SAFETY: every call is delegated unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_full_block_of_events_out_of_order_sorts_without_allocating_and_keeps_equal_offsets_in_order() {
    let mut events = Events::for_block();
    // Pairs of events at one offset, the offsets falling.
    for index in 0..MAX_BLOCK_EVENTS {
        let offset = MAX_BLOCK_EVENTS - index / 2;
        events
            .push(Event::note_on(offset, 0, (index % 2) as u8, 100))
            .unwrap();
    }
    let before = ALLOCATIONS.with(Cell::get);
    events.sort_by_offset();
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
    let sorted: Vec<_> = events.iter().collect();
    for pair in sorted.chunks(2) {
        assert_eq!(
            (pair[0], pair[1]),
            (
                Event::note_on(pair[0].offset, 0, 0, 100),
                Event::note_on(pair[0].offset, 0, 1, 100)
            )
        );
    }
    assert!(sorted.is_sorted_by_key(|event| event.offset));
}
