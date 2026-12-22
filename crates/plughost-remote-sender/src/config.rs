//! What a sender is set up with. [`SenderConfig::new`] takes what only the application knows and gives every other
//! value the one the sender has always run with; the application changes the fields it needs to.

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use plughost::{HostIdentity, PluginId, PluginRef, Timeouts};
use serde::Serialize;

use crate::ice::IceServer;

/// The most plugins a chain holds.
const MOST_PLUGINS: usize = 5;
/// How long a session lives without anything a person did.
const IDLE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long a session token admits a viewer's offer.
const TOKEN_VALID: Duration = Duration::from_secs(10 * 60);
/// The average bit rate of a session's video. At 2 Mbit/s small text blurs.
const BIT_RATE: i32 = 8_000_000;
/// The most frames a second the capture hands over; it hands one over only when the picture changed. At 30 an input
/// waits up to 17 ms longer for the next capture, about 8 ms on average.
const MAX_FPS: f64 = 60.0;

/// A plugin sessions may load, as the management API lists it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListedPlugin {
    /// Its identifier, which open and insert requests name it by.
    #[cfg_attr(test, schemars(schema_with = "crate::schema::plugin_id"))]
    pub plugin: PluginId,
    /// Its name.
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

/// A Cloudflare Realtime TURN key, whose API token its `Debug` leaves out.
#[derive(Clone, PartialEq, Eq)]
pub struct TurnKey {
    /// The key's ID.
    pub key_id: String,
    /// The key's API token.
    pub api_token: String,
}

impl fmt::Debug for TurnKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnKey")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

/// Where a connection's two peers, the viewer's and the sender's, get the ICE servers they connect through, which
/// the viewer is given with its token. Its `Debug` leaves secrets out.
#[derive(Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum IceProvider {
    /// None: the peers connect only where the viewer reaches the sender's address directly.
    #[default]
    None,
    /// These servers for every connection, such as a STUN server.
    Static(Vec<IceServer>),
    /// A TURN server at `urls` that shares `secret` with the sender, as coturn's `use-auth-secret` does: each token
    /// gets credentials made here, without asking the server, that hold for `valid`.
    SharedSecret {
        /// The server's `turn:` or `turns:` URLs.
        urls: Vec<String>,
        /// The secret the server is configured with.
        secret: String,
        /// How long each token's credentials hold: at least the token's own time, since the server refuses a
        /// connection that asks for a relay after they expire.
        valid: Duration,
    },
    /// Cloudflare Realtime TURN: each token gets STUN and TURN credentials from Cloudflare that hold for an hour.
    /// Cloudflare is reached through the system's proxy settings and has ten seconds to answer.
    Cloudflare(TurnKey),
}

impl fmt::Debug for IceProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Static(servers) => f.debug_tuple("Static").field(servers).finish(),
            Self::SharedSecret { urls, valid, .. } => f
                .debug_struct("SharedSecret")
                .field("urls", urls)
                .field("valid", valid)
                .finish_non_exhaustive(),
            Self::Cloudflare(key) => f.debug_tuple("Cloudflare").field(key).finish(),
        }
    }
}

/// What a sender is made with. Its `Debug` leaves the management key out.
#[derive(Clone)]
#[non_exhaustive]
pub struct SenderConfig {
    /// The plughost helper executable.
    pub helper: PathBuf,
    /// How the sender names itself to plugins.
    pub host: HostIdentity,
    /// The bearer token the management API takes.
    pub management_key: String,
    /// The plugins sessions may load.
    pub plugins: Vec<ListedPlugin>,
    /// How long the helper and the plugins have for each step; plughost's defaults by default.
    pub timeouts: Timeouts,
    /// The most plugins a session's chain holds: 5 by default.
    pub most_plugins: usize,
    /// How long a session lives without anything a person did: 5 minutes by default.
    pub idle_limit: Duration,
    /// How long a session token admits its one offer: 10 minutes by default.
    pub token_valid: Duration,
    /// The average bit rate of a session's video, in bits a second: 8 Mbit/s by default.
    pub bit_rate: i32,
    /// The most frames a second a session's capture hands over: 60 by default. It hands one over only when the
    /// picture changed.
    pub max_fps: f64,
    /// The folder save panels, and open panels that name no folder, list unless the application places them.
    pub panel_folder: PathBuf,
    /// The origins of the pages viewers run in, which the signaling endpoint answers across origins.
    pub viewer_origins: Vec<String>,
    /// Where a connection's peers get their ICE servers.
    pub ice: IceProvider,
    /// The address this side's host candidate takes; none takes the one the default route leaves by, and
    /// without a default route, as on a network without a router, no viewer connects.
    pub bind: Option<IpAddr>,
    /// The session displays to use, by identifier, such as a [`VirtualDisplay`](crate::VirtualDisplay)'s; empty uses
    /// every one.
    pub displays: Vec<u32>,
}

impl fmt::Debug for SenderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SenderConfig")
            .field("helper", &self.helper)
            .field("host", &self.host)
            .field("plugins", &self.plugins)
            .field("timeouts", &self.timeouts)
            .field("most_plugins", &self.most_plugins)
            .field("idle_limit", &self.idle_limit)
            .field("token_valid", &self.token_valid)
            .field("bit_rate", &self.bit_rate)
            .field("max_fps", &self.max_fps)
            .field("panel_folder", &self.panel_folder)
            .field("viewer_origins", &self.viewer_origins)
            .field("ice", &self.ice)
            .field("bind", &self.bind)
            .field("displays", &self.displays)
            .finish_non_exhaustive()
    }
}

impl SenderConfig {
    /// A configuration with what only the application knows: the helper executable, how the sender names itself to
    /// plugins, the management API's key, the plugins sessions may load, and the folder file panels list. Every other
    /// field takes its default.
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
            ice: IceProvider::None,
            bind: None,
            displays: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configurations_debug_leaves_the_management_key_out() {
        let config = SenderConfig::new(
            PathBuf::from("/helper"),
            HostIdentity::new("Host", "Vendor", "1.0"),
            "management-secret".to_owned(),
            Vec::new(),
            PathBuf::from("/panels"),
        );

        let shown = format!("{config:?}");

        assert!(!shown.contains("management-secret"), "{shown}");
        assert!(shown.contains("/panels"), "{shown}");
    }

    #[test]
    fn a_providers_debug_leaves_its_secrets_out() {
        let shared = IceProvider::SharedSecret {
            urls: vec!["turn:turn.example:3478".to_owned()],
            secret: "north-wind".to_owned(),
            valid: Duration::from_secs(600),
        };
        let cloudflare = IceProvider::Cloudflare(TurnKey {
            key_id: "key-7".to_owned(),
            api_token: "cf-token".to_owned(),
        });
        let fixed = IceProvider::Static(vec![IceServer::new(
            vec!["turn:turn.example:3478".to_owned()],
            "user".to_owned(),
            "turn-password".to_owned(),
        )]);

        let shown = format!("{shared:?} {cloudflare:?} {fixed:?}");

        assert!(!shown.contains("north-wind"), "{shown}");
        assert!(!shown.contains("cf-token"), "{shown}");
        assert!(!shown.contains("turn-password"), "{shown}");
        assert!(
            shown.contains("turn.example") && shown.contains("key-7"),
            "{shown}"
        );
    }
}
