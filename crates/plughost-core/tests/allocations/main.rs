//! What the processing thread calls, which must not allocate, and storage reused from block to
//! block: one binary, as its counting allocator is the whole process's.

#[path = "../../../../test-support/allocator.rs"]
mod allocator;

mod diagnostics;
mod event_sort;
mod render;
mod shared_audio;

/// The heap requests the current thread makes while it runs `run`.
fn requests(run: impl FnOnce()) -> u64 {
    allocator::measure(run).1.requests()
}
