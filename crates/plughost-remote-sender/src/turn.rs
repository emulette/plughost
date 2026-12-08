//! Cloudflare Realtime TURN: short-lived ICE servers for one connection's peers, the viewer's and the sender's, from
//! a TURN key that stays with the sender.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::errors::TurnError;

/// How long the credentials hold, in seconds.
const TTL_SECONDS: u32 = 3600;

pub struct Turn {
    key_id: String,
    api_token: String,
    client: reqwest::Client,
}

/// One ICE server as browsers and the WebRTC stack take it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credential: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Generated {
    ice_servers: Vec<IceServer>,
}

impl Turn {
    pub fn new(key_id: &str, api_token: &str) -> Self {
        Self {
            key_id: key_id.to_owned(),
            api_token: api_token.to_owned(),
            client: reqwest::Client::new(),
        }
    }

    /// ICE servers valid for an hour: Cloudflare's STUN and TURN.
    pub async fn ice_servers(&self) -> Result<Vec<IceServer>, TurnError> {
        let url = format!(
            "https://rtc.live.cloudflare.com/v1/turn/keys/{}/credentials/generate-ice-servers",
            self.key_id
        );
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.api_token)
            .json(&json!({ "ttl": TTL_SECONDS }))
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
