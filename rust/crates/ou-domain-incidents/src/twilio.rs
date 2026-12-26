//! Whether a request is Twilio's, and on which account (Node
//! `Server/Utils/TwilioWebhookSignature.ts`), and the log of the callbacks refused
//! (`TwilioCallbackRefusalLog.ts`).
//!
//! Twilio signs every request it makes to OneUptime (`X-Twilio-Signature`) with the auth
//! token of the account the message or call went out on: one of the project's own Twilio
//! configs, or the OneUptime server's own account. A request none of those accounts signed
//! is not Twilio's - or a proxy on the way changed it - and changes nothing.

use crate::state::DomainError;
use async_trait::async_trait;
use axum::http::HeaderMap;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use hmac::{Hmac, Mac};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_notifications::router::{
    TwilioSigner, TwilioStatusCallback, TwilioStatusCallbackChecks, TwilioStatusCallbackRequest,
};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration as StdDuration;

/// The header Twilio signs a request in (`TWILIO_SIGNATURE_HEADER`).
pub const TWILIO_SIGNATURE_HEADER: &str = "x-twilio-signature";

/// How every line the server logs for a callback it refused begins (`TWILIO_CALLBACK_REFUSED`),
/// so an operator can find them.
pub const TWILIO_CALLBACK_REFUSED: &str = "Twilio callback refused";

/// The keypad callback of an on-call page's call (`TwilioCallbackKind.Keypad`): each kind of
/// callback refused is counted on its own.
pub const KEYPAD_CALLBACK: &str = "keypad callback";

/// The least time between two lines for one kind of callback
/// (`TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS`).
pub const TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS: i64 = 60 * 1000;

// The ingress serves the public /notification at /api/notification.
const INTERNAL_NOTIFICATION_PREFIX: &str = "/api/notification";
const PUBLIC_NOTIFICATION_PREFIX: &str = "/notification";

// What a log line shows in place of a secret.
const LEFT_OUT: &str = "…";

// A Twilio account SID: AC and 32 hexadecimal characters.
const ACCOUNT_SID_LENGTH: usize = 34;
const ACCOUNT_SID_SHOWN_END: usize = 4;

type HmacSha1 = Hmac<Sha1>;

/// A Twilio account a message or call can go out on (`TwilioConfig`): what checks that
/// Twilio signed a request about it.
#[derive(Clone, PartialEq, Eq)]
pub struct TwilioAccount {
    /// The account's SID (`AC…`).
    pub account_sid: String,
    /// The auth token Twilio signs the account's requests with.
    pub auth_token: String,
}

impl fmt::Debug for TwilioAccount {
    // Never the auth token, and not the whole SID: what a log line shows of it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwilioAccount")
            .field(
                "account_sid",
                &describe_twilio_account_sid(&self.account_sid),
            )
            .finish_non_exhaustive()
    }
}

/// Where the Twilio accounts a request may be signed with are read from: the project's
/// Twilio configs (`ProjectCallSMSConfigService`) and the server's own account
/// (`GlobalConfig`, as `ServerTwilioConfig` reads it).
#[async_trait]
pub trait TwilioAccountSource: Send + Sync + fmt::Debug {
    /// The project's Twilio configs that can be read as an account
    /// (`ProjectCallSMSConfigService.toTwilioConfig`: a Twilio config with its SID, its auth
    /// token and - unless it sends SMS only - a number to call from), at most
    /// `LIMIT_PER_PROJECT` of them. A config that cannot be read as one is left out: nothing
    /// went out on it.
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioAccount>, DomainError>;

    /// The server's own Twilio account (`ServerTwilioConfig`): none when its settings name
    /// none, or cannot be read.
    async fn server_account(&self) -> Option<TwilioAccount>;
}

/// The Twilio accounts of a server kept in memory: none until they are added.
#[derive(Debug, Default)]
pub struct InMemoryTwilioAccounts {
    projects: RwLock<HashMap<String, Vec<TwilioAccount>>>,
    server: RwLock<Option<TwilioAccount>>,
}

impl InMemoryTwilioAccounts {
    /// No accounts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one of a project's Twilio configs.
    pub fn add_project_account(&self, project_id: &str, account: TwilioAccount) {
        self.projects
            .write()
            .entry(project_id.to_lowercase())
            .or_default()
            .push(account);
    }

    /// Sets, or clears, the server's own account.
    pub fn set_server_account(&self, account: Option<TwilioAccount>) {
        *self.server.write() = account;
    }
}

#[async_trait]
impl TwilioAccountSource for InMemoryTwilioAccounts {
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioAccount>, DomainError> {
        Ok(self
            .projects
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn server_account(&self) -> Option<TwilioAccount> {
        self.server.read().clone()
    }
}

/// A request Twilio posted, as its signature is checked.
#[derive(Debug, Clone, Copy)]
pub struct TwilioWebhookRequest<'a> {
    /// Its headers: `X-Twilio-Signature`, `Host`, `X-Forwarded-Host`, `X-Forwarded-Proto`.
    pub headers: &'a HeaderMap,
    /// The path and query it was made at, as the server was given them (`originalUrl`).
    pub original_url: &'a str,
    /// The parameters it posted, each value as posted, a parameter posted twice twice.
    pub params: &'a [(String, String)],
    /// Where this server is reached (`HTTP_PROTOCOL` and `HOST`: `https://oneuptime.example.com`),
    /// when it is set: the address it gives Twilio.
    pub public_base_url: Option<&'a str>,
}

/// Whether a request is Twilio's, and on which account (`TwilioSignatureCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwilioSignatureCheck {
    /// The account whose auth token made its signature.
    Signed(TwilioAccount),
    /// Why it is not Twilio's, for the log: never a token.
    Refused(String),
}

/// Whether `c` is whitespace to JavaScript's `String.prototype.trim`: Unicode's white space
/// and the byte order mark, but not U+0085.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text` without the whitespace around it, as JavaScript's `trim` takes it off.
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// The values posted, or sent in a query, under `name`, in order.
pub(crate) fn values_of<'a>(params: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    params
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// The request's `X-Twilio-Signature`, or "" for a request without one
/// (`getTwilioSignature`): a header sent twice is read as Node reads it, its values joined.
pub fn twilio_signature(headers: &HeaderMap) -> String {
    let values: Vec<&str> = headers
        .get_all(TWILIO_SIGNATURE_HEADER)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    js_trim(&values.join(", ")).to_string()
}

/// The first value of a forwarded header (`firstForwardedValue`): a chain of proxies lists
/// one a hop ("https, http"), the first being what the caller used.
fn first_forwarded_value<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map_or("", js_trim)
}

/// The path and query Twilio was given (`getPublicPath`). The ingress serves the public
/// `/notification` at `/api/notification`, and keeps every other path - the on-call keypad's
/// `/api/user-notification-log-timeline` - as it is.
pub fn twilio_public_path(original_url: &str) -> String {
    match original_url.strip_prefix(INTERNAL_NOTIFICATION_PREFIX) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') => {
            format!("{PUBLIC_NOTIFICATION_PREFIX}{rest}")
        }
        _ => original_url.to_string(),
    }
}

/// The public URLs Twilio may have signed a request at (`getTwilioWebhookUrls`): as the
/// request names it - the scheme and host a proxy forwarded, or the request's own - and as
/// this server gives it to Twilio. Once each.
///
/// This server is reached over plain HTTP behind the ingress, as Node's is, so a request
/// that names no scheme of its own was made over HTTP.
pub fn twilio_webhook_urls(request: &TwilioWebhookRequest<'_>) -> Vec<String> {
    let path = twilio_public_path(request.original_url);
    let mut urls: Vec<String> = Vec::new();
    let protocol = match first_forwarded_value(request.headers, "x-forwarded-proto") {
        "" => "http",
        forwarded => forwarded,
    };
    let host = match first_forwarded_value(request.headers, "x-forwarded-host") {
        "" => request
            .headers
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())
            .map_or("", js_trim),
        forwarded => forwarded,
    };
    if !host.is_empty() {
        urls.push(format!("{protocol}://{host}{path}"));
    }
    if let Some(base) = request.public_base_url {
        let url = format!("{base}{path}");
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

/// The parameters Twilio posted, as it signs them (twilio-node `getExpectedTwilioSignature`):
/// by name in JavaScript's order, a parameter posted more than once as its values, each
/// once, in order.
fn signed_parameters(params: &[(String, String)]) -> Vec<(&str, Vec<&str>)> {
    let mut by_name: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, value) in params {
        match by_name
            .iter_mut()
            .find(|(known, _)| *known == name.as_str())
        {
            Some((_, values)) => values.push(value.as_str()),
            None => by_name.push((name.as_str(), vec![value.as_str()])),
        }
    }
    by_name.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    for (_, values) in &mut by_name {
        values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        values.dedup();
    }
    by_name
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
    for (name, values) in signed_parameters(params) {
        for value in values {
            data.push_str(name);
            data.push_str(value);
        }
    }
    HmacSha1::new_from_slice(auth_token.as_bytes())
        .map(|mac| BASE64.encode(mac.chain_update(data.as_bytes()).finalize().into_bytes()))
        .unwrap_or_default()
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
pub fn twilio_url_variants(url: &str) -> (String, String) {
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

/// Whether two signatures are the same, compared in a time that does not tell how much of
/// them is (`scmp`).
fn same_signature(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |differs, (x, y)| differs | (x ^ y))
            == 0
}

/// Whether `signature` is the one `auth_token` makes for the request, at any URL Twilio may
/// have signed it at, with or without its port (`isSignedWithAuthToken`, twilio-node
/// `validateRequest`).
pub fn is_signed_with_auth_token(
    signature: &str,
    auth_token: &str,
    urls: &[String],
    params: &[(String, String)],
) -> bool {
    if signature.is_empty() || auth_token.is_empty() {
        return false;
    }
    urls.iter().any(|url| {
        let (with_port, without_port) = twilio_url_variants(url);
        same_signature(
            signature,
            &expected_twilio_signature(auth_token, &without_port, params),
        ) || same_signature(
            signature,
            &expected_twilio_signature(auth_token, &with_port, params),
        )
    })
}

/// An account SID as a log line names it (`describeTwilioAccountSid`): its kind and its last
/// characters, never the whole SID - and nothing of a value that is no SID, which the request
/// may have made up.
pub fn describe_twilio_account_sid(account_sid: &str) -> String {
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
pub fn describe_twilio_webhook_url(url: &str, secrets: &[&str]) -> String {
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
/// the project's own Twilio config, or the server's own account - or why none did
/// (`findTwilioAccountThatSigned`): the request carries no signature, names no account,
/// names an account it could not have gone out on, or carries a signature none of those
/// accounts makes.
pub async fn find_twilio_account_that_signed(
    source: &dyn TwilioAccountSource,
    request: &TwilioWebhookRequest<'_>,
    project_id: Option<&str>,
) -> Result<TwilioSignatureCheck, DomainError> {
    find_twilio_account_that_signed_leaving_out(source, request, project_id, &[]).await
}

/// [`find_twilio_account_that_signed`] for a request whose URL carries secrets
/// (`urlSecrets`): a status callback's path holds its log's token, which the reason leaves
/// out.
pub async fn find_twilio_account_that_signed_leaving_out(
    source: &dyn TwilioAccountSource,
    request: &TwilioWebhookRequest<'_>,
    project_id: Option<&str>,
    url_secrets: &[&str],
) -> Result<TwilioSignatureCheck, DomainError> {
    let signature = twilio_signature(request.headers);
    if signature.is_empty() {
        return Ok(TwilioSignatureCheck::Refused(
            "It carries no X-Twilio-Signature header: it is not Twilio's, or a proxy on the way dropped the header.".to_string(),
        ));
    }
    // A value Twilio posted once, as text; one posted twice is none.
    let account_sid = match values_of(request.params, "AccountSid").as_slice() {
        [only] => js_trim(only),
        _ => "",
    };
    if account_sid.is_empty() {
        return Ok(TwilioSignatureCheck::Refused(
            "It names no Twilio account (no AccountSid): it is not Twilio's, or a proxy on the way changed its body.".to_string(),
        ));
    }
    let urls = twilio_webhook_urls(request);
    let signed_with = |account: &TwilioAccount| {
        is_signed_with_auth_token(&signature, &account.auth_token, &urls, request.params)
    };
    let mut is_account_known = false;
    if let Some(project_id) = project_id {
        for account in source.project_accounts(project_id).await? {
            if js_trim(&account.account_sid) != account_sid {
                continue;
            }
            is_account_known = true;
            if signed_with(&account) {
                return Ok(TwilioSignatureCheck::Signed(account));
            }
        }
    }
    if let Some(account) = source.server_account().await {
        if js_trim(&account.account_sid) == account_sid {
            is_account_known = true;
            if signed_with(&account) {
                return Ok(TwilioSignatureCheck::Signed(account));
            }
        }
    }
    let described_sid = describe_twilio_account_sid(account_sid);
    if !is_account_known {
        let which = if project_id.is_some() {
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
        .map(|url| describe_twilio_webhook_url(url, url_secrets))
        .collect();
    Ok(TwilioSignatureCheck::Refused(format!(
        "Its X-Twilio-Signature does not match the one {described_sid} makes for {}: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.",
        described_urls.join(" or ")
    )))
}

/// A line the server logged for a callback it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalLogLine {
    /// The line.
    pub line: String,
    /// Logged as a warning an operator reads (`OPERATOR_NOTICE`), with how many of its kind
    /// were refused; otherwise at debug, and counted toward the next such line.
    pub is_operator_notice: bool,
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
pub struct TwilioCallbackRefusalLog {
    kinds: Mutex<HashMap<String, KindRefusals>>,
}

impl TwilioCallbackRefusalLog {
    /// Logs and counts one refused callback of `kind`: which `callback`, and why (`reason`,
    /// from [`find_twilio_account_that_signed`], without a token).
    pub fn record(
        &self,
        kind: &str,
        callback: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> RefusalLogLine {
        let message = format!("{TWILIO_CALLBACK_REFUSED}: {callback}. {reason}");
        let mut kinds = self.kinds.lock();
        let refusals = kinds.entry(kind.to_string()).or_default();
        refusals.count += 1;
        if refusals.last_logged_at.is_some_and(|at| {
            (now - at).num_milliseconds() < TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS
        }) {
            tracing::debug!("{message}");
            return RefusalLogLine {
                line: message,
                is_operator_notice: false,
            };
        }
        let line = format!(
            "{message} {}",
            describe_refusal_count(kind, refusals.count, refusals.last_logged_at)
        );
        refusals.last_logged_at = Some(now);
        refusals.count = 0;
        tracing::warn!(operator_notice = true, "{line}");
        RefusalLogLine {
            line,
            is_operator_notice: true,
        }
    }

    /// The refusals of `kind` counted and not yet logged as a warning.
    pub fn unlogged_count(&self, kind: &str) -> u64 {
        self.kinds
            .lock()
            .get(kind)
            .map_or(0, |refusals| refusals.count)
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

// ============================================================================
// TwilioCallbackHealth (#12940 / #13929)
// ============================================================================

/// Valkey key prefix matching Node's `TWILIO_CALLBACK_HEALTH_KEY_PREFIX`.
pub const TWILIO_CALLBACK_HEALTH_KEY_PREFIX: &str = "twilio-callbacks";
/// Window duration read by OneUptime Health: 24 hours (`TWILIO_CALLBACKS_WINDOW_MS`).
pub const TWILIO_CALLBACKS_WINDOW_SECS: i64 = 24 * 60 * 60;
/// Hourly bucket duration (`TWILIO_CALLBACK_REFUSALS_WINDOW_MS`).
pub const TWILIO_CALLBACK_BUCKET_SECS: i64 = 60 * 60;
/// Minimum interval between Valkey acceptance writes per kind (`TWILIO_CALLBACK_ACCEPTED_REWRITE_MS`).
pub const TWILIO_CALLBACK_ACCEPTED_REWRITE_SECS: i64 = 60;
/// Key TTL in Valkey: 48 hours (`2 * TWILIO_CALLBACKS_WINDOW_MS`).
const TWILIO_CALLBACK_KEY_TTL: StdDuration = StdDuration::from_secs(48 * 60 * 60);

/// One kind of Twilio callback tracked for OneUptime Health (`TwilioCallbackKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TwilioCallbackKey {
    /// SMS delivery status callback.
    SmsStatus,
    /// Call status callback.
    CallStatus,
    /// Call answering machine detection callback.
    CallAnsweringMachine,
    /// On-call call keypad DTMF callback.
    Keypad,
}

impl TwilioCallbackKey {
    /// All tracked callback keys.
    pub const ALL: [Self; 4] = [
        Self::SmsStatus,
        Self::CallStatus,
        Self::CallAnsweringMachine,
        Self::Keypad,
    ];

    /// Stable Valkey / wire identifier matching `TwilioCallbackKey` in Node.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SmsStatus => "smsStatus",
            Self::CallStatus => "callStatus",
            Self::CallAnsweringMachine => "callAnsweringMachine",
            Self::Keypad => "keypad",
        }
    }
}

/// One kind's 24-hour callback health reading (`TwilioCallbackKindReading`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TwilioCallbackKindReading {
    /// Number of refused callbacks over the last 24 hours.
    pub refused_count: u64,
    /// ISO timestamp of the most recent refusal (if any).
    pub last_refused_at: Option<String>,
    /// Reason for the most recent refusal (token-free).
    pub last_refused_reason: Option<String>,
    /// ISO timestamp of the most recent accepted callback (if any).
    pub last_accepted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastEventRecord {
    at: i64,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Default)]
struct CallbackHealthState {
    // `(kind, hour_bucket) -> refused count`
    hourly_refusals: HashMap<(TwilioCallbackKey, i64), u64>,
    last_refusal: HashMap<TwilioCallbackKey, (DateTime<Utc>, String)>,
    last_acceptance: HashMap<TwilioCallbackKey, DateTime<Utc>>,
    last_acceptance_flushed: HashMap<TwilioCallbackKey, DateTime<Utc>>,
}

/// Shared Twilio callback health tracker (`TwilioCallbackHealth` in Node, `#13929`):
/// records refused and accepted callbacks in memory and mirrors hourly refusal counters and
/// latest timestamps into Valkey when a cache backend is attached. Never fails its caller.
#[derive(Debug, Default)]
pub struct TwilioCallbackHealth {
    state: Mutex<CallbackHealthState>,
}

impl TwilioCallbackHealth {
    /// Creates an empty callback health tracker.
    pub fn new() -> Self {
        Self::default()
    }

    fn hour_bucket(at: DateTime<Utc>) -> i64 {
        at.timestamp().div_euclid(TWILIO_CALLBACK_BUCKET_SECS)
    }

    /// Valkey key for one kind's refusal counter in a given UTC hour bucket.
    pub fn refusal_bucket_key(kind: TwilioCallbackKey, hour_bucket: i64) -> String {
        format!(
            "{TWILIO_CALLBACK_HEALTH_KEY_PREFIX}-refusals-{}-{hour_bucket}",
            kind.as_str()
        )
    }

    /// Valkey key for one kind's most recent refusal metadata.
    pub fn last_refusal_key(kind: TwilioCallbackKey) -> String {
        format!(
            "{TWILIO_CALLBACK_HEALTH_KEY_PREFIX}-last-refusal-{}",
            kind.as_str()
        )
    }

    /// Valkey key for one kind's most recent acceptance timestamp.
    pub fn last_accepted_key(kind: TwilioCallbackKey) -> String {
        format!(
            "{TWILIO_CALLBACK_HEALTH_KEY_PREFIX}-last-accepted-{}",
            kind.as_str()
        )
    }

    /// Records a refused Twilio callback in memory and mirrors it to Valkey if attached.
    pub async fn record_refusal(
        &self,
        kind: TwilioCallbackKey,
        reason: &str,
        now: DateTime<Utc>,
        cache: Option<&dyn CacheBackend>,
        atomic: Option<&dyn AtomicCacheBackend>,
    ) {
        let bucket = Self::hour_bucket(now);
        let cutoff_bucket =
            bucket - (TWILIO_CALLBACKS_WINDOW_SECS / TWILIO_CALLBACK_BUCKET_SECS) - 1;
        {
            let mut guard = self.state.lock();
            guard
                .hourly_refusals
                .retain(|(_, b), _| *b >= cutoff_bucket);
            *guard.hourly_refusals.entry((kind, bucket)).or_insert(0) += 1;
            guard.last_refusal.insert(kind, (now, reason.to_string()));
        }
        if let Some(atomic) = atomic {
            let key = Self::refusal_bucket_key(kind, bucket);
            if let Err(err) = atomic
                .increment_with_expiry(&key, TWILIO_CALLBACK_KEY_TTL)
                .await
            {
                tracing::debug!(error = %err, key = %key, "TwilioCallbackHealth refusal count write skipped");
            }
        }
        if let Some(cache) = cache {
            let key = Self::last_refusal_key(kind);
            let payload = serde_json::to_string(&LastEventRecord {
                at: now.timestamp_millis(),
                reason: Some(reason.to_string()),
            });
            if let Ok(json) = payload {
                if let Err(err) = cache.set(&key, json, TWILIO_CALLBACK_KEY_TTL).await {
                    tracing::debug!(error = %err, key = %key, "TwilioCallbackHealth last refusal write skipped");
                }
            }
        }
    }

    /// Records an accepted Twilio callback in memory and mirrors it to Valkey at most once per
    /// minute per kind (`TWILIO_CALLBACK_ACCEPTED_REWRITE_MS`).
    pub async fn record_accepted(
        &self,
        kind: TwilioCallbackKey,
        now: DateTime<Utc>,
        cache: Option<&dyn CacheBackend>,
    ) {
        let should_flush = {
            let mut guard = self.state.lock();
            guard.last_acceptance.insert(kind, now);
            let due = guard.last_acceptance_flushed.get(&kind).is_none_or(|prev| {
                (now - *prev).num_seconds() >= TWILIO_CALLBACK_ACCEPTED_REWRITE_SECS
            });
            if due && cache.is_some() {
                guard.last_acceptance_flushed.insert(kind, now);
            }
            due
        };
        if should_flush {
            if let Some(cache) = cache {
                let key = Self::last_accepted_key(kind);
                let payload = serde_json::to_string(&LastEventRecord {
                    at: now.timestamp_millis(),
                    reason: None,
                });
                if let Ok(json) = payload {
                    if let Err(err) = cache.set(&key, json, TWILIO_CALLBACK_KEY_TTL).await {
                        tracing::debug!(error = %err, key = %key, "TwilioCallbackHealth last accepted write skipped");
                    }
                }
            }
        }
    }

    /// Reads the 24-hour Twilio callback health snapshot across all callback kinds, preferring
    /// shared Valkey state when `cache` is attached and falling back to in-process state.
    pub async fn snapshot(
        &self,
        now: DateTime<Utc>,
        cache: Option<&dyn CacheBackend>,
    ) -> HashMap<TwilioCallbackKey, TwilioCallbackKindReading> {
        let cur_bucket = Self::hour_bucket(now);
        let hours = TWILIO_CALLBACKS_WINDOW_SECS / TWILIO_CALLBACK_BUCKET_SECS;
        let start_bucket = cur_bucket - hours + 1;

        let mut readings: HashMap<TwilioCallbackKey, TwilioCallbackKindReading> = HashMap::new();
        for kind in TwilioCallbackKey::ALL {
            if let Some(cache) = cache {
                let mut refused_count = 0u64;
                let mut cache_ok = true;
                for b in start_bucket..=cur_bucket {
                    match cache.get(&Self::refusal_bucket_key(kind, b)).await {
                        Ok(Some(raw)) => {
                            if let Ok(n) = raw.trim().parse::<u64>() {
                                refused_count = refused_count.saturating_add(n);
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            cache_ok = false;
                            break;
                        }
                    }
                }
                if cache_ok {
                    let last_ref = cache
                        .get(&Self::last_refusal_key(kind))
                        .await
                        .ok()
                        .flatten()
                        .and_then(|s| serde_json::from_str::<LastEventRecord>(&s).ok());
                    let last_acc = cache
                        .get(&Self::last_accepted_key(kind))
                        .await
                        .ok()
                        .flatten()
                        .and_then(|s| serde_json::from_str::<LastEventRecord>(&s).ok());
                    readings.insert(
                        kind,
                        TwilioCallbackKindReading {
                            refused_count,
                            last_refused_at: last_ref
                                .as_ref()
                                .and_then(|r| DateTime::from_timestamp_millis(r.at))
                                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                            last_refused_reason: last_ref.and_then(|r| r.reason),
                            last_accepted_at: last_acc
                                .and_then(|r| DateTime::from_timestamp_millis(r.at))
                                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                        },
                    );
                    continue;
                }
            }

            // In-process fallback.
            let guard = self.state.lock();
            let refused_count: u64 = (start_bucket..=cur_bucket)
                .filter_map(|b| guard.hourly_refusals.get(&(kind, b)).copied())
                .sum();
            let (last_refused_at, last_refused_reason) = guard
                .last_refusal
                .get(&kind)
                .map(|(at, reason)| {
                    (
                        Some(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
                        Some(reason.clone()),
                    )
                })
                .unwrap_or((None, None));
            let last_accepted_at = guard
                .last_acceptance
                .get(&kind)
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true));
            readings.insert(
                kind,
                TwilioCallbackKindReading {
                    refused_count,
                    last_refused_at,
                    last_refused_reason,
                    last_accepted_at,
                },
            );
        }
        readings
    }
}

// ============================================================================
// Twilio's status and answering machine callbacks (`API/SMS.ts`, `API/Call.ts`)
// ============================================================================

/// Twilio's SMS status, call status and answering machine callbacks, checked for
/// `ou-notifications`' routes as Node's `API/SMS.ts` and `API/Call.ts` checked them: signed by
/// an account the message or call can have gone out on
/// ([`find_twilio_account_that_signed_leaving_out`], the log's token left out of the reason),
/// each refusal logged ([`TwilioCallbackRefusalLog`]) and counted for OneUptime Health, and
/// each acceptance counted ([`TwilioCallbackHealth`]), in the cache every App server shares.
pub struct TwilioStatusCallbackSignatures {
    accounts: Arc<dyn TwilioAccountSource>,
    public_base_url: Option<String>,
    refusals: TwilioCallbackRefusalLog,
    health: TwilioCallbackHealth,
    cache: Option<Arc<dyn CacheBackend>>,
    atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
}

/// The accounts' auth tokens are not printed.
impl fmt::Debug for TwilioStatusCallbackSignatures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwilioStatusCallbackSignatures")
            .field("accounts", &self.accounts)
            .field("public_base_url", &self.public_base_url)
            .field("is_counted_in_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl TwilioStatusCallbackSignatures {
    /// Checks against `accounts`, at the URLs a request names and at `public_base_url` - where
    /// this server is reached (`HTTP_PROTOCOL` and `HOST`), when it is set. Refusals and
    /// acceptances are kept in this process until [`Self::with_cache`] is given the cache.
    pub fn new(accounts: Arc<dyn TwilioAccountSource>, public_base_url: Option<String>) -> Self {
        Self {
            accounts,
            public_base_url: public_base_url.filter(|url| !url.is_empty()),
            refusals: TwilioCallbackRefusalLog::default(),
            health: TwilioCallbackHealth::new(),
            cache: None,
            atomic_cache: None,
        }
    }

    /// Counts refusals and acceptances in the cache every App server shares, where OneUptime
    /// Health reads them.
    pub fn with_cache(
        mut self,
        cache: Arc<dyn CacheBackend>,
        atomic_cache: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        self.cache = Some(cache);
        self.atomic_cache = Some(atomic_cache);
        self
    }

    /// The key a callback's refusals and acceptances are counted under (`TwilioCallbackKind`).
    pub const fn key_of(callback: TwilioStatusCallback) -> TwilioCallbackKey {
        match callback {
            TwilioStatusCallback::SmsStatus => TwilioCallbackKey::SmsStatus,
            TwilioStatusCallback::CallStatus => TwilioCallbackKey::CallStatus,
            TwilioStatusCallback::CallAnsweringMachine => TwilioCallbackKey::CallAnsweringMachine,
        }
    }

    /// The refusals of `callback` logged at debug since its last warning: for tests.
    pub fn unlogged_refusals(&self, callback: TwilioStatusCallback) -> u64 {
        self.refusals.unlogged_count(callback.kind())
    }
}

#[async_trait]
impl TwilioStatusCallbackChecks for TwilioStatusCallbackSignatures {
    async fn signed_by(
        &self,
        request: TwilioStatusCallbackRequest<'_>,
    ) -> Result<Option<TwilioSigner>, String> {
        let webhook = TwilioWebhookRequest {
            headers: request.headers,
            original_url: request.original_url,
            params: request.params,
            public_base_url: self.public_base_url.as_deref(),
        };
        let signed = find_twilio_account_that_signed_leaving_out(
            self.accounts.as_ref(),
            &webhook,
            request.project_id,
            request.url_secrets,
        )
        .await
        .map_err(|err| err.to_string())?;
        let now = Utc::now();
        let key = Self::key_of(request.callback);
        match signed {
            TwilioSignatureCheck::Signed(account) => {
                // Twilio's callbacks reach this server, for OneUptime Health (#12940).
                self.health
                    .record_accepted(key, now, self.cache.as_deref())
                    .await;
                Ok(Some(TwilioSigner {
                    account_sid: account.account_sid,
                    auth_token: account.auth_token,
                }))
            }
            TwilioSignatureCheck::Refused(reason) => {
                let kind = request.callback.kind();
                self.refusals.record(
                    kind,
                    &format!("the {kind} for log {}", request.log_id),
                    &reason,
                    now,
                );
                self.health
                    .record_refusal(
                        key,
                        &reason,
                        now,
                        self.cache.as_deref(),
                        self.atomic_cache.as_deref(),
                    )
                    .await;
                Ok(None)
            }
        }
    }
}
