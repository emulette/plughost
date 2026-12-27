//! CLAP hosting, through clack-host.

mod context;
mod entry;
mod errors;
mod host;
mod host_note_ports;
mod host_thread_pool;
mod host_track_info;
mod host_transport_control;
mod meters;
mod plugin;

pub use entry::Entry;
pub(crate) use errors::ClapError;
pub use plugin::{Plugin, Processor};

mod transport;

mod discovery;
pub use discovery::{discover_presets, preset_providers};
