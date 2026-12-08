//! What a sender is set up with. [`SenderConfig::new`] takes what only the application knows and gives every other
//! value the one the sender has always run with; the application changes the fields it needs to.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use plughost::{HostIdentity, PluginId, PluginRef, Timeouts};
use serde::Serialize;

/// The most plugins a chain holds.
const MOST_PLUGINS: usize = 5;
/// How long a session lives without anything a person did.
const IDLE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long a session token admits a viewer's offer.
const TOKEN_VALID: Duration = Duration::from_secs(10 * 60);
/// The average bit rate of a session's video. At 2 Mbit/s small text blurs.
const BIT_RATE: i32 = 8_000_000;
/// The most frames a second the capture hands over; it hands one over only when the picture changed. At 30 an input
/// waits 16 ms longer on average for the next capture.
const MAX_FPS: f64 = 60.0;

/// A plugin sessions may load, as the management API lists it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListedPlugin {
    #[cfg_attr(test, schemars(schema_with = "crate::schema::plugin_id"))]
    pub plugin: PluginId,
    pub name: String,
    /// Empty when the plugin names none.
    pub vendor: String,
    /// Where it is installed.
    #[serde(skip)]
    pub reference: PluginRef,
}

impl ListedPlugin {
    /// Its vendor and name, as a viewer shows it.
    pub fn title(&self) -> String {
        format!("{} {}", self.vendor, self.name).trim().to_owned()
    }
}

/// A Cloudflare Realtime TURN key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnKey {
    pub key_id: String,
    pub api_token: String,
}

#[derive(Debug, Clone)]
pub struct SenderConfig {
    /// The plughost helper executable.
    pub helper: PathBuf,
    /// How the sender names itself to plugins.
    pub host: HostIdentity,
    /// The bearer token the management API takes.
    pub management_key: String,
    /// The plugins sessions may load.
    pub plugins: Vec<ListedPlugin>,
    pub timeouts: Timeouts,
    pub most_plugins: usize,
    pub idle_limit: Duration,
    /// How long a session token admits its one offer.
    pub token_valid: Duration,
    pub bit_rate: i32,
    pub max_fps: f64,
    /// The folder save panels, and open panels that name no folder, list unless the application places them.
    pub panel_folder: PathBuf,
    /// The origins of the pages viewers run in, which the signaling endpoint answers across origins.
    pub viewer_origins: Vec<String>,
    /// The key that gives a connection's peers Cloudflare's STUN and TURN; without one they get no ICE servers and
    /// connect only where a viewer reaches this Mac's address directly.
    pub turn: Option<TurnKey>,
    /// The address this side's host candidate takes; none takes the one the default route leaves by.
    pub bind: Option<IpAddr>,
    /// The session displays to use, by identifier; empty uses every one.
    pub displays: Vec<u32>,
}

impl SenderConfig {
    pub fn new(
        helper: PathBuf,
        host: HostIdentity,
        management_key: String,
        plugins: Vec<ListedPlugin>,
        panel_folder: PathBuf,
    ) -> Self {
        Self {
            helper,
            host,
            management_key,
            plugins,
            timeouts: Timeouts::default(),
            most_plugins: MOST_PLUGINS,
            idle_limit: IDLE_LIMIT,
            token_valid: TOKEN_VALID,
            bit_rate: BIT_RATE,
            max_fps: MAX_FPS,
            panel_folder,
            viewer_origins: Vec::new(),
            turn: None,
            bind: None,
            displays: Vec::new(),
        }
    }
}
