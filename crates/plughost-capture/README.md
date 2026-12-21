# plughost-capture

Reads the region of a display where a [plughost](https://crates.io/crates/plughost) remote
editor shows, with only its helper's windows: menus and dialogs of the helper come with it, and
other sessions' windows next to it do not. Frames go to the application, which encodes and sends
them to someone who is not in front of the machine. macOS only, with ScreenCaptureKit; on other
platforms the crate is empty.

It also reads one window alone, such as a local editor's, whose ID `Chain::editor_window` gives,
also while other windows cover it, through the display that holds most of the window: a part of
the window past that display's edges is black. `screenshot_window` takes one picture of such a
window, as RGBA pixels.

Run every capture in one process of the application. When processes with the same code signing
identifier capture at once and one of them ends its stream, the others' streams break and no new
capture starts until they end: when a new version of the application starts before the old one
ends, stop the old captures first.

The capturing application needs screen recording permission. The helper does not.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
