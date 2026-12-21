//! What the processing thread calls, which must not allocate, and storage reused from block to
//! block: one binary, as its counting allocator is the whole process's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

mod diagnostics;
mod event_sort;
mod render;
mod shared_audio;

thread_local! {
    static REQUESTS: Cell<u64> = const { Cell::new(0) };
}

/// The system allocator, counting each thread's heap requests: allocations, reallocations and
/// frees.
struct Counting;

fn count() {
    REQUESTS.with(|requests| requests.set(requests.get() + 1));
}

// SAFETY: every call is delegated unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The heap requests the current thread makes while it runs `run`.
fn requests(run: impl FnOnce()) -> u64 {
    let before = REQUESTS.with(Cell::get);
    run();
    REQUESTS.with(Cell::get) - before
}
