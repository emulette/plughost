//! The CLAP side of the `semantics` variant: remote controls pages, and one page more for the
//! preset once a state was loaded or the host wrote a parameter while it was inactive, which it
//! announces with `remote-controls.changed`.

use std::sync::atomic::Ordering;

use clack_extensions::remote_controls::{
    HostRemoteControls, PluginRemoteControlsImpl, RemoteControlsPage, RemoteControlsPageWriter,
};
use clack_plugin::prelude::*;

use crate::clap::MainThread;

/// A page: its section, ID, name, the parameter of each control and whether it is for the preset.
type Page = (&'static [u8], u32, &'static [u8], [Option<u32>; 8], bool);

/// The pages; the last is there only after a state was loaded or a parameter written.
const PAGES: [Page; 3] = [
    (
        b"Main",
        10,
        b"Levels",
        [Some(0), Some(1), None, None, None, None, None, None],
        false,
    ),
    (
        b"Main",
        11,
        b"Sparse",
        [None, None, None, Some(1), None, None, None, None],
        false,
    ),
    (
        b"Preset",
        12,
        b"Loaded",
        [Some(0), None, None, None, None, None, None, None],
        true,
    ),
];

impl PluginRemoteControlsImpl for MainThread<'_> {
    fn count(&self) -> u32 {
        if self.shared.preset_pages.load(Ordering::Relaxed) {
            3
        } else {
            2
        }
    }

    fn get(&self, index: u32, writer: &mut RemoteControlsPageWriter) {
        if index >= self.count() {
            return;
        }
        let (section, id, name, parameters, for_preset) = PAGES[index as usize];
        writer.set(&RemoteControlsPage {
            section_name: section,
            page_id: ClapId::new(id),
            page_name: name,
            param_ids: parameters.map(|id| id.map(ClapId::new)),
            is_for_preset: for_preset,
        });
    }
}

/// Adds the preset's page, and tells the host.
pub(crate) fn loaded(main: &MainThread<'_>) {
    if main.shared.preset_pages.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(remote) = main.host.get_extension::<HostRemoteControls>() {
        remote.changed(&main.host);
    }
}
