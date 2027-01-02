//! Emailed links that stand in for a password, read as Node reads them.

use crate::crypto_tokens::PasswordHash;
use chrono::{DateTime, Utc};
use serde_json::Value;

/// How long a password reset link works (`OneUptimeDate.getOneDayAfter`).
pub const RESET_PASSWORD_LINK_EXPIRY_DAYS: i64 = 1;

/// How long a link for an account's first password works
/// (`SET_PASSWORD_LINK_EXPIRY_DAYS`).
pub const SET_PASSWORD_LINK_EXPIRY_DAYS: i64 = 7;

/// How long a sign-in link works (`MAGIC_LINK_EXPIRY_MINUTES`).
pub const MAGIC_LINK_EXPIRY_MINUTES: i64 = 15;

/// What a reset carrying no token is told (`INCOMPLETE_RESET_LINK_MESSAGE`).
pub const INCOMPLETE_RESET_LINK_MESSAGE: &str = "This password reset link is incomplete. Open the link from the email again, or ask for a new one on the Forgot Password page.";

/// What a reset link that is no account's is told (`RESET_LINK_MESSAGES.invalid`).
pub const RESET_LINK_INVALID_MESSAGE: &str =
    "This password reset link has already been used or is not valid. Ask for a new link.";

/// What a reset link that has run out is told (`RESET_LINK_MESSAGES.expired`).
pub const RESET_LINK_EXPIRED_MESSAGE: &str =
    "This password reset link has expired. Reset links work for one day. Ask for a new link.";

/// What a sign-in link that does not work is told (`MAGIC_LINK_INVALID_MESSAGE`).
pub const MAGIC_LINK_INVALID_MESSAGE: &str =
    "This sign-in link has expired or has already been used. Please ask for a new one.";

/// What a status page's sign-in link request is told when the page signs
/// nobody in (`STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE`).
pub const STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE: &str =
    "Sign-in links are not available for this status page.";

/// What it is told when the page signs its visitors in with single sign-on
/// only (`STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE`).
pub const STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE: &str =
    "Status Page supports authentication by SSO. You cannot use a sign-in link for authentication.";

/// What a sign-in link is told while a master admin has them turned off
/// for the whole server (`MAGIC_LINK_TURNED_OFF_MESSAGE`).
pub const MAGIC_LINK_TURNED_OFF_MESSAGE: &str =
    "Sign-in links are turned off on this server. Please sign in with your email and password.";

/// What it is told when the page has sign-in links turned off
/// (`STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE`).
pub const STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE: &str = "Sign-in links are turned off for this status page. Please sign in with your email and password.";

/// How long a new account's link to verify its address works
/// (`OneUptimeDate.getOneDayAfter`).
pub const VERIFY_EMAIL_LINK_EXPIRY_DAYS: i64 = 1;

/// How long an unclaimed account's link to finish setting up works
/// (`REGISTRATION_TOKEN_EXPIRY_IN_DAYS`).
pub const REGISTRATION_LINK_EXPIRY_DAYS: i64 = 7;

/// What a verification carrying no token is told
/// (`INCOMPLETE_VERIFICATION_LINK_MESSAGE`).
pub const INCOMPLETE_VERIFICATION_LINK_MESSAGE: &str = "This verification link is incomplete. Open the link from the email again, or sign in to get a new one.";

/// What a verification link that names no account is told.
pub const VERIFICATION_LINK_INVALID_MESSAGE: &str =
    "Invalid link. Please sign in and we will send you a new link to verify your email.";

/// What a verification link that has run out is told.
pub const VERIFICATION_LINK_EXPIRED_MESSAGE: &str =
    "Link expired. Please sign in and we will send you a new link to verify your email.";

/// What a verification with another password than the one its account was signed up for with is
/// told. The page knows it by these words (`SIGN_UP_PASSWORD_WRONG_MESSAGE`).
pub const SIGN_UP_PASSWORD_WRONG_MESSAGE: &str = "That is not the password chosen at sign-up. Check it and try again, or verify your email without it.";

/// What a sign-in with the password of an account whose address is not
/// verified yet is told, once a fresh link is on its way.
pub const UNVERIFIED_SIGN_IN_MESSAGE: &str = "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.";

/// What every request to resend a verification link that is not served is
/// told (`VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE`).
pub const VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE: &str = "This verification request is no longer valid. Sign in with your email and password and we will send you a new verification link.";

/// What a verification link is told when its address now belongs to
/// another account (`EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE`).
pub const EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE: &str = "This email address now belongs to another account, so your email address was not changed. Change it again to a different address.";

/// A link's token as Node keeps it (`HashedString.hashValue(token,
/// EncryptionSecret)`): the SHA-256 of the secret and the token, in hex, or
/// nothing for no token.
pub fn hash_link_token(token: &str, encryption_secret: &str) -> String {
    PasswordHash::legacy_hash_bare(token, encryption_secret)
}

/// The sign-in link token `data` carries in `magicLinkToken`, as Node's
/// `MagicLink.readToken` reads it: `None` when it carries none, an empty
/// token (one no link has) when what it carries is not a UUID, and the UUID,
/// trimmed and lower-cased, when it is.
pub fn read_magic_link_token(data: &Value) -> Option<String> {
    match data.as_object()?.get("magicLinkToken")? {
        Value::Null => None,
        Value::String(text) => {
            let token = js_trim(text);
            Some(if is_hyphenated_uuid(token) {
                token.to_ascii_lowercase()
            } else {
                String::new()
            })
        }
        _ => Some(String::new()),
    }
}

/// Whether something that stops working at `expires_at` has stopped at `now`
/// (`OneUptimeDate.hasExpired`: unless the whole second `now` falls in ends
/// before `expires_at`).
pub fn has_expired(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let end_of_now_second = now.timestamp().saturating_mul(1000).saturating_add(999);
    expires_at.timestamp_millis() <= end_of_now_second
}

/// Whether `text` is a UUID in its hyphenated form, in any case
/// (`ObjectID.isValidUUID`).
pub fn is_hyphenated_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// JavaScript's `String.prototype.trim`: Unicode white space and the byte order
/// mark, but not U+0085, which Rust's `trim` also takes.
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}
