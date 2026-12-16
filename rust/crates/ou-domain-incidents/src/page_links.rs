//! The proof a press on a person's own page carries (Node `OnCallPageLinkToken`,
//! `NotificationMiddleware.isValidCallNotificationRequest`).
//!
//! Acknowledging a page stops it, and escalating it changes who else is paged, so a press
//! that does either must come from the person the page was sent to: knowing a
//! notification's id is not enough - it is in the address of every link and call about it,
//! and anybody who may read the on-call policy reads it. So the links in a page's messages
//! carry a token signed with the server's token signing key (`TokenSigningKey`), naming the
//! notification and what it is for, and a call's keypad callback carries a call token signed
//! with the same key.
//!
//! Node also lets a link with no token acknowledge a page sent before its links carried one,
//! for a week after it was sent (`OnCallAcknowledgeLink`'s `SentBeforeTokens`, counted from
//! the first run of the data migration `RequireTokenToAcknowledgeOnCallPages`, or for any page
//! while it has not run). This release takes no such link. It starts only on a database where
//! that migration has run - ou-db-pg's baseline refuses one whose data migrations are behind
//! (`DataMigrationsBehind`) and records them all on a new one - so the open-ended grace of an
//! upgrade still under way never applies, and a page without a token was sent by a Node
//! release older than the migration, whose grace in Node ends a week and an hour after the
//! migration first ran. An installation that moves to this release within that week loses
//! the links of those pages a few days early - their person acknowledges in the app - and
//! no link without a token stops a page.

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

/// What a page link's token is for (`ON_CALL_PAGE_LINK_TOKEN_PURPOSE`).
pub const PAGE_LINK_TOKEN_PURPOSE: &str = "on-call-page";

/// The query parameter, and form field, a page link's token rides in
/// (`ON_CALL_PAGE_LINK_TOKEN_PARAM`).
pub const PAGE_LINK_TOKEN_PARAM: &str = "pageToken";

/// How long a page link's token lasts (`ON_CALL_PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS`): a week,
/// longer than any page goes on.
pub const PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS: i64 = 7 * 24 * 60 * 60;

/// No token OneUptime signs is anywhere near this long (`MAX_TOKEN_LENGTH`), in UTF-16 units.
const MAX_TOKEN_LENGTH: usize = 2048;

/// The claims of a token this server signed, as `JSONWebToken.decodeJsonPayload` reads them:
/// its HS256 signature verifies with `key`, its claims are a JSON object, and - as
/// `jsonwebtoken.verify` asks - it has not expired (`exp`) and is already valid (`nbf`).
pub fn decode_signed_claims(
    token: &str,
    key: &str,
    now: DateTime<Utc>,
) -> Option<Map<String, Value>> {
    let Ok(Value::Object(claims)) = ou_crypto::verify_hs256_jwt::<Value>(token, key) else {
        return None;
    };
    // `Math.floor(Date.now() / 1000)`, as jsonwebtoken compares the claims with it.
    let clock = now.timestamp() as f64;
    let in_time = |name: &str, holds: fn(f64, f64) -> bool| match claims.get(name) {
        None => true,
        Some(value) => value.as_f64().is_some_and(|at| holds(clock, at)),
    };
    let not_expired = in_time("exp", |clock, exp| clock < exp);
    let already_valid = in_time("nbf", |clock, nbf| nbf <= clock);
    (not_expired && already_valid).then_some(claims)
}

/// Whether `token` is one this server signed for the links of notification
/// `notification_id` (a `UserOnCallLogTimeline`), and has not expired
/// (`OnCallPageLinkToken.isValid`). With no signing key, no token is.
pub fn is_valid_page_link_token(
    token: Option<&str>,
    notification_id: &str,
    key: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let (Some(token), Some(key)) = (token, key) else {
        return false;
    };
    if token.is_empty() || token.encode_utf16().count() > MAX_TOKEN_LENGTH {
        return false;
    }
    decode_signed_claims(token, key, now).is_some_and(|claims| {
        claims.get("purpose").and_then(Value::as_str) == Some(PAGE_LINK_TOKEN_PURPOSE)
            && claims
                .get("notification")
                .and_then(Value::as_str)
                .is_some_and(|named| named.to_lowercase() == notification_id.to_lowercase())
    })
}

/// The token for the links in the messages of one notification (`OnCallPageLinkToken.sign`),
/// signed with `key` at `now` to last [`PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS`].
pub fn sign_page_link_token(
    key: &str,
    notification_id: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    let issued_at = now.timestamp();
    ou_crypto::sign_hs256_jwt(
        &json!({
            "purpose": PAGE_LINK_TOKEN_PURPOSE,
            "notification": notification_id,
            "iat": issued_at,
            "exp": issued_at + PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS,
        }),
        key,
    )
    .ok()
}

/// Canonical URL for the branded Acknowledge page (`OnCallPageLinks.getAcknowledgePageUrl`, `#14415`).
pub fn acknowledge_page_url(base_url: &str, timeline_id: &str, page_token: Option<&str>) -> String {
    let base = base_url.trim_end_matches('/');
    match page_token.filter(|t| !t.is_empty()) {
        Some(tok) => format!(
            "{base}/api/user-notification-log-timeline/acknowledge-page/{timeline_id}?{PAGE_LINK_TOKEN_PARAM}={tok}"
        ),
        None => format!("{base}/api/user-notification-log-timeline/acknowledge-page/{timeline_id}"),
    }
}

/// Canonical URL for the branded Escalate / Pass-On page (`OnCallPageLinks.getPassOnPageUrl`, `#14415`).
pub fn pass_on_page_url(base_url: &str, timeline_id: &str, page_token: Option<&str>) -> String {
    let base = base_url.trim_end_matches('/');
    match page_token.filter(|t| !t.is_empty()) {
        Some(tok) => format!(
            "{base}/api/user-notification-log-timeline/pass-on-page/{timeline_id}?{PAGE_LINK_TOKEN_PARAM}={tok}"
        ),
        None => format!("{base}/api/user-notification-log-timeline/pass-on-page/{timeline_id}"),
    }
}

/// Canonical URL for a phone call's `<Gather>` DTMF keypad callback
/// (`OnCallPageLinks.getCallAskAgainUrl` / `UserOnCallLogTimelineAPI`, `#14415`).
pub fn call_gather_input_url(base_url: &str, timeline_id: &str, keypad_token: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let encoded: String = url::form_urlencoded::byte_serialize(keypad_token.as_bytes()).collect();
    format!(
        "{base}/api/user-notification-log-timeline/call/gather-input/{timeline_id}?{}={encoded}",
        crate::call_keypad::KEYPAD_TOKEN_PARAM
    )
}

/// Canonical public short-link URL matching ingress rewrite `/l/:shortId` ->
/// `/api/short-link/redirect-to-shortlink/:shortId`.
pub fn short_link_url(base_url: &str, short_id: &str) -> String {
    format!("{}/l/{short_id}", base_url.trim_end_matches('/'))
}
