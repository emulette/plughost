//! The host's `clap.thread-pool` extension. A plugin hands the host tasks from its `process` call
//! and waits until they all ran. Offline, the host runs them on worker threads beside the
//! processing thread. In realtime it refuses them, because the processing thread would wait on
//! threads that are not realtime; the plugin then runs them itself, as CLAP has it do.

use std::cell::Cell;
use std::ffi::CStr;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU32, Ordering};

use clack_host::extensions::wrapper::HostWrapper;
use clack_host::extensions::{
    Extension, ExtensionImplementation, HostExtensionSide, RawExtension, RawExtensionImplementation,
};
use clap_sys::ext::thread_pool::{
    CLAP_EXT_THREAD_POOL, clap_host_thread_pool, clap_plugin_thread_pool,
};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;

use super::host::{AUDIO_CONTEXT, Host};

thread_local! {
    /// Set while this thread is in the plugin's `process` call, the only call from which CLAP
    /// lets a plugin hand the host tasks.
    static PROCESSING: Cell<bool> = const { Cell::new(false) };
}

/// Runs `process`, the plugin's `process` call, as the call from which it may hand the host
/// tasks.
pub(super) fn processing<R>(process: impl FnOnce() -> R) -> R {
    /// Clears the flag also when `process` unwinds, so that no later call takes tasks.
    struct Processing;
    impl Drop for Processing {
        fn drop(&mut self) {
            PROCESSING.with(|flag| flag.set(false));
        }
    }
    PROCESSING.with(|flag| flag.set(true));
    let _processing = Processing;
    process()
}

/// Registers the host's thread pool extension; never made from a plugin's.
#[derive(Clone, Copy)]
pub(super) struct HostThreadPool;

// SAFETY: the identifier names the extension `IMPLEMENTATION` implements, on the host's side.
unsafe impl Extension for HostThreadPool {
    const IDENTIFIERS: &'static [&'static CStr] = &[CLAP_EXT_THREAD_POOL];
    type ExtensionSide = HostExtensionSide;

    unsafe fn from_raw(_raw: RawExtension<Self::ExtensionSide>) -> Self {
        Self
    }
}

// SAFETY: the implementation is the `clap_host_thread_pool` the identifier names, whose callback
// takes the `clap_host` of a `Host`.
unsafe impl ExtensionImplementation<Host> for HostThreadPool {
    const IMPLEMENTATION: RawExtensionImplementation =
        RawExtensionImplementation::new(&clap_host_thread_pool {
            request_exec: Some(request_exec),
        });
}

/// A plugin's `exec`, which CLAP lets the host call from any thread while the plugin waits in
/// `request_exec`, with the plugin it belongs to.
#[derive(Clone, Copy, Debug)]
pub(super) struct PluginThreadPool {
    plugin: *const clap_plugin,
    exec: unsafe extern "C" fn(*const clap_plugin, u32),
}

// SAFETY: the plugin and its `exec` are only used while the plugin waits in `request_exec`, from
// the threads CLAP lets call `exec`.
unsafe impl Send for PluginThreadPool {}
// SAFETY: as for `Send`.
unsafe impl Sync for PluginThreadPool {}

impl PluginThreadPool {
    /// Reads `plugin`'s thread pool extension, or `None` for a plugin without one.
    ///
    /// # Safety
    ///
    /// `plugin` is a plugin that is initializing or initialized, which lives as long as the
    /// returned value is used.
    pub(super) unsafe fn read(plugin: &clap_plugin) -> Option<PluginThreadPool> {
        let get = plugin.get_extension?;
        // SAFETY: the caller's promise for `plugin`; CLAP lets a host query its extensions then.
        let extension =
            unsafe { get(plugin, CLAP_EXT_THREAD_POOL.as_ptr()) }.cast::<clap_plugin_thread_pool>();
        // SAFETY: a plugin answers the identifier with its `clap_plugin_thread_pool` or null.
        let exec = unsafe { extension.as_ref() }?.exec?;
        Some(PluginThreadPool { plugin, exec })
    }

    /// Runs task `task` of those the plugin waits for in `request_exec`.
    fn exec(&self, task: u32) {
        // SAFETY: the plugin waits in `request_exec` for its tasks, and `run` runs each index
        // below their count once.
        unsafe { (self.exec)(self.plugin, task) };
    }

    /// Runs tasks `0..count` once each, on this thread and on up to one worker thread for each
    /// other core, and returns once they all ran. A worker that cannot start leaves its share to
    /// the others, as the plugin must not run a task the host ran.
    fn run(self, count: u32) {
        let next = AtomicU32::new(0);
        // The workers run the plugin's audio processing too, which thread-check answers for.
        let work = || {
            AUDIO_CONTEXT.with(|flag| flag.set(true));
            loop {
                let task = next.fetch_add(1, Ordering::Relaxed);
                if task >= count {
                    break;
                }
                self.exec(task);
            }
        };
        let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let workers = cores.min(count as usize).saturating_sub(1);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let _ = std::thread::Builder::new().spawn_scoped(scope, || {
                    // The mode the processing thread is in for the plugin's `process` call.
                    let _floats = crate::float_mode::FlushToZero::enter();
                    work();
                });
            }
            work();
        });
    }
}

/// Runs the plugin's `num_tasks` tasks before it returns `true`, offline and only during its
/// `process` call; otherwise answers `false`, after which the plugin runs them itself. The run is
/// the plugin's offline work, outside the realtime audit: starting threads and the plugin's
/// tasks may allocate.
///
/// # Safety
///
/// `host` is the `clap_host` of a [`Host`].
unsafe extern "C" fn request_exec(host: *const clap_host, num_tasks: u32) -> bool {
    let _audit = plughost_core::audit::callback();
    if !PROCESSING.with(Cell::get) {
        return false;
    }
    // SAFETY: the caller's promise for `host`.
    unsafe {
        HostWrapper::<Host>::handle(host, |host| {
            let shared = host.shared();
            if !shared.offline.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let Some(pool) = shared.extensions().thread_pool else {
                return Ok(false);
            };
            let _plugin = plughost_core::audit::plugin();
            pool.run(num_tasks);
            Ok(true)
        })
    }
    .unwrap_or(false)
}
