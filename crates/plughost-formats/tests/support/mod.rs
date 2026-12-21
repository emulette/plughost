//! Counts heap requests made by the current thread, so a test can assert that a call does not
//! allocate. Each test binary that declares `mod support;` installs the repository's counting
//! allocator as its global allocator.
#[path = "../../../../test-support/allocator.rs"]
mod allocator;

/// Runs `call` and returns its result with the allocations, reallocations, and deallocations the
/// current thread made meanwhile.
pub fn heap_requests<T>(call: impl FnOnce() -> T) -> (T, u64) {
    let (value, heap) = allocator::measure(call);
    (value, heap.requests())
}
