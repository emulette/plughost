//! The ICE servers a connection's two peers, the viewer's and the sender's, connect through, from the provider the
//! sender is configured with: none, a fixed list, a TURN server sharing a secret with the sender, or Cloudflare
//! Realtime TURN. Secrets stay with the sender; the peers get credentials made for them.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{IceProvider, TurnKey};
use crate::errors::{SenderError, TurnError};

/// How long Cloudflare's credentials hold, in seconds.
const CLOUDFLARE_TTL_SECONDS: u32 = 3600;
/// How long Cloudflare has to answer, so a token's request does not wait on it for good.
const CLOUDFLARE_WAIT: Duration = Duration::from_secs(10);

/// One ICE server as browsers and the WebRTC stack take it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct IceServer {
    /// The server's `stun:`, `turn:` or `turns:` URLs.
    pub urls: Vec<String>,
    /// The TURN user name, empty for a STUN server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// The TURN password, empty for a STUN server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credential: String,
}

/// Leaves the credential out.
impl fmt::Debug for IceServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IceServer")
            .field("urls", &self.urls)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl IceServer {
    /// A server at `urls` that takes `username` and `credential`, both empty for a STUN server.
    #[must_use]
    pub fn new(urls: Vec<String>, username: String, credential: String) -> Self {
        Self {
            urls,
            username,
            credential,
        }
    }
}

/// The configured provider, ready to give ICE servers.
pub enum Ice {
    None,
    Static(Vec<IceServer>),
    SharedSecret {
        urls: Vec<String>,
        key: hmac::Key,
        valid: Duration,
    },
    Cloudflare(Cloudflare),
}

impl Ice {
    /// The provider `provider` names.
    pub fn new(provider: &IceProvider) -> Result<Self, SenderError> {
        Ok(match provider {
            IceProvider::None => Self::None,
            IceProvider::Static(servers) => Self::Static(servers.clone()),
            IceProvider::SharedSecret {
                urls,
                secret,
                valid,
            } => Self::SharedSecret {
                urls: urls.clone(),
                key: hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes()),
                valid: *valid,
            },
            IceProvider::Cloudflare(key) => Self::Cloudflare(Cloudflare::new(key)?),
        })
    }

    /// ICE servers for one connection.
    pub async fn ice_servers(&self) -> Result<Vec<IceServer>, TurnError> {
        match self {
            Self::None => Ok(Vec::new()),
            Self::Static(servers) => Ok(servers.clone()),
            Self::SharedSecret { urls, key, valid } => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                // A validity as long as a `Duration` holds, as tokens take, never expires.
                let expiry = now.checked_add(*valid).unwrap_or(Duration::MAX);
                Ok(vec![shared_secret(urls, key, expiry.as_secs())])
            }
            Self::Cloudflare(cloudflare) => cloudflare.ice_servers().await,
        }
    }
}

/// Credentials a TURN server sharing `key`'s secret takes until `expiry`, in Unix seconds, as coturn's
/// `use-auth-secret` does: the user name is the expiry, and the password the Base64 of its HMAC-SHA1.
fn shared_secret(urls: &[String], key: &hmac::Key, expiry: u64) -> IceServer {
    let username = expiry.to_string();
    let credential = STANDARD.encode(hmac::sign(key, username.as_bytes()));
    IceServer::new(urls.to_vec(), username, credential)
}

/// Cloudflare Realtime TURN, which gives short-lived STUN and TURN credentials for a TURN key that stays here.
pub struct Cloudflare {
    key_id: String,
    api_token: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Generated {
    ice_servers: Vec<IceServer>,
}

impl Cloudflare {
    /// A client for `key`, over macOS's own TLS.
    fn new(key: &TurnKey) -> Result<Self, SenderError> {
        let client = reqwest::Client::builder()
            .timeout(CLOUDFLARE_WAIT)
            .build()
            .map_err(SenderError::HttpClient)?;
        Ok(Self {
            key_id: key.key_id.clone(),
            api_token: key.api_token.clone(),
            client,
        })
    }

    /// ICE servers valid for an hour: Cloudflare's STUN and TURN.
    async fn ice_servers(&self) -> Result<Vec<IceServer>, TurnError> {
        let url = format!(
            "https://rtc.live.cloudflare.com/v1/turn/keys/{}/credentials/generate-ice-servers",
            self.key_id
        );
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.api_token)
            .json(&json!({ "ttl": CLOUDFLARE_TTL_SECONDS }))
            .send()
            .await
            .map_err(TurnError::Unreachable)?;
        if !response.status().is_success() {
            return Err(TurnError::Refused(response.status()));
        }
        let generated: Generated = response.json().await.map_err(TurnError::Answer)?;
        Ok(generated.ice_servers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_secret_gives_coturns_credentials_until_the_expiry() {
        let urls = vec!["turn:turn.example:3478".to_owned()];
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, b"north-wind");

        assert_eq!(
            shared_secret(&urls, &key, 1_700_003_600),
            IceServer::new(
                urls.clone(),
                "1700003600".to_owned(),
                "iaIJh+/g5gGJFGFGlbzVrVxOmXg=".to_owned(),
            )
        );
    }

    #[tokio::test]
    async fn a_shared_secret_gives_credentials_valid_for_its_time() {
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after 1970")
            .as_secs();
        let ice = Ice::new(&IceProvider::SharedSecret {
            urls: vec!["turn:turn.example:3478".to_owned()],
            secret: "north-wind".to_owned(),
            valid: Duration::from_secs(600),
        })
        .expect("a provider");

        let servers = ice.ice_servers().await.expect("ICE servers");

        let [server] = servers.as_slice() else {
            panic!("not one server: {servers:?}");
        };
        let expiry: u64 = server.username.parse().expect("the expiry");
        assert!((before + 600..=before + 601).contains(&expiry), "{expiry}");
    }

    #[tokio::test]
    async fn a_shared_secret_valid_for_as_long_as_a_duration_holds_gives_credentials() {
        let ice = Ice::new(&IceProvider::SharedSecret {
            urls: vec!["turn:turn.example:3478".to_owned()],
            secret: "north-wind".to_owned(),
            valid: Duration::MAX,
        })
        .expect("a provider");

        let servers = ice.ice_servers().await.expect("ICE servers");

        assert_eq!(servers[0].username, Duration::MAX.as_secs().to_string());
    }

    #[test]
    fn a_cloudflare_provider_is_made_without_reaching_cloudflare() {
        let key = TurnKey {
            key_id: "key".to_owned(),
            api_token: "token".to_owned(),
        };

        assert!(Ice::new(&IceProvider::Cloudflare(key)).is_ok());
    }
}
