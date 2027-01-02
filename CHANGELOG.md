# Changelog

All notable changes to plughost are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Releases follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.2] - 2027-01-02

### Added

- `write_whole` writes a file beside its path and puts it there once complete, so a write that fails leaves the earlier file.
- `SpawnOptions::regular_app`: on macOS, the helper is a regular application while it shows an editor, with an icon in the Dock, so that an AI model's computer use finds the editor and can work it.
- `plughost scan --retry` loads the bundles again that scans skip for failing or not responding, waiting for you to answer a dialog a plugin shows.

### Changed

- On macOS, the editors that `plughost edit`, `run` and `mcp` open have an icon in the Dock, which an AI model's computer use needs to work them; quitting it closes the editor as its window's close button does.
- The scan cache's schema is 8, so the first scan with an older cache loads every plugin again.
- `plughost run --watch`, reloads and `mcp`'s `open --copy` keep the copied bundles, and `mcp` the states it saves as the client leaves, in the user's cache folder, where they were in the folder for temporary files, from which many Linux systems run no code.
- On Linux, the timers and file descriptors that plugins register are served as they fall due or have something, not every 10 ms.
- On Linux, editor windows tell the window manager their process and answer its pings, so that it can offer to end a helper that hangs.
- On Linux, a helper that crashes leaves no core dump, so that the crash is reported at once and not as a timeout: set `PLUGHOST_CORE_DUMPS=1` in its environment to get one.

### Fixed

- On Linux and macOS, Ctrl+C, SIGTERM and SIGHUP end `plughost run` and `edit` as Enter does, with the state saved and held notes released, and `mcp` as the client leaving does, and a render they end, also one of `mcp`, leaves no partial file; a second Ctrl+C or SIGTERM ends the command at once.
- On Linux and macOS, `plughost run` and `edit` started with `&` go on in the background, where the terminal stopped them.
- On Linux, the `plughost` command goes on starting helpers after its executable was replaced or deleted, as by an update.
- On Linux and macOS, an application that ignores SIGCHLD learns that a helper ended, where its calls waited for seconds and `HelperMonitor` never told.
- On Linux, helpers start where `XDG_RUNTIME_DIR` names a directory that is missing or another user's, as after `su` or in a container.
- State files, presets, program data, chain definitions and the WAV files of `mcp`'s `listen` keep their earlier contents when a write fails partway, as on a full disk.
- On Linux, a plugin bridged by yabridge is scanned again once its Windows plugin is updated.
- A render whose output is a symbolic link replaces the file it leads to, where it replaced the link, and one into a device or a pipe, such as `/dev/null`, writes to it, where it failed.
- WAV files written before their length was known, as FFmpeg writes them to a pipe, are read to their end, where they were refused.
- On Linux and macOS, a scan no longer fails at its end when the folder of its cache cannot be synced.
- On Linux, `plughost screenshot` takes a picture on a display of 30 bits a pixel, where it failed.
- `plughost-device`, Linux with PipeWire: the time an output plays no longer moves by half a cycle when another program records the stream itself.
- `plughost-device`, Linux: opening an audio device that PipeWire serves while it runs without a session manager ends with `AudioError::NoDevice` after two seconds, where it never returned.
- `plughost-device`, Linux: a MIDI output that waits for its port to come back leaves no port behind at each try that fails.
- `plughost-device`, Linux: a MIDI input or output connects again to a port that left and came back within a quarter of a second, where it stayed silent.
- `plughost-device`, Linux: MIDI input is timed by the kernel's stamp of each message, where a note was late by as much as the thread that takes it.
- `plughost-device`, Linux: MIDI input takes the RPN, NRPN and 14-bit controller events that other programs send through the ALSA sequencer, as the control changes they stand for, where they were lost.
- `plughost-device`, Linux: the lists of MIDI ports leave out plughost's own connections, `plughost:plughost`.
- `plughost-device`, Linux: `MidiInput::open` fails with `Error::Connect` when the ALSA sequencer has no queue left, where it panicked.
- On Linux, `plughost run` and `mcp` no longer open every sound card to name the device they play on.
- On Linux, open editors follow the desktop's scale when it changes, where they kept the one they opened with.
- On Linux, the window of a CLAP editor lets the user drag it only to the sizes and the ratio that the plugin hints at.
- On Linux, editors that take part in the XEmbed protocol, as those of VSTGUI do, are told when their window becomes active and gets or loses the keyboard.
- On Linux, an X11 error of a plugin that draws with Xlib is reported as a diagnostic and no longer ends the helper.
- The timers of CLAP plugins and, on Linux, of VST3 plugins keep their pace when they are called late, where one of 16 ms was called every 20 ms.
- On Windows, the CLAP editor of a plugin that sizes itself as it attaches, as those built with baseview do, fills its window on a scaled display, where it drew in a part of it.
- A CLAP editor may ask for its size while it attaches, where the request was refused.
- On Linux, the editors of a VST3 plugin built with VSTGUI keep running when another slot with the plugin is added or removed, a state is restored or the plugin is loaded again, where they froze or their helper crashed.
- On Linux, a CLAP plugin named without a folder, as in `plughost render MySynth.clap`, loads from the current folder, where it was not found.
- On Linux, a VST3 plugin that asks whether the host tells editors their scale is told that it does.
- A program that a plugin starts no longer inherits the environment variable that marks plughost's helper, with which an application that is its own helper ran as one.

## [0.7.1] - 2026-12-28

### Changed

- `plughost state` names the purpose when the plugin saves no state of it, as in "the plugin saves no duplicate state".
- `plughost state --save` fails for a plugin that saves no state of the purpose, where it succeeded without writing the file.
- `plughost run` refuses `--input` with an instrument, as it does `--input-device`, where it ignored the file.
- The message of `Error::ProtocolVersion` says that the wire revision may be what differs, not only the plughost version.
- On macOS, a helper showing a remote editor uses less CPU, as it asks the window server for its windows only when something about them changed or every 50 ms.
- A scan with several `Scanner::jobs` writes the results that finish together to its cache at once, which shortens scans of many bundles.

### Fixed

- `plughost check` and `edit` take an effect without a main audio input or output, such as a VST3 `Fx|Generator`, where they failed.
- `plughost check` prepares a CLAP plugin that runs in realtime only for realtime, where every item that processes failed.
- `plughost check` reports `process` as `skipped` at a sample rate the plugin refuses, and checks the rest at 48 kHz or else the first rate it takes, where a refusal failed.
- A VST3 plugin that first adapts one bus to another's new layout, as a sidechain that follows a main bus made surround, prepares with the layouts asked for, where it was refused.
- A MIDI file with a later header chunk whose division gives -128 frames a second is refused, where reading it panicked in builds with overflow checks.
- The documentation of `ParameterFunction::PanY` gives its direction as VST3 defines it, from 0 at the front to 1 at the rear: swap front and back in an application that followed the old text.

## [0.7.0] - 2026-12-27

Upgrading from 0.6:

- Rebuild the application and its helper together. The helper handshake distinguishes this wire revision even when two development builds use the same crate version.
- Iterate over `Layout::ALL` or take a slice instead of naming its array length, which grows from 20 to 36.
- Expect a fresh scan the first time the scanner opens an older cache: the scan cache's schema is 7.
- Expect a preset to leave the project settings it does not hold as they are, since it now applies on top of the slot's project state rather than the plugin's defaults, where the plugin saves one: restore a project state of the defaults first to start from those.
- Expect a CLAP plugin to open its closed editor in the helper's own window with `gui.request_show`, which was refused; a helper in remote mode still opens none.
- Expect Audio Unit generators among the scan results as `PluginKind::Instrument`: leave out class IDs that begin with `6175676E` (`augn`) if you do not want them.
- Turn `RenderSchedule::with_native_ramps` off for an exact point at each sample on Audio Units too: it now also hands over the ramps of their continuous parameters marked `CanRamp`, which the unit interpolates.
- Compare `application` and `helper` of `Error::ProtocolVersion` with the wire revision they now end in, as in `0.7.0/2`.
- Handle the chords and scales a VST3 plugin outputs, which arrive as `EventData::Chord` and `EventData::Scale` and no longer count in the diagnostic for output events with no portable form.
- Expect `ParameterEvent::VoiceInfoChanged` from a CLAP slot and `ParameterEvent::ArticulationsChanged` from a VST3 slot beside the metadata, values and remote controls changes after the slot is prepared, reset or replaced.

### Added

- `run --json` adds `processing_quantum` and `device_latency`, and CLI and MCP playback reports separate `device_changes` from `device_errors`.
- `MidiOutput::release_notes` cancels queued messages and releases notes and hold pedals sent to the connected port.
- On macOS, `remote::Session::try_sender` reports writer startup failures before sending a command.
- Audio Unit generators, opt-in per-channel negotiation and native parameter ramps are supported for compatible Audio Units.
- Plugin contact links, factory preset attributes, wrapping and native Audio Unit parameter details are exposed through Rust and CLI JSON.
- Sixteen more layout choices include separate ITU 9.1.6 routing and fifth through seventh order ambisonics. Audio Units support 7.0.2 by speaker description.
- CLAP voice information, hovered parameter, project location, middle C octave and closed-editor show requests are available to the host.
- Live events, VST3 chord, scale and note articulation events, and CLAP wildcard targeting travel through the processing path.
- Transport carries system time and chord context. Plug-ins can request transport changes, and VST3 exposes articulation catalogs and invalidation.
- VST3 reports bus activation and title changes, grouped edits and progress, plus default-active and CV bus flags.
- Chain can read native VST3 and CLAP gain adjustment, observe CLAP mini curves and query the Audio Unit frequency response.
- Audio Units expose note starts and stops by ID, MIDI mapping and learning, instance names, icons, migration sources, automation translation and staged legacy state loading through `HostedPlugin` and `Chain`.
- `AudioBusInfo::output_mask` reports the latest VST3 silence flags or CLAP constant channels for each active output, including for a chain in a helper.
- `plughost state --purpose duplicate` and the MCP state tool transfer CLAP duplicate state, and the command uses the chosen purpose on load as well as save.
- `Chain::import_preset_file` and `export_preset_file` pass VST3 the preset file path, and file imports apply the preset after project state on a fresh instance, including for Audio Units.
- `plughost-device`: the `audio` feature, off by default, adds `plughost_device::audio`: a callback that gets the input and output of the same moment with their times and moves from one stream to another, blocks of one size on a device of any (`FixedQuantum`), and a device that tests drive (`VirtualDevice`).
- `plughost-device`: `audio::devices` lists the system's audio devices and `audio::StreamRequest` opens one through CoreAudio, WASAPI's shared mode, PipeWire (1.0 or newer) or ALSA, for its output, its input or both in one callback, also of two devices, whose clocks it brings together.
- `plughost-device`, macOS, Windows 11 and Linux with PipeWire: `audio::DeviceChoice::SystemSound` as a stream's input is what other programs play, without what the stream's own process does, and on macOS and Linux can mute them meanwhile; `audio::input_access` tells whether the system lets the process record.
- `plughost-device`: `frame_time` gives the time an output message is due with the audio of its frame.
- `plughost-thread`, a new crate: `Realtime::enter` gives the calling thread the system's realtime scheduling until the value drops, through the time-constraint policy on macOS, MMCSS on Windows, and `SCHED_FIFO` or rtkit on Linux.
- `plughost-for-asio`, a new crate: `devices` and `open` make ASIO drivers on Windows devices of `plughost-device`, whose `AudioError::Refused` holds a driver's reason; its build fetches Steinberg's ASIO SDK or uses the one `ASIO_SDK_DIR` names.
- `plughost-cli`: the feature `asio`, off by default, with which `devices` lists the ASIO drivers on Windows and `run` and the MCP server's `play` open them.
- `plughost devices` lists the audio devices and the MIDI ports, with `--json` too.
- `plughost run`: `--output-device` and `--input-device` choose the audio devices, and `--input-device system` plays what other programs play through the plugin on macOS, Windows 11 and Linux with PipeWire.
- `plughost run`: `--watch` reloads the plugin without a gap when a build has changed its bundle, and a line `r` on the standard input reloads it at any time.
- `plughost run --json`: `device_frames`, `output_device`, `input_device` and `reloads`.
- `plughost mcp`: `play` plays an open handle while the other tools work on it, with `playing`, `stop`, `reload`, which puts a new build in its place without a gap, `listen`, which measures and saves the last seconds that played, and `devices`; `open --copy` opens a copy of the bundle, which a build may then replace.

### Changed

- `Layout::ALL` includes 36 entries, with the existing 20 first, and `Layout::for_channels` can infer layouts for 11, 13, 15, 36, 49 and 64 channels.
- Audio Unit parameter listings prefer the short name the unit supplies for an eight-character display.
- The application and helper check the wire revision as well as the package version, so rebuild them together.
- `plughost run` follows the system's default output device when it changes, and opens a device again that changed its format, on every system; `run --json` gives the rate and sizes of the device as the run ended.
- `plughost run` applies a latency the plugin changes while it plays.
- `plughost run --midi-output` sends each event as the device plays the audio it comes with, no longer a quantum after the plugin output it.

### Fixed

- On macOS, opening an AUv2 editor whose view factory takes an untyped Audio Unit pointer no longer aborts a debug helper.
- Input from a second device drops the extra buffer of latency once a delayed stream catches up or restarts.
- A VST3 controller that accepts a host editing gesture and then rejects the factory program returns a state error.
- A host-assigned AU nickname survives state replacement and recovery of the same class in that slot.
- Applying a preset preserves project-only settings and edited program data when the plugin supports project state. A factory or user preset with new latency takes effect on the first processed block.
- A fixed device callback size remains the `run` report’s `quantum`, and the reopen deadline accounts for time spent in previous attempts.
- CLI and MCP reloads keep last-minute edits and bypass changes, reject stale builds and failed state captures, and refresh VST3 replacement metadata.
- Live playback releases MIDI notes on stop and device loss, and replay starts its source without stale notes.
- `Chain::parameter_details` rejects mismatched parameter IDs, invalid numeric data and out-of-range AU metadata returned by a helper.
- A failed macOS command writer start returns `RemoteChannel` and leaves the session available for retry.
- `FixedQuantum` spaces blocks from the first device callback and discards stale input and output across losses and stream restarts.
- Invalid AU MIDI status bytes are rejected before they can replace a working mapping table.
- Cancelling an MCP open releases the reserved session and its helper, and cancelling a pending screenshot leaves the previous image in place.
- CLAP releases targeting a note ID alone free the matching held-note reservation across slots.
- Bus, progress and playback requests from a successful prepare, reset or state restore survive parameter resynchronization.
- An Audio Unit can change the names of its buses while it plays, including when the AUv2 bridge cached the original names.
- VST3 output notes in the plugin's reserved ID range keep distinct IDs through their expressions and releases, including overlapping notes on the same key.
- `plughost run --watch` and MCP `play` with `watch` detect more builds that keep the same file size and modification time and wait for missing bytes indicated by a module's header.

## [0.6.2] - 2026-12-23

### Added

- Linux x86_64 (glibc): VST3 and CLAP plugins scan, render, play in realtime and open their editors in X11 windows, through XWayland on Wayland; `plughost-device` opens ALSA sequencer ports, and the `plughost` command runs there with every subcommand.

### Fixed

- CLAP: a value the user changes in the editor of a plugin built on DPF or clap-juce-extensions arrives as `ParameterEvent::Value`, where only its `BeginEdit` and `EndEdit` did.
- VST3: a state saved after a parameter changed while no audio is processed holds the change in plugins that ignore changes sent without audio, such as those built on DPF and the LSP plugins, and preparing the chain again keeps it.
- VST3: a parameter changed after a restored state or a new preparation, while no audio is processed, keeps its new value in plugins built on DPF, such as AIDA-X, where it went back to the old one.
- CLAP: a parameter changed while no audio is processed takes effect, and is in a state saved from the prepared plugin, in plugins that ignore `params.flush`, such as Odin2, where the change was lost.
- CLAP: parameter events carry the plugin's cookie, so that plugins built on older versions of clap-juce-extensions, such as Odin2, take automation, where they crashed.

## [0.6.1] - 2026-12-22

### Fixed

- A version 2 Audio Unit that takes MIDI 2.0 receives each event at its offset in the block, where it received it at twice that offset.
- VST3: a parameter changed while no audio is processed, as before an offline render, takes effect in plugins that ignore changes sent without audio, such as those built on DPF and the LSP plugins, where the change was lost.

## [0.6.0] - 2026-12-22

Upgrading from 0.5.2:

- Rebuild the helper with 0.6.0: it must be built from the same version as the application.
- Update `plughost-remote-sender` and `plughost-remote-receiver` together (wire protocol 2).

### Added

- `plughost::read_within` reads a file no further than a limit, such as the new `MAX_STATE_FILE_BYTES` for a file of `PluginState::to_bytes` or `MAX_PRESET_BYTES` for a preset file, and refuses a longer one with `io::ErrorKind::FileTooLarge`.

### Changed

- A helper must be built from the same plughost version as the application, patch releases included, and `Error::ProtocolVersion`'s `application` and `helper` are those versions as strings rather than protocol numbers; a helper of 0.5.1 or 0.5.2 fails the handshake with `Error::Protocol`, and an earlier one, which takes other arguments, ends before it and is reported as `Error::Crashed`.
- `render_wav`, and with it `plughost render` of an audio file, plays the transport at 120 quarter notes a minute in 4/4, as `render_files` does without a MIDI file, where the plugin got no transport.
- `plughost-remote-receiver`'s `idleEndsAt` is the time the sender last told, in `hello` and now in each `pong` (wire protocol 2), so other viewers' input and the management API's changes move it; update the sender and the receiver together.
- `plughost-remote-receiver` reads each server message by its `t` without checking it against the schema, as the sender of its release sends only messages its types hold, and leaves a kind it does not know; it no longer has `zod` as a peer dependency, which an application may drop.
- `plughost_formats::au::bundle_classes` is an `unsafe fn` with a `# Safety` section, as `vst3::Module::load` and `clap::Entry::load` are, since it loads the bundle's code: call it in an `unsafe` block that states why the bundle may run in the process.
- `plughost_remote_sender::SenderError::HttpClient` holds a `Box<dyn std::error::Error + Send + Sync>` rather than a `reqwest::Error`, so that the HTTP client's version is not part of the API: downcast it where you need the `reqwest::Error`.
- `plughost params`, `state`, `preset`, `analyze`, `render` and `screenshot`, and the MCP `open` tool, no longer bring the helper to the front as they open a plugin, so an agent's calls take no focus: a plugin that waits for an answer to a dialog, such as a license check, fails them, after 30 seconds without progress as a target and after 5 minutes in a chain definition or a render job, and `plughost edit` opens it for someone to answer.
- The MCP `edit` tool opens the editor in front without taking the keyboard focus.
- `ScanAction` is `#[non_exhaustive]`, as plughost's other public enums are: a `match` on it outside plughost needs a `_` arm.

### Fixed

- `plughost render` without `--json` fails with exit code 2 when it cannot write its report, as it does with `--json`, rather than ending as if it had passed.
- An Audio Unit that refuses the format of the output it renders into while its outputs are off reports the error it returned, as the failure's native code and source, as a refused layout or rate does.
- A CLAP plugin that offers audio port activation but refuses to activate a port it never deactivated, as Surge XT and others built on clap-helpers before 2025 do, prepares its buses, where it failed with `AudioConfiguration`.
- An Audio Unit whose project state holds a null, such as the `currentPreset` of units made from Apple's AUv3 sample code, saves its state without that entry, where saving failed.
- CLAP: tasks a plugin hands the host's thread pool in an offline render run with subnormal numbers flushed to zero, as the rest of its processing does.
- VST3: a parameter default outside 0 to 1 is clamped, and one that is not a number is `None`, where `parameter_details` failed.
- `plughost-remote-sender` sends viewers messages of up to 256 KiB, where one over 64 KiB, such as a menu of many presets, never arrived; a file panel lists the entries that fit, and `omitted` in the receiver's `PanelMessage` counts the rest.
- `plughost-remote-sender` refuses a viewer's offer with an error that names `SenderConfig::bind` where the Mac has no default network route, where the connection failed without one.

### Removed

- `plughost_formats::{vst3, clap, au}::Plugin::process` and `vst3::Plugin::parameter_value`, which did what `HostedPlugin::processor` with `BlockProcessor::process_audio_f32` or `process_audio_f64`, and `HostedPlugin::parameter_value`, do.
- `plughost_formats::Error::is_output_event_overflow`, deprecated since 0.4.0, which always returned `false`: count refused output events with `BlockProcessor::take_refused_events`.
- `plughost_formats::au::{to_preset, from_preset, inspect_preset}`: use `plughost_formats::preset::encode` and `decode` with `PluginFormat::AudioUnit`, which do the same.
- `plughost check` is a smoke test of `load`, `process`, `latency`, `state`, `state file`, `editor` (opened and closed) and `compare`: the `rate changes`, `corrupt state`, `reset`, `determinism`, `host bypass`, `bypass persistence`, `block sizes`, `block automation`, `process status`, `output` and `parameters` items and the editor's size steps are gone, so a reader of the report that looks for them finds none, and `--strict` fails only on `compare` warnings.
- The MCP `open` tool no longer takes `--slot`, which it ignored, since it keeps the whole chain open: leave it out.
- `plughost_remote_sender::SenderError::Random`: a sender no longer makes a key when it is made, so it never fails for want of random bytes there.
- `plughost-remote-receiver`'s `RemoteSession.acted()` and `countsAsAction`, which kept `idleEndsAt` from the viewer's own count: drop the calls.
- `plughost-remote-receiver`'s `ServerMessageSchema` and `ViewerMessageSchema`: validate against `plughost-remote-receiver/schema/remote-viewer.json` with a JSON Schema validator of your own where you need it.

## [0.5.2] - 2026-12-21

Upgrading from 0.5.1:

- Rebuild the helper (protocol 62).

### Added

- MIDI 2.0: `EventData::Ump` carries a Universal MIDI Packet of 32 to 128 bits, MIDI 1.0 and MIDI 2.0 channel voice messages, system exclusive data, mixed data sets and flex data among them, on any of the 16 groups. `EventPortInfo::ump` tells the ports that take packets as they are. Elsewhere a packet of group 0 is translated as the MIDI 2.0 specification does, its per-note messages into note events and note expressions where a port takes them, a note on of velocity 0, which MIDI 2.0 keeps a note on, and other note ons quieter than MIDI 1.0's velocity 1 at that velocity, which plugins that read 7 bits still take as a note on; data increment and decrement stay control changes, as common translators leave them; a note ledger releases the notes packets hold on every group.
- `EventData::NoteParameter` changes a parameter for the notes it addresses, by a note's ID or by channel and key, as a value or a modulation: CLAP's per-note automation and modulation. `ParameterFlags::note_automation` and `note_modulation` tell how a parameter takes them (`NoteScope`), and `ParameterInfo::note_change_value` validates one. A parameter that does not take a change addressed that way, as no parameter of a VST3 plugin or an Audio Unit does, refuses it as `InputError::NotPerNote`.
- CLAP: the host takes the MIDI 2.0 note dialect. A port that takes it gets packets as they are (`EventPortInfo::ump`), and MIDI 1.0 messages, system exclusive data, notes and expressions it takes in no other form translated to MIDI 2.0, notes keeping 16 bits of velocity; a plugin's MIDI 2.0 output becomes `EventData::Ump`. A note parameter reaches a CLAP plugin as `CLAP_EVENT_PARAM_VALUE` or `CLAP_EVENT_PARAM_MOD` for the notes it addresses, and `plughost params` lists the note scopes among the flags (`automatable-per-note-id`, `modulatable-per-key` and so on). Packets a port takes in no form are counted in a warning diagnostic.
- VST3: packets of group 0 reach a plugin, which has no packets, as note events and note expressions (per-note pitch bend as tuning, each note on with an ID of its own so its expressions reach it), and a MIDI 2.0 controller, pitch bend or channel pressure its MIDI mapping assigns as its parameter's change at the full 32 bits of its value. Registered and assignable controllers (RPN, NRPN) reach the parameters a VST 3.8 controller assigns them through `IMidiMapping2`, and other plugins as their MIDI 1.0 controllers; the MIDI 1.0 controllers `IMidiMapping2` assigns are read there, and `IMidiMapping` where it lists none. MPE reads no packet: MIDI 2.0 addresses each note itself. A VST3 plugin's event ports report `ump` as unsupported, and it refuses note parameters as `InputError::NotPerNote`.
- Audio Units: a unit that takes MIDI 2.0 is asked for MIDI 2.0 output, and takes every event as a MIDI 2.0 event list, packets of every group as they are and other events translated as for CLAP, and its MIDI 2.0 event list output becomes `EventData::Ump`, each packet at the sample offset its time stamp gives within the block, as Apple's version 2 bridge gives it; its event ports report `ump` as supported. Other units take what a packet of group 0 translates to in MIDI 1.0, and packets with no such form are counted in a warning diagnostic. Audio Units refuse note parameters as `InputError::NotPerNote`.
- Render jobs of schema 2 (`RENDER_JOB_SCHEMA`) play `input_events`, timed at a sample or a beat as automation points are: notes, chokes, note expressions, MIDI 1.0 messages, system exclusive messages, Universal MIDI Packets and note parameters, each on an event input port, after the MIDI file's messages at the same time, and the render lasts until the last of them. `RenderJob::input_events` holds them (`InputEvent`), and `FileInputs::events` plays events in `render_files`. A job of schema 1 is read as before.
- An events file holds a Universal MIDI Packet of group 0 as the MIDI 1.0 messages it translates to, four controller changes for a registered controller among them. `WavRendered::events_left_out` counts the output events an events file left out, having no form a Standard MIDI File holds, and `plughost render` reports them as `events_left_out`.

### Changed

- `render_files`, `render_midi` and their `_with_events` forms, and with them `plughost render` and render jobs, refuse a message or input event on an event input port the chain does not have as `InputError::EventPort` before anything renders, where they failed as the render reached it.
- A CLAP plugin's MIDI 2.0 output is delivered, where the warning for output events with no portable form counted it; that warning now counts only its utility and stream messages, and says so.

## [0.5.1] - 2026-12-20

Upgrading from 0.5.0:

- Rebuild the helper (protocol 61). A helper of an earlier version, which takes other arguments, ends before it greets the application, so it is reported as `Error::Crashed`, not `Error::ProtocolVersion`.

### Changed

- `plughost-formats` depends on `libloading` (Windows) only with the `vst3` feature, and on `objc2-core-foundation` (macOS) only with `vst3` or `au`, where every Windows or macOS build did. The `clap` feature still brings both in through `clack-host`.

### Fixed

- A CLAP plugin's mono or stereo audio port that leaves its type unset, as CLAP allows for a port that carries any audio, has the layout its channel count gives, where it had none and preparing it with a layout failed, including in `plughost check`, `render` and `run`.
- A CLAP plugin that refuses to deactivate an audio port that a bus preparation leaves out, as CLAP allows, keeps that port active and gets silence on it, and its output is discarded, as for a plugin without port activation; the bus is reported inactive and an `Info` diagnostic says so. The preparation failed as a refused bus configuration.
- `plughost run` resynchronizes the realtime endpoint as soon as the endpoint asks for it, where it played silence until its next check, up to a second later.
- The realtime endpoint of a chain prepared at a sample rate so low that its latency outlasts a `Duration` starts, where the application and the helper panicked.
- `plughost run` refuses a `--quantum` of 0 or above 8192 frames as a usage error, where a device that gave no range of sizes took any: one longer than a second at the device's rate panicked the audio callback of an instrument played without a MIDI input, and a huge one reserved buffers until the command ended.
- Counts a helper writes to shared memory that add past their largest value stay there, and so does `RealtimeStatus::dropped_events`, and so does a bundle's failure count in the scan cache, where a build with overflow checks panicked, in the audio callback among other places, and a release build wrapped them, which let an excluded bundle load again. A realtime ring whose generations would wrap is refused.
- The remote sender's `IceServer` leaves its TURN credential out of its `Debug`, and so does `IceProvider::Static`, as the provider's documentation says.
- A remote sender whose shared-secret TURN provider is `valid` for as long as a `Duration` holds gives credentials, where each token's request panicked.
- `Chain::insert_slot`, `replace_slot`, `remove_slot` and `move_slot` fail with `Error::Protocol` when the helper answers with another number of plugins than the slots the change leaves, where the chain took that list and `Chain::plugins` no longer matched its slots.
- A version 2 Audio Unit that reports the size of its Cocoa view information as other than whole pointers, or as naming more than 16 view classes, is asked for as much as the host's buffer holds, where an uneven size let it write past the buffer and a large one made the host allocate as much as it reported.
- On Windows, a bundle folder with binaries only in other architectures' folders, such as `Contents/arm64-win`, is `ScanOutcome::UnsupportedArchitecture` (`unsupported_architecture` in `plughost scan --json`), where it was `ScanOutcome::InvalidBundle`. One with no readable binary there stays `InvalidBundle`.
- `plughost check` leaves out of its broken-state item an Audio Unit state whose property list nests more than 128 arrays and dictionaries, or holds more than 1,048,576 values or 128 MiB of data and strings, counting each shared object every time it is referred to. A deep enough state overflowed the stack and ended the command, and a small binary property list that shares its objects could take minutes and gigabytes to read.

### Security

- The realtime endpoint's dry fallback and the remote sender's preview hold the delay line the plugins' reported latency asks for to `MAX_ALIGNMENT_BYTES`, as the chain's own delays are held, where a plugin that reported a very long latency made the application allocate until it ended. `Chain::realtime_endpoint` refuses a dry fallback whose line does not fit with `InputError::RealtimeDry`; a latency announced later that the line cannot grow to makes the fallback silent, and the preview delays its bypassed sound by less.
- A message from the helper whose sequences would take more than 256 MiB once decoded is refused with `Error::Protocol`, as a message longer than 256 MiB is, where a helper whose memory a plugin corrupted could send a message of a few hundred megabytes that made the application allocate many gigabytes. The helper holds the application's requests to the same bound.
- `ChainDefinition::parse` and `read` and `RenderJob::parse` and `read`, and so every `plughost` command that takes a chain definition or a render job, refuse text that nests a value inside more than 63 arrays and objects as a syntax error, where a deeply nested file overflowed the stack and ended the process.
- State files are read no further than the longest state, a little over twice `MAX_STATE_BYTES`, where a chain definition's state file, or the one `plughost run`, `check`, `edit`, `params`, `render`, `screenshot` or `state` takes, was read whole before its size was checked, so that a file that never ends, such as a device, used up the application's memory. A longer one is `DefinitionError::StateFile` in a definition. Definition and job files are read no further than 1 GiB, MIDI files no further than 64 MiB, the files `plughost preset --import` and `--load-program` take no further than `MAX_PRESET_BYTES` and `MAX_STATE_BYTES`, the scan cache no further than 256 MiB, as a malformed one, and a bundle's `moduleinfo.json` no further than 16 MiB, as one that does not parse.
- On macOS, the socket the helper connects to is in a directory of its own that only the user opens, where it was in `/tmp` with the permissions the application's umask gave, so that with a loose umask another user of the machine could connect first. The helper reads the token it greets the application with on its standard input, where it was an argument that other users could list. On Windows, the helper's named pipe opens only for the default owner of the application's token, which is the user who started the application or, when it runs elevated, usually the Administrators group, where other users could open it to read and so keep the helper from starting.

## [0.5.0] - 2026-12-16

Upgrading from 0.4:

- Rebuild the helper (protocol 60).
- Change code that names the length of `Layout::ALL`, which has 20 layouts where it had 18.
- Have a `Process` implementation that takes automation refuse the modulations it does not take, as `ParameterInfo::change_value` does: a render schedule gives it those too.

### Added

- `Chain::parameter_for_function` finds the parameter a VST3 plugin names for a function with `IParameterFunctionName`, such as `ParameterFunction::LowLatencyMode`, `ParameterFunction::DryWetMix` or `ParameterFunction::PanX`, and answers `None` for a plugin that names none and for other formats.
- `Chain::remote_control_pages` reads a CLAP plugin's `remote-controls` pages: each page's section, ID and name, the parameters of its eight controls, and whether it belongs to the preset, as a `RemoteControlPage` of up to `REMOTE_CONTROLS_PER_PAGE` controls. A chain reads at most `MAX_REMOTE_CONTROL_PAGES` of a plugin's pages and leaves out the rest. `ParameterEvent::RemoteControlsChanged` is recorded when the plugin changes them, and when a chain resets a slot or replaces its instance. `HostedPlugin::parameter_for_function` and `HostedPlugin::remote_control_pages` answer the two for a plugin hosted in process. `plughost params` lists each parameter's `functions` and the plugin's `remote_controls`.
- `Chain::set_track_info` tells the chain's plugins the track they play on, a `TrackInfo` of a name, a `TrackColor` and a `TrackKind` (track, return, bus or master): CLAP plugins through `track-info`, VST3 plugins its name and color through `IInfoListener`, and Audio Units its name as their context name. Plugins a slot change or `Chain::recover` loads later are told it too, and a chain never told one tells its plugins nothing. A name with NUL or over `TRACK_NAME_BYTES` is `InputError::TrackName`. `HostedPlugin::set_track_info` tells a plugin hosted in process. `plughost render` and `plughost run` take `--track`, `--track-color` and `--track-kind`.
- `Chain::set_render_quality` gives the chain's Audio Units a render quality from 0 to `MAX_RENDER_QUALITY` (127), which a unit may trade against CPU, as `kAudioUnitProperty_RenderQuality`. Units a slot change or `Chain::recover` loads later get it too, and a chain never given one leaves each unit its own default. A higher quality is `InputError::RenderQuality`. `HostedPlugin::set_render_quality` gives it to a plugin hosted in process; VST3 and CLAP plugins have no render quality. `plughost render --render-quality` gives it to the plugins of a render or a render job.
- `RealtimeStatus::latency_changed` and `RealtimeStatus::restart_required` tell the application, without a call to the helper, that a plugin changed its latency while the realtime endpoint runs, which the endpoint does not apply on its own: a VST3 plugin or an Audio Unit that reported a new latency, which `Chain::resync_realtime` applies, and a plugin that asked to be prepared again, as a CLAP plugin does for a new latency, which `Chain::reprepare_slot` does. Each holds for the output last played and clears when a generation starts.
- CLAP plugins can hand the host tasks from their `process` call through `thread-pool`. Offline, the host runs them on the processing thread and worker threads beside it, at most one thread per core, and returns once they all ran; in realtime, and outside `process`, it refuses them, and the plugin runs them itself, as CLAP has it do.
- `PluginInfo::replaces` lists the classes a VST3 class replaces, as its module info's `Compatibility` gives them, or for a module without module info its factory's compatibility class (`IPluginCompatibility`), naming earlier VST3 classes and VST2 plugins by their VST3 class IDs; `Catalog::replacement` finds the class that replaces an old ID, and `Chain::compatible_parameter` gives the parameter that takes the place of an old one through `IRemapParamID`, or `None`, as it does for CLAP plugins and Audio Units. `HostedPlugin::compatible_parameter` does the same for a plugin hosted in process, and `vst3::Module::compatibility` gives a module's compatibility JSON. The CLI's classes have a `replaces` field of class IDs, and `plughost params --compatible <class ID>:<parameter ID>` finds the parameter that takes the place of a replaced class's, in `compatible`, as the MCP `params` tool does with `compatible`.
- `plughost check --compare <target>` compares the checked class with another build of the plugin, as a rule in another format, in a `compare` item for each target: both render the same second of tones, or for an instrument the same note, from their default state with the compared class taking the values of the parameters with the same titles, or from the state files `--compare-state` gives. It warns when they take or give different audio, when their latencies differ, or when their outputs, with the latency removed, differ by more than 2^-12 of the peak. Each target to compare with must hold one class, and the checked target too, chosen with `--class` where it has more. The items come in the order of the `--compare` options.
- `plughost check` has a `rate changes` item: the plugin is prepared at 48, then 96, then 44.1 kHz with no reset between, and processes a quarter second of tones, or of a note, at each, as a chain prepares it again: a CLAP plugin, or one that saves no state, on the same instance, and other plugins on a fresh instance restored from the state before. It fails on NaN or infinite output, and warns when the latency or tail the plugin reports at a rate it changed to is not what a fresh instance reports at that rate.
- `Layout::Surround716` (7.1.6: L R C LFE Ls Rs Lss Rss Ltf Rtf Ltr Rtr Ltm Rtm) and `Layout::Surround702` (7.0.2: L R C Ls Rs Lss Rss Ltm Rtm), for VST3 (`k71_6`, `k70_2`) and CLAP surround, and 7.1.6 for Audio Units as `kAudioChannelLayoutTag_Logic_Atmos_7_1_6`. Audio Units refuse 7.0.2, which Core Audio has no layout tag for. They are last in `Layout::ALL`, so `Layout::for_channels(9)` is still `Ambisonics2`, and `Layout::for_channels(14)` is `Surround716`, which `plughost render` takes for a 14-channel file without `--layout`. `--layout` takes `surround716` and `surround702`, and `plughost-remote-receiver`'s `LayoutName` names them.
- `ParameterChange::modulation` modulates a CLAP plugin's parameter from a sample offset, sent as `CLAP_EVENT_PARAM_MOD` for every note, in block automation, render schedules and realtime automation alike: the amount, in normalized units from -1 to 1, moves the parameter by that much of its range until the next modulation, while its value stays as it is. `ParameterFlags::modulatable` says which parameters take it (`CLAP_PARAM_IS_MODULATABLE`), and `plughost params` lists it among the flags. A parameter that does not take it, as no parameter of a VST3 plugin or an Audio Unit does, refuses it as `InputError::NotModulatable`. `ParameterInfo::change_value` validates a change of either kind. A modulation may fall inside a ramp of its parameter. A render job's automation point with `modulation`, an amount, in place of `value` is a modulation, which `plughost render --job` renders: the constructor `AutomationPoint::modulation` makes one, and the field `AutomationPoint::modulation` says which a point is.
- `StatePurpose::DefaultPreset` and `StatePurpose::TrackPreset` save and restore a VST3 plugin's state marked with the `kDefault` or the `kTrackPreset` state type: a state the application keeps as the plugin's default, and a plugin's part of a track preset. CLAP plugins and Audio Units, which have no such state, refuse them as unsupported.
- `Chain::program_data` saves the data of one of a VST3 plugin's factory programs, as `Chain::factory_presets` names it, through `IProgramListData`, and `Chain::set_program_data` replaces it. VST3 allows this only on an instance that is not prepared, so the helper does both on a fresh instance restored from the slot's project state, which replaces the active one after a change as a restored state does. The data reaches the sound when the plugin applies it at once to the program it has selected, as a plugin may, or through a state saved after it; `Chain::select_factory_preset` loads an instance with the plugin's own programs. Plugins without it, as CLAP plugins and Audio Units are, refuse both as unsupported, and a program the plugin does not list is invalid input. `HostedPlugin::program_data` and `HostedPlugin::set_program_data` do the same for a plugin hosted in process before it is prepared. `plughost preset --program <name>` saves the program's data to the `--save-program` file and replaces it with the `--load-program` file's, as the MCP `preset` tool does with `program`, `save_program` and `load_program`.
- `RenderSchedule::with_native_ramps` gives a render's ramps to the processor as segments, one per block, from the ramp's exact value at the block's first sample it covers to the exact value at its last, where a ramp otherwise goes as a point at each sample. A segment takes the room of two events in a block's budget, so many ramps at once no longer cut blocks short. A `Process` implementation chooses the ramps it takes with `Process::take_ramps` and gets each block's segments beside its points, as `BlockAutomation`, in `Process::process_ramped`, through which a render now passes every block; the defaults take none and refuse segments. A `Chain` takes the ramps of its VST3 plugins' automatable continuous parameters and sends each segment as the two ends in the parameter's queue, between which a VST3 plugin moves the value, as it does in hosts that send ramps; ramps of other parameters, of CLAP plugins and of Audio Units still go as points. It is off by default because a plugin interpolates in its own way, so the output need not equal the points' sample for sample.
- `Chain::user_presets` lists the user presets an Audio Unit that supports them keeps itself (`userPresets`), each a `UserPreset` of its negative number and its name, and `Chain::select_user_preset` selects one by its number on a fresh instance, as `Chain::select_factory_preset` does. Other plugins list none and refuse a selection as unsupported; a number the unit does not list is invalid input. Saving and deleting them is left out: `Chain::export_preset` and `Chain::import_preset`, with the `.aupreset` files of `standard_preset_directories`, cover saving and loading presets instead. `HostedPlugin::user_presets` and `HostedPlugin::select_user_preset` do the same for a plugin hosted in process. `plughost preset` lists a plugin's `user` presets and selects one by name with `--user`, as the MCP `preset` tool does with `user`.

### Changed

- `Layout::ALL` has 20 layouts, ending with `Layout::Surround716` and `Layout::Surround702`.
- A `Process` implementation that takes automation gets the modulations of a render schedule too, and should refuse those it does not take.
- The scan cache's schema is 6: classes now keep the classes they replace, so the next scan loads each bundle once again.
- `plughost check`'s `parameters` and `state` items pass a continuous parameter that reads back within half a step of 7 bits (1/254) of the value written, where they required 1e-3: a plugin may keep values on a grid as coarse as a MIDI controller's 128 values. `state file` allows two instances' parameters to differ by 1e-6, the rounding of values kept in `f32` through a save and a restore, where it allowed 1e-3, and still passes when only the output is the same.

### Fixed

- `plughost check`'s `state (project)` and `state (preset)` items edit each parameter a user could edit in turn until the state restores one, where they gave up after five: a plugin whose state keeps only later parameters failed.
- `plughost check`'s `reset` item measures a plugin's idle output on a fresh instance, where a CLAP plugin kept the instance earlier items had played: sound left from them counted as idle output, so a reset that keeps audio could pass.
- The documentation link of `plughost-remote-sender` leads to its README: docs.rs cannot build the crate for macOS, because `ring` compiles C for the target there.

## [0.4.2] - 2026-12-15

### Added

- `Chain::parameter_value` and `HostedPlugin::parameter_value` read one parameter's current normalized value without reading the others.

### Changed

- Helper protocol 59.
- A CLAP plugin that returned `CLAP_PROCESS_SLEEP` may move its output by up to -96 dBFS, the level rendering counts as silence, before a CLAP processor reports a `DiagnosticSeverity::PluginMisbehaving` diagnostic and `plughost check`'s `process status` item fails, where -120 dBFS did: a plugin sleeps once its tail falls below its own threshold of silence and, processed again, may play on below it.
- `plughost check`'s item names are values of its JSON report: a release may add, remove or rename an item within schema 2 and says so in the changelog, where removing or renaming one took a new schema.
- `plughost check`'s `editor` item warns of an editor that reports another size than it took for the tiny and huge sizes it asks for, where it failed: hosts ask for sizes near those an editor takes.
- `plughost check`'s `determinism` item renders 48,017 frames, where it rendered 48,000: an LFO that reset leaves running at a whole number of Hz came back to its phase after a second, so a plugin without latency rendered the same twice.
- `plughost check`'s `output` item warns of output after the reported tail that is louder than 60 dB below the output's peak, where a tail measured as a reverb's RT60 ends, and louder than -96 dBFS, where it warned above -80 dBFS: a reverb that reports its RT60 rings on above -80 dBFS after a louder input.
- `plughost check`'s `block sizes` and `block automation` items warn when the outputs differ from blocks of 1024 by more than 2^-12 (-72 dB) of their peak, where they warned above 1e-6 (-120 dBFS) as `host bypass` does: a recursive path amplifies a rounding that differs at a block boundary.

### Fixed

- `plughost check`'s `parameters` item writes every automatable parameter, where it stopped after 32, and reads a stepped one back by its text on a step whose text differs from its current value's: a plugin that reads a step past its last choice as the last, such as a plugframe slotted choice, passes, and one that ignores the write fails even when it already showed the last choice.

## [0.4.1] - 2026-12-14

### Added

- `plughost check` has a `process status` item, for CLAP plugins: it fails when a plugin changes its output by more than -120 dBFS after returning `CLAP_PROCESS_SLEEP` in a block with no events and its input as it was, when nothing woke it between blocks (a flush that delivered edits, or its own request to be processed or flushed), or returns `CLAP_PROCESS_TAIL` without the tail extension. A CLAP processor reports such blocks as `DiagnosticSeverity::PluginMisbehaving` diagnostics, and processes on as before.
- `ExpressionKind::Custom` is a VST3 plugin's own note expression, by its type ID, at 0 to 1 across the range the plugin gives it. Other formats drop it.
- `plughost check` has a `bypass persistence` item: it turns the plugin's own bypass on, saves its state and restores it into a new instance, and fails when that instance is not bypassed, as the VST3 validator's bypass persistence test fails a plugin whose restored state is not. It runs on instruments and effects alike, and is skipped for a plugin without a bypass of its own, for one that saves no project state, and for Audio Units, whose state does not hold their bypass.
- `ParameterEvent::TailChanged`, recorded when a CLAP plugin calls `tail.changed` or a version 2 Audio Unit announces `kAudioUnitProperty_TailTime`. A queue keeps it through a flood of values as it keeps a latency change.
- A version 2 Audio Unit that announces `kAudioUnitProperty_PresentPreset`, as `AUBase` does when its state is restored, records `ParameterEvent::ValuesChanged`.
- `EventData::Choke` ends the notes it addresses at once, without their release: a CLAP note port that takes CLAP notes gets it as a note choke, a VST3 plugin as a note off of release velocity 0 for the note's ID or key, and MIDI ports and Audio Units as a MIDI note off of velocity 0. A CLAP plugin's output choke arrives as one, where it was counted as unconvertible and dropped before; where events are matched by kind, match it as a note off.

### Changed

- Helper protocol 58.
- The crates and the `plughost-remote-receiver` npm package name [plugaudio.org](https://plugaudio.org), the guide to plugframe and plughost, as their homepage.
- A CLAP slot prepared again, by `Chain::reprepare_slot` or as a prepared chain is prepared again (`Chain::reprepare`, `Chain::prepare_audio`), is deactivated and activated again rather than replaced by a fresh instance restored from its state, as CLAP restarts a plugin and other CLAP hosts do, so a latency it measured while processing applies and it keeps what it holds outside its state. Where an application relied on the fresh instance to drop that, restore a state instead. One that does not activate again is replaced by a fresh instance restored from the state it had. A failed preparation of a prepared chain activates such an instance again as it was, with its state and without the audio it was still processing, and leaves the chain unprepared when it does not come back with the buses, event ports and latency it had. `Chain::reprepare_slot` of a CLAP slot fails with `FailureKind::RestartRequired`, the chain left as it was, while another slot asks for a restart or no longer has its planned latency. While the realtime endpoint runs, the slot is silent until it is active again. A CLAP plugin that asks for a restart from each activation, or rescans its ports in a way that needs one, fails preparation with `FailureKind::Configuration` after ten activations.
- `Layout::channels` is a `const fn`.
- The `realtime-audit` feature of `plughost-helper` no longer installs a global allocator in the library, so a binary with its own allocator links with it on; the helper executable installs `plughost_core::audit::Allocator` itself, which a helper of your own built with the feature must now do to count allocations.

### Fixed

- `plughost run --input` refuses a WAV file with no audio before playing, instead of panicking in the audio callback.
- A CLAP plugin that has registered as many timers as there are timer IDs gets its next registration refused, instead of panicking the helper or reusing the invalid ID.
- A CLAP plugin that logs more than a diagnostic batch holds no longer crowds out the host's own counts of the output events it could not convert and the system messages its note ports dropped.
- With MPE on, a CLAP note input that takes CLAP notes and not MIDI with MPE gets the notes of an MPE zone's member channels with note IDs, and their pitch bend, CC74 and channel pressure as tuning, brightness and pressure expressions by the rules VST3 plugins get them by, where it dropped them before.
- With MPE on, a VST3 plugin that maps a gesture to a note expression of its own gets it as that expression, across the range it gives the expression, where the gesture went on as MIDI before; after the plugin reports changed note expressions (`kNoteExpressionChanged`), the mapping and ranges are read again.
- A version 2 Audio Unit's state is restored through `kAudioUnitProperty_ClassInfo` (`kAudioUnitProperty_ClassInfoFromDocument` for a project, when the unit takes it), so a state the unit refuses, such as another unit's, fails with `FailureKind::State` instead of passing for restored: `Chain::restore_state` fails and leaves the slot as it was, and the same holds where a state is loaded into a new slot. A unit that refuses a state only until it is initialized takes it as it is prepared, and a refusal then fails that preparation with `FailureKind::State`; the next preparation goes on without the state. A version 3 unit still cannot report a refusal: `AUAudioUnit`'s state setters give no result.
- A version 2 Audio Unit instrument that has `kAudioUnitProperty_BypassEffect` has a native bypass, as other hosts give it, where plughost reported bypass unsupported for every unit but effects.
- Opening the editor of a version 2 Audio Unit that has neither a Cocoa view nor `kAudioUnitProperty_RequestViewController` fails at once with `FailureKind::Unsupported`, instead of waiting for a view controller the unit does not give.
- `plughost check` checks an Audio Unit MIDI processor (`aumi`) with no audio input and at most one output, and any MIDI effect like it, by the events it outputs, as it checks a MIDI effect without audio buses, instead of failing its items for want of a main input.
- A restart a CLAP plugin asks for between blocks, as from its editor, reaches `Chain::take_changes` and `HostedPlugin::poll_timing` at once, rather than only when a block fails with `FailureKind::RestartRequired`.
- `plughost-remote-receiver` leaves a phone keyboard's Backspace, which comes without a key code, to the keyboard's text while text typed there is left, as it does a Backspace with a code, so a keyboard that joins a letter to the one before it types the syllable; with no typed text it goes as the key, where it always went as the key.
- `plughost-remote-receiver` sends Caps Lock, bit 16 of an input's modifiers, while it is on, as the `control` channel's messages define it, where the plugin never heard it.

## [0.4.0] - 2026-12-13

Upgrading from 0.3:

- Rebuild the helper (protocol 57).
- Expect a VST3 plugin's tail, and an Audio Unit v3's latency and tail, changed while a realtime endpoint runs to reach `Chain::take_changes` when the chain next reads the timing (as it prepares, resets, loads a state or starts a render) rather than within 100 ms: nothing reads timing at a cadence any more. Call `HostedPlugin::poll_timing` for what a version 2 Audio Unit announced; it answers `None` for every other plugin.
- Expect a bundle whose scan stops responding (`ScanOutcome::TimedOut`) to be held at once rather than excluded after two scans, and look for `BundleScan::held`: later scans give its cached outcome without loading it until it changes, or `Scanner::retry` or `Scanner::inspect` scans it. The scan cache is rebuilt once, so bundles excluded before are scanned again.
- Expect note offs and pedal releases at offset 0 of the first block after `Chain::reset` and of the first output after `Chain::resync_realtime`.
- Expect a slot under host bypass to pass on its input events, late by its latency, instead of its plugin's output events.
- Expect a render of a chain without audio outputs to render the reported tail under `TailPolicy::UntilSilence`, and a render's output events to end with releases of the notes and pedals still held.
- Expect output events aligned with the output audio. A chain's output events and a chosen slot's (`RoutedChainConfig::event_output_slots`) now wait for the latency of the audio path after the slot that sent them, in blocks and in the realtime endpoint, and `render`, `render_stream`, `RenderSession` and the MIDI files `plughost::file` writes take the latency off them as off the audio. Where an application needs the time a slot produced an event at, add the latency of the audio path up to and including that slot to the offset. The chain's input events routed to a later slot wait for the latency before it, as its external audio does.
- Pass a `PresetQueryOptions` to `preset_providers` and `discover_presets` in place of the host identity and timeout, after the bundle and, for `discover_presets`, the target: `PresetQueryOptions::default().with_host(host.clone()).with_timeout(timeout)`.
- Read `plughost render --json` and `plughost run --json` as schema 2, and expect the `--json` output of `render`, `run`, `scan`, `list` and `params` to keep to its schema: within it, a release only adds fields and values, which readers ignore when they do not know them. The same rule now holds for `check`'s schema 2, whose report may gain statuses as well as items and kinds.
- Expect blocks whose plugins produce more events than a block holds to complete with those events refused, and look for the warning in `Chain::take_diagnostics` or `RealtimeStatus::dropped_events`, where such a block used to fail and processing waited for `Chain::reset`.

### Added

- MPE, off unless turned on: `RenderOptions::mpe` (`with_mpe`) for `render` and `render_stream`, `RealtimeConfig::mpe` (`with_mpe`) for the realtime endpoint, and `Process::set_mpe` (`Chain::set_mpe` for a chain's blocks of either precision), which a `RenderSession` and the blocks follow. With it on, a VST3 plugin with note expressions gets the notes on an MPE zone's member channels with note IDs, and each channel's pitch bend, CC74 and channel pressure as the note expressions its `INoteExpressionPhysicalUIMapping` maps them to, per note; a gesture it maps to none reaches it as MIDI, as with MPE off; a channel the mapping gives nothing for takes channel 0's. A note's bend is its member channel's and its zone's manager channel's together, and a bend, CC74 or pressure sent before a note is the note's from its start. The lower zone has channels 2 to 16 until an MPE configuration message (RPN 6) sets the zones, with bend ranges of 48 semitones for the members and 2 for the manager, which RPN 0 sets; a plugin prepared again keeps them. `Chain::recover` keeps MPE on or off. A CLAP note port that takes MIDI with MPE gets the notes that came as MIDI as MIDI, with the other messages, instead of as CLAP notes; notes that came as note events stay CLAP notes. `plughost_formats::BlockProcessor::set_mpe` turns it on for a processor; `plughost::file` renders follow `RenderOptions::mpe`.
- `PresetQueryOptions` for `preset_providers` and `discover_presets`, with `environment`, variables set in the query helper's environment as `SpawnOptions::environment` sets them for a chain's helper, such as `HOME` to move the support folders a provider declares its locations in.
- `SpawnOptions::keep_subnormals` starts a chain whose plugins process subnormal numbers as they come rather than flushed to zero, which recovered chains keep, and `plughost_formats::flush_subnormals` sets it for the plugins of a process: for measuring what subnormal numbers cost a plugin.
- `plughost_formats::BlockProcessor::take_refused_events` counts the events a processor refused since it was last asked: output events past a block's room, and those its native conversion could not hold.
- `BundleScan::held` and `HoldReason`: why later scans skip a bundle apart from its failures, `HoldReason::Unresponsive` for one whose scan stopped responding. `plughost scan --json` reports it as `held`.
- `plughost analyze --aliasing` measures what a plugin folds back below the Nyquist frequency of two tones at 18.5 and 19.5 kHz, and `plughost analyze --silence` the time it takes to process 10 seconds of silence after 10 seconds of signal with subnormal numbers kept. Both report values without judging them, in `analyze --json`'s `aliasing` and `silence`.
- `plughost render --mpe` and `plughost run --mpe` turn MPE on for the MIDI file and the MIDI input; `render` refuses it with a WAV input or `--job`.
- `plughost render --json` reports `early_events`, and `plughost run --json`'s `measurements` report `dropped_events` and `late_events`.
- `RenderProgress::early_events`, `Rendered::early_events` and `WavRendered::early_events` count the output events, the chosen slots' included, that the latency put before the start of the output, which are at its first frame instead.
- `RealtimeStatus::late_events` counts the events of missed outputs (`FallbackReason::Missed`) that a later callback delivered at offset 0, ahead of its own.

### Changed

- Helper protocol 57.
- `preset_providers` and `discover_presets` take a `PresetQueryOptions` instead of the host identity and timeout.
- The helper no longer reads plugins' timing at a cadence, holding the processing engine's lock as it did every 100 ms. A version 2 Audio Unit's announced latency or tail is read at once on the helper's main thread with the version 2 API, without waiting for a block, and a CLAP plugin's tail on its audio thread after the block in which it announced a change; otherwise timing is read as a plugin is prepared or reset, given a state, edited or reset offline, and as a render starts. `HostedPlugin::poll_timing` reads only what a version 2 Audio Unit announced, and resetting an Audio Unit reads its tail again with its latency.
- Recording a diagnostic allocates nothing, on the helper's processing thread or in a plugin's audio callback: a plugin's or the helper's diagnostics keep up to 64 KiB of text between drains (`Chain::take_diagnostics`), and count a record past it in `DiagnosticBatch::dropped`. A block that fails on a realtime endpoint no longer makes the failure's text, which only the kind reaches.
- Dropping a chain that `Chain::recover_realtime` replaced returns at once and ends its helper on another thread. A hung helper takes no shutdown, so the drop waited up to 4 seconds, holding up the thread that recovers and goes on controlling its chains.
- A scan that stops responding no longer counts as a failure toward exclusion, nor clears the failures before it: with a cache, the bundle is held after that one scan, since a plugin that stops responding usually waits for someone to answer a license or copy protection dialog. Errors and crashes are counted as before. The scan cache's schema is 5.
- `plughost render --json` and `plughost run --json` print schema 2, and with `plughost scan`, `list` and `params` their output is `stable`: it keeps to its schema. Within a schema, new fields and new values of a field are not breaking changes, for `check`'s schema 2 too.
- `plughost render --events` writes the instrument's output events beside the audio they came with, as `plughost::file` does.
- A plugin that produces more events than a block holds (`MAX_BLOCK_EVENTS` events or `MAX_BLOCK_SYSEX_BYTES` of system exclusive data), or routing that gathers more for a later slot or an event output, no longer fails the block and stops processing until `Chain::reset`. A ledger of the notes and sustain and sostenuto pedals let through keeps room for their releases: once only that room is left, new note ons, pressed pedals and other events are refused, while note offs, pedal releases and all notes off of what it holds go out at their offsets, and the note off of a refused note goes out only where room is left, as other events do. Each slot's refused events count in a warning in `Chain::take_diagnostics` after the block, and in `RealtimeStatus::dropped_events` while the realtime endpoint runs. The application's own input to the first slot that does not fit is still rejected, and a plugin whose native form of a later slot's events outgrows its block still fails it.
- Events keep to the chain's audio timeline. A slot's events reach the next slot in the block its plugin produced them in. The chain's input events to a later slot wait for the latency of the audio path before the slot, as its external audio inputs do. The chain's output events and each chosen slot's wait for the latency of the audio path after the slot that sent them, so that they stand beside the output audio, and a render takes the latency off them with the audio; one it would put before the start of the output is at its first frame, counted in `early_events`. When a slot's latency changes as it is replaced, the events waiting move by the change, to no earlier than the next block's start. Events waiting past the block have room for the events of the blocks the latency spans, up to two blocks'; those that find none count as refused.
- Host bypass drops the slot's output events and passes its input events on instead, each event input's to the event output of the same index, late by the slot's latency as its dry audio is, those received in the latency before the switch included. Events of an input without an output of its index are dropped. Events that wait past the block wait in room for up to two blocks' events, and those that do not fit, or do not fit a block's output, count as refused. As a switch takes effect, in either direction, the slot ends the notes and pedals it sent, as after `Chain::reset`.
- `render`, `render_stream` and `RenderSession::finish` end the notes and sustain and sostenuto pedals that the output events, or a chosen slot's, still hold, with releases on the last frame of the delivered audio (at the start of a final call that delivers none, such as a session's finish without latency or tail), so a MIDI file written from them has no note left on. A processor without audio outputs renders its reported tail under `TailPolicy::UntilSilence`, which has no audio to hear silence in.
- `Chain::reset`, and the reset under `Chain::resync_realtime`, end the notes and pedals each slot sent on and did not release. The helper keeps a ledger of each slot's notes, per port, channel and key, and of its sustain and sostenuto pedals; the first block after the reset starts, at offset 0, with a note off for each time a key was pressed and a controller 64 or 66 of value 0 for each pedal held, which go to the next slot, ahead of its other events. Each event output starts instead with releases of the notes and pedals it delivered to the application, and the events still waiting for the latency are dropped. The note offs name no note ID: a note started as MIDI ends with a MIDI note off, and one started as a note event with a note off event. Blocks that fail before one completes send them again. A note may receive more than one note off: a slot that passes on the releases it receives adds its own, and after a resync the realtime callback still ends the notes it delivered.

### Deprecated

- `plughost_formats::Error::is_output_event_overflow` always returns `false`: a block no longer fails when a plugin produces more events than it holds. `BlockProcessor::take_refused_events` counts the events refused instead.

## [0.3.3] - 2026-12-11

### Added

- `SpawnOptions::environment` and `Scanner::environment`: variables set in a chain's or a scan's helper environment on top of the application's, such as `HOME` (or `APPDATA` and `LOCALAPPDATA` on Windows) to move the support folders and logs of the plugins it loads, so a test can give each chain or scan its own without changing the process's environment. Recovered chains keep them.
- `Scanner::without_cache`: a scanner that keeps no cache, so an application opens one bundle whose path it knows with `inspect` or `retry`, and takes its classes and their `PluginInfo` from `BundleScan::plugins`, without making a cache file and removing it afterwards. Nothing is read or written, so every native scan loads its bundle and no bundle is excluded.
- `ParameterInfo::find_by_title` finds a parameter by its title, matched exactly, case included, in a listing taken once, such as the one `Chain::parameters` returns, so an application that addresses parameters by title asks the plugin nothing more. It fails with `ParameterTitleError::NotFound` for a title no parameter has and `ParameterTitleError::Ambiguous` with their IDs for one that more than one has. The ID stays the address to keep.
- `ChainDefinition`, a serial chain to open from a file that an application, the command line and an agent share: its slots in order (`SlotDefinition`), each a plugin by its `PluginId` with its name and vendor for people, a state (`SlotState`, inline as base64 or in a file whose relative path counts from the definition's directory), parameter values (`ParameterSetting`, each addressed by `ParameterAddress::Id` or `Title` and given as `ParameterValue::Normalized`, `Plain` or `Text`) and host bypass, and optionally the chain's `ChainLayout`. `ChainDefinition::read` and `parse` read JSON5, and `write` and `to_json` write JSON of schema `CHAIN_DEFINITION_SCHEMA` (1); besides `schema` and each slot's `plugin`, a field left out takes its default, and an unknown field or a later schema is refused with `DefinitionError`, and a layout without one output for each slot is not written (`DefinitionError::LayoutSlots`). `ChainDefinition::open` starts the chain, finding each plugin with a resolver such as `Catalog::resolve`, and gives each slot its state, then its values in order, then its host bypass.
- `FileOptions::midi_ports`: with `MidiPorts::Tracks`, each track of a Standard MIDI File that `render_files` plays goes to the chain's event input port of its index, so the parts of a multitrack file reach different inputs; by default, `MidiPorts::First`, every track still goes to port 0.
- `file::RenderJob`, a render through a chain that the command line and an agent share as a file: a `ChainDefinition`, or the path of its file, with the audio and MIDI files it plays, automation points (`AutomationPoint`) at a sample or a beat (`AutomationTime`), by the MIDI file's tempo map or the job's tempo, the output, the events file and the slot whose events it holds (`JobEvents`), such as a MIDI effect before an instrument, the sample rates, format and tail. `RenderJob::read` and `parse` read JSON5 of schema `RENDER_JOB_SCHEMA` (1), refusing unknown fields and later schemas with `JobError`, and `RenderJob::render` prepares a chain opened from the definition, with stereo main buses where its slots have them unless the definition gives a layout, and renders it with `render_files`.
- `WavRendered::chain_rate`, the chain's sample rate, which the render's `latency` counts at.
- `plughost scan` scans the platform's plugin folders, or the `--folder`s given, into a scan cache in the platform's cache folder, or the `--cache` file, and `plughost list` lists the classes the cache and the bundles' metadata name without loading plugin code; both print JSON with `--json`.
- `plughost render --job` renders a render job file: a chain of plugins, found by their IDs in the scan cache, with its audio and MIDI files, automation, output and events.
- `plughost run --chain` plays the one slot of a chain definition, its plugin found in the scan cache, with its parameter values, host bypass and state, and saves its state to the state file; a `--state` file that exists takes the place of the definition's state.
- `plughost check` checks a plugin without audio buses, such as a MIDI effect, by the events it outputs for a note, and skips the items that compare audio.
- `plughost params` lists a plugin's parameters and values, reads those named by ID or title, and writes normalized, plain or text values, keeping them in the chain definition or the `--state` file. `plughost state` loads and saves a plugin's state file, and `plughost preset` lists factory presets, selects one, imports and exports native preset files and saves the state that results. Each works on a target or on a slot of a chain definition (`--chain`, `--slot`).
- `plughost analyze` measures a WAV file's EBU R 128 loudness, true peak and sample peak, compares it with another to see whether they null, and measures a plugin's or a chain's latency, reported and from an impulse.
- `plughost screenshot` opens a plugin's editor and writes a picture of its window as a PNG file: on Windows drawn by the editor itself, on macOS through ScreenCaptureKit, with screen recording permission.
- On macOS, `plughost_capture::screenshot_window` takes one picture of a window, such as an editor's that `Chain::editor_window` names, as RGBA pixels in a `Screenshot`.
- `plughost edit --json` prints what the edit did, the state file restored and saved and what ended it, as one JSON object once it ends.
- `plughost mcp` serves the commands as the tools of a Model Context Protocol server on stdin and stdout, each tool's result the command's `--json` output, and keeps plugins and chain definitions open as handles that tools read and write parameters, state and presets of, picture and open the editors of, and recover after their helper ends.
- JSON Schemas of each command's `--json` output, in the `schemas` folder of plughost-cli.
- `plughost run --midi-learn` passes the MIDI controllers a VST3 plugin's MIDI mapping does not assign to its MIDI learn.

### Changed

- Dependencies: walkdir 3 in `plughost` and in `plughost-formats` with its `clap` feature, and windows-sys 0.101 on Windows in `plughost`, `plughost-core` and `plughost-helper`. Neither appears in the public API.

### Fixed

- The helper's processing thread no longer allocates when it first records the timing of a newly prepared chain's plugins or when `Chain::take_changes` takes the timing changes, and flushing host parameter edits to an active CLAP plugin between blocks allocates nothing on the plugin's audio thread.
- Recording the parameter values, gestures and value changes a CLAP plugin outputs while it processes a block no longer waits for a thread that is taking the plugin's parameter events. Past `PARAMETER_EVENT_CAPACITY` waiting events, the oldest are still dropped and counted in `dropped` with `resync_required`, but a parameter's latest value replaces the one waiting for it where it can, and a metadata or latency change is never dropped.
- A CLAP plugin's output events with no MIDI 1.0 form are counted without allocating on the processing thread. As for VST3 plugins and Audio Units, `take_diagnostics` reports them in one warning with the count since the last drain, instead of one warning for each block that had them.
- Offline renders (`render`, `render_with_schedule`, `render_stream` and `RenderSession`) no longer allocate the channel tables they pass to the processor for each block and to the consumer for each delivery, three allocations per block.

## [0.3.2] - 2026-12-11

### Added

- `PluginKind::MidiEffect` and `PluginKind::MusicEffect`, so an application can pick MIDI effects from a scan or the cache without loading them. A CLAP plugin with the `note-effect` feature and without `audio-effect`, and an Audio Unit MIDI processor (`aumi`), are MIDI effects; an audio effect that also takes notes, an Audio Unit music effect (`aumf`) or a CLAP plugin with both `audio-effect` and `note-effect` such as a vocoder, is a music effect. A CLAP plugin with the `instrument` feature is an instrument whatever else it declares. The kind still comes from metadata alone; VST3 has no sub-category for MIDI effects, so a VST3 MIDI effect is still an `Effect`. `plughost check` names them, and its JSON report's `kind` is `"midi-effect"` or `"music-effect"` for them: schema 2 gains these values, so a reader of the report should accept kinds it does not know.
- `RealtimeConfig::midi_learn` and `RealtimeConfig::with_midi_learn`. With MIDI learn on, a realtime endpoint passes the MIDI controllers in its callbacks' events (control changes, channel pressure and pitch bend) that a VST3 plugin's MIDI mapping does not assign, such as a knob turned on a MIDI keyboard, to the plugin's MIDI learn (`IMidiLearn`) instead of dropping them: the helper's main thread passes each event bus, channel and controller once per idle tick. It is off by default, so that events from a sequence do not reach a plugin's MIDI learn, and offline processing never passes them. Controllers beyond the 256 the helper queues between two ticks are dropped and counted in a warning from `take_diagnostics`. In `plughost-formats`, `BlockProcessor::set_midi_learn` turns it on for a plugin, shared by all of its processors.
- `plughost check --strict` counts warnings as failures: a check with a warning exits with code 1 and its report's `passed` is `false`. Items keep their `"warning"` status, and without `--strict` warnings still pass.
- `plughost check` item `block automation`: the block sizes of `block sizes`, with the first automatable parameter changed twice within blocks, so output that depends on where a change falls in its block, as from a plugin that takes a change from the start of its block, warns. The item is skipped for a class without an automatable parameter, and when `block sizes` already warned. `block sizes` also processes blocks of sizes from 1 to 512 frames.
- `RealtimeStatus::processing_time` and `longest_processing`, and `RealtimeEndpoint::last_processing`: how long the helper spent processing quanta, each after its input was copied in and before its output was published, which is the chain's own time without the time the helper took to wake up for the quantum that the completion times include. `last_processing` and `last_completion` allocate nothing and make no system call, so an audio callback can collect them after each callback, for percentiles of the quanta it played.
- `plughost::file::render_files` plays a WAV file, a Standard MIDI File and sample-accurate automation through a chain together into a WAV file, such as a track's audio and notes through an effect that takes both, and `render_files_with_events` also writes the chain's or a slot's output events to a Standard MIDI File as `render_midi_with_events` does. `FileInputs` names the audio file, the MIDI file and the automation points, each optional, whose offsets are samples at the chain's rate from the start of the render; `FileOptions` sets the channel adaptation, the output's rate, format and layout, the tail, and `tempo`, the tempo in quarter notes a minute (120 by default) before the MIDI file's first tempo, or throughout without a MIDI file or with one that sets none. The transport follows that tempo map, and the events file has it too, with a tempo event of `tempo` at tick 0 when `tempo` is not 120 and the input sets no tempo there; without a MIDI file the events file has 960 ticks a quarter note. The render lasts as long as the longer of the audio and the song. Events stay on the processing timeline, not moved by the latency removed from the audio. `FileError::Tempo` refuses a tempo a Standard MIDI File does not hold, automation out of order or at or past the end of the input is refused with `InputError::Automation`, and input longer than the transport counts in quarter notes or bars at its tempo with `InputError::Transport`, before the render starts.
- `plughost-device`, a new crate of MIDI input and output devices for an application's audio callback, on macOS (CoreMIDI) and Windows (WinMM) through midir, which does not depend on plughost. `MidiInput::open` returns a `MidiReceiver` the callback takes messages from, each with its arrival on `Instant`'s clock, and `quantum_offset` places a message in the next quantum at the offset where it arrived in the previous one; `MidiOutput::open` returns a `MidiSender` the callback gives messages with the time `message_time` gives them, one quantum after their quantum started plus their offset, and a thread sends each then. Neither allocates nor makes a system call; a message that finds a queue full is dropped and counted. `next_change` tells when a port leaves the system and when it comes back, which the input and output connect to again on their own: the port of the same ID on macOS, the first port of the same name on Windows. On macOS the crate makes its CoreMIDI clients on a thread of its own that runs a run loop, so ports other processes and devices bring are seen. `input_ports` and `output_ports` list the ports.
- `plughost run --midi-input <port>` plays the plugin from a MIDI input port, an instrument in place of its own note, each message a quantum after it arrived at the offset where it arrived, and `--midi-output <port>` sends the events the plugin outputs to a MIDI output port a quantum after it produced them. A port that leaves and comes back, and messages dropped because they came too fast, are reported, and in `run --json`'s `notes`.
- `plughost run --layout <name>` runs the plugin in a main layout other than stereo, by the names `render --layout` takes, such as `surround51`: an effect's input and the plugin's output are in the layout, and the plugin processes all of its channels. The output device plays the layout's first channels, as many as it has, and silence on any past them, so a surround layout can be measured on a stereo device. `run --json` reports `layout` and `device_channels`.
- `plughost check` item `determinism`: the same input rendered twice, each after a reset, must come out the same in every bit, so output that changes from render to render, as from unseeded random numbers, the clock, or an LFO whose phase reset leaves running, warns. The item is skipped when `reset` failed.

### Changed

- `PluginKind::Effect` is an audio effect: Audio Unit MIDI processors and music effects and CLAP plugins with the `note-effect` feature are no longer `Effect` but `MidiEffect` or `MusicEffect`, so an application that picks effects by `PluginKind::Effect` no longer finds them there. For the same plugins, `plughost check --json` reports `kind` as `"midi-effect"` or `"music-effect"` instead of `"effect"`, so a reader that picks reports whose `kind` is `"effect"` no longer gets them.
- Scan caches written by earlier versions are not read: the first scan loads every bundle again to find its kind, and bundles excluded after failing twice are tried again.
- Helper protocol 56.
- `plughost run` reports as processing the time the helper spent processing a quantum, with its 99th and 99.9th percentiles, and as completion the time from a quantum's submission to its completion, which it reported as processing and which includes the time the helper took to wake up. In `run --json`, `measurements` has the times in `processing` (`mean_ms`, `mean_percent`, `longest_ms`, `longest_percent`, `p99_ms`, `p99_percent`, `p99_9_ms` and `p99_9_percent`) and `completion` (the same but the percentiles) instead of `mean_ms`, `mean_percent`, `longest_ms` and `longest_percent` of its own.
- The events and parameter changes a VST3 plugin reads and adds during `process`, and the MIDI an Audio Unit sends from its render, pass the processing thread without a lock. Calls from several of the plugin's threads at once still wait for each other. A call made outside `process` or the render, while the host fills the block's events and parameter changes or collects the plugin's, fails instead of waiting: VST3 gets `kResultFalse`, a count of 0 or no queue, and the Audio Unit's MIDI is dropped with `kAudioUnitErr_CannotDoInCurrentContext`.

### Fixed

- On macOS 27, an editor's window shows and hides at once again, without the animation the system now gives it: a remote editor hidden for another no longer stays on screen, in a session's frames, while it shrinks out, and a local editor's window is at its size as soon as it shows.
- A capture's frames are sRGB on every display. On a display in another color space, such as a Mac's built-in Display P3 display, they were in that display's color space, so a remote session showed the editor's colors shifted.
- `plughost::file::render_wav` and `render_midi` follow a RIFF output's data of odd length, such as 8-bit samples or 24-bit samples in an odd number of channels and frames, with the RIFF pad byte and count it in the RIFF size, as an RF64 output already did; such an output is one byte longer than in 0.3.1. Data whose pad byte would take it past what a RIFF output holds is written as RF64. Outputs of even length are the same files as before.
- `plughost check` closes an editor that takes host sizes at the size it opened at, also when the `editor` item fails partway while the plugin still runs, and its `editor` item tells both sizes. It closed the editor at the largest size it had asked for, so a plugin that keeps its last editor size for every new instance opened that large afterwards.
- `plughost run` ends, saving the state of the last snapshot, and exits with code 1 when no new helper can replace one that crashed or stalled, as when the plugin refuses the snapshot's state, instead of exiting with code 2 without saving the state. `run --json` prints what the run did, with the failure in the new `recovery_failed`, instead of an `error` object.

## [0.3.1] - 2026-12-09

### Added

- `View::no_editor` and `ChainBody::no_editor`, and an optional `noEditor` in the remote viewer's `hello` and `chain` messages and the management API's chains: no editor is shown, as when the shown slot was removed or replaced and no slot's editor opened in its place.
- `ParameterEvent::LatencyChanged`: a plugin announced that its latency changed, with VST3 `restartComponent(kLatencyChanged)`, CLAP `latency.changed` or a version 2 Audio Unit's `kAudioUnitProperty_Latency` notification. The new latency is in the timing as before. AUv3 units announce no property changes, and a change a version 2 Audio Unit does not announce is still seen in the timing, without this event. It stays queued when the parameter event queue overflows, as `MetadataChanged` does.
- `HostedPlugin::timing_announced`: whether a version 2 Audio Unit announced a changed latency or tail since its timing was last read.
- MIDI song position, clock, start, continue and stop are valid `EventData::Midi` events and decode to the new `Message::SongPosition { beats }`, `Message::Clock`, `Message::Start`, `Message::Continue` and `Message::Stop`; their unused data bytes must be 0, and the other system common and real-time messages stay invalid. CLAP plugins receive them on note ports with a MIDI dialect and Audio Units through their MIDI event block, and the ones these plugins send reach the application.
- `EventPortInfo::system`: whether an event input passes these system messages to the plugin, or an output can send them. VST3 has no event for them. Messages sent to a port that cannot take them are dropped and counted in a warning diagnostic.
- `WavRendered::tail`: the frames of the output that follow the input or the song, at the output's rate.
- `plughost render --json` prints what the render wrote, and `plughost run --json --seconds <n>` what the run did and measured, each as one JSON object on stdout in a schema 1 of its own with `stable: false`, so later releases may still change them. With `--json`, `run` writes its reports to stderr and reads no input, and a failure that keeps either command from running is an `error` object, with exit code 2 as before. The command's README describes both objects.
- `RoutedChainConfig::event_output_slots` and `RoutedChainConfig::with_event_output_slots` choose earlier slots whose output events the application receives next to the last slot's, such as a MIDI effect in front of an instrument, each with a block's event budget of its own. They arrive in `Chain::slot_events` after each block, in `Rendered::slot_events` and `Delivery::slot_events` when rendering, and in `RealtimeEndpoint::slot_events` after each callback; `Process::slot_events` carries them for any processor. Choosing none changes nothing. `InputError::EventOutputSlot` refuses a slot that is not before the last one or not in increasing order. `RealtimeStatus::dropped_events` also counts a chosen slot's events that do not fit in its block.
- `file::render_midi_with_events` also writes the events a chain outputs while it plays a Standard MIDI File to another Standard MIDI File, with the input's division and tempo map: the chain's own output events, or with `OutputEvents::Slot` those of a slot chosen with `RoutedChainConfig::with_event_output_slots`, such as a MIDI effect before an instrument. `FileError::EventSlot` refuses a slot that is not one of them. Events stay where the chain produced them, not moved by the latency removed from the audio; events further apart than a track event can count are separated by empty text events, and an events path naming the output file is refused.
- `plughost render --events <file>` writes the plugin's output events of a MIDI render to a Standard MIDI File; `render --json` names it in `events`.
- `plughost edit <target>` opens a plugin's editor to look at and operate with nothing playing and no audio device opened, the plugin prepared at 48 kHz and processing no audio. Closing the editor's window, Enter or `--seconds` ends it, and input that ends without a line, as from a script or an agent, leaves the editor open. `--state <file>` restores a state file, as `run` saves it, and saves the plugin's state to it at the end; `--class` and, on macOS, `--keep-in-front` work as for `run`.

### Changed

- A version 2 Audio Unit that announces `kAudioUnitProperty_ClassInfo` reports `ParameterEvent::Dirty { dirty: true }`, as VST3 `setDirty` and CLAP `mark_dirty` do.
- A latency or tail change a version 2 Audio Unit announces is read on the helper's next tick instead of at its next 100 ms poll. Changes a unit does not announce are still polled.
- Helper protocol 55.
- Clock, start, continue, stop and song position messages a CLAP plugin or an Audio Unit sends are output events instead of being counted as unconvertible. Real-time messages an Audio Unit sends inside another message, a system exclusive one included, come out before that message, which goes on.
- VST3 warnings about output events without a MIDI 1.0 form and about undelivered MIDI system messages name the plugin in `Diagnostic::plugin`, as CLAP's do.

### Fixed

- Events a CLAP or VST3 plugin outputs after it exceeds a block's event budget are no longer converted or reported as unconvertible output events. The block fails as before, and the parameter gestures the plugin ends and the notes it stops are still followed.
- A chain whose preparation fails after its plugins activated, such as one with a plugin that asks to be restarted as it activates, keeps the parameter events they reported while activating for `Chain::take_parameter_events`. They were lost, with no `resync_required`.
- A helper of another protocol version that exits right after its hello fails `Chain::spawn` and scans with `Error::ProtocolVersion`. On a busy machine it could fail with `Error::Crashed`.
- `RealtimeStatus::dropped_events` counts the events of a missed output (`FallbackReason::Missed`) the helper had completed when a new generation began. They were dropped without being counted.
- A remote session whose first plugin has no editor a viewer can see opens on the first plugin that has one, so `View::shown` may be other than 0. Such a chain failed to open; one in which no plugin has such an editor still does.
- When VideoToolbox cannot make the H.264 encoder at a size, the remote sender tries again when the picture changes size or a viewer asks for a key frame, as a joining viewer does, instead of on every frame, and warns once each time; viewers that join while it fails get the `VIDEO_NOT_STARTED` warning too.
- After the shown slot of a remote session is removed or replaced, the session shows the first slot whose editor opens, and tells `noEditor` when none does. It reported the removed plugin's closed editor as shown, and input went to it.
- An Audio Unit without a block to schedule MIDI events has no event input port, as its `Capabilities::note_input` already said. Instruments, music effects and MIDI processors without one had a port, and the events sent to it were dropped without a diagnostic.
- `plughost::file::render_wav` and `render_midi` write an output longer than 4 GiB as an RF64 WAV file instead of failing with `FileError::Write`; shorter outputs are the same RIFF files as before. `wav_info`, `read_wav` and `render_wav` read RF64 files, and an RF64 output pads data of odd length with the RIFF pad byte.
- `plughost::file::wav_info`, `read_wav` and `render_wav` find a WAV file's channel mask when its `fmt ` chunk comes after other chunks past the first 4096 bytes, so `WavInfo::layout` is no longer `None` for such files.
- `plughost run` ends, saving the plugin's state, and exits with code 1 when the output device becomes unavailable or its stream is invalidated, as when the device is unplugged or, on Windows, the default output device changes, or when it stops calling for audio for 2 seconds whatever it reported, as WASAPI does after a failure to get or release a buffer, instead of playing silence to the end and exiting with 0. Underruns and other device errors are reported and the run plays on.
- An Audio Unit prepared with every audio output off, such as a MIDI processor feeding an instrument, renders each block and sends its MIDI output instead of failing to prepare with `FailureKind::Configuration`. It renders its first output into host storage, and `audio_buses()` still reports that output as off. A unit with no audio outputs at all prepares and renders the same way; one that refuses that render, as a version 2 unit built on `AUBase` may with `kAudioUnitErr_InvalidElement`, prepares and then fails every block.
- When a remote session undoes a removal or replacement of the shown slot because a plugin refused the new layout, it shows that slot's editor again, or the first other one that opens, and tells `noEditor` when none does, instead of reporting the reloaded plugin's closed editor as shown. While no editor is shown, moving a slot, changing the stereo start or playing another file no longer warns viewers again.

## [0.3.0] - 2026-12-08

### Added

- `plughost-remote-sender` (macOS 15 or later on Apple Silicon): serves remote editor sessions to a browser. Each session shows a chain's editor on a session display of its own and sends its picture as H.264 and the preview's sound over WebRTC; the sender keeps the sessions, their displays and viewer tokens, and gives the management API, with the application's own paths behind its key, and the signaling endpoint as axum `Router`s. A file panel shows its viewers the name of the folder it lists and of its entries, never a path; the application places each panel in a folder, or cancels it, with `App::panel_folder`. Viewers connect through the ICE servers of an `IceProvider`: none, a fixed list, a TURN server that shares a secret with the sender as coturn's `use-auth-secret` does, or Cloudflare Realtime TURN. Without an HDMI dummy plug, `VirtualDisplay` (experimental) makes a session display with CoreGraphics' private virtual display classes, on a Mac whose main display is another, such as a laptop's screen. Apps that ship the sender include the notices of the BSD-3-Clause crates it links. The crate's README is the guide to remote editing, from preparing the Mac to the management API.
- `plughost-remote-receiver` (npm): works a remote editor session in the browser: the connection, the picture, the preview's sound, the viewer's input, text an input method or a phone's keyboard writes included, and the session's state, without a UI framework. It ships the JSON Schemas of the management API and the `control` channel's messages, made from the sender's types, and checks each server message against them. It needs zod 4.2 or later as a peer dependency, and comes from the same plughost release as the sender: a sender of another wire protocol version is left.
- The remote editor example, in the repository's `examples/remote-editor` and not published: a server and a page that join `plughost-remote-sender` and `plughost-remote-receiver`, started with one command, to work plugin editors from a browser, preview, save and reopen a chain's states, and render files through a saved chain.
- `ChainLayout`: the main bus layouts of a chain, what its first slot takes and what each slot gives, as `Chain::main_bus_config` takes them; `ChainLayout::uniform` for one layout throughout, `ChainLayout::widened` for a chain that changes layout at one slot and keeps the new one, such as mono into stereo, and `ChainLayout::input_of`.
- `Layout::name` and `Layout::from_name`: a stable name for each layout, its variant's name in lowercase such as `surround51`; `Layout` displays as its name. `Layout::for_channels` gives the first layout with a channel count.
- `Error::refused_slot`: the slot a configuration was refused for, such as a bus layout its plugin does not take.
- `Window::closable`: whether a remote editor's window has a close button; closing one without it does nothing.
- `plughost render --layout` names the plugin's main bus layout, which the output file's channels follow, and `--layout mono` mixes a stereo file down for the plugin; a WAV file of more than two channels renders in the layout its channel mask names, or else the first layout with as many channels, unless `--layout` names another.
- `WavOptions::layout` and `MidiOptions::layout` name the speakers of the output file's channels, which a WAV file of more than two channels records as its `WAVE_FORMAT_EXTENSIBLE` channel mask; `FileError::OutputLayout` refuses a layout with another channel count than the chain's output. `WavInfo::layout` is the layout a file's channel mask names.

### Changed

- Helper protocol 52.

### Fixed

- `Command::CloseWindow` leaves a remote editor's window without a close button open, as `Window::closable` tells; it closed such a window too.
- `Command::MoveWindow` keeps a remote editor's window on the region's display. A window moved past its edge showed on another display, such as another session's.
- A version 2 AU that refuses a bus layout of more than two channels fails `prepare` with its error, `FailureKind::Configuration`, such as ambisonics on a unit that takes quad. It prepared, and the unit read the channels in a layout of its own.

## [0.2.12] - 2026-12-07

### Added

- `ChainCanceller::new`, `SpawnOptions::canceller`, `Chain::recover_with_canceller` and `Chain::recover_realtime_with_canceller`: a canceller made before a chain starts ends its start from another thread, such as a plugin that does not finish loading or restoring its state, with `Error::Cancelled`, and then the chain's calls as `Chain::canceller` does. Once it has cancelled, a start given it fails before starting a helper. `ChainCanceller` implements `Default`, and `PartialEq` and `Eq` by identity, as `SpawnOptions` needs.
- `HelperMonitor::memory_footprint`: the memory the helper owns, its physical footprint on macOS and its private bytes on Windows, to restart a helper a plugin's leak has grown. A resident set size counts the pages the allocator freed for the OS to take back and, on macOS, stays tens of MiB above it after chains are prepared again and again.
- VST3 components that name no edit controller, as the VST3 SDK's hosts allow, load and process, without parameters, editor or controller state.

### Changed

- `plughost check --json` is stable: `stable` is `true`, and schema 2 only gains fields and items. A change that removes, renames or retypes a field or an item, or adds a status, takes a new schema in a breaking release. The command's README describes the report.
- `Events::sort_by_offset` never allocates; it allocated for an unsorted list of more than a few events.

### Fixed

- A VST3 parameter value a block sent while the plugin was preparing or restoring state is the value held until the next point, instead of the value read before that block.
- A prepared CLAP plugin's ports renamed with a `NAMES` rescan are reported under their new names.
- A CLAP plugin calling the host's note ports extension called invalid memory, which could end the helper.
- Reading a CLAP plugin's bypass reads its bypass parameter alone, not every parameter's value.
- On macOS, `Chain::resize_editor` offers the editor no more than the window's screen shows, so the window keeps the size the editor took. A larger size was taken and then changed by the system, and the editor reported a size other than the one returned; `plughost check` failed its `editor` item on a screen smaller than the editor's largest size.
- On Windows, the helper answers requests while an editor window is made to paint again as it paints. It dispatched paint messages for as long as the window had a part to paint and stopped responding; `plughost check` failed its `editor` item with VST3 editors that do so after reopening.

## [0.2.11] - 2026-12-07

### Added

- `plughost::file::render_midi` plays a Standard MIDI File of type 0 or 1 through a chain, such as an instrument, into a WAV file: every track's channel messages and complete system exclusive messages reach the chain at the samples of the file's tempo map, with a playing transport that carries its tempo, time signature and position, and the tail after the last track's end; `MidiOptions` and `FileError::Midi`.
- `plughost render` plays a `.mid` or `.midi` file through an instrument into a WAV file, at 44100 Hz in 24-bit integers unless `--sample-rate`, `--output-rate` or `--format` say otherwise.

### Fixed

- `plughost_capture::Capture::start_window` no longer slows editors drawn with Metal, which drew a few frames a second while it ran, as `plughost run --frames` counted. It captures the window through the display that holds most of it, following it within about half a second as it moves: a part of the window past that display's edges is black, and a window on no display fails with `CaptureError::NoWindow`.
- `plughost::file::render_wav` fails with `FileError::Write` for an output longer than a WAV file holds, instead of writing a damaged file or panicking.

## [0.2.10] - 2026-12-06

### Added

- The `file` feature and its `plughost::file` module: `render_wav` renders a WAV file through a chain into another WAV file a block at a time, converting it to the chain's sample rate and back, aligned and with the tail; `read_wav`, `wav_info`, `WavOptions`, `WavFormat`, `WavInfo`, `WavRendered` and `FileError`.
- `plughost render` renders a mono or stereo WAV file through an effect into another WAV file.
- `ParameterDetails::value`: the parameter's current native value, not clamped to its range.

### Changed

- `Chain::editor_size` reports an Audio Unit editor's size, from its view's frame.
- `plughost check`'s `corrupt state` fails an Audio Unit that seems to take a broken state but leaves a writable parameter that had a value in its range without one.
- Helper protocol 51.

### Fixed

- An Audio Unit tail of 3600 seconds, as plugframe gives an infinite tail, is `Tail::Infinite`.
- `Chain::select_factory_preset` selects a VST3 factory program when the plugin's controller refuses `setParamNormalized`, as `set_parameter` and `set_bypass` do.
- `RealtimeStatus::last_failure` reports `Cancelled` and `NoDisplay` failures as themselves instead of `Protocol`.

## [0.2.9] - 2026-12-05

### Added

- `RealtimeStatus::completions`, `completion_time` and `longest_completion`: quanta the helper completed and their submission-to-completion times, missed quanta included.
- `HelperMonitor::cpu_time`: the helper's user and system CPU time, read from the OS.
- `Chain::editor_window`: the native window ID (`CGWindowID` or `HWND`) of an open editor.
- `plughost_capture::Capture::start_window` captures one window; `CaptureError::NoWindow`.
- `plughost run` reports completion times, late, missed and overflowing quanta, and helper CPU share every 5 seconds; `--frames` counts editor redraws on macOS.
- `Chain::resize_editor` and `Chain::editor_size`, with `HostedPlugin::editor_size` and `InputError::EditorSize`.
- `FailureKind::NoDisplay` for editors that cannot open without a window server or display.
- `plughost check` items `editor`, `corrupt state`, `block sizes` and `output`.

### Changed

- `plughost check` reports a non-failing `warning` status; the JSON `schema` is 2.
- Helper protocol 50.

## [0.2.8] - 2026-12-04

### Added

- `Chain::open_editor_without_focus` opens an editor without activating the helper.
- `Scanner::inspect` scans one bundle now, in the background, with the configured stall timeout.
- `plughost run --seconds`, `--tempo` and `--time-signature`; runs play a moving transport.
- `Chain::keep_editors_in_front` (macOS) and `plughost run --keep-in-front`.
- `plughost check --state <file>` restores a state file from an earlier build.

### Changed

- `plughost check` scans with `Scanner::inspect`.
- Helper protocol 49.

## [0.2.7] - 2026-11-30

### Added

- `plughost_helper::started_as_helper` lets an executable be its own helper.
- Audio Units from uninstalled `.component` bundles: `PluginRef::audio_unit_bundle`, `au::Plugin::from_bundle`, `au::bundle_classes`; the scanner inspects such bundles.
- The `plughost` command (crate `plughost-cli`) with `check` and `run`.

### Changed

- `PluginRef::bundle()` is `Some` for bundle-loaded Audio Units.
- Helper protocol 48.

### Fixed

- `Chain::snapshot` works for plugins that save no state.
- Writing an `.aupreset` whose name starts with U+FEFF fails instead of renaming the preset.

### Removed

- The `plughost-formats` `check` example and `scripts/check-plugins.*`.

## [0.2.6] - 2026-11-14

### Fixed

- Remote AppKit menus no longer open submenus under the session's pointer.
- VST3 and CLAP editors that position their view on attach no longer show shifted.
- Remote utility panels that hide while their application is inactive now show.

## [0.2.5] - 2026-11-13

### Added

- Host bypass: `Chain::set_host_bypass`, `Chain::host_bypass`, `ChainSlot::with_host_bypass`. The slot's main output becomes its latency-delayed main input while the plugin keeps processing.

### Changed

- Helper protocol 47.

### Fixed

- VST3 `set_bypass` accepts controllers that answer `kResultFalse` while taking the value.
- A fresh instance replacing a slot is written the native bypass only when it differs.

## [0.2.4] - 2026-11-12

### Fixed

- VST3 editors that resize themselves before asking the host get their window resized.
- Removing a slot with an open remote editor no longer drops a later slot's file panel.
- `Chain::take_changes` follows slot insertions, removals and moves.

## [0.2.3] - 2026-11-09

### Added

- `Notice::MenuOpened` carries the menu's `frame`.
- `PanelRequest` carries `files` and `packages`.
- `Command::MoveWindow` and `Command::CloseWindow` for windows a remote editor's plugin opens.
- `Chain::insert_slot`, `replace_slot`, `remove_slot` and `move_slot` change a running chain in its helper.

### Changed

- Helper protocol 46.
- Remote dialogs opened on another display move beside the shown editor.

### Fixed

- Choosing a remote menu item closes the menu before the item runs.
- Remote dialogs and clicked windows come to the front.
- Remote Command-key shortcuts reach text fields as Edit commands.

## [0.2.2] - 2026-11-09

### Added

- Remote editors (macOS): `SpawnOptions::remote`, `Chain::set_remote_region`, `open_remote_editor`, `show_remote_editor`, and `InputError::RemoteRegion` and `RemoteEditor`.
- `Chain::remote_session` with `remote::Session`, `Notice`, `Sender`, `Error::RemoteBacklog`, `RemoteSessionEnded` and `RemoteChannel`.
- Remote input through `remote::Command`, including menus by index path, answered file panels and `Timeouts::menu`.
- Remote helpers keep their own pasteboard and report URLs and file reveals instead of opening them.
- The `plughost-capture` crate captures a remote editor's region.

### Changed

- Helper protocol 45.
- Replacing an instance with an open editor keeps its window.
- Parameter values reported slightly out of range are clamped; values further out request `ParameterEvent::ValuesChanged`.
- Repeated parameter reports coalesce in the queue.
- An Audio Unit that lowers the maximum block size fails preparation.

### Fixed

- Hiding the helper on macOS no longer detaches editors.
- VST3 `resizeView` with a null size fails; `onSize` gets the size the window took.
- CLAP `request_resize` without an editor or for a floating one is refused.
- An Audio Unit view factory that makes no view fails opening the editor.
- Quick host edits to an Audio Unit v2 are no longer echoed as plugin edits.
- Host edits taken by a failed VST3 block reach the plugin with the next block.
- CLAP plugins that get no blocks see host edits promptly.
- Audio Unit inactive buses take the prepared sample rate.
- VST3 bus, event bus, sample size and tail queries no longer run during processing.
- Windows editors reattached to a replaced instance stay visible.

## [0.2.1] - 2026-10-27

### Added

- `RealtimeStatus::non_finite_outputs`.

### Fixed

- Stopping and recovering wait for a callback in progress, so it cannot submit to an old generation.
- A panicking realtime callback no longer unbalances the endpoint's call count.
- `Fallback::Dry` with more frames than the quantum plays valid delayed input.
- Timing changes during a stalled realtime endpoint no longer time out the helper.
- Audio Unit editor and parameter calls no longer take the processing lock.
- Instance replacements that change latency under a running endpoint succeed when the resync fails.
- Events of missed realtime outputs are delivered with the next callback.
- VST3 component and controller messages are delivered from any thread.
- Note offs for a new realtime generation go out with its first successful callback.
- `RealtimeStatus::late` survives `recover_realtime` and ignores unreadable quanta.
- A failure reported for a nonexistent slot is a protocol failure.
- The Windows helper pumps messages while waiting for its processing thread.

## [0.2.0] - 2026-10-24

0.2.0 settles the public API. Upgrading from 0.1:

- Rebuild the helper (protocol 34). 0.1 scan caches are rescanned.
- Store plugins as `PluginId` and states as `PluginState::to_bytes()`; 0.1 serde states cannot be read.
- Spawn with `Chain::spawn(helper, &[plugin.into()], &SpawnOptions::default())` and recover from `ChainSnapshot::slots`; `recover(&[])` fails with `InputError::EmptyChain`.
- Pass events as `&Events` and produce them into a reused `Events::for_block()`.
- Build configuration types with their constructors and add wildcard arms to non-exhaustive enums.
- Read parameter values as `Option<f64>`.
- Expect `RenderError::NonFiniteOutput` and `RenderStatus::TailLimit`.
- Match rejected input as `Error::Input` and buffer mismatches as `InputError::AudioBuffers`.
- Match `plughost_formats::Error` by `kind()` and `input_error()`; walk `source()` for causes.
- Wrap `plughost-formats` loaders in `unsafe`; load CLAP modules as `clap::Entry`.
- Write `let _ =` where a `take_*` drain discards its batch.

### Added

- `PluginId` and `Catalog::resolve`; `BundleScan::plugins()`.
- Constructors and `with_*` builders for the configuration, render and preset types.
- `ChainSlot`, `SpawnOptions` and `Chain::references()`.
- `PresetFlags`.
- `PresetDiscoveryTarget::validate` and `InputError::PresetDiscoveryTarget`.
- `plughost_formats::clap::Entry`.
- `PluginState::to_bytes` and `from_bytes`, a versioned format independent of the helper protocol; `InputError::StateBytes`.
- `Events`, fixed-capacity event storage without per-message allocation; `InputError::EventCapacity`.
- `RenderStatus::TailLimit` and `Rendered::status`.

### Changed

- Events are passed as `&Events` and produced into `&mut Events`; `Event` borrows its sysex bytes.
- Realtime endpoints deliver output sysex; `dropped_events` counts only overflow.
- Public types no longer implement serde, except `PluginId`.
- `Chain::spawn`, `recover` and `recover_realtime` take `ChainSlot`s; `InputError::StateCount` is removed.
- `PluginState` fields are private; `vst3::Preset::controller` and `DecodedPreset::controller` are `Option`.
- Audio Unit states over `MAX_STATE_BYTES` fail to save.
- `PluginRef` holds a `PluginId` and a private bundle; `PluginInfo::id` replaces `format` and `class_id`.
- Class IDs compare in canonical case everywhere.
- Scan cache schema 3.
- Helper protocol 34.
- `plughost_formats::Error` is one opaque struct for every format.
- Errors keep their causes in `source()`.
- An unknown Audio Unit class ID fails with `FailureKind::NotFound`.
- Each input contract has one error: `Error::Input` / `InputError::AudioBuffers`, `AudioSampleFormat`, `Automation`.
- `preset::supports` is `supported`.
- Configuration and output types and several enums are `#[non_exhaustive]`.
- plughost-core's internal buffers and checks are no longer public.
- `plughost-formats` loaders are `unsafe fn`; CLAP functions take a `clap::Entry`.
- Constructors, builders and drains are `#[must_use]`.
- `HostedPlugin`, `BlockProcessor` and `Sample` are sealed.
- CLAP preset flags are `PresetFlags`.
- Parameter values are `Option<f64>`.
- Non-finite render output fails with `RenderError::NonFiniteOutput`.

### Fixed

- Audio Unit v2 parameter edits the unit refuses fail with `FailureKind::State`.
- An Audio Unit rendering into foreign buffers fails with `FailureKind::Processing`.

## [0.1.6] - 2026-10-23

### Added

- `Chain::canceller` and `Error::Cancelled`.
- `HelperMonitor::end_reason`.
- `Rendered::non_finite_samples` and `RenderProgress::non_finite_samples`.

### Changed

- The load timeout bounds each plugin rather than the whole chain.
- A panic in the helper aborts it.
- `RenderSession` reuses its buffers.
- Helper protocol 31.

### Fixed

- VST3 editors with extreme view coordinates no longer panic the helper.
- Scans keep cache entries of missing directories.
- Instance replacements with different active buses fail with `FailureKind::Configuration`.
- A reset failing partway leaves the chain unprepared.
- Edits that took effect succeed when timing cannot be read afterwards.
- `Transport::advanced` handles beats a few ulps below a bar line.
- CLAP output events with a wrong header size are counted, not misread.
- VST3 and CLAP output sysex is size-checked before copying.
- CLAP counts are bounded before they are followed.
- Parameter values and ranges follow one clamping rule in every format.
- Invalid UTF-16 from Audio Units is replaced with U+FFFD.
- CLAP timers registered off the main thread are refused.
- CLAP host edits stay queued until a block delivers them.
- CLAP output notes with IDs end with the choke or end that names them.

## [0.1.5] - 2026-10-23

### Added

- `Error::ProtocolVersion`.
- `Scanner::host`.

### Changed

- Helper protocol 30.

## [0.1.4] - 2026-10-20

### Added

- `Chain::resync_realtime`.
- `Chain::snapshot` and `Chain::recover_realtime`.
- `RealtimeStatus::stalled`.
- `Chain::reprepare_slot`.

### Changed

- State, preset and factory preset changes work under a running realtime endpoint.
- A new realtime generation ends notes earlier outputs left on.
- State and preset changes drop a pending restart request.
- Helper protocol 29.

### Fixed

- VST3 and Audio Unit reset and flush run with subnormals flushed to zero.
- Discovery parses `moduleinfo.json` in linear time (json5 1.3.3).

## [0.1.3] - 2026-10-18

### Changed

- Plugins process with subnormal numbers flushed to zero.
- VST3 and Audio Unit state and query calls no longer take the processing lock.

### Added

- Isolated realtime processing: `Chain::realtime_endpoint`, `start_realtime`, `stop_realtime`, `realtime_status`.
- The `realtime` example and benchmark.
- The `realtime-audit` feature.
- `BlockProcessor::defer_restart`.
- `clap::classes_once_loaded`.

### Fixed

- VST3 parameter groups work for plugins that omit the root unit.
- VST3 `set_bypass` works before preparation.
- CLAP `audio_configurations` without `audio-ports-config` returns an empty list.
- CLAP `reset` works before preparation.
- `Duration::MAX` timeouts wait without a deadline.
- Preparing again works for plugins without state.
- Failed reconfigurations keep every discarded instance's diagnostics.
- Restoring state and presets keeps native bypass.
- Very long `UntilSilence` holds no longer overflow.
- `RenderError::SessionClosed` is `FailureKind::Closed`.
- Preset discovery failures name no slot.
- Changed bundles drop stale failure counts.
- The VST3 host advertises `INoteExpressionController`.
- Audio Unit class IDs load in any case.
- Audio Unit discrete parameter text rounds like edits do.
- VST3 modules without a factory are exited before release.
- `RenderError::Events` message corrected.
- Scan helpers report `ModuleLoaded` when the module loads.
- Direct CLAP `prepare` after partial `prepare_audio` works.
- Direct VST3 re-preparation holds block automation values.
- Refused editor sizes revert on macOS.
- Windows editor windows keep system-limited sizes.
- CLAP ports are scanned only while inactive.

## [0.1.2] - 2026-10-11

### Added

- Public API rustdoc for the application, core and format crates.
- `HostedPlugin::poll_timing`.
- Re-exports of `ParameterFlags`, `Sample`, `Process` and public limits from `plughost`.
- `Debug` for chains, scanners, monitors, sessions and native plugins.
- `render::Process::validate_events`.
- `InputError::PathEncoding`.

### Changed

- Performance: cached timing polls, native automation, scan cache reuse, render preflight, scan helper startup, parameter edit replies, state transfer, IPC reads, Audio Unit waits and creation, VST3 and CLAP event conversion, helper channel views, sidechain alignment and ramp scheduling.
- `Error` and `PresetSearchError` display only their own context.
- Helper protocol 27.

### Fixed

- Finished scans release the cache lock.
- Malformed Unicode in Audio Unit preset names returns a state error.
- Deeply nested `moduleinfo.json` is ignored.
- Audio Unit `NonRealTime` parameters reject block automation.
- Audio Unit sysex over 65,535 bytes fails with `InputError::EventCapacity`.
- Helper event processing runs every 10 ms under load.
- Incomplete Audio Unit Cocoa view metadata is handled.
- Audio Unit preparation preserves edits made after an unprepared restore.
- Scan caches survive upgrades; startup failures keep failure counts.
- Discovery follows each directory once.
- VST3 inactive flushes get a process context.
- VST3 MIDI assignment queries run outside the engine lock.
- The VST3 attribute list validates pointers.
- Timing queries deliver pending host edits first.
- CLAP failed starts keep queued edits; MPE-only ports advertise notes.
- CLAP blocks consume pending flush requests.
- Oversized event routes are rejected before processing.
- Helper output events are validated before they reach the caller.
- Unexpected control responses terminate the helper.
- Re-preparation and reset use the documented timeouts.
- `Chain` is `Send + Sync` on Windows.
- Disconnected helper sockets no longer raise SIGPIPE.
- Rendering an unprepared chain reports `NotPrepared` first.
- Invalid render event ports are rejected before processing.
- Automation ramps reach their exact endpoints.

## [0.1.1] - 2026-10-10

### Added

- `plughost_formats::AudioThread` and `HostedPlugin::set_audio_thread`.
- The `realtime-audit` feature of `plughost-helper`.
- `InputError::Events`.

### Changed

- Helper protocol 24.
- The helper processes blocks on a thread of its own.
- macOS 15 is the oldest supported macOS.

### Fixed

- Edits and reset succeed while a plugin waits to be prepared again.
- Invalid events fail with `InputError::Events`.
- Events from the previous slot share the block's event budget.
- `take_changes` uses the control timeout.
- Scans drop cache entries of removed bundles.
- The development helper app reports the workspace version.
- Shared memory is anonymous instead of a temporary file.
- VST3 bus change requests stay pending across `reset`.
- VST3 blocks that expand past the native event budget are refused.
- Direct VST3 renders fail with `RenderError::LatencyNotApplied` while a latency change is pending.
- Audio Unit MIDI output keeps interrupted and split sysex messages.
- `plughost-formats` builds without warnings with VST3 and CLAP disabled.

## [0.1.0] - 2026-10-01

### Added

- Notes with IDs and per-note expression (`Note`, `NoteExpression`) for CLAP and VST3.
- Plugin note output arrives as notes and expressions.
- `Process::begin_render`.
- `plughost` re-exports `RenderError`.
- `EventPortInfo::note_expression` and `EventPortInfo::mpe`.

### Changed

- `MidiEvent` is `Event` and `MidiData` is `EventData`.
- VST3 notes and poly pressure arrive as note events and expressions.
- MIDI poly pressure reaches CLAP note ports as pressure.
- A chain's latency holds until it is prepared again or reset; `RenderError::LatencyNotApplied` replaces `LatencyChanged`.
- The helper reads VST3 latency and tail on its main thread; `PluginTiming::latency_changed`.
- `TailPolicy::Reported` plans the tail reported at the start; `RenderError::TailChanged` is removed.
- Extensible types are `#[non_exhaustive]` and gain constructors.
- `HostedPlugin::timing` and `BlockProcessor::timing` replace `latency` and `tail`.

## [0.0.5] - 2026-10-01

### Added

- Immersive and ambisonic layouts, with Audio Unit channel layout tags and CLAP port configuration.

### Changed

- `Layout` has new variants.

## [0.0.4] - 2026-09-30

### Fixed

- On macOS, the previously frontmost application is reactivated when the helper's last window closes.

## [0.0.3] - 2026-09-30

### Fixed

- Audio Unit v2 value string changes are reported as `ParameterEvent::MetadataChanged`.
- Audio Unit editor windows follow their view's size.
- `Chain::recover` restores states larger than one message.
- VST3 states saved before preparation include earlier edits.
- CLAP values read right after `set_parameter` include the edit.
- VST3 automation of several parameters is no longer quadratic.
- Audio Unit instruments prepare with their input off.
- Discrete Audio Unit parameters receive whole values.
- Audio Units get partial musical context.
- The Audio Unit timeline advances after a failed block.
- Every VST3 process call has a process context.
- VST3 plugins that request changes while activating no longer loop.
- The first VST3 automation point after preparation is a step.
- Failed VST3 blocks leave no output events; failed controller saves fail `save_state`.
- VST3 and CLAP output events past the block end land on its last frame.
- CLAP note end events are not counted as undeliverable.
- Channel messages reach CLAP MIDI+MPE ports.
- A CLAP timer removed in the same tick is not called.

## [0.0.2] - 2026-09-30

### Changed

- Releases are published through crates.io trusted publishing.
- Test asset scripts keep the VST3 SDK in `.vst3sdk/`.

## [0.0.1] - 2026-09-30

First public release: offline VST3 and CLAP hosting on macOS (Apple Silicon) and Windows x64, and
Audio Units on macOS, with each chain isolated in a helper process.

[Unreleased]: https://github.com/emulette/plughost/compare/v0.7.2...HEAD
[0.7.2]: https://github.com/emulette/plughost/releases/tag/v0.7.2
[0.7.1]: https://github.com/emulette/plughost/releases/tag/v0.7.1
[0.7.0]: https://github.com/emulette/plughost/releases/tag/v0.7.0
[0.6.2]: https://github.com/emulette/plughost/releases/tag/v0.6.2
[0.6.1]: https://github.com/emulette/plughost/releases/tag/v0.6.1
[0.6.0]: https://github.com/emulette/plughost/releases/tag/v0.6.0
[0.5.2]: https://github.com/emulette/plughost/releases/tag/v0.5.2
[0.5.1]: https://github.com/emulette/plughost/releases/tag/v0.5.1
[0.5.0]: https://github.com/emulette/plughost/releases/tag/v0.5.0
[0.4.2]: https://github.com/emulette/plughost/releases/tag/v0.4.2
[0.4.1]: https://github.com/emulette/plughost/releases/tag/v0.4.1
[0.4.0]: https://github.com/emulette/plughost/releases/tag/v0.4.0
[0.3.3]: https://github.com/emulette/plughost/releases/tag/v0.3.3
[0.3.2]: https://github.com/emulette/plughost/releases/tag/v0.3.2
[0.3.1]: https://github.com/emulette/plughost/releases/tag/v0.3.1
[0.3.0]: https://github.com/emulette/plughost/releases/tag/v0.3.0
[0.2.12]: https://github.com/emulette/plughost/releases/tag/v0.2.12
[0.2.11]: https://github.com/emulette/plughost/releases/tag/v0.2.11
[0.2.10]: https://github.com/emulette/plughost/releases/tag/v0.2.10
[0.2.9]: https://github.com/emulette/plughost/releases/tag/v0.2.9
[0.2.8]: https://github.com/emulette/plughost/releases/tag/v0.2.8
[0.2.7]: https://github.com/emulette/plughost/releases/tag/v0.2.7
[0.2.6]: https://github.com/emulette/plughost/releases/tag/v0.2.6
[0.2.5]: https://github.com/emulette/plughost/releases/tag/v0.2.5
[0.2.4]: https://github.com/emulette/plughost/releases/tag/v0.2.4
[0.2.3]: https://github.com/emulette/plughost/releases/tag/v0.2.3
[0.2.2]: https://github.com/emulette/plughost/releases/tag/v0.2.2
[0.2.1]: https://github.com/emulette/plughost/releases/tag/v0.2.1
[0.2.0]: https://github.com/emulette/plughost/releases/tag/v0.2.0
[0.1.6]: https://github.com/emulette/plughost/releases/tag/v0.1.6
[0.1.5]: https://github.com/emulette/plughost/releases/tag/v0.1.5
[0.1.4]: https://github.com/emulette/plughost/releases/tag/v0.1.4
[0.1.3]: https://github.com/emulette/plughost/releases/tag/v0.1.3
[0.1.2]: https://github.com/emulette/plughost/releases/tag/v0.1.2
[0.1.1]: https://github.com/emulette/plughost/releases/tag/v0.1.1
[0.1.0]: https://github.com/emulette/plughost/releases/tag/v0.1.0
[0.0.5]: https://github.com/emulette/plughost/releases/tag/v0.0.5
[0.0.4]: https://github.com/emulette/plughost/releases/tag/v0.0.4
[0.0.3]: https://github.com/emulette/plughost/releases/tag/v0.0.3
[0.0.2]: https://github.com/emulette/plughost/releases/tag/v0.0.2
[0.0.1]: https://github.com/emulette/plughost/releases/tag/v0.0.1
