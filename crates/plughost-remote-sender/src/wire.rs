//! What the sender sends a viewer on the `control` data channel, one JSON object a message, told apart by its `t`.
//! Points and sizes are region points.

use std::path::PathBuf;

use serde::Serialize;

use crate::errors;

/// A message to a viewer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum ToViewer {
    /// What a joining viewer gets first: the session, its chain, its region, how many encoded pixels a region point
    /// takes, and how long the session lives without anything a person did.
    #[serde(rename_all = "camelCase")]
    Hello {
        session: u64,
        #[serde(flatten)]
        chain: ChainTold,
        width: f64,
        height: f64,
        /// Encoded pixels per region point.
        scale: f64,
        idle_limit_ms: u64,
    },
    /// The chain or the shown editor changed.
    Chain {
        #[serde(flatten)]
        chain: ChainTold,
    },
    /// The region grew to this size.
    Region {
        width: f64,
        height: f64,
    },
    /// The windows the plugin has open, front to back.
    Windows {
        windows: Vec<WindowTold>,
    },
    /// The pointer's shape over the editor.
    Cursor {
        shape: CursorTold,
        hidden: bool,
    },
    /// The main thread's loops nest `depth` deep: a modal window, menu or panel runs while it is not 0.
    Nested {
        depth: u32,
    },
    /// The plugin opened a menu, which the viewer draws; `frame` is its window's `[x, y, width, height]`.
    MenuOpened {
        menu: u64,
        items: Vec<MenuItemTold>,
        frame: Option<[f64; 4]>,
    },
    MenuClosed {
        menu: u64,
    },
    /// The plugin asks for a file panel, which the viewer answers.
    Panel {
        #[serde(flatten)]
        panel: PanelTold,
    },
    PanelFinished {
        panel: u64,
    },
    /// The plugin asks to open a URL.
    OpenUrl {
        url: String,
    },
    /// The plugin asks to show files; their names.
    Reveal {
        names: Vec<String>,
    },
    /// The plugin closed the editor of the slot.
    EditorClosed {
        slot: usize,
    },
    /// The session's display went away.
    DisplayLost,
    /// The picture stopped; the session and its chain go on until closed.
    Stopped {
        detail: String,
    },
    /// The session ended; nothing follows.
    Ended {
        reason: EndReason,
        /// The error that ended it, for a failed session.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
        detail: Option<String>,
    },
    /// Something went wrong in a session that runs on.
    Warning {
        code: WarningCode,
        detail: String,
    },
    /// The answer to a viewer's `ping`, with its `c`.
    Pong {
        c: f64,
    },
    /// Sent before each video frame: its RTP timestamp, the last input it shows and how long it took to encode.
    #[serde(rename_all = "camelCase")]
    Frame {
        ts: u32,
        input: u64,
        encode_micros: u64,
    },
    /// The encoder's totals since the session started, and the seconds since then.
    #[serde(rename_all = "camelCase")]
    Stats {
        frames: u64,
        bytes: u64,
        dropped: u64,
        encode_micros: u64,
        uptime: f64,
    },
    /// Where the preview stands.
    Transport {
        #[serde(flatten)]
        transport: TransportTold,
    },
}

impl ToViewer {
    /// The message as the text the `control` channel carries.
    pub fn to_text(&self) -> String {
        // Every field is a string, a number, a bool or a list or struct of them, which always serialize.
        serde_json::to_string(self).expect(errors::WIRE_SERIALIZE)
    }
}

/// The chain as a viewer is told it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, schemars(rename = "ChainInfo"))]
pub struct ChainTold {
    /// Each slot's plugin title, in slot order.
    pub plugins: Vec<String>,
    /// Whether each slot is off.
    pub bypass: Vec<bool>,
    /// The slot whose plugin turns a mono chain stereo.
    pub stereo_from: Option<usize>,
    /// The slot whose editor is shown.
    pub shown: usize,
    /// The shown editor.
    pub editor: u64,
    /// Whether the preview runs.
    pub audio: bool,
}

/// A window the plugin has open.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "WindowInfo"))]
pub struct WindowTold {
    pub id: u64,
    pub kind: WindowKindTold,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// The window lies outside the session's region.
    pub outside: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "WindowKind"))]
pub enum WindowKindTold {
    Editor,
    Menu,
    Dialog,
    Popup,
    Other,
}

/// A pointer shape: a CSS cursor name, or an image.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
#[cfg_attr(test, schemars(rename = "Cursor"))]
pub enum CursorTold {
    Named(&'static str),
    Image {
        /// The PNG, in base64.
        png: String,
        width: f64,
        height: f64,
        /// The hot spot, in points from the image's top-left corner.
        hot: [f64; 2],
    },
}

/// One item of a menu the plugin opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "MenuItem"))]
pub struct MenuItemTold {
    pub index: usize,
    pub title: String,
    pub enabled: bool,
    pub state: MenuItemStateTold,
    pub separator: bool,
    pub submenu: Vec<MenuItemTold>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "MenuItemState"))]
pub enum MenuItemStateTold {
    Off,
    On,
    Mixed,
}

/// A file panel the plugin asks for, with the entries of the folder it lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "PanelInfo"))]
pub struct PanelTold {
    pub panel: u64,
    pub kind: PanelKindTold,
    /// The name a save panel suggests.
    pub name: String,
    /// The file types it takes.
    pub types: Vec<String>,
    pub multiple: bool,
    /// The panel picks folders rather than files.
    pub directories: bool,
    pub message: String,
    pub directory: String,
    pub files: Vec<String>,
    /// The folder the answer's names are entries of.
    #[serde(skip)]
    pub folder: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "PanelKind"))]
pub enum PanelKindTold {
    Open,
    Save,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EndReason {
    /// No one did anything in the session for its idle limit.
    Idle,
    /// The application closed it.
    Closed,
    /// The sender stopped.
    ServerStopped,
    /// The helper's remote session broke while the session ran.
    SessionFailed,
}

/// What went wrong in a session that runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WarningCode {
    /// A change a plugin refused was not undone.
    NotUndone,
    /// The preview did not start again.
    PreviewNotStarted,
    /// No video encoder could be made for the capture.
    VideoNotStarted,
    /// The file a viewer chose could not be played.
    FileNotLoaded,
    /// After a refused change, the editor shown before could not be shown again.
    EditorNotShown,
    /// The capture's region or the chain's remote region could not grow.
    RegionNotGrown,
}

/// Where the preview stands, in seconds of the file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "TransportInfo"))]
pub struct TransportTold {
    /// The file playing, of the `files` the preview may play.
    pub file: usize,
    /// The application's ID of the file.
    pub id: String,
    pub files: usize,
    pub position: f64,
    /// The file's length with the tail room after it.
    pub length: f64,
    /// The file's length before the tail room.
    pub end: f64,
    pub playing: bool,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub bypass: bool,
}
