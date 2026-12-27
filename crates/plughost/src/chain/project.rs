//! Per-instance CLAP project and editor information.

use plughost_core::internal::validate_project_location;
use plughost_core::ipc::{Request, Response};

use super::Chain;
use crate::{Error, ProjectElement, VoiceInfo};

impl Chain {
    /// The current patch's polyphony for the CLAP instrument in `slot`. Returns `None` before
    /// preparation and for plugins that give no voice information. Read it again after preparing
    /// a slot or receiving [`VoiceInfoChanged`](crate::ParameterEvent::VoiceInfoChanged).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an unknown slot, or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn voice_info(&mut self, slot: usize) -> Result<Option<VoiceInfo>, Error> {
        match self.request(Request::VoiceInfo { slot }, self.timeouts.control)? {
            Response::VoiceInfo(info)
                if info.is_none_or(|v| v.count > 0 && v.count <= v.capacity) =>
            {
                Ok(info)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// The native ID of the parameter under the pointer in the CLAP editor for `slot`.
    /// Returns `None` when no control is hovered or the plugin has not reported one.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an unknown slot, or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn hovered_parameter(&mut self, slot: usize) -> Result<Option<u64>, Error> {
        match self.request(Request::HoveredParameter { slot }, self.timeouts.control)? {
            Response::HoveredParameter(id) if id.is_none_or(|id| id < u64::from(u32::MAX)) => {
                Ok(id)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Tells the CLAP plugin in `slot` its path from the project down, or clears it with an
    /// empty path. The path follows the slot when moved and is sent again on state restoration
    /// and recovery. Inserting or replacing a plugin starts it with no path. Plugins without
    /// `project-location/2` receive nothing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an unknown slot or a path with more than 64 elements,
    /// a name or ID outside the [limits](ProjectElement) or a track kind on a non-track,
    /// or a [helper failure](crate::Chain#helper-failures).
    pub fn set_project_location(
        &mut self,
        slot: usize,
        path: &[ProjectElement],
    ) -> Result<(), Error> {
        validate_project_location(path).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        self.request_done(
            Request::SetProjectLocation {
                slot,
                path: path.to_vec(),
            },
            self.timeouts.control,
        )?;
        self.slot_contexts[slot].location = Some(path.to_vec());
        Ok(())
    }

    /// Tells the CLAP plugin in `slot` which octave number the host uses for MIDI key 60.
    /// The setting follows the slot like its [project path](Self::set_project_location).
    /// Plugins without `octave-number/1` receive nothing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an unknown slot or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_middle_c_octave(&mut self, slot: usize, octave: i8) -> Result<(), Error> {
        self.request_done(
            Request::SetMiddleCOctave { slot, octave },
            self.timeouts.control,
        )?;
        self.slot_contexts[slot].middle_c = Some(octave);
        Ok(())
    }

    pub(super) fn restore_slot_contexts(&self, chain: &mut Chain) -> Result<(), Error> {
        for (slot, context) in self
            .slot_contexts
            .iter()
            .enumerate()
            .take(chain.plugins.len())
        {
            if let Some(path) = &context.location {
                chain.set_project_location(slot, path)?;
            }
            if let Some(octave) = context.middle_c {
                chain.set_middle_c_octave(slot, octave)?;
            }
            if let Some(nickname) = &context.au_nickname
                && chain.plugins[slot].id() == self.plugins[slot].id()
            {
                chain.au_set_nickname(slot, Some(nickname))?;
            }
        }
        Ok(())
    }
}
