//! Session tokens: what the application hands a viewer so the signaling endpoint admits it to one session without
//! asking the application. Each token admits one offer before it expires. A token is 32 random bytes in hex, so no one
//! can guess one; the sender keeps what each admits to, so tokens do not outlive the sender.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::errors::SignalError;
use crate::ice::IceServer;
use crate::locks;

/// The admissions not taken yet, by their token's SHA-256, so finding one compares digests, not what the viewer sent.
#[derive(Default)]
pub struct Tokens {
    admissions: Mutex<HashMap<[u8; 32], Admission>>,
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

struct Admission {
    admitted: Admitted,
    issued: Instant,
    valid: Duration,
}

impl Admission {
    /// Whether the token still admits at `now`. Any `valid`, however long, is kept without overflow.
    fn holds(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.issued) < self.valid
    }
}

/// What a token admits to: a session, through the ICE servers its viewer was given, which the sender's peer takes too.
#[derive(Debug, PartialEq)]
pub struct Admitted {
    pub session: u64,
    pub ice_servers: Vec<IceServer>,
}

impl Tokens {
    /// A token that admits one offer to `session`, through `ice_servers`, for `valid` from now; none when the system
    /// gives no random bytes.
    pub fn issue(
        &self,
        session: u64,
        valid: Duration,
        ice_servers: Vec<IceServer>,
    ) -> Result<String, SignalError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| SignalError::Random)?;
        let token = hex::encode(bytes);
        let now = Instant::now();
        let mut admissions = locks::lock(&self.admissions);
        admissions.retain(|_, admission| admission.holds(now));
        admissions.insert(
            digest(&token),
            Admission {
                admitted: Admitted {
                    session,
                    ice_servers,
                },
                issued: now,
                valid,
            },
        );
        Ok(token)
    }

    /// What the token admits to, if this sender issued it, it has not expired and it was not taken before.
    pub fn take(&self, token: &str) -> Option<Admitted> {
        let admission = locks::lock(&self.admissions).remove(&digest(token))?;
        admission
            .holds(Instant::now())
            .then_some(admission.admitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: Duration = Duration::from_secs(600);

    fn tokens() -> Tokens {
        Tokens::default()
    }

    fn issue(tokens: &Tokens, session: u64, valid: Duration) -> String {
        tokens
            .issue(session, valid, Vec::new())
            .expect("random bytes")
    }

    fn admitted(session: u64) -> Option<Admitted> {
        Some(Admitted {
            session,
            ice_servers: Vec::new(),
        })
    }

    #[test]
    fn a_token_admits_to_its_session_once() {
        let tokens = tokens();
        let token = issue(&tokens, 42, VALID);

        assert_eq!(tokens.take(&token), admitted(42));
        assert_eq!(tokens.take(&token), None);
    }

    #[test]
    fn tokens_issued_together_for_one_session_each_admit() {
        let tokens = tokens();
        let first = issue(&tokens, 42, VALID);
        let second = issue(&tokens, 42, VALID);

        assert_eq!(tokens.take(&first), admitted(42));
        assert_eq!(tokens.take(&second), admitted(42));
    }

    #[test]
    fn an_expired_token_or_one_from_another_sender_admits_to_nothing() {
        let tokens = tokens();
        let expired = issue(&tokens, 42, Duration::ZERO);
        let elsewhere = issue(&self::tokens(), 42, VALID);

        assert_eq!(tokens.take(&expired), None);
        assert_eq!(tokens.take(&elsewhere), None);
        assert_eq!(tokens.take(""), None);
    }

    #[test]
    fn a_token_valid_for_as_long_as_a_duration_holds_admits_and_others_are_issued_after_it() {
        let tokens = tokens();
        let lasting = issue(&tokens, 42, Duration::MAX);
        let next = issue(&tokens, 43, Duration::MAX);

        assert_eq!(tokens.take(&lasting), admitted(42));
        assert_eq!(tokens.take(&next), admitted(43));
    }
}
