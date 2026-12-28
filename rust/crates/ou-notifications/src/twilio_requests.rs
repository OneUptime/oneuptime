//! Whether a request is Twilio's, and on which account (Node
//! `Server/Utils/TwilioWebhookSignature.ts`), and the log and the count of the callbacks refused
//! (`TwilioCallbackRefusalLog.ts`, `TwilioCallbackHealth.ts`).
//!
//! Twilio signs every request it makes to OneUptime (`X-Twilio-Signature`) with the auth token of
//! the account that a message or a call went out on, or whose number was called. A request that
//! no such account signed is not Twilio's - or a proxy on the way changed it - and changes
//! nothing.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::hmac;
use axum::http::{header, HeaderMap};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::js::trim;
use ou_config::EnvSource;
use ou_crypto::constant_time_eq_bytes;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::project_telephony::project_twilio_accounts;
use crate::telephony_config::ServerTelephonyConfig;
use crate::voice_sms::TwilioAccount;

/// The header Twilio signs a request in (`TWILIO_SIGNATURE_HEADER`).
pub const TWILIO_SIGNATURE_HEADER: &str = "x-twilio-signature";

/// How every line the server logs for a callback it refused begins (`TWILIO_CALLBACK_REFUSED`),
/// so an operator can find them.
const TWILIO_CALLBACK_REFUSED: &str = "Twilio callback refused";

/// The least time between two lines for one kind of callback
/// (`TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS`).
const REFUSAL_LOG_INTERVAL: chrono::Duration = chrono::Duration::minutes(1);

// The ingress serves the public /notification at /api/notification.
const INTERNAL_NOTIFICATION_PREFIX: &str = "/api/notification";
const PUBLIC_NOTIFICATION_PREFIX: &str = "/notification";

// What a log line shows in place of a secret.
const LEFT_OUT: &str = "…";

// A Twilio account SID: AC and 32 hexadecimal characters.
const ACCOUNT_SID_LENGTH: usize = 34;
const ACCOUNT_SID_SHOWN_END: usize = 4;

/// A Twilio account that a message or a call can go out on: what checks that Twilio signed a
/// request about it.
#[derive(Clone, PartialEq, Eq)]
pub struct TwilioSigner {
    /// The account's SID (`AC…`).
    pub account_sid: String,
    /// The auth token Twilio signs the account's requests with.
    pub auth_token: String,
}

/// Never the auth token, and not the whole SID: what a log line shows of it.
impl fmt::Debug for TwilioSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let account_sid = describe_twilio_account_sid(&self.account_sid);
        f.debug_struct("TwilioSigner")
            .field("account_sid", &account_sid)
            .finish_non_exhaustive()
    }
}

impl From<TwilioAccount> for TwilioSigner {
    fn from(account: TwilioAccount) -> Self {
        Self {
            account_sid: account.account_sid,
            auth_token: account.auth_token,
        }
    }
}

/// Where the Twilio accounts that a request may be signed with are read from.
#[async_trait]
pub trait TwilioAccountSource: Send + Sync + fmt::Debug {
    /// The project's Twilio accounts that have what it takes to send. Nothing went out on
    /// another.
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioSigner>, DbError>;

    /// The server's own Twilio account: none when its settings name none.
    async fn server_account(&self) -> Result<Option<TwilioSigner>, DbError>;
}

/// The accounts that messages and calls go out through, read as they are read to send: a
/// project's (`ProjectCallSMSConfig`), and the server's own, which the environment describes, or
/// the Admin Dashboard.
#[derive(Clone)]
pub struct PgTwilioAccounts {
    pool: PgPool,
    env: EnvSource,
}

/// The secrets are not printed.
impl fmt::Debug for PgTwilioAccounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTwilioAccounts").finish_non_exhaustive()
    }
}

impl PgTwilioAccounts {
    /// The accounts in `pool`'s database, whose credentials `env` has the secrets of, and the one
    /// that `env` itself describes.
    pub fn new(pool: PgPool, env: EnvSource) -> Self {
        Self { pool, env }
    }
}

fn unread(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

#[async_trait]
impl TwilioAccountSource for PgTwilioAccounts {
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioSigner>, DbError> {
        let Ok(project_id) = Uuid::parse_str(project_id.trim()) else {
            return Ok(Vec::new());
        };
        let secret = self.env.encryption_secret_or_default();
        let previous = self.env.previous_encryption_secret();
        let accounts =
            project_twilio_accounts(&self.pool, project_id, &secret, previous.as_deref())
                .await
                .map_err(unread)?;
        Ok(accounts.into_iter().map(TwilioSigner::from).collect())
    }

    async fn server_account(&self) -> Result<Option<TwilioSigner>, DbError> {
        let settings = ServerTelephonyConfig::read(&self.pool, &self.env)
            .await
            .map_err(unread)?;
        Ok(settings.twilio.map(TwilioSigner::from))
    }
}

/// What Twilio calls OneUptime back about (`TwilioCallbackKind`): each kind is logged and counted
/// on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TwilioCallback {
    /// An SMS's delivery status (`/sms/status-callback/{sms_log_id}/{token}`).
    SmsStatus,
    /// How a call went (`/call/status-callback/{call_log_id}/{token}`).
    CallStatus,
    /// Whether voicemail answered a call (`/call/amd-callback/{call_log_id}/{token}`).
    CallAnsweringMachine,
    /// A key pressed on the call of an on-call page
    /// (`/user-notification-log-timeline/call/gather-input/{itemId}`).
    Keypad,
}

impl TwilioCallback {
    /// The kind, as the log names it.
    const fn name(self) -> &'static str {
        match self {
            Self::SmsStatus => "SMS status callback",
            Self::CallStatus => "call status callback",
            Self::CallAnsweringMachine => "call answering machine callback",
            Self::Keypad => "keypad callback",
        }
    }

    /// The kind, as OneUptime Health looks it up in the cache (`TwilioCallbackKey`).
    const fn key(self) -> &'static str {
        match self {
            Self::SmsStatus => "smsStatus",
            Self::CallStatus => "callStatus",
            Self::CallAnsweringMachine => "callAnsweringMachine",
            Self::Keypad => "keypad",
        }
    }
}

/// A callback Twilio made about a message or a call, as it reached the server.
#[derive(Debug, Clone, Copy)]
pub struct TwilioCallbackRequest<'a> {
    pub callback: TwilioCallback,
    /// What it is about, as the log names it: `log 6d1f4f9e-…`.
    pub about: &'a str,
    /// The project the message or call went out for: none for one of the server's own.
    pub project_id: Option<&'a str>,
    /// Its headers: `X-Twilio-Signature`, `Host`, `X-Forwarded-Host`, `X-Forwarded-Proto`.
    pub headers: &'a HeaderMap,
    /// The path and query it was made at, as the server was given them (`originalUrl`).
    pub original_url: &'a str,
    /// The parameters it posted, each value as posted, a parameter posted twice twice.
    pub params: &'a [(String, String)],
    /// Where this server is reached (`HTTP_PROTOCOL` and `HOST`: `https://oneuptime.example.com`),
    /// when it is set: the address it gives Twilio.
    pub public_base_url: Option<&'a str>,
    /// What of its address a log line leaves out: the token of a log.
    pub url_secrets: &'a [&'a str],
}

/// Whether a request is Twilio's, and on which account (`TwilioSignatureCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum TwilioSignatureCheck {
    /// The account whose auth token made its signature.
    Signed(TwilioSigner),
    /// Why it is not Twilio's, for the log: never a token.
    Refused(String),
}

/// The request's `X-Twilio-Signature`, or "" for a request without one
/// (`getTwilioSignature`): a header sent twice is read as Node reads it, its values joined.
pub(crate) fn twilio_signature(headers: &HeaderMap) -> String {
    let values: Vec<&str> = headers
        .get_all(TWILIO_SIGNATURE_HEADER)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    trim(&values.join(", ")).to_string()
}

/// The first value of a header (`firstForwardedValue`): a chain of proxies lists one a hop
/// ("https, http"), the first being what the caller used.
fn first_value(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    let value = headers.get(name)?.to_str().ok()?;
    let first = trim(value.split(',').next()?);
    (!first.is_empty()).then_some(first)
}

/// The path and query that a provider was given (`getPublicPath`). The ingress serves the public
/// `/notification` at `/api/notification`, and keeps every other path - the on-call keypad's
/// `/api/user-notification-log-timeline` - as it is.
pub(crate) fn public_path(original_url: &str) -> String {
    match original_url.strip_prefix(INTERNAL_NOTIFICATION_PREFIX) {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '?']) => {
            format!("{PUBLIC_NOTIFICATION_PREFIX}{rest}")
        }
        _ => original_url.to_string(),
    }
}

/// The public addresses that a provider may have signed a request at (`getTwilioWebhookUrls`): as
/// the request names it - the scheme and host a proxy forwarded, or the request's own - and as
/// this server gives it out. Once each.
///
/// This server is reached over plain HTTP behind the ingress, as Node's is, so a request that
/// names no scheme of its own was made over HTTP.
pub(crate) fn public_addresses(
    headers: &HeaderMap,
    original_url: &str,
    public_base_url: Option<&str>,
) -> Vec<String> {
    let path = public_path(original_url);
    let host =
        first_value(headers, "x-forwarded-host").or_else(|| first_value(headers, header::HOST));
    let mut addresses: Vec<String> = Vec::new();
    if let Some(host) = host {
        let scheme = first_value(headers, "x-forwarded-proto").unwrap_or("http");
        addresses.push(format!("{scheme}://{host}{path}"));
    }
    if let Some(base) = public_base_url {
        let address = format!("{}{path}", base.trim_end_matches('/'));
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses
}

/// The values posted under `name`, in order.
fn values_of<'a>(params: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    let named = params.iter().filter(|(key, _)| key == name);
    named.map(|(_, value)| value.as_str()).collect()
}

/// The parameters Twilio posted, as it signs them (twilio-node `getExpectedTwilioSignature`):
/// by name in JavaScript's order, a parameter posted more than once as its values, each
/// once, in order.
fn signed_parameters(params: &[(String, String)]) -> Vec<(&str, &str)> {
    let mut signed: Vec<(&str, &str)> = params
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    signed.sort_by(|(a, x), (b, y)| {
        let by_name = a.encode_utf16().cmp(b.encode_utf16());
        by_name.then_with(|| x.encode_utf16().cmp(y.encode_utf16()))
    });
    signed.dedup();
    signed
}

/// The signature Twilio makes for a request to `url` posting `params`, with `auth_token`
/// (twilio-node `getExpectedTwilioSignature`): the base64 HMAC-SHA1 of the URL, then each
/// parameter's name and value.
pub fn expected_twilio_signature(
    auth_token: &str,
    url: &str,
    params: &[(String, String)],
) -> String {
    let mut data = url.to_string();
    for (name, value) in signed_parameters(params) {
        data.push_str(name);
        data.push_str(value);
    }
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, auth_token.as_bytes());
    STANDARD.encode(hmac::sign(&key, data.as_bytes()))
}

/// Whether a URL of `scheme` must name `port` (`requires-port`, which `url-parse` asks): not
/// when it is the port the scheme reaches anyway, nor when it is none or 0.
fn is_port_required(scheme: &str, port: &str) -> bool {
    match port.parse::<u64>() {
        Ok(0) => false,
        Ok(number) => match scheme {
            "http" | "ws" => number != 80,
            "https" | "wss" => number != 443,
            "ftp" => number != 21,
            "gopher" => number != 70,
            _ => true,
        },
        // Too long to be a number of this size: no scheme's own.
        Err(_) => !port.is_empty(),
    }
}

/// `url` as twilio-node's `validateRequest` checks it: as `url-parse` writes it - its scheme
/// and host in lower case, a port its scheme reaches anyway left out, "/" for no path - with
/// a port (the one it names, else 443 for HTTPS and 80 for the rest) and without one. A
/// `file:` URL, which Twilio posts to never, is not read as `url-parse` reads one.
fn twilio_url_variants(url: &str) -> (String, String) {
    let Some((scheme, rest)) = url.split_once("://") else {
        return (url.to_string(), url.to_string());
    };
    let scheme = scheme.to_ascii_lowercase();
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let (user_info, host_and_port) = match authority.rfind('@') {
        Some(at) => authority.split_at(at + 1),
        None => ("", authority),
    };
    // A port is the digits after the last colon, when nothing else follows it.
    let (host, port) = match host_and_port.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => (host, port),
        _ => (host_and_port, ""),
    };
    let host = host.to_lowercase();
    let port = if is_port_required(&scheme, port) {
        port
    } else {
        ""
    };
    let tail = if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}")
    };
    let standard_port = if scheme == "https" { "443" } else { "80" };
    let with_port = format!(
        "{scheme}://{user_info}{host}:{}{tail}",
        if port.is_empty() { standard_port } else { port }
    );
    let without_port = format!("{scheme}://{user_info}{host}{tail}");
    (with_port, without_port)
}

/// Whether `signature` is the one `auth_token` makes for the request, at any URL Twilio may
/// have signed it at, with or without its port (`isSignedWithAuthToken`, twilio-node
/// `validateRequest`): Twilio signs either.
pub(crate) fn is_signed_with_auth_token(
    signature: &str,
    auth_token: &str,
    urls: &[String],
    params: &[(String, String)],
) -> bool {
    if signature.is_empty() || auth_token.is_empty() {
        return false;
    }
    let is_signed_at = |url: &str| {
        let expected = expected_twilio_signature(auth_token, url, params);
        constant_time_eq_bytes(signature.as_bytes(), expected.as_bytes())
    };
    urls.iter().any(|url| {
        let (with_port, without_port) = twilio_url_variants(url);
        is_signed_at(&without_port) || is_signed_at(&with_port)
    })
}

/// An account SID as a log line names it (`describeTwilioAccountSid`): its kind and its last
/// characters, never the whole SID - and nothing of a value that is no SID, which the request
/// may have made up.
fn describe_twilio_account_sid(account_sid: &str) -> String {
    let readable: String = account_sid
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if readable.len() != ACCOUNT_SID_LENGTH {
        return "a Twilio account SID that is not one Twilio makes".to_string();
    }
    format!(
        "Twilio account {}{LEFT_OUT}{}",
        &readable[..2],
        &readable[ACCOUNT_SID_LENGTH - ACCOUNT_SID_SHOWN_END..]
    )
}

/// A URL as a log line shows it (`describeTwilioWebhookUrl`): the secrets it carries left
/// out, and the value of every query parameter - a keypad call's tokens ride there.
fn describe_twilio_webhook_url(url: &str, secrets: &[&str]) -> String {
    let (address, query) = match url.split_once('?') {
        Some((address, query)) => (address, Some(query)),
        None => (url, None),
    };
    let mut address = address.to_string();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        address = address.replace(secret, LEFT_OUT);
    }
    let names: Vec<String> = query
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let name = pair.split_once('=').map_or(pair, |(name, _)| name);
            format!("{name}={LEFT_OUT}")
        })
        .collect();
    if names.is_empty() {
        address
    } else {
        format!("{address}?{}", names.join("&"))
    }
}

/// The account that signed a Twilio callback about one of a project's messages or calls -
/// the project's own Twilio account, or the server's - or why none did
/// (`findTwilioAccountThatSigned`): the request carries no signature, names no account,
/// names an account it could not have gone out on, or carries a signature none of those
/// accounts makes.
async fn find_twilio_account_that_signed(
    source: &dyn TwilioAccountSource,
    request: &TwilioCallbackRequest<'_>,
) -> Result<TwilioSignatureCheck, DbError> {
    let signature = twilio_signature(request.headers);
    if signature.is_empty() {
        return Ok(TwilioSignatureCheck::Refused(
            "It carries no X-Twilio-Signature header: it is not Twilio's, or a proxy on the way dropped the header.".to_string(),
        ));
    }
    // A value Twilio posted once, as text; one posted twice is none.
    let account_sid = match values_of(request.params, "AccountSid").as_slice() {
        [only] => trim(only),
        _ => "",
    };
    if account_sid.is_empty() {
        return Ok(TwilioSignatureCheck::Refused(
            "It names no Twilio account (no AccountSid): it is not Twilio's, or a proxy on the way changed its body.".to_string(),
        ));
    }
    let urls = public_addresses(
        request.headers,
        request.original_url,
        request.public_base_url,
    );
    let is_named = |account: &TwilioSigner| trim(&account.account_sid) == account_sid;
    let has_signed = |account: &TwilioSigner| {
        is_signed_with_auth_token(&signature, &account.auth_token, &urls, request.params)
    };
    let mut is_account_known = false;
    if let Some(project_id) = request.project_id {
        let mut accounts = source.project_accounts(project_id).await?;
        accounts.retain(is_named);
        is_account_known = !accounts.is_empty();
        if let Some(account) = accounts.into_iter().find(has_signed) {
            return Ok(TwilioSignatureCheck::Signed(account));
        }
    }
    if let Some(account) = source.server_account().await?.filter(is_named) {
        is_account_known = true;
        if has_signed(&account) {
            return Ok(TwilioSignatureCheck::Signed(account));
        }
    }
    let described_sid = describe_twilio_account_sid(account_sid);
    if !is_account_known {
        let which = if request.project_id.is_some() {
            "neither one of the project's Twilio configs nor this server's own Twilio account"
        } else {
            "not this server's own Twilio account"
        };
        return Ok(TwilioSignatureCheck::Refused(format!(
            "It names {described_sid}, which is {which}: nothing it is about went out on that account."
        )));
    }
    if urls.is_empty() {
        return Ok(TwilioSignatureCheck::Refused(
            "Its X-Twilio-Signature cannot be checked: the request names no host, and this server's HOST is not set.".to_string(),
        ));
    }
    let described_urls: Vec<String> = urls
        .iter()
        .map(|url| describe_twilio_webhook_url(url, request.url_secrets))
        .collect();
    Ok(TwilioSignatureCheck::Refused(format!(
        "Its X-Twilio-Signature does not match the one {described_sid} makes for {}: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.",
        described_urls.join(" or ")
    )))
}

/// A line the server logs for a callback it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RefusalLogLine {
    /// A warning an operator reads (`OPERATOR_NOTICE`), with how many of its kind were refused.
    OperatorNotice(String),
    /// Logged at debug, and counted toward the next such warning.
    Counted(String),
}

// What one kind of callback refused has come to.
#[derive(Debug, Clone, Copy, Default)]
struct KindRefusals {
    // Refusals since the last line.
    count: u64,
    // When the last line was logged; none yet.
    last_logged_at: Option<DateTime<Utc>>,
}

/// The log of the Twilio callbacks a server refused (`TwilioCallbackRefusalCounter`): each
/// refusal is logged, as a warning an operator reads at most once a minute for each kind of
/// callback - with how many of that kind were refused - and at debug the rest of the time.
#[derive(Debug, Default)]
struct TwilioCallbackRefusalLog {
    kinds: Mutex<HashMap<TwilioCallback, KindRefusals>>,
}

impl TwilioCallbackRefusalLog {
    /// Counts one refused callback: which one `described` is, and why (`reason`, without a
    /// token). The line to log for it.
    fn count(
        &self,
        callback: TwilioCallback,
        described: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> RefusalLogLine {
        let message = format!("{TWILIO_CALLBACK_REFUSED}: {described}. {reason}");
        let mut kinds = self.kinds.lock();
        let refusals = kinds.entry(callback).or_default();
        refusals.count += 1;
        let last_logged_at = refusals.last_logged_at;
        if last_logged_at.is_some_and(|at| now - at < REFUSAL_LOG_INTERVAL) {
            return RefusalLogLine::Counted(message);
        }
        let counted = describe_refusal_count(callback.name(), refusals.count, last_logged_at);
        refusals.last_logged_at = Some(now);
        refusals.count = 0;
        RefusalLogLine::OperatorNotice(format!("{message} {counted}"))
    }
}

/// How many of a kind were refused, and since when (`describeCount`).
fn describe_refusal_count(kind: &str, count: u64, since: Option<DateTime<Utc>>) -> String {
    let refused = if count == 1 {
        format!("1 {kind} refused")
    } else {
        format!("{count} {kind}s refused")
    };
    let since = since.map_or(String::new(), |at| {
        format!(" since {}", at.to_rfc3339_opts(SecondsFormat::Millis, true))
    });
    let last = if count == 1 {
        ""
    } else {
        ", this the last of them"
    };
    format!(
        "({refused}{since}{last}. Each kind of callback refused is logged at most once a minute, with how many were refused.)"
    )
}

/// The start of the keys that OneUptime Health reads (`TWILIO_CALLBACK_HEALTH_KEY_PREFIX`,
/// `ou_admin::twilio_callbacks`).
const HEALTH_KEY_PREFIX: &str = "twilio-callbacks";
/// Refusals are counted by the hour, in seconds here (`TWILIO_CALLBACK_REFUSALS_WINDOW_MS`).
const REFUSALS_COUNTED_FOR: i64 = 60 * 60;
/// How long what was counted is kept: twice the day that OneUptime Health looks back.
const HEALTH_KEPT_FOR: Duration = Duration::from_secs(48 * 60 * 60);
/// The least time between two writes that a kind of callback was taken
/// (`TWILIO_CALLBACK_ACCEPTED_REWRITE_MS`).
const TAKEN_REWRITE_INTERVAL: chrono::Duration = chrono::Duration::minutes(1);

/// What OneUptime Health reads of Twilio's callbacks (`TwilioCallbackHealth`): how many of each
/// kind were refused in each hour, the last one refused and why, and when one was last taken. A
/// callback never fails because this could not be written.
struct TwilioCallbackHealth {
    cache: Arc<dyn CacheBackend>,
    atomic_cache: Arc<dyn AtomicCacheBackend>,
    // When each kind was last written to be taken.
    taken_written_at: Mutex<HashMap<TwilioCallback, DateTime<Utc>>>,
}

impl TwilioCallbackHealth {
    async fn refused(&self, callback: TwilioCallback, reason: &str, now: DateTime<Utc>) {
        let kind = callback.key();
        let hour = now.timestamp().div_euclid(REFUSALS_COUNTED_FOR);
        let count = format!("{HEALTH_KEY_PREFIX}-refusals-{kind}-{hour}");
        let counted = self
            .atomic_cache
            .increment_with_expiry(&count, HEALTH_KEPT_FOR)
            .await;
        if let Err(error) = counted {
            tracing::debug!(%error, key = %count, "a refused Twilio callback was not counted");
        }
        self.write_last("last-refusal", callback, Some(reason), now)
            .await;
    }

    async fn taken(&self, callback: TwilioCallback, now: DateTime<Utc>) {
        {
            let mut written_at = self.taken_written_at.lock();
            let last = written_at.get(&callback);
            if last.is_some_and(|last| now - *last < TAKEN_REWRITE_INTERVAL) {
                return;
            }
            written_at.insert(callback, now);
        }
        self.write_last("last-accepted", callback, None, now).await;
    }

    async fn write_last(
        &self,
        what: &str,
        callback: TwilioCallback,
        reason: Option<&str>,
        now: DateTime<Utc>,
    ) {
        let key = format!("{HEALTH_KEY_PREFIX}-{what}-{}", callback.key());
        let event = json!({ "at": now.timestamp_millis(), "reason": reason }).to_string();
        if let Err(error) = self.cache.set(&key, event, HEALTH_KEPT_FOR).await {
            tracing::debug!(%error, %key, "what became of a Twilio callback was not kept");
        }
    }
}

/// Checks which account signed Twilio's callbacks (`findTwilioAccountThatSigned`). Each refusal is
/// logged and counted, and each acceptance noted, for OneUptime Health.
pub struct TwilioCallbackChecks {
    accounts: Arc<dyn TwilioAccountSource>,
    refusals: TwilioCallbackRefusalLog,
    health: TwilioCallbackHealth,
}

impl fmt::Debug for TwilioCallbackChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwilioCallbackChecks")
            .field("accounts", &self.accounts)
            .finish_non_exhaustive()
    }
}

/// How many keys a server that counts for itself alone keeps.
const KEYS_IN_PROCESS: u64 = 256;

impl TwilioCallbackChecks {
    /// Checks against `accounts`, and counts in the cache that every App server shares.
    pub fn new(
        accounts: Arc<dyn TwilioAccountSource>,
        cache: Arc<dyn CacheBackend>,
        atomic_cache: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        Self {
            accounts,
            refusals: TwilioCallbackRefusalLog::default(),
            health: TwilioCallbackHealth {
                cache,
                atomic_cache,
                taken_written_at: Mutex::default(),
            },
        }
    }

    /// Checks against `accounts`, and counts in this process alone.
    pub fn in_process(accounts: Arc<dyn TwilioAccountSource>) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(KEYS_IN_PROCESS));
        Self::new(accounts, cache.clone(), cache)
    }

    /// The account that signed the callback, of those that the message or call it is about can
    /// have gone out on; `None` when none of them did. An error when the accounts could not be
    /// read: then nobody knows, and nothing is counted.
    pub async fn signer_of(
        &self,
        request: &TwilioCallbackRequest<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<TwilioSigner>, DbError> {
        let callback = request.callback;
        match find_twilio_account_that_signed(self.accounts.as_ref(), request).await? {
            TwilioSignatureCheck::Signed(account) => {
                self.health.taken(callback, now).await;
                Ok(Some(account))
            }
            TwilioSignatureCheck::Refused(reason) => {
                let described = format!("the {} for {}", callback.name(), request.about);
                match self.refusals.count(callback, &described, &reason, now) {
                    RefusalLogLine::OperatorNotice(line) => {
                        tracing::warn!(operator_notice = true, "{line}");
                    }
                    RefusalLogLine::Counted(line) => tracing::debug!("{line}"),
                }
                self.health.refused(callback, &reason, now).await;
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests;
