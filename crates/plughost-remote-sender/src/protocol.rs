//! The JSON a viewer and the sender exchange on the `control` data channel. The viewer's input becomes plughost
//! remote commands; the helper's notices become messages for the viewer, as do the session's ending and warnings.
//! Points and sizes are region points.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use plughost::remote::{
    Button, Command, CursorShape, EditorId, KeyInput, MenuChoice, MenuId, MenuItem, MenuItemState,
    Modifiers, ModifiersInput, MotionInput, Notice, PanelAnswer, PanelId, PanelKind, PanelRequest,
    Point, PointerInput, PointerKind, TextInput, WheelInput, WheelUnit, WindowClose, WindowKind,
    WindowMove,
};
use serde::Deserialize;
use serde_json::Value;

use crate::connection::MESSAGE_MOST;
use crate::wire::{
    CursorTold, EndReason, MenuItemStateTold, MenuItemTold, PanelKindTold, PanelTold, ToViewer,
    WarningCode, WindowKindTold, WindowTold,
};

/// The most bytes a panel's entries take in its message: three quarters of the longest message, which leaves the rest
/// for the panel's name, types and message.
const PANEL_FILES_MOST: usize = MESSAGE_MOST as usize / 4 * 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PointerAction {
    /// A button went down.
    Down,
    /// The button that went down came up.
    Up,
    /// The pointer moved, dragging while a button is down.
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PointerButton {
    /// The primary button.
    Left,
    /// The secondary button.
    Right,
    /// The wheel's button.
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WheelStep {
    /// Lines, as a mouse wheel's notches turn.
    Line,
    /// Region points, as a trackpad scrolls.
    Point,
}

/// A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.
/// Inputs carry a sequence number that the frames encoded after the sender applied it repeat back, and modifiers as
/// bits: 1 Shift, 2 Control, 4 Option, 8 Command, 16 Caps Lock.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "t", rename_all = "kebab-case")]
pub(crate) enum FromViewer {
    /// A button went down or up, or the pointer moved, at `x`, `y` in region points. An up releases the button held,
    /// and a move drags it; neither reads `button`, and a move does not read `clicks`.
    Pointer {
        seq: u64,
        kind: PointerAction,
        button: PointerButton,
        x: f64,
        y: f64,
        /// The click count of a down or up: 2 for the second click of a double click.
        clicks: u32,
        mods: u32,
    },
    /// The pointer moved by `dx`, `dy` points without a place, as in a drag the plugin hides the cursor for.
    Motion {
        seq: u64,
        dx: f64,
        dy: f64,
        mods: u32,
    },
    /// The wheel or a trackpad scrolled by `dx`, `dy` at `x`, `y`.
    Wheel {
        seq: u64,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        unit: WheelStep,
        mods: u32,
    },
    /// A key went down or up.
    Key {
        seq: u64,
        down: bool,
        /// Its macOS virtual key code.
        code: u16,
        /// The characters it types, as AppKit's `characters`.
        chars: String,
        /// The characters it types with Shift but no other modifier, as AppKit's `charactersIgnoringModifiers`.
        bare: String,
        /// Whether the key is held and repeats.
        repeat: bool,
        mods: u32,
    },
    /// Text typed without a key AppKit knows, or composed by an input method.
    Text { seq: u64, text: String },
    /// The modifiers held changed with no other input.
    Mods { seq: u64, mods: u32 },
    /// Releases a held button, the keys down and the modifiers, as when the viewer lost the focus.
    Release,
    /// Chooses the item of an open menu at `path`: an item's `index` in the menu, then one in its submenu, and so on to
    /// the item chosen.
    MenuChoose { menu: u64, path: Vec<usize> },
    /// Closes an open menu without a choice.
    MenuClose { menu: u64 },
    /// Moves a window the plugin opened, by its `id` in `windows`, so its top-left corner is at `x`, `y`: input
    /// cannot drag a title bar, which the window server tracks.
    WindowMove { window: u64, x: f64, y: f64 },
    /// Closes a window the plugin opened, by its `id` in `windows`, as its close button does.
    WindowClose { window: u64 },
    /// Names of entries in the folder the panel listed, or none to cancel.
    PanelAnswer {
        panel: u64,
        names: Option<Vec<String>>,
    },
    /// Asks for a key frame, as when the browser lost a picture it needs. It and `ping` are not a person's action, which
    /// the idle limit counts from.
    KeyFrame,
    /// Asks for a `pong` with the same `c`, such as the viewer's clock, to time the round trip.
    Ping { c: f64 },
    /// Plays the preview from where it stands; from the file's start, after the plugins are reset.
    Play,
    /// Stops the preview where it stands.
    Stop,
    /// Moves the preview to `position` seconds into the file.
    Seek { position: f64 },
    /// Plays the file over and over, or once.
    Loop { on: bool },
    /// Plays the file as if the chain were not there, or through it.
    Bypass { on: bool },
    /// Puts the preview at the start of its file `index`, of the `files` the `transport` message counts; it plays on
    /// if it was playing.
    File { index: usize },
}

/// Whether `name` names an entry of a folder and nothing outside it.
fn is_entry_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != ".." && name != "."
}

impl FromViewer {
    /// The input's sequence number, for the inputs a viewer times.
    pub(crate) fn seq(&self) -> Option<u64> {
        match self {
            Self::Pointer { seq, .. }
            | Self::Motion { seq, .. }
            | Self::Wheel { seq, .. }
            | Self::Key { seq, .. }
            | Self::Text { seq, .. }
            | Self::Mods { seq, .. } => Some(*seq),
            Self::Release
            | Self::MenuChoose { .. }
            | Self::MenuClose { .. }
            | Self::WindowMove { .. }
            | Self::WindowClose { .. }
            | Self::PanelAnswer { .. }
            | Self::KeyFrame
            | Self::Ping { .. }
            | Self::Play
            | Self::Stop
            | Self::Seek { .. }
            | Self::Loop { .. }
            | Self::Bypass { .. }
            | Self::File { .. } => None,
        }
    }

    /// The remote command for an input or a menu or panel answer. `waiting` gives a waiting panel as the viewers were
    /// told it, with the folder it listed, which its answer names entries in: a viewer never names a path on this
    /// Mac. An open panel's answer takes only entries it listed, and one of them unless it takes several; a save
    /// panel's takes the name the person wrote.
    pub(crate) fn command(
        self,
        editor: EditorId,
        waiting: impl Fn(u64) -> Option<PanelTold>,
    ) -> Option<Command> {
        let modifiers = Modifiers::from_bits_truncate;
        Some(match self {
            Self::Pointer {
                kind,
                button,
                x,
                y,
                clicks,
                mods,
                ..
            } => {
                let kind = match kind {
                    PointerAction::Down => PointerKind::Down,
                    PointerAction::Up => PointerKind::Up,
                    PointerAction::Move => PointerKind::Move,
                };
                let button = match button {
                    PointerButton::Left => Button::Left,
                    PointerButton::Right => Button::Right,
                    PointerButton::Middle => Button::Middle,
                };
                Command::Pointer(PointerInput::new(
                    editor,
                    kind,
                    button,
                    Point::new(x, y),
                    clicks,
                    modifiers(mods),
                ))
            }
            Self::Motion { dx, dy, mods, .. } => {
                Command::Motion(MotionInput::new(editor, dx, dy, modifiers(mods)))
            }
            Self::Wheel {
                x,
                y,
                dx,
                dy,
                unit,
                mods,
                ..
            } => {
                let unit = match unit {
                    WheelStep::Line => WheelUnit::Line,
                    WheelStep::Point => WheelUnit::Point,
                };
                Command::Wheel(WheelInput::new(
                    editor,
                    Point::new(x, y),
                    dx,
                    dy,
                    unit,
                    modifiers(mods),
                ))
            }
            Self::Key {
                down,
                code,
                chars,
                bare,
                repeat,
                mods,
                ..
            } => Command::Key(KeyInput::new(
                editor,
                down,
                code,
                chars,
                bare,
                repeat,
                modifiers(mods),
            )),
            Self::Text { text, .. } => Command::Text(TextInput::new(editor, text)),
            Self::Mods { mods, .. } => {
                Command::Modifiers(ModifiersInput::new(editor, modifiers(mods)))
            }
            Self::Release => Command::ReleaseAll(editor),
            Self::MenuChoose { menu, path } => {
                Command::ChooseMenuItem(MenuChoice::new(MenuId(menu), path))
            }
            Self::MenuClose { menu } => Command::CloseMenu(MenuId(menu)),
            Self::WindowMove { window, x, y } => {
                Command::MoveWindow(WindowMove::new(editor, window, Point::new(x, y)))
            }
            Self::WindowClose { window } => Command::CloseWindow(WindowClose::new(editor, window)),
            Self::PanelAnswer { panel, names } => {
                let told = waiting(panel)?;
                let most = if told.multiple { usize::MAX } else { 1 };
                let paths = names.map(|names| {
                    names
                        .iter()
                        .filter(|name| {
                            is_entry_name(name)
                                && (told.kind == PanelKindTold::Save || told.files.contains(name))
                        })
                        .take(most)
                        .map(|name| told.path.join(name))
                        .collect::<Vec<PathBuf>>()
                });
                Command::AnswerPanel(PanelAnswer::new(PanelId(panel), paths))
            }
            Self::KeyFrame
            | Self::Ping { .. }
            | Self::Play
            | Self::Stop
            | Self::Seek { .. }
            | Self::Loop { .. }
            | Self::Bypass { .. }
            | Self::File { .. } => return None,
        })
    }
}

fn cursor_shape(shape: &CursorShape) -> CursorTold {
    let name = match shape {
        CursorShape::IBeam => "text",
        CursorShape::IBeamVertical => "vertical-text",
        CursorShape::PointingHand => "pointer",
        CursorShape::Crosshair => "crosshair",
        CursorShape::OpenHand => "grab",
        CursorShape::ClosedHand => "grabbing",
        CursorShape::ResizeLeft => "w-resize",
        CursorShape::ResizeRight => "e-resize",
        CursorShape::ResizeLeftRight => "ew-resize",
        CursorShape::ResizeUp => "n-resize",
        CursorShape::ResizeDown => "s-resize",
        CursorShape::ResizeUpDown => "ns-resize",
        CursorShape::DragLink => "alias",
        CursorShape::DragCopy => "copy",
        CursorShape::OperationNotAllowed => "not-allowed",
        CursorShape::ContextualMenu => "context-menu",
        CursorShape::Image(image) => {
            return CursorTold::Image {
                png: STANDARD.encode(&image.png),
                width: image.width,
                height: image.height,
                hot: [image.hot_spot.x, image.hot_spot.y],
            };
        }
        // The arrow, the disappearing item and every other shape show as the arrow.
        CursorShape::Arrow | CursorShape::DisappearingItem | _ => "default",
    };
    CursorTold::Named(name)
}

fn menu_items(items: &[MenuItem]) -> Vec<MenuItemTold> {
    items
        .iter()
        .map(|item| MenuItemTold {
            index: item.index,
            title: item.title.clone(),
            enabled: item.enabled,
            state: match item.state {
                MenuItemState::On => MenuItemStateTold::On,
                MenuItemState::Mixed => MenuItemStateTold::Mixed,
                MenuItemState::Off | _ => MenuItemStateTold::Off,
            },
            separator: item.separator,
            submenu: menu_items(&item.submenu),
        })
        .collect()
}

/// The entries of `folder` a panel may choose from: files, folders and bundles such as `.vst3`, through symbolic
/// links, without hidden ones.
fn list_folder(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| std::fs::metadata(entry.path()).is_ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// The first of `names` that take up to `most` bytes as JSON, and how many are left out.
fn fitting(mut names: Vec<String>, most: usize) -> (Vec<String>, usize) {
    let mut bytes = 0usize;
    let kept = names
        .iter()
        .take_while(|name| {
            // The name between quotes, its characters escaped, and a comma.
            bytes = bytes.saturating_add(Value::from(name.as_str()).to_string().len() + 1);
            bytes <= most
        })
        .count();
    let omitted = names.len() - kept;
    names.truncate(kept);
    (names, omitted)
}

/// What a helper notice comes to.
#[derive(Debug, PartialEq)]
pub(crate) enum Passed {
    /// A message for the viewers.
    Told(ToViewer),
    /// An answer the plugin gets at once, without the viewers.
    Answered(Command),
}

/// What a helper notice comes to, or none for a notice viewers have no use for. A panel lists the folder `place`
/// gives for it, and without one is cancelled.
pub(crate) fn notice(
    notice: &Notice,
    place: impl FnOnce(&PanelRequest) -> Option<PathBuf>,
) -> Option<Passed> {
    Some(Passed::Told(match notice {
        Notice::Windows { windows, .. } => ToViewer::Windows {
            windows: windows
                .iter()
                .map(|window| WindowTold {
                    id: window.id,
                    kind: match window.kind {
                        WindowKind::Editor => WindowKindTold::Editor,
                        WindowKind::Menu => WindowKindTold::Menu,
                        WindowKind::Dialog => WindowKindTold::Dialog,
                        WindowKind::Popup => WindowKindTold::Popup,
                        _ => WindowKindTold::Other,
                    },
                    x: window.frame.x,
                    y: window.frame.y,
                    w: window.frame.width,
                    h: window.frame.height,
                    outside: window.outside,
                    closable: window.closable,
                })
                .collect(),
        },
        Notice::EditorClosed { slot, .. } => ToViewer::EditorClosed { slot: *slot },
        Notice::Nested { depth, .. } => ToViewer::Nested { depth: *depth },
        Notice::Cursor { shape, hidden, .. } => ToViewer::Cursor {
            shape: cursor_shape(shape),
            hidden: *hidden,
        },
        Notice::MenuOpened {
            menu, items, frame, ..
        } => ToViewer::MenuOpened {
            menu: menu.0,
            items: menu_items(items),
            frame: frame.map(|frame| [frame.x, frame.y, frame.width, frame.height]),
        },
        Notice::MenuClosed { menu, .. } => ToViewer::MenuClosed { menu: menu.0 },
        Notice::PanelRequested { panel, request, .. } => {
            let Some(folder) = place(request) else {
                return Some(Passed::Answered(Command::AnswerPanel(PanelAnswer::new(
                    *panel, None,
                ))));
            };
            let save = request.kind == PanelKind::Save;
            let (files, omitted) = fitting(list_folder(&folder), PANEL_FILES_MOST);
            ToViewer::Panel {
                panel: PanelTold {
                    panel: panel.0,
                    kind: if save {
                        PanelKindTold::Save
                    } else {
                        PanelKindTold::Open
                    },
                    name: request.name.clone(),
                    types: request.types.clone(),
                    multiple: request.multiple,
                    directories: request.directories,
                    message: request.message.clone(),
                    folder: folder
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    files,
                    omitted,
                    path: folder,
                },
            }
        }
        Notice::PanelFinished { panel, .. } => ToViewer::PanelFinished { panel: panel.0 },
        Notice::OpenUrl { url, .. } => ToViewer::OpenUrl { url: url.clone() },
        Notice::RevealFiles { paths, .. } => ToViewer::Reveal {
            names: paths
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect(),
        },
        Notice::DisplayLost => ToViewer::DisplayLost,
        _ => return None,
    }))
}

/// Why a session ended, as its `ended` message tells viewers and [`App::ended`](crate::App::ended) tells the
/// application.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ending {
    /// No one did anything in the session for its idle limit.
    Idle,
    /// The management API closed it.
    Closed,
    /// The sender stopped.
    ServerStopped,
    /// The helper's remote session broke while the session ran; the error it broke with.
    SessionFailed(String),
}

impl Ending {
    /// The reason viewers tell the ending by.
    pub(crate) fn reason(&self) -> EndReason {
        match self {
            Self::Idle => EndReason::Idle,
            Self::Closed => EndReason::Closed,
            Self::ServerStopped => EndReason::ServerStopped,
            Self::SessionFailed(_) => EndReason::SessionFailed,
        }
    }
}

/// The `ended` message, with the error as its `detail` when one ended the session.
pub(crate) fn ended(ending: &Ending) -> ToViewer {
    ToViewer::Ended {
        reason: ending.reason(),
        detail: match ending {
            Ending::SessionFailed(error) => Some(error.clone()),
            Ending::Idle | Ending::Closed | Ending::ServerStopped => None,
        },
    }
}

/// The `warning` message, with what went wrong, in English, as its `detail`.
pub(crate) fn warning(code: WarningCode, detail: &str) -> ToViewer {
    ToViewer::Warning {
        code,
        detail: detail.to_owned(),
    }
}

/// The `stopped` message: the capture stopped, for the reason in its `detail`.
pub(crate) fn stopped(detail: &str) -> ToViewer {
    ToViewer::Stopped {
        detail: detail.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_panel_answer_names_only_entries_of_the_listed_folder() {
        let message: FromViewer = serde_json::from_str(
            r#"{"t":"panel-answer","panel":3,"names":["a.vstpreset","../b","/etc/passwd","..",""]}"#,
        )
        .expect("a viewer message");

        let command = message.command(EditorId(1), |panel| {
            (panel == 3).then(|| waiting(PanelKindTold::Save, false, &[]))
        });

        assert_eq!(
            command,
            Some(Command::AnswerPanel(PanelAnswer::new(
                PanelId(3),
                Some(vec![PathBuf::from("/Library/Presets/a.vstpreset")]),
            )))
        );
    }

    /// A panel of `kind` waiting in `/Library/Presets`, which listed `files`.
    fn waiting(kind: PanelKindTold, multiple: bool, files: &[&str]) -> PanelTold {
        PanelTold {
            panel: 3,
            kind,
            name: String::new(),
            types: Vec::new(),
            multiple,
            directories: false,
            message: String::new(),
            folder: "Presets".to_owned(),
            files: files.iter().map(|&file| file.to_owned()).collect(),
            omitted: 0,
            path: PathBuf::from("/Library/Presets"),
        }
    }

    #[test]
    fn an_open_panels_answer_names_only_entries_it_listed_and_one_unless_it_takes_several() {
        let answer = |multiple: bool| {
            let message: FromViewer = serde_json::from_str(
                r#"{"t":"panel-answer","panel":3,"names":[".ssh","b.vstpreset","a.vstpreset"]}"#,
            )
            .expect("a viewer message");
            message.command(EditorId(1), |_| {
                Some(waiting(
                    PanelKindTold::Open,
                    multiple,
                    &["a.vstpreset", "b.vstpreset"],
                ))
            })
        };
        let paths = |names: &[&str]| {
            Some(Command::AnswerPanel(PanelAnswer::new(
                PanelId(3),
                Some(
                    names
                        .iter()
                        .map(|name| Path::new("/Library/Presets").join(name))
                        .collect(),
                ),
            )))
        };

        assert_eq!(answer(false), paths(&["b.vstpreset"]));
        assert_eq!(answer(true), paths(&["b.vstpreset", "a.vstpreset"]));
    }

    fn open_panel(directory: Option<&str>) -> Notice {
        Notice::panel_requested(
            PanelId(2),
            PanelRequest::new(
                PanelKind::Open,
                directory.map(PathBuf::from),
                "",
                Vec::new(),
                "",
            ),
        )
    }

    #[test]
    fn a_panel_tells_the_viewers_its_folders_name_and_entries_but_never_its_path() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");

        let passed = notice(&open_panel(Some("/Library")), |_| Some(folder.clone()));

        let Some(Passed::Told(message)) = passed else {
            panic!("the viewers are not told of the panel: {passed:?}");
        };
        let text = serde_json::to_string(&message).expect("a message");
        let json: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(json["folder"], "src");
        assert!(
            json["files"]
                .as_array()
                .is_some_and(|files| files.contains(&json!("protocol.rs"))),
            "{json}"
        );
        assert!(!text.contains(env!("CARGO_MANIFEST_DIR")), "{text}");
    }

    #[test]
    fn a_panel_leaves_out_the_entries_that_do_not_fit_and_counts_them() {
        let names = || ["a", "\"", "c"].map(str::to_owned).to_vec();
        // `"a",` takes 4 bytes and `"\"",` 5.
        assert_eq!(fitting(names(), 13), (names(), 0));
        assert_eq!(fitting(names(), 12), (names()[..2].to_vec(), 1));
        assert_eq!(fitting(names(), 8), (names()[..1].to_vec(), 2));
    }

    #[test]
    fn a_panel_given_no_folder_is_cancelled_without_telling_the_viewers() {
        let passed = notice(&open_panel(None), |_| None);

        assert_eq!(
            passed,
            Some(Passed::Answered(Command::AnswerPanel(PanelAnswer::new(
                PanelId(2),
                None
            ))))
        );
    }

    #[test]
    fn a_window_move_moves_that_window_of_the_shown_editor() {
        let message: FromViewer =
            serde_json::from_str(r#"{"t":"window-move","window":42,"x":120.5,"y":80}"#)
                .expect("a viewer message");

        assert_eq!(
            message.command(EditorId(1), |_| None),
            Some(Command::MoveWindow(WindowMove::new(
                EditorId(1),
                42,
                Point::new(120.5, 80.0),
            )))
        );
    }

    #[test]
    fn a_window_close_closes_that_window_of_the_shown_editor() {
        let message: FromViewer =
            serde_json::from_str(r#"{"t":"window-close","window":42}"#).expect("a viewer message");

        assert_eq!(
            message.command(EditorId(1), |_| None),
            Some(Command::CloseWindow(WindowClose::new(EditorId(1), 42)))
        );
    }

    #[test]
    fn an_answer_to_a_panel_that_does_not_wait_is_dropped() {
        let message = FromViewer::PanelAnswer {
            panel: 3,
            names: None,
        };

        assert_eq!(message.command(EditorId(1), |_| None), None);
    }

    #[test]
    fn only_an_ended_message_of_a_failure_tells_its_detail() {
        let endings = [
            Ending::Idle,
            Ending::Closed,
            Ending::ServerStopped,
            Ending::SessionFailed("the helper hung up".to_owned()),
        ];

        for ending in endings {
            let message = serde_json::to_value(ended(&ending)).unwrap();
            let detail = match &ending {
                Ending::SessionFailed(error) => json!(error),
                Ending::Idle | Ending::Closed | Ending::ServerStopped => Value::Null,
            };
            assert_eq!(message["detail"], detail, "{message}");
        }
    }

    #[test]
    fn every_warning_message_tells_its_detail() {
        let warnings = [
            WarningCode::NotUndone,
            WarningCode::PreviewNotStarted,
            WarningCode::VideoNotStarted,
            WarningCode::FileNotLoaded,
            WarningCode::EditorNotShown,
            WarningCode::RegionNotGrown,
        ];

        for case in warnings {
            let message = serde_json::to_value(warning(case, "what went wrong")).unwrap();
            assert_eq!(message["detail"], "what went wrong");
        }
    }

    #[test]
    fn a_stopped_message_tells_its_detail() {
        let message = serde_json::to_value(stopped("the display went away")).unwrap();

        assert_eq!(message["detail"], "the display went away");
    }
}
