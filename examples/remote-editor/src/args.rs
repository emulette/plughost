use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use clap::{ArgGroup, Parser};
use plughost_remote_sender::{IceProvider, IceServer, TurnKey};

/// How long a TURN credential made from a shared secret lasts.
const TURN_CREDENTIAL_VALID: Duration = Duration::from_secs(3600);

/// Works real plugins' editors from a browser. An example of plughost-remote-sender and
/// plughost-remote-receiver: it has no sign-in and no limit on uploads or downloads, so do not run
/// it where others can reach it.
#[derive(Debug, Parser)]
#[command(version, group(ArgGroup::new("turn").args(["turn_url", "cloudflare_key_id"])))]
pub struct Args {
    /// The folder of the example's WAV files, saved chains, renders and plugin scan cache; by
    /// default target/remote-example in this repository.
    #[arg(long)]
    pub folder: Option<PathBuf>,

    /// The address the page and the API are served at; another than a loopback address needs
    /// --cert and --key, as browsers give audio worklets only to secure pages.
    #[arg(long, default_value = "127.0.0.1:8480")]
    pub listen: SocketAddr,

    /// A PEM certificate chain to serve HTTPS with.
    #[arg(long, requires = "key")]
    pub cert: Option<PathBuf>,

    /// The certificate's PEM private key.
    #[arg(long, requires = "cert")]
    pub key: Option<PathBuf>,

    /// The plughost helper executable; by default the one scripts/build-helper.sh builds.
    #[arg(long)]
    pub helper: Option<PathBuf>,

    /// A folder of plugins to list besides the standard ones and the test plugins with editors,
    /// which run.sh puts in target/remote-example-plugins.
    #[arg(long = "plugins")]
    pub plugin_folders: Vec<PathBuf>,

    /// Lists only the test plugins and the --plugins folders, not the plugins installed in the
    /// standard folders, which the first scan loads one by one.
    #[arg(long)]
    pub no_installed: bool,

    /// Loads every plugin again instead of reusing the scan cache's results for those that have
    /// not changed. A plugin without a license may show a window to answer.
    #[arg(long)]
    pub rescan: bool,

    /// Makes a virtual display to show sessions on, for a Mac without an HDMI dummy plug
    /// (experimental). To keep one across restarts, run plughost-remote-example-display instead.
    #[arg(long)]
    pub virtual_display: bool,

    /// A session display to use, by its CoreGraphics identifier; by default every one.
    #[arg(long = "display")]
    pub displays: Vec<u32>,

    /// The address the sender's WebRTC host candidate takes; by default the one the default route
    /// leaves by.
    #[arg(long)]
    pub bind: Option<IpAddr>,

    /// A STUN server given to both sides, such as stun:stun.l.google.com:19302.
    #[arg(
        long = "ice-server",
        conflicts_with = "turn",
        value_parser = stun_url
    )]
    pub ice_servers: Vec<String>,

    /// A TURN server URL whose credentials are made from --turn-secret, as coturn's
    /// use-auth-secret takes them.
    #[arg(
        long = "turn-url",
        requires = "turn_secret",
        conflicts_with = "cloudflare_key_id"
    )]
    pub turn_url: Vec<String>,

    /// The secret shared with the TURN server.
    #[arg(long, requires = "turn_url")]
    pub turn_secret: Option<String>,

    /// The ID of a Cloudflare TURN key, which credentials are asked of.
    #[arg(long, requires = "cloudflare_token")]
    pub cloudflare_key_id: Option<String>,

    /// The Cloudflare TURN key's API token.
    #[arg(long, requires = "cloudflare_key_id")]
    pub cloudflare_token: Option<String>,

    /// Has the page connect only through TURN, to try the relay; needs --turn-url or
    /// --cloudflare-key-id.
    #[arg(long, requires = "turn")]
    pub relay: bool,
}

/// A STUN server's URL: a TURN server needs credentials, which --turn-url and --cloudflare-key-id make.
fn stun_url(url: &str) -> Result<String, &'static str> {
    if url.starts_with("stun:") || url.starts_with("stuns:") {
        Ok(url.to_owned())
    } else {
        Err(crate::errors::STUN_ONLY)
    }
}

impl Args {
    /// Where the connections' peers get their ICE servers.
    pub fn ice(&self) -> IceProvider {
        if let (Some(key_id), Some(api_token)) = (&self.cloudflare_key_id, &self.cloudflare_token) {
            return IceProvider::Cloudflare(TurnKey {
                key_id: key_id.clone(),
                api_token: api_token.clone(),
            });
        }
        if let Some(secret) = &self.turn_secret {
            return IceProvider::SharedSecret {
                urls: self.turn_url.clone(),
                secret: secret.clone(),
                valid: TURN_CREDENTIAL_VALID,
            };
        }
        if self.ice_servers.is_empty() {
            return IceProvider::None;
        }
        IceProvider::Static(
            self.ice_servers
                .iter()
                .map(|url| IceServer::new(vec![url.clone()], String::new(), String::new()))
                .collect(),
        )
    }
}
