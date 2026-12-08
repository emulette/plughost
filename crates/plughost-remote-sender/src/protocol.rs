//! The JSON a viewer and the sender exchange on the `control` data channel. The viewer's input becomes plughost
//! remote commands; the helper's notices become messages for the viewer, as do the session's ending and warnings.
//! Points and sizes are region points.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use plughost::remote::{
    Button, Command, CursorShape, EditorId, KeyInput, MenuChoice, MenuId, MenuItem, MenuItemState,
    Modifiers, ModifiersInput, MotionInput, Notice, PanelAnswer, PanelId, PanelKind, Point,
    PointerInput, PointerKind, TextInput, WheelInput, WheelUnit, WindowClose, WindowKind,
    WindowMove,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PointerAction {
    Down,
    Up,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WheelStep {
    Line,
    Point,
}

/// A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.
/// Inputs carry a sequence number that the frames encoded after the sender applied it repeat back.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum FromViewer {
    Pointer {
        seq: u64,
        kind: PointerAction,
        button: PointerButton,
        x: f64,
        y: f64,
        clicks: u32,
        mods: u32,
    },
    Motion {
        seq: u64,
        dx: f64,
        dy: f64,
        mods: u32,
    },
    Wheel {
        seq: u64,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        unit: WheelStep,
        mods: u32,
    },
    Key {
        seq: u64,
        down: bool,
        code: u16,
        chars: String,
        bare: String,
        repeat: bool,
        mods: u32,
    },
    Text {
        seq: u64,
        text: String,
    },
    Mods {
        seq: u64,
        mods: u32,
    },
    Release,
    MenuChoose {
        menu: u64,
        path: Vec<usize>,
    },
    MenuClose {
        menu: u64,
    },
    /// Moves a window the plug-in opened, by its `id` in `windows`, so its top-left corner is at `x`, `y`: input
    /// cannot drag a title bar, which the window server tracks.
    WindowMove {
        window: u64,
        x: f64,
        y: f64,
    },
    /// Closes a window the plug-in opened, by its `id` in `windows`, as its close button does.
    WindowClose {
        window: u64,
    },
    /// Names of entries in the folder the panel listed, or none to cancel.
    PanelAnswer {
        panel: u64,
        names: Option<Vec<String>>,
    },
    KeyFrame,
    Ping {
        c: f64,
    },
    /// Plays the preview from where it stands; from the file's start, after the plug-ins are reset.
    Play,
    Stop,
    /// Moves the preview to `position` seconds into the file.
    Seek {
        position: f64,
    },
    /// Plays the file over and over, or once.
    Loop {
        on: bool,
    },
    /// Plays the file as if the chain were not there, or through it.
    Bypass {
        on: bool,
    },
    /// Plays the target's file `index` from its start.
    File {
        index: usize,
    },
}

/// Whether `name` names an entry of a folder and nothing outside it.
fn is_entry_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != ".." && name != "."
}

impl FromViewer {
    /// The input's sequence number, for the inputs a viewer times.
    pub fn seq(&self) -> Option<u64> {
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

    /// The remote command for an input or a menu or panel answer. `panel_folder` gives the folder a waiting panel
    /// listed, which its answer names entries in: a viewer never names a path on this Mac.
    pub fn command(
        self,
        editor: EditorId,
        panel_folder: impl Fn(u64) -> Option<PathBuf>,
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
                let folder = panel_folder(panel)?;
                let paths = names.map(|names| {
                    names
                        .iter()
                        .filter(|name| is_entry_name(name))
                        .map(|name| folder.join(name))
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

fn cursor_shape(shape: &CursorShape) -> Value {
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
            return json!({
                "png": STANDARD.encode(&image.png),
                "width": image.width,
                "height": image.height,
                "hot": [image.hot_spot.x, image.hot_spot.y],
            });
        }
        // The arrow, the disappearing item and every other shape show as the arrow.
        CursorShape::Arrow | CursorShape::DisappearingItem | _ => "default",
    };
    json!(name)
}

fn menu_items(items: &[MenuItem]) -> Value {
    let items: Vec<Value> = items
        .iter()
        .map(|item| {
            let state = match item.state {
                MenuItemState::On => "on",
                MenuItemState::Mixed => "mixed",
                MenuItemState::Off | _ => "off",
            };
            json!({
                "index": item.index,
                "title": item.title,
                "enabled": item.enabled,
                "state": state,
                "separator": item.separator,
                "submenu": menu_items(&item.submenu),
            })
        })
        .collect();
    Value::Array(items)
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

/// The message for a helper notice, or none for a notice viewers have no use for. A panel lists the folder it asks
/// in, or `panel_folder` when it names none or saves.
pub fn notice(notice: &Notice, panel_folder: &Path) -> Option<Value> {
    Some(match notice {
        Notice::Windows { windows, .. } => {
            let windows: Vec<Value> = windows
                .iter()
                .map(|window| {
                    let kind = match window.kind {
                        WindowKind::Editor => "editor",
                        WindowKind::Menu => "menu",
                        WindowKind::Dialog => "dialog",
                        WindowKind::Popup => "popup",
                        _ => "other",
                    };
                    json!({
                        "id": window.id,
                        "kind": kind,
                        "x": window.frame.x,
                        "y": window.frame.y,
                        "w": window.frame.width,
                        "h": window.frame.height,
                        "outside": window.outside,
                    })
                })
                .collect();
            json!({ "t": "windows", "windows": windows })
        }
        Notice::EditorClosed { slot, .. } => json!({ "t": "editor-closed", "slot": slot }),
        Notice::Nested { depth, .. } => json!({ "t": "nested", "depth": depth }),
        Notice::Cursor { shape, hidden, .. } => {
            json!({ "t": "cursor", "shape": cursor_shape(shape), "hidden": hidden })
        }
        Notice::MenuOpened {
            menu, items, frame, ..
        } => {
            let frame = frame.map(|frame| json!([frame.x, frame.y, frame.width, frame.height]));
            json!({ "t": "menu-opened", "menu": menu.0, "items": menu_items(items), "frame": frame })
        }
        Notice::MenuClosed { menu, .. } => json!({ "t": "menu-closed", "menu": menu.0 }),
        Notice::PanelRequested { panel, request, .. } => {
            let save = request.kind == PanelKind::Save;
            let folder = match &request.directory {
                Some(directory) if !save => directory.as_path(),
                _ => panel_folder,
            };
            json!({
                "t": "panel",
                "panel": panel.0,
                "kind": if save { "save" } else { "open" },
                "name": request.name,
                "types": request.types,
                "multiple": request.multiple,
                "directories": request.directories,
                "message": request.message,
                "directory": folder.to_string_lossy(),
                "files": list_folder(folder),
            })
        }
        Notice::PanelFinished { panel, .. } => json!({ "t": "panel-finished", "panel": panel.0 }),
        Notice::OpenUrl { url, .. } => json!({ "t": "open-url", "url": url }),
        Notice::RevealFiles { paths, .. } => {
            let names: Vec<String> = paths
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect();
            json!({ "t": "reveal", "names": names })
        }
        Notice::DisplayLost => json!({ "t": "display-lost" }),
        _ => return None,
    })
}

/// Why a session ended, as its `ended` message tells viewers.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The code viewers tell the ending by.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Closed => "CLOSED",
            Self::ServerStopped => "SERVER_STOPPED",
            Self::SessionFailed(_) => "SESSION_FAILED",
        }
    }
}

/// What went wrong in a session that runs on, as its `warning` message tells viewers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    /// A change a plug-in refused was not undone.
    NotUndone,
    /// The preview did not start again.
    PreviewNotStarted,
    /// No video encoder could be made for the capture.
    VideoNotStarted,
    /// The target file a viewer chose could not be played.
    FileNotLoaded,
    /// After a refused change, the editor shown before could not be shown again.
    EditorNotShown,
    /// The capture's region or the chain's remote region could not grow.
    RegionNotGrown,
}

impl Warning {
    /// The code viewers tell the warning by.
    pub fn code(self) -> &'static str {
        match self {
            Self::NotUndone => "NOT_UNDONE",
            Self::PreviewNotStarted => "PREVIEW_NOT_STARTED",
            Self::VideoNotStarted => "VIDEO_NOT_STARTED",
            Self::FileNotLoaded => "FILE_NOT_LOADED",
            Self::EditorNotShown => "EDITOR_NOT_SHOWN",
            Self::RegionNotGrown => "REGION_NOT_GROWN",
        }
    }
}

/// The `ended` message, with the error as its `detail` when one ended the session.
pub fn ended(ending: &Ending) -> Value {
    match ending {
        Ending::SessionFailed(error) => {
            json!({ "t": "ended", "reason": ending.code(), "detail": error })
        }
        _ => json!({ "t": "ended", "reason": ending.code() }),
    }
}

/// The `warning` message, with what went wrong, in English, as its `detail`.
pub fn warning(warning: Warning, detail: &str) -> Value {
    json!({ "t": "warning", "code": warning.code(), "detail": detail })
}

/// The `stopped` message: the capture stopped, for the reason in its `detail`.
pub fn stopped(detail: &str) -> Value {
    json!({ "t": "stopped", "detail": detail })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::contract;

    #[test]
    fn a_panel_answer_names_only_entries_of_the_listed_folder() {
        let message: FromViewer = serde_json::from_str(
            r#"{"t":"panel-answer","panel":3,"names":["a.vstpreset","../b","/etc/passwd","..",""]}"#,
        )
        .expect("a viewer message");

        let command = message.command(EditorId(1), |panel| {
            (panel == 3).then(|| PathBuf::from("/Library/Presets"))
        });

        assert_eq!(
            command,
            Some(Command::AnswerPanel(PanelAnswer::new(
                PanelId(3),
                Some(vec![PathBuf::from("/Library/Presets/a.vstpreset")]),
            )))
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
    fn every_ending_is_an_ended_message_of_the_contract_and_only_a_failure_tells_its_detail() {
        let messages = contract::viewer("serverMessage");
        let endings = [
            Ending::Idle,
            Ending::Closed,
            Ending::ServerStopped,
            Ending::SessionFailed("the helper hung up".to_owned()),
        ];

        let mut reasons = BTreeSet::new();
        for ending in endings {
            let message = ended(&ending);
            contract::assert_matches(&messages, &message);
            assert_eq!(message["reason"], ending.code());
            let detail = match &ending {
                Ending::SessionFailed(error) => json!(error),
                Ending::Idle | Ending::Closed | Ending::ServerStopped => Value::Null,
            };
            assert_eq!(message["detail"], detail, "{message}");
            reasons.insert(ending.code().to_owned());
        }

        assert_eq!(reasons, contract::codes("endReasons"));
    }

    #[test]
    fn every_warning_is_a_warning_message_of_the_contract_with_its_detail() {
        let messages = contract::viewer("serverMessage");
        let warnings = [
            Warning::NotUndone,
            Warning::PreviewNotStarted,
            Warning::VideoNotStarted,
            Warning::FileNotLoaded,
            Warning::EditorNotShown,
            Warning::RegionNotGrown,
        ];

        let mut codes = BTreeSet::new();
        for case in warnings {
            let message = warning(case, "what went wrong");
            contract::assert_matches(&messages, &message);
            assert_eq!(message["code"], case.code());
            assert_eq!(message["detail"], "what went wrong");
            codes.insert(case.code().to_owned());
        }

        assert_eq!(codes, contract::codes("warningCodes"));
    }

    #[test]
    fn a_stopped_capture_is_a_stopped_message_of_the_contract_with_its_detail() {
        let message = stopped("the display went away");

        contract::assert_matches(&contract::viewer("serverMessage"), &message);
        assert_eq!(message["detail"], "the display went away");
    }
}
