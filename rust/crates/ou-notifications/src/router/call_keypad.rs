//! On-call phone keypad callback handler (`POST /call/gather-input/{itemId}` and
//! `POST /call/gather-input`), matching Node's `UserOnCallLogTimelineAPI.ts`,
//! `OnCallKeypadToken`, and `ou-domain-incidents/src/call_keypad.rs` (`#13925`).
//!
//! Security & correctness invariants:
//! - Verifies Twilio's `X-Twilio-Signature` across the project's `ProjectCallSMSConfig`
//!   auth tokens and the server's Twilio auth token (`403 Forbidden` on failure).
//! - Verifies the HS256 `OnCallKeypadToken` JWT (`purpose: "on-call-keypad"`,
//!   `notification == itemId`, `exp > now`, `default.sayMessage` present; `403 Forbidden`
//!   on forged, expired, wrong-purpose, or wrong-notification tokens).
//! - Tracks consumed tokens via [`KeypadReplayGuard`] so a token already used for a
//!   terminal action (`1` acknowledge or `2` escalate) is refused with `403 Forbidden`.
//! - Supports pluggable [`CallKeypadHandler`] delegation (e.g., to
//!   `ou_domain_incidents::call_keypad::answer_keypad_press`); [`PgCallKeypadHandler`] reads the
//!   notification from PostgreSQL and has the incidents domain answer the page.

use async_trait::async_trait;
use aws_lc_rs::hmac::{self, HMAC_SHA256};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use super::stores::NotificationDataStore;
use crate::installation_brand::installation_brand;
use crate::on_call_answers::OnCallKeypadAnswersRelay;
use crate::voice_sms::{
    get_spoken_call_voice, to_spoken_text, verify_twilio_webhook_signature, CatalogCallVoice,
};

/// JWT `purpose` claim of an on-call keypad token (`OnCallKeypadToken.PURPOSE`).
pub const KEYPAD_TOKEN_PURPOSE: &str = "on-call-keypad";

/// Lifetime of an on-call keypad token in seconds (24 hours).
pub const KEYPAD_TOKEN_EXPIRES_IN_SECONDS: i64 = 24 * 60 * 60;

/// How many times a wrong key asks again before ending the call (`CALL_WRONG_KEY_ASKS`).
pub const CALL_WRONG_KEY_ASKS: u32 = 2;

/// Default prompt `<Gather>` timeout in seconds.
pub const DEFAULT_PROMPT_TIMEOUT_IN_SECONDS: u32 = 5;

/// Maximum prompt `<Gather>` timeout in seconds.
pub const MAX_PROMPT_TIMEOUT_IN_SECONDS: u32 = 60;

/// Claim holding the prompt repeated after a wrong key (Node uses `"ask"`; `"prompt"` also accepted).
pub const PROMPT_CLAIM: &str = "prompt";
const LEGACY_ASK_PROMPT_CLAIM: &str = "ask";

/// Claim holding the call's Twilio voice name.
pub const VOICE_CLAIM: &str = "voice";

/// Query parameter counting wrong-key retries.
pub const WRONG_KEYS_QUERY_PARAM: &str = "wrongKeys";

/// XML declaration emitted by TwiML responses.
const XML_DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

/// Sentence spoken before repeating the prompt on a wrong key.
pub const CALL_WRONG_KEY_SENTENCE: &str = "That key does nothing.";

/// Sentence spoken when `1` cannot acknowledge a page that already moved on.
pub const CALL_NOT_ACKNOWLEDGED_SENTENCE: &str =
    "This page could not be acknowledged. It may have been acknowledged already, or moved on.";

/// Timeline statuses from which pressing `1` can acknowledge the notification
/// (parity with Node's `ACKNOWLEDGEMENT_MOVES_ON_FROM` + in-flight statuses).
const ACKNOWLEDGEMENT_MOVES_ON_FROM: [&str; 8] = [
    "Sending",
    "Sent",
    "Error",
    "Not Answered",
    "Passed On",
    "Delivered",
    "Calling",
    "Scheduled",
];

/// Status message written to `UserOnCallLogTimeline` on keypad acknowledgement.
pub const KEYPAD_ACKNOWLEDGED_STATUS_MESSAGE: &str = "Notification acknowledged by user.";

/// The keypad prompt stored inside an [`OnCallKeypadToken`] for wrong-key re-prompts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallKeypadPrompt {
    pub say_message: String,
    #[serde(default)]
    pub no_input_message: String,
    #[serde(default = "default_prompt_timeout")]
    pub timeout_in_seconds: u32,
}

fn default_prompt_timeout() -> u32 {
    DEFAULT_PROMPT_TIMEOUT_IN_SECONDS
}

/// Verified claims extracted from an HS256 `OnCallKeypadToken`.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedKeypadToken {
    pub notification_id: String,
    pub answers: Map<String, Value>,
    pub prompt: Option<CallKeypadPrompt>,
    pub voice: Option<&'static CatalogCallVoice>,
    pub exp: i64,
}

fn sign_hs256_jwt(claims: &Map<String, Value>, secret: &str) -> Option<String> {
    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_bytes = serde_json::to_vec(claims).ok()?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let key = hmac::Key::new(HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(tag.as_ref());
    Some(format!("{signing_input}.{sig_b64}"))
}

fn verify_hs256_jwt(token: &str, secret: &str) -> Option<Map<String, Value>> {
    let mut parts = token.split('.');
    let header_b64 = parts.next()?;
    let payload_b64 = parts.next()?;
    let sig_b64 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let header_bytes = URL_SAFE_NO_PAD.decode(header_b64).ok()?;
    let header_val: Value = serde_json::from_slice(&header_bytes).ok()?;
    if header_val.get("alg").and_then(Value::as_str) != Some("HS256") {
        return None;
    }
    let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).ok()?;
    let signing_input = format!("{header_b64}.{payload_b64}");
    let key = hmac::Key::new(HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, signing_input.as_bytes(), &sig_bytes).ok()?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    serde_json::from_slice::<Map<String, Value>>(&payload_bytes).ok()
}

/// Signs an HS256 `OnCallKeypadToken` matching Node's `OnCallKeypadToken.sign` and
/// `ou-domain-incidents/src/call_keypad.rs::sign_keypad_token`.
pub fn sign_on_call_keypad_token(
    secret: &str,
    notification_id: &str,
    answers: &Map<String, Value>,
    prompt: Option<&CallKeypadPrompt>,
    voice: Option<&str>,
    now: DateTime<Utc>,
) -> Option<String> {
    let mut claims = answers.clone();
    claims.insert("purpose".to_owned(), json!(KEYPAD_TOKEN_PURPOSE));
    claims.insert("notification".to_owned(), json!(notification_id));
    if let Some(p) = prompt {
        if !p.say_message.trim().is_empty() {
            let clamped_timeout = if p.timeout_in_seconds == 0 {
                DEFAULT_PROMPT_TIMEOUT_IN_SECONDS
            } else {
                p.timeout_in_seconds.min(MAX_PROMPT_TIMEOUT_IN_SECONDS)
            };
            claims.insert(
                PROMPT_CLAIM.to_owned(),
                json!({
                    "sayMessage": p.say_message,
                    "noInputMessage": p.no_input_message,
                    "timeoutInSeconds": clamped_timeout,
                }),
            );
        }
    }
    if let Some(spec) = get_spoken_call_voice(voice) {
        claims.insert(VOICE_CLAIM.to_owned(), json!(spec.value));
    }
    let iat = now.timestamp();
    claims.insert("iat".to_owned(), json!(iat));
    claims.insert(
        "exp".to_owned(),
        json!(iat + KEYPAD_TOKEN_EXPIRES_IN_SECONDS),
    );
    sign_hs256_jwt(&claims, secret)
}

/// Verifies an HS256 `OnCallKeypadToken` for `expected_notification_id` at `now`.
pub fn verify_on_call_keypad_token(
    secret: &str,
    token: &str,
    expected_notification_id: &str,
    now: DateTime<Utc>,
) -> Option<VerifiedKeypadToken> {
    if secret.is_empty() || token.trim().is_empty() || expected_notification_id.trim().is_empty() {
        return None;
    }
    let claims: Map<String, Value> = verify_hs256_jwt(token.trim(), secret)?;

    // Enforce expiration explicitly at `now`.
    let exp = claims.get("exp").and_then(Value::as_i64)?;
    if exp <= now.timestamp() {
        return None;
    }

    // Must be signed specifically for the on-call keypad purpose.
    if claims.get("purpose").and_then(Value::as_str) != Some(KEYPAD_TOKEN_PURPOSE) {
        return None;
    }

    // Must carry at least a `default.sayMessage` answer.
    if !claims
        .get("default")
        .and_then(|v| v.get("sayMessage"))
        .is_some_and(Value::is_string)
    {
        return None;
    }

    // Must bind to this exact notification item ID (case-insensitive UUID comparison).
    let named = claims.get("notification").and_then(Value::as_str)?;
    if named.is_empty() || !named.eq_ignore_ascii_case(expected_notification_id.trim()) {
        return None;
    }

    let prompt = read_prompt_claim(
        claims
            .get(LEGACY_ASK_PROMPT_CLAIM)
            .or_else(|| claims.get(PROMPT_CLAIM)),
    );
    let voice = get_spoken_call_voice(claims.get(VOICE_CLAIM).and_then(Value::as_str));

    Some(VerifiedKeypadToken {
        notification_id: named.to_owned(),
        answers: claims,
        prompt,
        voice,
        exp,
    })
}

fn read_prompt_claim(val: Option<&Value>) -> Option<CallKeypadPrompt> {
    let obj = val?.as_object()?;
    let say_message = obj
        .get("sayMessage")?
        .as_str()
        .filter(|s| !s.trim().is_empty())?;
    let no_input_message = obj
        .get("noInputMessage")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let timeout = obj
        .get("timeoutInSeconds")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .map_or(DEFAULT_PROMPT_TIMEOUT_IN_SECONDS, |n| {
            (n as u32).min(MAX_PROMPT_TIMEOUT_IN_SECONDS)
        });
    Some(CallKeypadPrompt {
        say_message: say_message.to_owned(),
        no_input_message: no_input_message.to_owned(),
        timeout_in_seconds: timeout,
    })
}

/// Reads the `wrongKeys` query parameter count, matching `readWrongKeyCount`.
pub fn read_wrong_key_count(values: &[&str]) -> u32 {
    let text = match values {
        [] | [""] => return 0,
        [only] => only.trim(),
        _ => return CALL_WRONG_KEY_ASKS,
    };
    if text.is_empty() || text.len() > 3 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return CALL_WRONG_KEY_ASKS;
    }
    text.parse::<u32>()
        .map_or(CALL_WRONG_KEY_ASKS, |n| n.min(CALL_WRONG_KEY_ASKS))
}

/// Looks up the answer text for a single pressed digit, or falls back to `default.sayMessage`.
pub fn keypad_answer_text<'a>(answers: &'a Map<String, Value>, digit: Option<&str>) -> &'a str {
    if let Some(d) = digit.filter(|s| {
        let mut chars = s.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '*' || c == '#')
            && chars.next().is_none()
    }) {
        if let Some(msg) = answers
            .get(d)
            .and_then(|v| v.get("sayMessage"))
            .and_then(Value::as_str)
        {
            return msg;
        }
    }
    answers
        .get("default")
        .and_then(|v| v.get("sayMessage"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn push_xml_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn push_xml_attr(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn push_say(out: &mut String, sentence: &str, voice: Option<&CatalogCallVoice>) {
    let spoken = to_spoken_text(&installation_brand().text(sentence));
    if spoken.trim().is_empty() {
        return;
    }
    out.push_str("<Say");
    if let Some(v) = voice {
        out.push_str(" voice=\"");
        push_xml_attr(out, v.value);
        out.push_str("\" language=\"");
        push_xml_attr(out, v.language);
        out.push('"');
    }
    out.push('>');
    push_xml_text(out, &spoken);
    out.push_str("</Say>");
}

/// Renders a TwiML `<Response><Say ...>...</Say></Response>` document.
pub fn say_twiml(sentence: &str, voice: Option<&CatalogCallVoice>) -> String {
    let mut inside = String::new();
    push_say(&mut inside, sentence, voice);
    if inside.is_empty() {
        format!("{XML_DECLARATION}<Response/>")
    } else {
        format!("{XML_DECLARATION}<Response>{inside}</Response>")
    }
}

/// Renders a wrong-key retry `<Gather>` TwiML document (`ask_again_twiml`).
pub fn ask_again_twiml(
    prompt: &CallKeypadPrompt,
    voice: Option<&CatalogCallVoice>,
    action_url: &str,
) -> String {
    let mut inside = format!(
        r#"<Gather input="dtmf" numDigits="1" timeout="{}" action=""#,
        prompt.timeout_in_seconds
    );
    push_xml_attr(&mut inside, action_url);
    inside.push_str(r#"" method="POST" finishOnKey="">"#);
    push_say(&mut inside, CALL_WRONG_KEY_SENTENCE, voice);
    push_say(&mut inside, &prompt.say_message, voice);
    inside.push_str("</Gather>");
    if !prompt.no_input_message.is_empty() {
        push_say(&mut inside, &prompt.no_input_message, voice);
    }
    inside.push_str("<Hangup/>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// Computes a URL with `wrongKeys` updated to `next_wrong_keys`.
fn url_with_wrong_keys(original_url: &str, next_wrong_keys: u32) -> String {
    let (path, query) = match original_url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (original_url, ""),
    };
    let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(k, _)| k != WRONG_KEYS_QUERY_PARAM)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.push((
        WRONG_KEYS_QUERY_PARAM.to_owned(),
        next_wrong_keys.to_string(),
    ));
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(&k, &v);
    }
    format!("{path}?{}", serializer.finish())
}

/// SHA-256 hex digest of a raw keypad token (never stores the raw JWT as a cache key).
fn token_fingerprint(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    hex::encode(digest)
}

/// Tracks consumed keypad tokens so a completed `1`/`2` action cannot be replayed.
#[async_trait]
pub trait KeypadReplayGuard: Send + Sync + fmt::Debug {
    /// Atomically marks `token` as consumed for `ttl`. Returns `Ok(true)` if this caller
    /// claimed it first, or `Ok(false)` if it was already consumed (replay).
    async fn claim_once(&self, token: &str, ttl: Duration) -> Result<bool, DbError>;

    /// Returns `true` if `token` has already been consumed.
    async fn is_consumed(&self, token: &str) -> Result<bool, DbError>;
}

/// Process-local replay guard for unit tests and single-replica runs.
#[derive(Debug, Default)]
pub struct InMemoryKeypadReplayGuard {
    consumed: Mutex<HashMap<String, i64>>,
}

impl InMemoryKeypadReplayGuard {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl KeypadReplayGuard for InMemoryKeypadReplayGuard {
    async fn claim_once(&self, token: &str, ttl: Duration) -> Result<bool, DbError> {
        let now = Utc::now().timestamp();
        let exp = now + ttl.as_secs().max(60) as i64;
        let fp = token_fingerprint(token);
        let mut map = self.consumed.lock();
        map.retain(|_, v| *v > now);
        if map.contains_key(&fp) {
            return Ok(false);
        }
        map.insert(fp, exp);
        Ok(true)
    }

    async fn is_consumed(&self, token: &str) -> Result<bool, DbError> {
        let now = Utc::now().timestamp();
        let fp = token_fingerprint(token);
        let mut map = self.consumed.lock();
        map.retain(|_, v| *v > now);
        Ok(map.contains_key(&fp))
    }
}

/// Shared Valkey/Redis-backed replay guard (`ou_cache::CacheBackend` + atomic `SET NX PX`).
#[derive(Clone)]
pub struct CacheKeypadReplayGuard {
    cache: Arc<dyn CacheBackend>,
    atomic: Option<Arc<dyn AtomicCacheBackend>>,
    local_claim_lock: Arc<tokio::sync::Mutex<()>>,
    /// What was pressed while Valkey was away.
    while_away: LocalCacheBackend,
    prefix: String,
}

/// How many keys pressed while Valkey is away this server remembers.
const PRESSED_WHILE_AWAY: u64 = 10_000;

impl fmt::Debug for CacheKeypadReplayGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheKeypadReplayGuard")
            .field("prefix", &self.prefix)
            .field("has_atomic", &self.atomic.is_some())
            .finish()
    }
}

impl CacheKeypadReplayGuard {
    pub fn new(cache: Arc<dyn CacheBackend>, prefix: impl Into<String>) -> Self {
        Self {
            cache,
            atomic: None,
            local_claim_lock: Arc::new(tokio::sync::Mutex::new(())),
            while_away: LocalCacheBackend::new(PRESSED_WHILE_AWAY),
            prefix: prefix.into(),
        }
    }

    /// Creates a replay guard backed by an explicit [`AtomicCacheBackend`] (for atomic
    /// `set_if_absent` across replicas or in-memory test backends).
    pub fn with_atomic(
        cache: Arc<dyn CacheBackend>,
        atomic: Arc<dyn AtomicCacheBackend>,
        prefix: impl Into<String>,
    ) -> Self {
        Self {
            cache,
            atomic: Some(atomic),
            local_claim_lock: Arc::new(tokio::sync::Mutex::new(())),
            while_away: LocalCacheBackend::new(PRESSED_WHILE_AWAY),
            prefix: prefix.into(),
        }
    }

    /// A claim in a cache of one server, which sets no key only where none is: one at a time.
    async fn claim_in_process(&self, key: &str, ttl: Duration) -> Result<bool, CacheError> {
        let _guard = self.local_claim_lock.lock().await;
        if self.cache.get(key).await?.is_some() {
            return Ok(false);
        }
        self.cache.set(key, "1".to_owned(), ttl).await?;
        Ok(true)
    }

    fn key(&self, token: &str) -> String {
        let fp = token_fingerprint(token);
        if self.prefix.is_empty() {
            format!("oncall-keypad-used:{fp}")
        } else {
            format!("{}:oncall-keypad-used:{fp}", self.prefix)
        }
    }
}

#[async_trait]
impl KeypadReplayGuard for CacheKeypadReplayGuard {
    /// While Valkey is away, a key pressed counts all the same, once on this server: whoever is
    /// on call acknowledges by pressing it.
    async fn claim_once(&self, token: &str, ttl: Duration) -> Result<bool, DbError> {
        let key = self.key(token);
        let ttl = ttl.max(Duration::from_secs(60));
        let shared: Option<&dyn AtomicCacheBackend> = match (&self.atomic, self.cache.as_valkey()) {
            (Some(atomic), _) => Some(atomic.as_ref()),
            (None, Some(valkey)) => Some(valkey),
            (None, None) => None,
        };
        let claimed = match shared {
            Some(shared) => shared.set_if_absent(&key, "1".to_owned(), ttl).await,
            None => self.claim_in_process(&key, ttl).await,
        };
        match claimed {
            Err(error) if error.is_away() => {
                self.while_away
                    .set_if_absent(&key, "1".to_owned(), ttl)
                    .await
            }
            claimed => claimed,
        }
        .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn is_consumed(&self, token: &str) -> Result<bool, DbError> {
        let key = self.key(token);
        let found = match self.cache.get(&key).await {
            Err(error) if error.is_away() => self.while_away.get(&key).await,
            found => found,
        };
        Ok(found
            .map_err(|e| DbError::Database(e.to_string()))?
            .is_some())
    }
}

/// Incoming keypad callback request passed to [`CallKeypadHandler`].
#[derive(Debug, Clone)]
pub struct KeypadPressRequest {
    /// Timeline notification item ID (from path `/call/gather-input/{itemId}` or query `itemId`).
    pub item_id: String,
    /// Raw query string + path (`originalUrl`) as received by Axum.
    pub original_url: String,
    /// Candidate public URLs Twilio may have signed.
    pub signed_urls: Vec<String>,
    /// Request headers (including `x-twilio-signature`).
    pub headers: HeaderMap,
    /// Query parameters extracted from the URL.
    pub query_params: Vec<(String, String)>,
    /// Parsed `application/x-www-form-urlencoded` body parameters.
    pub form_params: BTreeMap<String, Vec<String>>,
    /// Server-wide keypad signing secret (`ONEUPTIME_SECRET` / signing key).
    pub keypad_signing_secret: String,
    /// Optional server-level Twilio auth token fallback.
    pub server_twilio_auth_token: Option<String>,
}

/// Result returned by [`CallKeypadHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeypadPressResponse {
    pub status: StatusCode,
    pub content_type: &'static str,
    pub body: String,
}

impl KeypadPressResponse {
    pub fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            content_type: "text/html; charset=utf-8",
            body: "Forbidden".to_owned(),
        }
    }

    pub fn twiml(xml: String) -> Self {
        Self {
            status: StatusCode::OK,
            content_type: "text/xml; charset=utf-8",
            body: xml,
        }
    }

    pub fn into_axum_response(self) -> Response {
        (
            self.status,
            [(header::CONTENT_TYPE, self.content_type)],
            self.body,
        )
            .into_response()
    }
}

/// Pluggable handler for on-call call keypad presses (`#13925`).
#[async_trait]
pub trait CallKeypadHandler: Send + Sync + fmt::Debug {
    async fn handle_keypad_press(&self, request: KeypadPressRequest) -> KeypadPressResponse;
}

/// PostgreSQL-backed [`CallKeypadHandler`]: reads the notification the call is about, and has the
/// incidents domain answer its page on `1` (acknowledge) and `2` (escalate).
#[derive(Clone)]
pub struct PgCallKeypadHandler {
    pool: PgPool,
    data_store: Arc<dyn NotificationDataStore>,
    replay_guard: Arc<dyn KeypadReplayGuard>,
    keypad_answers: OnCallKeypadAnswersRelay,
}

impl fmt::Debug for PgCallKeypadHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgCallKeypadHandler")
            .finish_non_exhaustive()
    }
}

impl PgCallKeypadHandler {
    pub fn new(
        pool: PgPool,
        data_store: Arc<dyn NotificationDataStore>,
        replay_guard: Arc<dyn KeypadReplayGuard>,
    ) -> Self {
        Self {
            pool,
            data_store,
            replay_guard,
            keypad_answers: OnCallKeypadAnswersRelay::default(),
        }
    }

    /// The same, answering a key through `answers` once the server fills it: the incidents
    /// domain, as a key pressed on the call of its own keypad route is answered. Until then no
    /// key answers a page, and the call says so.
    #[must_use]
    pub fn with_keypad_answers(mut self, answers: OnCallKeypadAnswersRelay) -> Self {
        self.keypad_answers = answers;
        self
    }

    async fn load_timeline_item(&self, item_id: &str) -> Result<Option<TimelineRow>, DbError> {
        let Ok(uuid) = Uuid::try_parse(item_id.trim()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| {
            let is_about = |column: &str| r.get::<Option<Uuid>, _>(column).is_some();
            let record_noun = if is_about("triggeredByIncidentId") {
                "incident"
            } else if is_about("triggeredByAlertId") {
                "alert"
            } else if is_about("triggeredByIncidentEpisodeId") {
                "incident episode"
            } else if is_about("triggeredByAlertEpisodeId") {
                "alert episode"
            } else {
                "page"
            };
            TimelineRow {
                id: r.get::<Uuid, _>("_id"),
                project_id: r.get::<Option<Uuid>, _>("projectId"),
                record_noun,
            }
        }))
    }
}

#[derive(Debug)]
struct TimelineRow {
    id: Uuid,
    project_id: Option<Uuid>,
    record_noun: &'static str,
}

/// Verifies `X-Twilio-Signature` against any candidate auth token.
pub fn verify_any_twilio_auth_token(
    candidate_tokens: &[String],
    headers: &HeaderMap,
    signed_urls: &[String],
    form_params: &BTreeMap<String, Vec<String>>,
) -> bool {
    let sig = headers
        .get("x-twilio-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if sig.is_empty() || candidate_tokens.is_empty() {
        return false;
    }
    candidate_tokens.iter().any(|token| {
        !token.is_empty()
            && verify_twilio_webhook_signature(token, sig, signed_urls, form_params, None, None)
    })
}

#[async_trait]
impl CallKeypadHandler for PgCallKeypadHandler {
    async fn handle_keypad_press(&self, req: KeypadPressRequest) -> KeypadPressResponse {
        let now = Utc::now();
        let token = req
            .query_params
            .iter()
            .find(|(k, _)| k == "token" || k == "keypadToken")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");

        // 1. Verify HS256 OnCallKeypadToken binding to `item_id` before DB writes.
        let Some(verified) =
            verify_on_call_keypad_token(&req.keypad_signing_secret, token, &req.item_id, now)
        else {
            return KeypadPressResponse::forbidden();
        };

        // 2. Reject already-consumed tokens immediately.
        match self.replay_guard.is_consumed(token).await {
            Ok(true) | Err(_) => return KeypadPressResponse::forbidden(),
            Ok(false) => {}
        }

        // 3. Load the on-call timeline notification record.
        let item = match self.load_timeline_item(&req.item_id).await {
            Ok(Some(item)) => item,
            Ok(None) | Err(_) => return KeypadPressResponse::forbidden(),
        };

        // 4. Verify Twilio webhook signature against per-project + server Twilio accounts.
        let mut candidate_tokens = Vec::new();
        if let Some(proj_id) = item.project_id {
            match self
                .data_store
                .list_project_twilio_auth_tokens(&proj_id.to_string())
                .await
            {
                Ok(project_tokens) => candidate_tokens.extend(project_tokens),
                Err(err) => {
                    tracing::error!(
                        project_id = %proj_id,
                        error = %err,
                        "Failed to load per-project Twilio auth tokens for call keypad verification"
                    );
                }
            }
        }
        if let Some(server_tok) = req
            .server_twilio_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            if !candidate_tokens.iter().any(|t| t == server_tok) {
                candidate_tokens.push(server_tok.to_owned());
            }
        }
        if !verify_any_twilio_auth_token(
            &candidate_tokens,
            &req.headers,
            &req.signed_urls,
            &req.form_params,
        ) {
            return KeypadPressResponse::forbidden();
        }

        // 5. Inspect pressed DTMF `Digits`.
        let digit = req
            .form_params
            .get("Digits")
            .and_then(|vals| vals.first())
            .map(|s| s.trim());

        let token_ttl = Duration::from_secs((verified.exp - now.timestamp()).max(60) as u64);

        match digit {
            Some("1") => {
                match self.replay_guard.claim_once(token, token_ttl).await {
                    Ok(true) => {}
                    Ok(false) | Err(_) => return KeypadPressResponse::forbidden(),
                }
                let acknowledged = match self.keypad_answers.answers() {
                    Ok(answers) => {
                        answers
                            .acknowledge(
                                item.id,
                                &ACKNOWLEDGEMENT_MOVES_ON_FROM,
                                KEYPAD_ACKNOWLEDGED_STATUS_MESSAGE,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let acked = match acknowledged {
                    Ok(acked) => acked,
                    Err(e) => {
                        tracing::error!("Failed to acknowledge on-call item from keypad: {e}");
                        return KeypadPressResponse::twiml(say_twiml(
                            CALL_NOT_ACKNOWLEDGED_SENTENCE,
                            verified.voice,
                        ));
                    }
                };
                let sentence = if acked {
                    keypad_answer_text(&verified.answers, Some("1")).to_owned()
                } else {
                    CALL_NOT_ACKNOWLEDGED_SENTENCE.to_owned()
                };
                KeypadPressResponse::twiml(say_twiml(&sentence, verified.voice))
            }
            Some("2") => {
                match self.replay_guard.claim_once(token, token_ttl).await {
                    Ok(true) => {}
                    Ok(false) | Err(_) => return KeypadPressResponse::forbidden(),
                }
                let passed_on = match self.keypad_answers.answers() {
                    Ok(answers) => answers.pass_on(item.id).await,
                    Err(error) => Err(error),
                };
                let sentence = match passed_on {
                    Ok(true) => {
                        let from_token = keypad_answer_text(&verified.answers, Some("2"));
                        if from_token.is_empty()
                            || from_token == keypad_answer_text(&verified.answers, None)
                        {
                            format!(
                                "You escalated this {}. The policy is now paging the next level. Good bye.",
                                item.record_noun
                            )
                        } else {
                            from_token.to_owned()
                        }
                    }
                    Ok(false) => format!(
                        "Nothing was escalated: this {} is acknowledged or escalated already, or its policy stopped paging. Good bye.",
                        item.record_noun
                    ),
                    Err(e) => {
                        tracing::error!("Failed to escalate on-call item from keypad: {e}");
                        format!(
                            "This {} could not be escalated. Good bye.",
                            item.record_noun
                        )
                    }
                };
                KeypadPressResponse::twiml(say_twiml(&sentence, verified.voice))
            }
            other => {
                let wrong_key_vals: Vec<&str> = req
                    .query_params
                    .iter()
                    .filter(|(k, _)| k == WRONG_KEYS_QUERY_PARAM)
                    .map(|(_, v)| v.as_str())
                    .collect();
                let wrong_keys = read_wrong_key_count(&wrong_key_vals);
                if wrong_keys < CALL_WRONG_KEY_ASKS {
                    if let Some(prompt) = &verified.prompt {
                        let next_url = url_with_wrong_keys(&req.original_url, wrong_keys + 1);
                        return KeypadPressResponse::twiml(ask_again_twiml(
                            prompt,
                            verified.voice,
                            &next_url,
                        ));
                    }
                }
                let answer = keypad_answer_text(&verified.answers, other);
                KeypadPressResponse::twiml(say_twiml(answer, verified.voice))
            }
        }
    }
}

/// Stateless/in-memory fallback keypad handler when no Postgres store is attached, still
/// strictly enforcing HS256 `OnCallKeypadToken`, Twilio signature, and single-use replay guard.
#[derive(Debug)]
pub struct StandaloneCallKeypadHandler {
    replay_guard: Arc<dyn KeypadReplayGuard>,
}

impl Default for StandaloneCallKeypadHandler {
    fn default() -> Self {
        Self {
            replay_guard: Arc::new(InMemoryKeypadReplayGuard::new()),
        }
    }
}

impl StandaloneCallKeypadHandler {
    pub fn with_replay_guard(replay_guard: Arc<dyn KeypadReplayGuard>) -> Self {
        Self { replay_guard }
    }
}

#[async_trait]
impl CallKeypadHandler for StandaloneCallKeypadHandler {
    async fn handle_keypad_press(&self, req: KeypadPressRequest) -> KeypadPressResponse {
        let now = Utc::now();
        let token = req
            .query_params
            .iter()
            .find(|(k, _)| k == "token" || k == "keypadToken")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");

        let Some(verified) =
            verify_on_call_keypad_token(&req.keypad_signing_secret, token, &req.item_id, now)
        else {
            return KeypadPressResponse::forbidden();
        };

        let mut candidate_tokens = Vec::new();
        if let Some(tok) = req
            .server_twilio_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            candidate_tokens.push(tok.to_owned());
        }
        if !verify_any_twilio_auth_token(
            &candidate_tokens,
            &req.headers,
            &req.signed_urls,
            &req.form_params,
        ) {
            return KeypadPressResponse::forbidden();
        }

        let digit = req
            .form_params
            .get("Digits")
            .and_then(|vals| vals.first())
            .map(|s| s.trim());

        let token_ttl = Duration::from_secs((verified.exp - now.timestamp()).max(60) as u64);

        match digit {
            Some("1") | Some("2") => {
                match self.replay_guard.claim_once(token, token_ttl).await {
                    Ok(true) => {}
                    Ok(false) | Err(_) => return KeypadPressResponse::forbidden(),
                }
                let answer = keypad_answer_text(&verified.answers, digit);
                KeypadPressResponse::twiml(say_twiml(answer, verified.voice))
            }
            other => {
                let wrong_key_vals: Vec<&str> = req
                    .query_params
                    .iter()
                    .filter(|(k, _)| k == WRONG_KEYS_QUERY_PARAM)
                    .map(|(_, v)| v.as_str())
                    .collect();
                let wrong_keys = read_wrong_key_count(&wrong_key_vals);
                if wrong_keys < CALL_WRONG_KEY_ASKS {
                    if let Some(prompt) = &verified.prompt {
                        let next_url = url_with_wrong_keys(&req.original_url, wrong_keys + 1);
                        return KeypadPressResponse::twiml(ask_again_twiml(
                            prompt,
                            verified.voice,
                            &next_url,
                        ));
                    }
                }
                let answer = keypad_answer_text(&verified.answers, other);
                KeypadPressResponse::twiml(say_twiml(answer, verified.voice))
            }
        }
    }
}

#[cfg(test)]
mod call_keypad_unit_tests {
    use super::*;

    /// A Valkey that is away.
    #[derive(Debug)]
    struct Away;

    impl Away {
        fn answer<T>() -> Result<T, CacheError> {
            Err(CacheError::Away("it is not connected".to_string()))
        }
    }

    #[async_trait]
    impl CacheBackend for Away {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Self::answer()
        }
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            Self::answer()
        }
        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            Self::answer()
        }
    }

    #[async_trait]
    impl AtomicCacheBackend for Away {
        async fn set_if_absent(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, CacheError> {
            Self::answer()
        }
        async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Self::answer()
        }
        async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
            Self::answer()
        }
    }

    /// Whoever is on call acknowledges by pressing a key: that must not wait for Valkey.
    #[tokio::test]
    async fn a_key_pressed_while_valkey_is_away_counts_once(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let guard = CacheKeypadReplayGuard::with_atomic(Arc::new(Away), Arc::new(Away), "kp");
        let ttl = Duration::from_secs(60);
        assert!(!guard.is_consumed("a call's token").await?);
        assert!(guard.claim_once("a call's token", ttl).await?);
        assert!(guard.is_consumed("a call's token").await?);
        assert!(!guard.claim_once("a call's token", ttl).await?);
        assert!(guard.claim_once("another's", ttl).await?);
        Ok(())
    }

    #[derive(Debug)]
    struct DummyAtomic;

    #[async_trait]
    impl AtomicCacheBackend for DummyAtomic {
        async fn set_if_absent(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, CacheError> {
            Ok(true)
        }
        async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Ok(None)
        }
        async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn keypad_helpers_escaping_replay_guard_and_noop_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(default_prompt_timeout(), DEFAULT_PROMPT_TIMEOUT_IN_SECONDS);

        // read_wrong_key_count edge cases
        assert_eq!(read_wrong_key_count(&[]), 0);
        assert_eq!(read_wrong_key_count(&[""]), 0);
        assert_eq!(read_wrong_key_count(&["1"]), 1);
        assert_eq!(read_wrong_key_count(&["1", "2"]), CALL_WRONG_KEY_ASKS);
        assert_eq!(read_wrong_key_count(&["   "]), CALL_WRONG_KEY_ASKS);
        assert_eq!(read_wrong_key_count(&["1234"]), CALL_WRONG_KEY_ASKS);
        assert_eq!(read_wrong_key_count(&["abc"]), CALL_WRONG_KEY_ASKS);
        assert_eq!(read_wrong_key_count(&["99"]), CALL_WRONG_KEY_ASKS);

        // XML text & attribute escaping
        let mut escaped_text = String::new();
        push_xml_text(&mut escaped_text, "a & b < c > d\re");
        assert_eq!(escaped_text, "a &amp; b &lt; c &gt; d&#xD;e");
        let mut escaped_attr = String::new();
        push_xml_attr(&mut escaped_attr, "a < \"b\"\t\n\r");
        assert!(escaped_attr.contains("&lt;"));
        assert!(escaped_attr.contains("&quot;"));
        assert!(escaped_attr.contains("&#x9;"));
        assert!(escaped_attr.contains("&#xA;"));
        assert!(escaped_attr.contains("&#xD;"));

        // CacheKeypadReplayGuard with_atomic + Debug + claim_once
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
        let atomic: Arc<dyn AtomicCacheBackend> = Arc::new(DummyAtomic);
        let guard = CacheKeypadReplayGuard::with_atomic(cache, atomic, "kp:");
        let dbg = format!("{guard:?}");
        assert!(dbg.contains("CacheKeypadReplayGuard"));
        assert!(dbg.contains("has_atomic: true"));
        assert!(guard.claim_once("tok-1", Duration::from_secs(60)).await?);

        // StandaloneCallKeypadHandler::default()
        let _standalone = StandaloneCallKeypadHandler::default();

        // PgCallKeypadHandler Debug
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let data_store: Arc<dyn crate::router::stores::NotificationDataStore> = Arc::new(
            crate::router::stores::PgNotificationDataStore::new(pool.clone(), Arc::clone(&service)),
        );
        let replay: Arc<dyn KeypadReplayGuard> = Arc::new(InMemoryKeypadReplayGuard::new());
        let handler = PgCallKeypadHandler::new(pool.clone(), data_store, replay);
        let hdbg = format!("{handler:?}");
        assert!(hdbg.contains("PgCallKeypadHandler"));

        Ok(())
    }
}
