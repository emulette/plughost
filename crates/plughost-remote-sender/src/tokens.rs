//! Session tokens: what the application hands a viewer so the signaling endpoint admits it to one session without
//! asking the application. A token is `<session>.<expiry in Unix seconds>.<mac>`, the MAC an HMAC-SHA256 of the first
//! two in hex, with a secret made when the sender is made and never given out, so tokens do not outlive the sender.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::errors::{self, SenderError};

pub struct Tokens {
    secret: [u8; 32],
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Tokens {
    /// Tokens under a fresh secret.
    pub fn try_new() -> Result<Self, SenderError> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| SenderError::Random)?;
        Ok(Self { secret })
    }

    fn mac(&self, body: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect(errors::HMAC_KEY);
        mac.update(body.as_bytes());
        mac
    }

    /// A token that admits to `session` for `valid` from now.
    pub fn issue(&self, session: u64, valid: Duration) -> String {
        self.issue_until(session, now() + valid.as_secs())
    }

    fn issue_until(&self, session: u64, expiry: u64) -> String {
        let body = format!("{session}.{expiry}");
        let mac = hex::encode(self.mac(&body).finalize().into_bytes());
        format!("{body}.{mac}")
    }

    /// The session the token admits to, if it is well formed, current and this sender's.
    pub fn check(&self, token: &str) -> Option<u64> {
        let (body, mac) = token.rsplit_once('.')?;
        let (session, expiry) = body.split_once('.')?;
        let mac = hex::decode(mac).ok()?;
        self.mac(body).verify_slice(&mac).ok()?;
        if expiry.parse::<u64>().ok()? < now() {
            return None;
        }
        session.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_admits_to_its_session_until_it_expires() {
        let tokens = Tokens { secret: [7; 32] };

        assert_eq!(
            tokens.check(&tokens.issue(42, Duration::from_secs(600))),
            Some(42)
        );
        assert_eq!(tokens.check(&tokens.issue_until(42, now() - 1)), None);
    }

    #[test]
    fn a_token_changed_or_from_another_server_admits_to_nothing() {
        let tokens = Tokens { secret: [7; 32] };
        let token = tokens.issue(42, Duration::from_secs(600));
        let other_session = token.replacen("42.", "43.", 1);

        assert_eq!(tokens.check(&other_session), None);
        assert_eq!(Tokens { secret: [8; 32] }.check(&token), None);
        assert_eq!(tokens.check("42"), None);
    }
}
