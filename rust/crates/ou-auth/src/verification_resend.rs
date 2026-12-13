//! Sending a verification email again, as Node's `/resend-verification-email`
//! does: who may ask (`VerificationEmailResendToken`, or the link they hold),
//! how often (`VerificationEmailResendPolicy`), and the fence that keeps
//! two requests from both sending.

use crate::crypto_tokens::TokenSigningKey;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::digest::Key;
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
/// What the key a sign-up's resend token is signed with is derived from: a
/// key of its own, so neither kind of token verifies as the other.
pub const SIGN_UP_RESEND_TOKEN_KEY_LABEL: &str = "oneuptime:identity:sign-up-email-resend-token:v2";
/// How long a resend token works: a day.
pub const VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS: i64 = 24 * 60 * 60;
/// How long a sign-up attempt's id is: 32 bytes, in base64url.
const ATTEMPT_ID_LENGTH: usize = 43;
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
    let claims = signed_claims(key, RESEND_TOKEN_KEY_LABEL, "v1", token)?;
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

/// What a sign-up's resend token was issued for
/// (`SignUpEmailResendTokenClaims`): the address typed, when, and the
/// attempt - never an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignUpResendTokenClaims {
    /// The address the sign-up typed, lowercase.
    pub email: String,
    /// When it was issued: what it may ask for is counted from then.
    pub issued_at: DateTime<Utc>,
    /// The sign-up attempt it names ([`crate::sign_up_attempt`]).
    pub attempt_id: String,
}

/// `VerificationEmailResendToken.generateForSignUp`: the credential a
/// sign-up hands the "check your email" page, so that it can ask for its
/// email again without a session - `v2.<payload>.<HMAC-SHA256>`, naming the
/// address typed and the attempt, never an account, signed with a key of
/// its own, for a day. For an address a sign-up takes (one `is_valid_email`
/// takes, of at most an account's 100 characters) and an attempt from
/// [`crate::sign_up_attempt::new_attempt_id`], it is a token
/// [`verify_sign_up_resend_token`] reads - the only tokens Node mints.
pub fn generate_sign_up_resend_token(
    key: &TokenSigningKey,
    email: &str,
    attempt_id: &str,
    now: DateTime<Utc>,
) -> String {
    let issued_ms = now.timestamp_millis();
    let expires_ms = issued_ms + VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS * 1000;
    // In `JSON.stringify`'s order, so the token is the one Node writes.
    let (email, attempt_id) = (Value::from(email.to_lowercase()), Value::from(attempt_id));
    let claims =
        format!(r#"{{"v":2,"e":{email},"n":{attempt_id},"i":{issued_ms},"x":{expires_ms}}}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims);
    let signature = sign(key, SIGN_UP_RESEND_TOKEN_KEY_LABEL, "v2", &payload);
    format!("v2.{payload}.{signature}")
}

/// `VerificationEmailResendToken.verifySignUp`: what `token` was issued
/// for, if it is a sign-up's resend token - `v2.<payload>.<HMAC-SHA256>`,
/// signed with its own key - issued no later than five minutes from `now`,
/// and not expired.
pub fn verify_sign_up_resend_token(
    key: &TokenSigningKey,
    token: &str,
    now: DateTime<Utc>,
) -> Option<SignUpResendTokenClaims> {
    let claims = signed_claims(key, SIGN_UP_RESEND_TOKEN_KEY_LABEL, "v2", token)?;
    // `Email.isValid` reads the text as it is: nothing either side of it.
    let email = claims["e"]
        .as_str()
        .filter(|e| e.trim() == *e && crate::oidc::is_valid_email(e))?;
    let attempt_id = claims["n"]
        .as_str()
        .filter(|n| n.len() == ATTEMPT_ID_LENGTH && is_token_text(n))?;
    let (issued_ms, expires_ms) = (
        js_safe_integer(&claims["i"])?,
        js_safe_integer(&claims["x"])?,
    );
    let now_ms = now.timestamp_millis();
    let is_live = claims["v"].as_f64() == Some(2.0)
        && issued_ms <= now_ms + MAX_ISSUED_AT_CLOCK_SKEW_MS
        && now_ms < expires_ms;
    let issued_at = DateTime::from_timestamp_millis(issued_ms).filter(|_| is_live)?;
    Some(SignUpResendTokenClaims {
        email: email.to_lowercase(),
        issued_at,
        attempt_id: attempt_id.to_string(),
    })
}

/// The claims of `token`, if it is `<version>.<payload>.<signature>` in the
/// shape Node reads - a payload of 1 to 900 base64url characters and a
/// signature of 43 - signed with the key derived under `label`, and its
/// payload a JSON value.
fn signed_claims(key: &TokenSigningKey, label: &str, version: &str, token: &str) -> Option<Value> {
    let (payload, signature) = token
        .strip_prefix(version)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.split_once('.'))
        .filter(|(payload, signature)| {
            (1..=MAX_PAYLOAD_LENGTH).contains(&payload.len())
                && signature.len() == SIGNATURE_LENGTH
                && is_token_text(payload)
                && is_token_text(signature)
        })?;
    let expected = sign(key, label, version, payload);
    if !bool::from(signature.as_bytes().ct_eq(expected.as_bytes())) {
        return None;
    }
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

/// Whether `part` is all base64url characters.
fn is_token_text(part: &str) -> bool {
    part.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The signature of a token's payload: HMAC-SHA256 over
/// `<version>.<payload>`, with the key derived under `label`.
fn sign(key: &TokenSigningKey, label: &str, version: &str, payload: &str) -> String {
    // HMAC pads a key shorter than its block with zeros: the derived key,
    // padded to the block, is the key Node's `createHmac` is given.
    let mut block = Key::<Hmac<Sha256>>::default();
    for (byte, derived) in block.iter_mut().zip(key.derive_key(label)) {
        *byte = derived;
    }
    let mut mac = <Hmac<Sha256> as Mac>::new(&block);
    mac.update(format!("{version}.{payload}").as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// The number `value` holds, if JavaScript would take it as a safe integer
/// after `JSON.parse` (`Number.isSafeInteger`): `1797154980000.0` is one,
/// `1797154980000.5` and `9007199254740992` are not.
pub(crate) fn js_safe_integer(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    let is_safe = number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER as f64;
    is_safe.then_some(number as i64)
}

/// How long a resend waits at `now` while a claim on the fence stands: the
/// cooldown less the time since `fence` was claimed, rounded up, and at
/// least a second. A claim stamped in the future is another clock running
/// ahead, and counts as just made. `None` for a value whose claim time
/// cannot be read as Node reads it (`readVerificationEmailResendFenceClaimedAtMs`:
/// the text before the first `:`, 1 to 16 digits, a safe integer); the claim
/// that follows still fails on it.
pub fn fence_retry_after_seconds(fence: &str, now: DateTime<Utc>) -> Option<i64> {
    let claimed_at = fence
        .split_once(':')
        .map_or(fence, |(claimed_at, _)| claimed_at);
    let is_digits =
        (1..=16).contains(&claimed_at.len()) && claimed_at.bytes().all(|b| b.is_ascii_digit());
    let claimed_at_ms = claimed_at
        .parse::<i64>()
        .ok()
        .filter(|ms| is_digits && *ms <= MAX_SAFE_INTEGER)?;
    let elapsed_seconds = ((now.timestamp_millis() - claimed_at_ms) as f64 / 1000.0).max(0.0);
    let left = (VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS as f64 - elapsed_seconds).ceil();
    Some((left as i64).max(1))
}

/// The reply the page reads (`sendVerificationEmailResendReply`).
pub fn resend_reply(email_sent: bool, already_verified: bool, retry_after_seconds: i64) -> Value {
    json!({
        "emailSent": email_sent,
        "alreadyVerified": already_verified,
        "retryAfterSeconds": retry_after_seconds,
    })
}
