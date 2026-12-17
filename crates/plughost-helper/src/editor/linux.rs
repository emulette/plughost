use plughost_core::remote::{EditorId, Region};
use plughost_core::{Failure, FailureKind};
use plughost_formats::HostedPlugin;

use crate::errors::NO_DISPLAY;

pub struct EditorWindow;

impl EditorWindow {
    pub fn open(_plugin: &mut dyn HostedPlugin, _activate: bool) -> Result<Self, Failure> {
        Err(Failure::new(FailureKind::NoDisplay, NO_DISPLAY))
    }

    pub fn open_remote(
        _plugin: &mut dyn HostedPlugin,
        _region: Region,
        _id: EditorId,
    ) -> Result<Self, Failure> {
        Err(Failure::new(
            FailureKind::Unsupported,
            crate::errors::NOT_REMOTE,
        ))
    }

    pub fn remote_id(&self) -> Option<EditorId> {
        None
    }

    pub fn size(&self) -> (u32, u32) {
        (0, 0)
    }

    pub fn id(&self) -> Option<u64> {
        None
    }

    pub fn set_region(&mut self, _region: Region) {}

    pub fn reattach(&mut self, _plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
        Err(Failure::new(FailureKind::NoDisplay, NO_DISPLAY))
    }

    pub fn detach(&mut self, _plugin: &mut dyn HostedPlugin) {}

    pub fn show(&mut self, _plugin: &mut dyn HostedPlugin, _activate: bool) {}

    pub fn hide(&mut self, _plugin: &mut dyn HostedPlugin) {}

    pub fn tick(&mut self, _plugin: &mut dyn HostedPlugin) -> bool {
        false
    }

    pub fn resize(
        &mut self,
        _plugin: &mut dyn HostedPlugin,
        _width: u32,
        _height: u32,
    ) -> Option<(u32, u32)> {
        None
    }

    pub fn close(self, plugin: &mut dyn HostedPlugin) {
        plugin.close_editor();
    }
}
