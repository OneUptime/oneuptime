//! What a sign-up did with an address, kept for its resend button, as
//! Node's `SignUpAttempt` keeps it (#9816).
//!
//! A sign-up that emails its address answers every address alike - "check
//! your email" - and acts on the address only after it has answered: it
//! creates an account and asks it to verify the address, tells an account
//! holder somebody tried to sign up with their address, or sends an account
//! nobody has signed up to yet its link to finish setting up. Which of these
//! it was is kept in the cache for a day, under a random id the sign-up's
//! resend credential carries
//! ([`crate::verification_resend::generate_sign_up_resend_token`]), with the
//! time of each resend. The credential says nothing about it, so the button
//! behaves alike for every address. A cache that has lost it costs the
//! button, never the account.

use crate::passkeys::ChallengeStore;
use crate::verification_resend::{js_safe_integer, VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS};
use crate::AuthError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde_json::Value;
use std::time::Duration;

/// The cache namespace attempts are kept under.
pub const SIGN_UP_ATTEMPT_NAMESPACE: &str = "identity-sign-up-attempt";
/// How many resend times are kept: far more than any cap allows.
const MAX_RESENDS_KEPT: usize = 20;

/// What a sign-up did with its address (`SignUpAttemptKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignUpAttemptKind {
    /// No account had the address: this sign-up created one.
    NewAccount,
    /// An account that has signed up had it: its owner was told.
    ExistingAccount,
    /// An account nobody has signed up to yet had it: its link was sent.
    UnclaimedAccount,
}

impl SignUpAttemptKind {
    const ALL: [Self; 3] = [
        Self::NewAccount,
        Self::ExistingAccount,
        Self::UnclaimedAccount,
    ];

    /// Its name in the cache.
    pub fn name(self) -> &'static str {
        match self {
            Self::NewAccount => "new-account",
            Self::ExistingAccount => "existing-account",
            Self::UnclaimedAccount => "unclaimed-account",
        }
    }
}

/// What an attempt did (`SignUpAttemptRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignUpAttemptRecord {
    /// The account it acted on.
    pub user_id: String,
    /// What it did.
    pub kind: SignUpAttemptKind,
    /// When its email was sent again, oldest first.
    pub resent_at: Vec<DateTime<Utc>>,
}

/// A new attempt's id: 32 random bytes, which nobody can guess.
pub fn new_attempt_id() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Keeps what the attempt did, for as long as its credential works.
pub async fn record(
    challenges: &dyn ChallengeStore,
    attempt_id: &str,
    user_id: &str,
    kind: SignUpAttemptKind,
) -> Result<(), AuthError> {
    let record = SignUpAttemptRecord {
        user_id: user_id.to_string(),
        kind,
        resent_at: Vec::new(),
    };
    let expires_in = VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS.unsigned_abs();
    write(challenges, attempt_id, &record, expires_in).await
}

/// What the attempt did, or `None` when nothing is kept for it: an id no
/// attempt had, a day gone by, or a cache that lost it. An error while the
/// cache cannot be reached.
pub async fn read(
    challenges: &dyn ChallengeStore,
    attempt_id: &str,
) -> Result<Option<SignUpAttemptRecord>, AuthError> {
    let stored = challenges.get(&key(attempt_id)).await?;
    Ok(stored.as_deref().and_then(parse))
}

/// A record as Node writes one: `{"u": user id, "k": kind, "r": [ms, ...]}`.
fn parse(stored: &str) -> Option<SignUpAttemptRecord> {
    let record: Value = serde_json::from_str(stored).ok()?;
    let user_id = record["u"]
        .as_str()
        .filter(|id| crate::router::is_object_id(id))?;
    let kind = record["k"].as_str()?;
    let kind = SignUpAttemptKind::ALL
        .into_iter()
        .find(|known| known.name() == kind)?;
    let resent_at = record["r"]
        .as_array()?
        .iter()
        .filter_map(js_safe_integer)
        .filter_map(DateTime::from_timestamp_millis)
        .collect();
    Some(SignUpAttemptRecord {
        user_id: user_id.to_string(),
        kind,
        resent_at,
    })
}

/// A resend of the attempt's email, at `at`, kept until the credential
/// stops working at `expires_at`.
pub async fn note_resend(
    challenges: &dyn ChallengeStore,
    attempt_id: &str,
    record: &SignUpAttemptRecord,
    at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> Result<(), AuthError> {
    // `Math.ceil` of the seconds left: nothing is kept once none are.
    let seconds_left = ((expires_at - at).num_milliseconds() + 999).div_euclid(1000);
    let mut resent_at = record.resent_at.clone();
    resent_at.push(at);
    let kept = resent_at.split_off(resent_at.len().saturating_sub(MAX_RESENDS_KEPT));
    let record = SignUpAttemptRecord {
        resent_at: kept,
        ..record.clone()
    };
    if let Some(left) = u64::try_from(seconds_left).ok().filter(|left| *left > 0) {
        write(challenges, attempt_id, &record, left).await?;
    }
    Ok(())
}

/// Keeps `record` for `expires_in_seconds`, written as Node writes it.
async fn write(
    challenges: &dyn ChallengeStore,
    attempt_id: &str,
    record: &SignUpAttemptRecord,
    expires_in_seconds: u64,
) -> Result<(), AuthError> {
    let user_id = Value::from(record.user_id.as_str());
    let kind = record.kind.name();
    let resent_at: Vec<i64> = record
        .resent_at
        .iter()
        .map(DateTime::timestamp_millis)
        .collect();
    let resent_at = Value::from(resent_at);
    let stored = format!(r#"{{"u":{user_id},"k":"{kind}","r":{resent_at}}}"#);
    let expires_in = Duration::from_secs(expires_in_seconds);
    challenges.set(&key(attempt_id), stored, expires_in).await
}

fn key(attempt_id: &str) -> String {
    format!("{SIGN_UP_ATTEMPT_NAMESPACE}-{attempt_id}")
}
