//! The bodies the management API answers with, as JSON. What it takes is in the router, beside its handlers.

use plughost::PluginId;
use serde::Serialize;

use crate::config::ListedPlugin;
use crate::remote_sender::DisplayUse;

/// What went wrong, in English for logs; the application words what it shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct ProblemBody {
    pub error: String,
    /// Set when a session did not start.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub code: Option<ProblemCode>,
    /// The slot whose plugin refused a layout, counted from 0, and the main input and output it refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub slot: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(schema_with = "crate::schema::layout_name"))]
    pub input: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(schema_with = "crate::schema::layout_name"))]
    pub output: Option<&'static str>,
}

impl ProblemBody {
    pub(crate) fn new(error: &str) -> Self {
        Self {
            error: error.to_owned(),
            code: None,
            slot: None,
            input: None,
            output: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ProblemCode {
    /// The session did not start: the helper, a plugin, the capture or the start itself failed.
    StartFailed,
}

/// The chain as the management API tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ChainBody {
    /// The slots, in order.
    pub plugins: Vec<SlotBody>,
    /// The slot whose editor is shown.
    pub shown: usize,
    /// No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
    /// slot's editor opened in its place. `shown` is then the slot whose editor was to be shown. Left out while an
    /// editor is shown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_editor: bool,
    /// Whether the preview runs.
    pub audio: bool,
    /// The slot whose plugin turns a mono chain stereo.
    pub stereo_from: Option<usize>,
    /// What a plugin refused when the chain could not be prepared for the preview.
    pub refused: Option<RefusedBody>,
}

/// A slot of the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "ChainSlot"))]
pub struct SlotBody {
    /// Its plugin.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::plugin_id"))]
    pub plugin: PluginId,
    /// Its vendor and name.
    pub name: String,
    /// Whether it is off.
    pub bypass: bool,
    /// The name of its main input's layout, such as `stereo`; none while the chain is not prepared.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::optional_layout_name"))]
    pub input: Option<&'static str>,
    /// The name of its main output's layout; none while the chain is not prepared.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::optional_layout_name"))]
    pub output: Option<&'static str>,
}

/// The layout a plugin refused, at its slot counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "Refusal"))]
pub struct RefusedBody {
    /// The slot, counted from 0.
    pub slot: usize,
    /// The name of the main input's layout it refused.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::layout_name"))]
    pub input: &'static str,
    /// The name of the main output's layout it refused.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::layout_name"))]
    pub output: &'static str,
}

/// A session just opened: its chain, its number, the size of its region, and how long it lives without anything a
/// person did.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenedBody {
    #[serde(flatten)]
    pub chain: ChainBody,
    pub session: u64,
    pub width: f64,
    pub height: f64,
    pub idle_limit_ms: u64,
}

/// The sessions running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct SessionsBody {
    pub sessions: Vec<SessionBody>,
}

/// A running session: its chain, its number, and the seconds since it opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "SessionInfo"))]
pub(crate) struct SessionBody {
    #[serde(flatten)]
    pub chain: ChainBody,
    pub session: u64,
    pub uptime: u64,
}

/// The plugins sessions may load.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct PluginsBody<'a> {
    pub plugins: &'a [ListedPlugin],
}

/// The session displays and the sessions on them.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct DisplaysBody {
    pub displays: Vec<DisplayUse>,
}

/// The states a confirmation stored, in slot order, and the stereo start: the chain as it was heard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfirmedBody {
    pub states: Vec<StoredBody>,
    pub stereo_from: Option<usize>,
}

/// A state stored: its plugin, size and SHA-256, and whether its slot is off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "StoredState"))]
pub(crate) struct StoredBody {
    #[cfg_attr(test, schemars(schema_with = "crate::schema::plugin_id"))]
    pub plugin: PluginId,
    pub bytes: usize,
    pub sha256: String,
    pub bypass: bool,
}
