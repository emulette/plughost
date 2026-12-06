//! Additional application heap used while sending caller-owned state to a native helper.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use plughost::{PluginFormat, StatePurpose};

mod support;

#[derive(Clone, Copy, Default)]
struct Heap {
    enabled: bool,
    bytes: isize,
    peak: isize,
}

thread_local! {
    static HEAP: Cell<Heap> = const { Cell::new(Heap { enabled: false, bytes: 0, peak: 0 }) };
}

fn record(delta: isize) {
    let _ = HEAP.try_with(|cell| {
        let mut heap = cell.get();
        if heap.enabled {
            heap.bytes += delta;
            heap.peak = heap.peak.max(heap.bytes);
            cell.set(heap);
        }
    });
}

struct Counting;
#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: allocation and deallocation are delegated unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record(layout.size() as isize);
        }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record(layout.size() as isize);
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.dealloc(pointer, layout) };
        record(-(layout.size() as isize));
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let result = unsafe { System.realloc(pointer, layout, size) };
        if !result.is_null() {
            record(size as isize - layout.size() as isize);
        }
        result
    }
}

fn measure<T>(action: impl FnOnce() -> T) -> (T, Heap) {
    HEAP.set(Heap {
        enabled: true,
        ..Heap::default()
    });
    let result = action();
    (result, HEAP.replace(Heap::default()))
}

fn transfer(payload: usize) -> [Heap; 2] {
    let mut chain = support::spawn(&[support::delay(PluginFormat::Clap)]);
    chain.set_parameter(0, 0, 0.375).unwrap();
    let saved = chain.save_state(0, StatePurpose::Project).unwrap();
    // This fixture reads the initial gain and ignores the remaining native state bytes.
    let mut component = saved.component().to_vec();
    component.resize(payload, 42);
    let state = plughost::PluginState::new(&chain.plugins()[0], component, None);
    let (_, restore) = measure(|| {
        chain
            .restore_state(0, &state, StatePurpose::Project)
            .unwrap()
    });
    assert_eq!(chain.parameters(0).unwrap()[0].1, Some(0.375));
    let slot = plughost::ChainSlot::new(support::delay(PluginFormat::Clap)).with_state(state);
    let (mut recovered, recover) = measure(|| chain.recover(std::slice::from_ref(&slot)).unwrap());
    assert_eq!(recovered.parameters(0).unwrap()[0].1, Some(0.375));
    [restore, recover]
}

#[test]
#[ignore = "needs helper and native delay fixture"]
fn state_transfer_releases_large_scratch() {
    const PAYLOAD: usize = 8 << 20;
    for heap in transfer(PAYLOAD) {
        assert!(heap.bytes < 1 << 20, "retained {}", heap.bytes);
        // One encoded copy of the state; a second copy of the payload would exceed this.
        assert!(
            heap.peak < (PAYLOAD + PAYLOAD / 2) as isize,
            "peak {}",
            heap.peak
        );
    }
}
