//! Recording a diagnostic allocates nothing, so that the processing thread and plugins' audio
//! callbacks can record them.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use plughost_core::internal::DiagnosticBuffer;
use plughost_core::{DiagnosticSeverity, FailureKind, PluginFormat, PluginId};

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Counts the allocations the current thread makes while it counts.
struct Counting;

// SAFETY: every call is passed to the system allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        // SAFETY: as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: as the caller's.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        // SAFETY: as the caller's.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(run: impl FnOnce()) -> u64 {
    ALLOCATIONS.with(|count| count.set(0));
    COUNTING.with(|counting| counting.set(true));
    run();
    COUNTING.with(|counting| counting.set(false));
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn recording_a_diagnostic_allocates_nothing() {
    let buffer = DiagnosticBuffer::for_plugin(PluginId::new(PluginFormat::Clap, "plugin"));
    let message = "a message the plugin logged".repeat(100);
    for _ in 0..2 {
        let made = allocations(|| {
            for slot in 0..10 {
                buffer.record(DiagnosticSeverity::Info, &message, Some(slot), None);
                buffer.record_count(
                    DiagnosticSeverity::Warning,
                    |count| format!("{count} events"),
                    7,
                    Some(slot),
                    Some(FailureKind::Processing),
                );
            }
        });
        assert_eq!(made, 0);
        // Taken, the records leave the buffer's room to be used again; what they hold is the
        // unit tests'.
        drop(buffer.take());
    }
}
