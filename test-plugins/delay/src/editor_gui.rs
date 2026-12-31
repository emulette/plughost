//! The CLAP GUI of the `editor` variant's editor, on every platform it has one: an embedded
//! editor of the platform's API (`editor::API`) and `editor::SIZE`. It claims to be resizable
//! but accepts only its own size, counting the sizes it accepted and refused; the `resizable`
//! variant takes any size and reports it, and on Windows and Linux the scale the host gives too, and
//! hints that it keeps `ASPECT` until it has `WIDEST`, when it hints that it only gets narrower. The
//! platform's file opens the editor's window in the host's.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use clack_extensions::gui::{
    AspectRatioStrategy, GuiConfiguration, GuiResizeHints, GuiSize, HostGui, PluginGuiImpl,
    Window as ParentWindow,
};
use clack_plugin::prelude::*;

use crate::clap::MainThread;
use crate::editor::{API, SIZE};
use crate::errors;
use crate::variant::{Variant, variant};

/// The ratio the `resizable` variant hints that it keeps.
const ASPECT: (u32, u32) = (4, 3);
/// The width from which it hints that it keeps its height instead.
const WIDEST: u32 = 400;

fn embedded(configuration: &GuiConfiguration) -> bool {
    configuration.api_type == API && !configuration.is_floating
}

impl PluginGuiImpl for MainThread<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        embedded(&configuration)
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration {
            api_type: API,
            is_floating: false,
        })
    }

    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if embedded(&configuration) {
            Ok(())
        } else {
            Err(PluginError::Message(errors::GUI_API))
        }
    }

    fn destroy(&self) {
        #[cfg(target_os = "linux")]
        self.unwatch_editor();
        self.editor().borrow_mut().take();
    }

    fn set_scale(&self, scale: f64) -> Result<(), PluginError> {
        if cfg!(not(target_os = "macos")) && variant() == Variant::Resizable {
            let scaled = |side: u32| (f64::from(side) * scale) as u32;
            *self
                .shared
                .set_size
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some((scaled(SIZE.width), scaled(SIZE.height)));
        }
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        let set = *self
            .shared
            .set_size
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(set.map_or(SIZE, |(width, height)| GuiSize { width, height }))
    }

    fn can_resize(&self) -> bool {
        true
    }

    fn get_resize_hints(&self) -> Option<GuiResizeHints> {
        if variant() != Variant::Resizable {
            return None;
        }
        let widest = self.get_size()?.width >= WIDEST;
        Some(GuiResizeHints {
            can_resize_horizontally: true,
            can_resize_vertically: !widest,
            strategy: match widest {
                true => AspectRatioStrategy::Disregard,
                false => AspectRatioStrategy::Preserve {
                    width: ASPECT.0,
                    height: ASPECT.1,
                },
            },
        })
    }

    fn set_size(&self, size: GuiSize) -> Result<(), PluginError> {
        let variant = variant();
        if variant == Variant::Resizable {
            *self
                .shared
                .set_size
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some((size.width, size.height));
            if let Some(gui) = self.host.get_extension::<HostGui>() {
                gui.resize_hints_changed(&self.host);
            }
        }
        if size == SIZE || variant == Variant::Resizable {
            self.shared.accepted_sizes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        } else {
            self.shared.refused_sizes.fetch_add(1, Ordering::Relaxed);
            Err(PluginError::Message(errors::GUI_API))
        }
    }

    fn set_parent(&self, window: ParentWindow) -> Result<(), PluginError> {
        let editor = self.open_editor(window)?;
        *self.editor().borrow_mut() = Some(editor);
        Ok(())
    }

    fn set_transient(&self, _window: ParentWindow) -> Result<(), PluginError> {
        Ok(())
    }

    fn show(&self) -> Result<(), PluginError> {
        Ok(())
    }

    fn hide(&self) -> Result<(), PluginError> {
        Ok(())
    }
}
