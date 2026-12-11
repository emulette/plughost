//! A render reuses its storage from block to block, so how often it allocates does not grow with
//! the number of blocks it processes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use plughost_core::render::{Process, RenderInput, RenderOptions, Tail, TailPolicy, render_stream};
use plughost_core::{AutomationEvent, BlockContext, Events, RenderError};

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// The system allocator, counting the allocations and reallocations of each thread.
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
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const BLOCK: usize = 64;

/// Passes its two input channels through unchanged.
struct Through;

impl Process<f32> for Through {
    type Error = RenderError;

    fn sample_rate(&self) -> f64 {
        48_000.0
    }

    fn max_block_size(&self) -> usize {
        BLOCK
    }

    fn input_channels(&self) -> usize {
        2
    }

    fn output_channels(&self) -> usize {
        2
    }

    fn latency(&self) -> Result<u32, RenderError> {
        Ok(0)
    }

    fn tail(&self) -> Result<Tail, RenderError> {
        Ok(Tail::Samples(0))
    }

    fn process(
        &mut self,
        _context: &BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        _automation: &[AutomationEvent],
        _events: &Events,
        _produced: &mut Events,
    ) -> Result<(), RenderError> {
        for (output, input) in output.iter_mut().zip(input) {
            output.copy_from_slice(input);
        }
        Ok(())
    }
}

/// How often a render of `blocks` full blocks allocates.
fn allocations(blocks: usize) -> u64 {
    let frames = blocks * BLOCK;
    let input = vec![vec![0.5f32; frames]; 2];
    let audio: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let events = Events::new();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let mut delivered = 0;
    let before = ALLOCATIONS.with(Cell::get);
    render_stream(
        &mut Through,
        RenderInput::new(&audio, frames, &events),
        &options,
        |delivery| delivered += delivery.audio[0].len(),
        || false,
    )
    .unwrap();
    let allocations = ALLOCATIONS.with(Cell::get) - before;
    assert_eq!(delivered, frames);
    allocations
}

#[test]
fn a_render_of_many_blocks_allocates_as_often_as_one_of_few() {
    // The first render also counts what the thread and the process set up once.
    allocations(1);
    assert_eq!(allocations(64), allocations(4));
}
