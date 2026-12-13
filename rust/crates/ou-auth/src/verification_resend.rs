//! Sending a verification email again, as Node's `/resend-verification-email`
//! does: who may ask (`VerificationEmailResendToken`, or the link they hold),
//! how often (`VerificationEmailResendPolicy`), and the fence that keeps
//! two requests from both sending.

use crate::crypto_tokens::TokenSigningKey;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Seconds between two emails to one account.
pub const VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS: i64 = 60;
/// Emails one account may be sent in [`VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS`].
pub const VERIFICATION_EMAILS_PER_WINDOW_LIMIT: usize = 5;
/// The window the hourly cap counts in.
pub const VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS: i64 = 60 * 60;
/// Emails one credential (a link, or a resend token) may ask for.
pub const VERIFICATION_EMAIL_RESENDS_PER_CREDENTIAL_LIMIT: usize = 3;
/// How old a link may be and still ask for another.
pub const VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_DAYS: i64 = 14;
/// How many of an account's past sends are read.
pub const VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT: usize = 100;
/// The cache namespace of the fence: one key per account, claimed by the
/// request that sends.
pub const VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE: &str = "identity-verification-email-resend";

/// What the key a resend token is signed with is derived from.
pub const RESEND_TOKEN_KEY_LABEL: &str = "oneuptime:identity:verification-email-resend-token:v1";
const MAX_PAYLOAD_LENGTH: usize = 900;
const SIGNATURE_LENGTH: usize = 43;
const MAX_ISSUED_AT_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// What a resend may do (`VerificationEmailResendDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResendDecision {
    /// Send.
    Allowed,
    /// Not yet: ask again in this many seconds.
    CoolingDown {
        /// Seconds to wait.
        retry_after_seconds: i64,
    },
    /// The credential has asked for all it may.
    CredentialExhausted,
}

/// `VerificationEmailResendPolicy.evaluate`: whether an account that was
/// sent emails at `send_times` may be sent another now, for a credential
/// issued at `credential_issued_at`. A credential asks for at most three;
/// an account is sent one a minute and five an hour.
pub fn evaluate(
    send_times: &[DateTime<Utc>],
    credential_issued_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> ResendDecision {
    let now_ms = now.timestamp_millis();
    let sends: Vec<i64> = send_times
        .iter()
        .map(|sent| sent.timestamp_millis().min(now_ms))
        .collect();
    let issued_ms = credential_issued_at.timestamp_millis();
    let since_credential = sends.iter().filter(|&&sent| sent > issued_ms).count();
    if since_credential >= VERIFICATION_EMAIL_RESENDS_PER_CREDENTIAL_LIMIT {
        return ResendDecision::CredentialExhausted;
    }
    let cooldown_ms = VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS * 1000;
    let cooldown = sends
        .iter()
        .max()
        .map(|latest| cooldown_ms - (now_ms - latest))
        .filter(|left_ms| *left_ms > 0)
        .map_or(0, ceil_seconds);
    let window_ms = VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS * 1000;
    let mut in_window: Vec<i64> = sends
        .into_iter()
        .filter(|sent| now_ms - sent < window_ms)
        .collect();
    in_window.sort_unstable();
    // Free again once the oldest of the last five leaves the window.
    let window = in_window
        .iter()
        .rev()
        .nth(VERIFICATION_EMAILS_PER_WINDOW_LIMIT - 1)
        .map_or(0, |pivot| ceil_seconds(pivot + window_ms - now_ms));
    match cooldown.max(window) {
        0 => ResendDecision::Allowed,
        retry_after_seconds => ResendDecision::CoolingDown {
            retry_after_seconds,
        },
    }
}

/// `Math.max(1, Math.ceil(ms / 1000))` of a time left.
fn ceil_seconds(ms: i64) -> i64 {
    ((ms + 999) / 1000).max(1)
}

/// Who a resend token was issued for (`VerificationEmailResendTokenClaims`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResendTokenClaims {
    /// The account.
    pub user_id: String,
    /// The address it was issued for, lowercase.
    pub email: String,
    /// When it was issued: what it may ask for is counted from then.
    pub issued_at: DateTime<Utc>,
}

/// `VerificationEmailResendToken.verify`: whom `token` was issued for, if it
/// is one - `v1.<payload>.<HMAC-SHA256>`, signed with a key derived from the
/// token signing key - issued no later than five minutes from `now`, and not
/// expired. Node no longer issues these; the ones it did are honoured.
pub fn verify_resend_token(
    key: &TokenSigningKey,
    token: &str,
    now: DateTime<Utc>,
) -> Option<ResendTokenClaims> {
    let is_token_text = |part: &str| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let (payload, signature) = token
        .strip_prefix("v1.")
        .and_then(|rest| rest.split_once('.'))
        .filter(|(payload, signature)| {
            (1..=MAX_PAYLOAD_LENGTH).contains(&payload.len())
                && signature.len() == SIGNATURE_LENGTH
                && is_token_text(payload)
                && is_token_text(signature)
        })?;
    let expected = sign(key, payload)?;
    if !bool::from(signature.as_bytes().ct_eq(expected.as_bytes())) {
        return None;
    }
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let user_id = claims["u"]
        .as_str()
        .filter(|u| Uuid::parse_str(u).is_ok())?;
    let email = claims["e"]
        .as_str()
        .filter(|e| crate::oidc::is_valid_email(e))?;
    let safe_integers = -MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER;
    let safe = |field: &str| claims[field].as_i64().filter(|n| safe_integers.contains(n));
    let (issued_ms, expires_ms) = (safe("i")?, safe("x")?);
    let now_ms = now.timestamp_millis();
    let is_live = claims["v"] == json!(1)
        && issued_ms <= now_ms + MAX_ISSUED_AT_CLOCK_SKEW_MS
        && now_ms < expires_ms;
    let issued_at = DateTime::from_timestamp_millis(issued_ms).filter(|_| is_live)?;
    Some(ResendTokenClaims {
        user_id: user_id.to_string(),
        email: email.to_string(),
        issued_at,
    })
}

/// The signature of a token's payload: HMAC-SHA256 over `v1.<payload>`.
fn sign(key: &TokenSigningKey, payload: &str) -> Option<String> {
    let derived = key.derive_key(RESEND_TOKEN_KEY_LABEL);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&derived).ok()?;
    mac.update(format!("v1.{payload}").as_bytes());
    Some(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// The reply the page reads (`sendVerificationEmailResendReply`).
pub fn resend_reply(email_sent: bool, already_verified: bool, retry_after_seconds: i64) -> Value {
    json!({
        "emailSent": email_sent,
        "alreadyVerified": already_verified,
        "retryAfterSeconds": retry_after_seconds,
    })
}
