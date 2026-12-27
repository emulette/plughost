# plughost-formats

In-process VST3, Audio Unit, and CLAP hosting for [plughost](https://crates.io/crates/plughost).
The `vst3`, `au` (macOS only), and `clap` features are enabled by default.

This crate runs plugin code in the caller's process: a crashing or hanging plugin takes the
caller with it, and the caller owns native lifecycle calls and the OS event loop on the
appropriate thread. `plughost-helper` uses it inside an isolated helper process. Plugins of every
format are used through the `HostedPlugin` and `BlockProcessor` traits.

Applications normally depend on [`plughost`](https://crates.io/crates/plughost), which isolates
each plugin chain in that helper process.

## Audio Units on macOS

Audio Unit generators (`augn`) appear as instruments. Prepare them with the audio input off.

For an effect that advertises only mono input and output but processes each channel independently,
call `.with_au_per_channel(true)` on the `AudioConfig` before `HostedPlugin::prepare_audio` or on
the effect's `SlotAudioConfig` in a chain. The main buses must have the same
multichannel layout and all other audio buses must be off. The unit can still refuse the format.

When rendering a chain, calling `.with_native_ramps(true)` on the `RenderSchedule` lets the unit interpolate
automatable continuous parameters marked `CanRamp`. Other parameters still receive a point for
each sample. Leave the option off for sample-by-sample automation on all parameters.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
