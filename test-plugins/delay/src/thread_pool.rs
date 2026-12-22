//! The `thread-pool` variant: each block it hands the host [`TASKS`] tasks through CLAP's
//! `thread-pool`, or runs them itself when the host refuses, and plays its input at its gain
//! times the share of the tasks that ran exactly once with subnormal numbers flushed to zero, so a
//! task lost, run twice or run in another floating-point mode changes the output. Every parameter's text tells who ran the last block's tasks: [`POOL`], [`REFUSED`], or
//! [`NONE`] before a block.

use std::hint::black_box;
use std::sync::atomic::{AtomicU32, Ordering};

use clack_extensions::thread_pool::{HostThreadPool, PluginThreadPoolImpl};
use clack_plugin::prelude::HostAudioProcessorHandle;

use crate::clap::Shared;

/// The tasks of each block.
pub(crate) const TASKS: usize = 8;
/// The texts for the host's pool, the host refusing it, and no block yet.
pub(crate) const POOL: &str = "pool";
pub(crate) const REFUSED: &str = "refused";
pub(crate) const NONE: &str = "none";

/// The times each task ran in the last block with subnormal numbers flushed, and who ran them.
#[derive(Default)]
pub(crate) struct Tasks {
    runs: [AtomicU32; TASKS],
    /// 0 before a block, 1 for the host's pool, 2 when the host refused.
    runner: AtomicU32,
}

impl Tasks {
    /// Who ran the last block's tasks.
    pub(crate) fn runner(&self) -> &'static str {
        match self.runner.load(Ordering::Relaxed) {
            1 => POOL,
            2 => REFUSED,
            _ => NONE,
        }
    }
}

impl PluginThreadPoolImpl for Shared {
    fn exec(&self, task_index: u32) {
        if black_box(f32::MIN_POSITIVE) * black_box(0.5) == 0.0 {
            self.tasks.runs[task_index as usize].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Runs a block's tasks, on the host's pool or here, and returns the share that ran once.
pub(crate) fn run(shared: &Shared, host: &mut HostAudioProcessorHandle<'_>) -> f32 {
    for runs in &shared.tasks.runs {
        runs.store(0, Ordering::Relaxed);
    }
    let pooled = host
        .get_extension::<HostThreadPool>()
        .is_some_and(|pool| pool.request_exec(host, TASKS as u32).is_ok());
    if !pooled {
        for task in 0..TASKS as u32 {
            shared.exec(task);
        }
    }
    shared
        .tasks
        .runner
        .store(if pooled { 1 } else { 2 }, Ordering::Relaxed);
    let once = shared
        .tasks
        .runs
        .iter()
        .filter(|runs| runs.load(Ordering::Relaxed) == 1)
        .count();
    once as f32 / TASKS as f32
}
