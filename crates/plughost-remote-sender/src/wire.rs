//! What the sender sends a viewer on the `control` data channel, one JSON object a message, told apart by its `t`.
//! Points and sizes are region points.

use std::path::PathBuf;

use serde::Serialize;

/// The version of what the sender and a viewer send each other on the `control` and `audio` channels, which `hello`
/// tells: a viewer of another version leaves. It changes with any change either side of the version before could not
/// read. Every version keeps `hello` the first message, with its `t` and a top-level `protocol`, which a viewer reads
/// before the rest. A change to signaling fails before `hello` and is not told by it.
pub(crate) const PROTOCOL: u32 = 2;

/// A message to a viewer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "t", rename_all = "kebab-case")]
pub(crate) enum ToViewer {
    /// What a joining viewer gets first, and one that fell behind gets again: the session, its chain, its region, how
    /// many encoded pixels a region point takes, and how long the session lives without anything a person did. The
    /// state that follows it replaces what the viewer held.
    #[serde(rename_all = "camelCase")]
    Hello {
        /// The protocol version the sender speaks: the version of the messages and audio blocks it sends and reads.
        protocol: u32,
        /// The session's number.
        session: u64,
        #[serde(flatten)]
        chain: ChainTold,
        /// The region's width, in points.
        width: f64,
        /// The region's height, in points.
        height: f64,
        /// Encoded pixels per region point.
        scale: f64,
        /// How long, in milliseconds, the session lives without anything a person did.
        idle_limit_ms: u64,
        /// How long, in milliseconds, of the idle limit is left now: the session ends this long from now unless a
        /// person does something in it. Anything a viewer or the management API did counts, so it may be less than
        /// the limit when the viewer joins.
        idle_left_ms: u64,
    },
    /// The chain or the shown editor changed.
    Chain {
        #[serde(flatten)]
        chain: ChainTold,
    },
    /// The region grew to this size.
    Region { width: f64, height: f64 },
    /// The windows the plugin has open, front to back.
    Windows { windows: Vec<WindowTold> },
    /// The pointer's shape over the editor.
    Cursor {
        shape: CursorTold,
        /// The plugin hid the pointer, as for a drag that turns a knob without end, or set one with nothing to see.
        hidden: bool,
    },
    /// The main thread's loops nest `depth` deep: a modal window, menu or panel runs while it is not 0.
    Nested { depth: u32 },
    /// The plugin opened a menu, which the viewer draws; `frame` is its window's `[x, y, width, height]`.
    MenuOpened {
        /// The menu's number, which `menu-choose` and `menu-close` name it by.
        menu: u64,
        /// Its items, hidden ones left out.
        items: Vec<MenuItemTold>,
        /// Null when its window did not show within half a second of the menu opening.
        frame: Option<[f64; 4]>,
    },
    /// The menu closed: an item was chosen, it was closed, its session ended, or it stayed open too long.
    MenuClosed { menu: u64 },
    /// The plugin asks for a file panel, which the viewer answers.
    Panel {
        #[serde(flatten)]
        panel: PanelTold,
    },
    /// The panel returned to the plugin, answered or not.
    PanelFinished { panel: u64 },
    /// The plugin asks to open a URL.
    OpenUrl { url: String },
    /// The plugin asks to show files; their names.
    Reveal { names: Vec<String> },
    /// The plugin closed the editor of the slot.
    EditorClosed { slot: usize },
    /// The session's display went away.
    DisplayLost,
    /// The picture stopped; the session and its chain go on until closed.
    Stopped {
        /// Why, in English for logs.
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
        /// What went wrong, in English for logs.
        detail: String,
    },
    /// The answer to a viewer's `ping`, with its `c`, and how long, in milliseconds, of the idle limit is left now, as
    /// in `hello`.
    #[serde(rename_all = "camelCase")]
    Pong { c: f64, idle_left_ms: u64 },
    /// Sent before each video frame: its RTP timestamp, the last input it shows and how long it took to encode.
    #[serde(rename_all = "camelCase")]
    Frame {
        /// The frame's RTP timestamp.
        ts: u32,
        /// The `seq` of the last input passed on to the editor when the frame was handed to the encoder.
        input: u64,
        /// How long the frame took to encode, in microseconds.
        encode_micros: u64,
    },
    /// The encoder's totals since the session started, and the seconds since then.
    #[serde(rename_all = "camelCase")]
    Stats {
        /// Frames encoded.
        frames: u64,
        /// Bytes encoded.
        bytes: u64,
        /// Frames the encoder refused or failed.
        dropped: u64,
        /// The time spent encoding, in microseconds.
        encode_micros: u64,
        /// Seconds since the session started.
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
    pub(crate) fn to_text(&self) -> String {
        // Every field is a string, a number, a bool or a list or struct of them, which always serialize.
        serde_json::to_string(self).expect("a message to a viewer always serializes")
    }
}

/// The chain as a viewer is told it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, schemars(rename = "ChainInfo"))]
pub(crate) struct ChainTold {
    /// Each slot's plugin title, in slot order.
    pub plugins: Vec<String>,
    /// Whether each slot is off.
    pub bypass: Vec<bool>,
    /// The slot whose plugin turns a mono chain stereo.
    pub stereo_from: Option<usize>,
    /// The slot whose editor is shown.
    pub shown: usize,
    /// The shown editor's number, which changes when another editor is shown.
    pub editor: u64,
    /// No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
    /// slot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor` the
    /// editor that closed, which input does not reach. Left out while an editor is shown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_editor: bool,
    /// Whether the preview runs.
    pub audio: bool,
}

/// A window the plugin has open.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "WindowInfo"))]
pub(crate) struct WindowTold {
    /// The window's number, which stays the same while the window exists.
    pub id: u64,
    pub kind: WindowKindTold,
    /// Its left edge, in points from the region's.
    pub x: f64,
    /// Its top edge, in points from the region's.
    pub y: f64,
    /// Its width, in points.
    pub w: f64,
    /// Its height, in points.
    pub h: f64,
    /// Part of the window lies outside the session's region, which is not captured.
    pub outside: bool,
    /// Whether it has a close button, which `window-close` presses; closing a window without one does nothing.
    pub closable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "WindowKind"))]
pub(crate) enum WindowKindTold {
    /// The editor's own window.
    Editor,
    /// An AppKit menu.
    Menu,
    /// A window with a title bar the plugin opened, such as a dialog.
    Dialog,
    /// A borderless window the plugin opened, such as its own menu or a popup.
    Popup,
    /// A window of a kind the helper reports that this sender does not know.
    Other,
}

/// A pointer shape: a CSS cursor name, or an image.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
#[cfg_attr(test, schemars(rename = "Cursor"))]
pub(crate) enum CursorTold {
    Named(&'static str),
    Image {
        /// The PNG, in base64.
        png: String,
        /// Its width, in points.
        width: f64,
        /// Its height, in points.
        height: f64,
        /// The hot spot, in points from the image's top-left corner.
        hot: [f64; 2],
    },
}

/// One item of a menu the plugin opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "MenuItem"))]
pub(crate) struct MenuItemTold {
    /// Its place among all its menu's items, hidden ones included: `menu-choose` names items by it, as titles may be
    /// empty or repeat.
    pub index: usize,
    pub title: String,
    /// Whether it can be chosen.
    pub enabled: bool,
    pub state: MenuItemStateTold,
    /// Whether it is a separator line.
    pub separator: bool,
    /// The items of its submenu, if it opens one.
    pub submenu: Vec<MenuItemTold>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "MenuItemState"))]
pub(crate) enum MenuItemStateTold {
    /// No mark.
    Off,
    /// A check mark.
    On,
    /// A dash: some of what it stands for is on.
    Mixed,
}

/// A file panel the plugin asks for, with the entries of the folder it lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "PanelInfo"))]
pub(crate) struct PanelTold {
    /// The panel's number, which `panel-answer` names it by.
    pub panel: u64,
    pub kind: PanelKindTold,
    /// The name a save panel suggests.
    pub name: String,
    /// The file name extensions it takes, none for any.
    pub types: Vec<String>,
    /// Whether it takes several entries.
    pub multiple: bool,
    /// Whether it takes folders.
    pub directories: bool,
    /// The message it shows, which may be empty.
    pub message: String,
    /// The name of the folder it lists, never its path; empty for a folder without one, such as `/`.
    pub folder: String,
    /// The entries of that folder but hidden ones: files, folders and bundles such as `.vst3`, whatever their type.
    pub files: Vec<String>,
    /// How many more entries the folder has, last by name, which `files` leaves out as they do not fit a message.
    pub omitted: usize,
    /// The folder the answer's names are entries of, which stays with the sender.
    #[serde(skip)]
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, schemars(rename = "PanelKind"))]
pub(crate) enum PanelKindTold {
    /// It opens files or folders.
    Open,
    /// It saves a file.
    Save,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum EndReason {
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
pub(crate) enum WarningCode {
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
pub(crate) struct TransportTold {
    /// The file playing, of the `files` the preview may play.
    pub file: usize,
    /// The application's ID of the file.
    pub id: String,
    /// How many files the preview may play.
    pub files: usize,
    /// Where the preview stands.
    pub position: f64,
    /// The file's length with the tail room after it.
    pub length: f64,
    /// The file's length before the tail room.
    pub end: f64,
    pub playing: bool,
    /// Whether it plays the file over and over.
    #[serde(rename = "loop")]
    pub looping: bool,
    /// Whether it plays the file as if the chain were not there.
    pub bypass: bool,
}
