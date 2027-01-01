//! PipeWire's graph, which calls every program once a cycle, with the input and the output of the
//! same moment, and brings devices of other clocks to that of the one that drives it. So a stream
//! on any two devices has one callback, without a bridge. Each direction is a stream of the
//! library's, and the two of a pair run in the same cycles. The output's call does the work of both,
//! after the input's, or where the input's device waits for what the output plays, on what the input
//! brought the cycle before.

mod library;
mod pod;
mod server;
mod stream;
mod system_sound;

use self::server::Connection;
use crate::AudioError;
use crate::audio::device::DeviceInfo;

pub(super) use self::stream::open;

/// The devices of the graph; `None` where PipeWire does not serve audio. `reach` opens the devices
/// that are listed in their place, as for [`Connection::new`].
pub(super) fn devices<T>(
    reach: impl FnOnce() -> Vec<Result<T, AudioError>>,
) -> Result<Option<Vec<DeviceInfo>>, AudioError> {
    let connection = Connection::new(false, reach)?;
    Ok(connection.map(|connection| connection.read(|graph| graph.devices())))
}

/// A connection to open a stream on; `None` where PipeWire does not serve audio. `reach` opens the
/// devices that the stream has in its place, as for [`Connection::new`].
pub(super) fn connect<T>(
    reach: impl FnOnce() -> Vec<Result<T, AudioError>>,
) -> Result<Option<Connection>, AudioError> {
    Connection::new(true, reach)
}
