//! Whether OneUptime can resolve names and reach the services it uses
//! (#12778, #14868): the Node release's `NetworkCheck` (the check), the pure
//! half of its `NetworkCheckUtil`, and its `NetworkCheckStore` (what the last
//! check found, kept for a day).
//!
//! For each host the server's settings use ([`crate::network_targets`]), at
//! once, each step within [`NETWORK_CHECK_STEP_TIMEOUT`]:
//!
//! - directly - SMTP always, and an HTTP API when no outbound proxy carries
//!   it: the name is looked up as the system looks it up (`/etc/hosts`, then
//!   the resolvers `/etc/resolv.conf` names), a TCP connection opened to what
//!   it resolved to, and for a TLS service a handshake made;
//! - through the outbound proxy OneUptime's own requests to it take: the proxy
//!   is asked for a tunnel (`CONNECT`), with its user name and password, and
//!   the handshake is made inside it. The proxy looks the name up. A plain
//!   http host through a proxy is not checked: the proxy is handed the whole
//!   request, with no tunnel to ask for.
//!
//! Nothing is sent but the handshake: no request, no credential, no message.
//! The handshake trusts what the server trusts (the web PKI and
//! `NODE_EXTRA_CA_CERTS`), and checks the certificate's name; a certificate
//! it does not trust is reported with its issuer, which names the proxy that
//! intercepts TLS, when one does.
//!
//! Run only when an admin asks: never on a page load, never on a schedule.
//! What it found is kept in Valkey for [`NETWORK_CHECK_KEEP_FOR_MS`], so every
//! App server's Health page and doctor read the same answer, and in this
//! process too, for when Valkey cannot be reached.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, FutureExt, Shared};
use ou_cache::CacheBackend;
use ou_http_kit::tls::{node_tls_config, node_tls_config_reading, CertificateCheck, TrustRoots};
use ou_http_kit::ProxyConfig;
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::TlsConnector;
use url::Url;
use x509_parser::prelude::{FromDer, X509Certificate};

/// Each step - resolving, connecting, the TLS handshake, the proxy's tunnel -
/// waits this long at most (`NETWORK_CHECK_STEP_TIMEOUT_MS`).
pub const NETWORK_CHECK_STEP_TIMEOUT: Duration = Duration::from_secs(5);

/// What the check found is kept, and shown, this long (`NETWORK_CHECK_KEEP_FOR_MS`).
pub const NETWORK_CHECK_KEEP_FOR_MS: i64 = 24 * 60 * 60 * 1000;

/// At most this many hosts are checked: the settings name a handful
/// (`NETWORK_CHECK_MAX_HOSTS`).
pub const NETWORK_CHECK_MAX_HOSTS: usize = 30;

/// Where the last check is kept in Valkey: Node's `GlobalCache("network-check", "last")`.
pub const NETWORK_CHECK_CACHE_KEY: &str = "network-check-last";

/// What a proxy may answer a `CONNECT` with, at most: its status line and headers.
const MAX_PROXY_ANSWER_BYTES: usize = 16 * 1024;

/// The longest a proxy's answer is kept in what failed.
const MAX_PROXY_STATUS_LINE: usize = 200;

const RESOLV_CONF: &str = "/etc/resolv.conf";

/// What OneUptime uses a host for: each is a feature the server's settings turn
/// on (`NetworkCheckService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetworkCheckService {
    #[serde(rename = "email")]
    Email,
    #[serde(rename = "sms-and-calls")]
    SmsAndCalls,
    #[serde(rename = "whatsapp")]
    WhatsApp,
    #[serde(rename = "telegram")]
    Telegram,
    #[serde(rename = "slack")]
    Slack,
    #[serde(rename = "microsoft-teams")]
    MicrosoftTeams,
    #[serde(rename = "certificates")]
    Certificates,
    #[serde(rename = "updates")]
    Updates,
    #[serde(rename = "ai")]
    Ai,
    #[serde(rename = "license")]
    License,
    /// The daily check-in with oneuptime.com, unless `DISABLE_INSTANCE_CHECK_IN`.
    #[serde(rename = "check-in")]
    CheckIn,
    /// Pushes to the mobile app: through Expo, or the push relay.
    #[serde(rename = "push")]
    Push,
}

impl NetworkCheckService {
    /// As the answer writes it: "sms-and-calls".
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::SmsAndCalls => "sms-and-calls",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Certificates => "certificates",
            Self::Updates => "updates",
            Self::Ai => "ai",
            Self::License => "license",
            Self::CheckIn => "check-in",
            Self::Push => "push",
        }
    }
}

/// What came of one host (`NetworkCheckOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkCheckOutcome {
    Reachable,
    /// The name did not resolve: `ENOTFOUND`, `EAI_AGAIN`.
    DnsFailed,
    /// Something refused the connection: `ECONNREFUSED`, `ECONNRESET`.
    Refused,
    /// Nothing answered in time: a firewall that drops it.
    TimedOut,
    /// No route to it from this server: `ENETUNREACH`, `EHOSTUNREACH`.
    NoRoute,
    /// Connected, and the TLS handshake failed or its certificate is not trusted.
    TlsFailed,
    /// The outbound proxy did not open the tunnel, or could not be reached.
    ProxyFailed,
    /// Any other failure, with its code.
    Failed,
    /// The check could not be made for it: neither reachable nor not.
    NotChecked,
}

/// One host the server's settings use (`NetworkCheckTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCheckTarget {
    pub service: NetworkCheckService,
    pub host: String,
    pub port: u16,
    /// Whether OneUptime speaks TLS to it from the start (https, SMTPS).
    pub is_tls: bool,
    /// Whether OneUptime's requests to it go through the outbound proxy, when
    /// one is set (every HTTP API), or always directly (SMTP).
    pub uses_proxy: bool,
}

/// What the check found of one host (`NetworkCheckHostResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCheckHostResult {
    #[serde(flatten)]
    pub target: NetworkCheckTarget,
    pub outcome: NetworkCheckOutcome,
    /// The outbound proxy the connection went through, as `host:port` and
    /// never with its user name or password; `None` when it went directly.
    pub via: Option<String>,
    /// How long connecting (and the TLS handshake) took, when it was reachable.
    pub latency_ms: Option<u64>,
    /// The addresses the name resolved to. None through a proxy: the proxy
    /// looks the name up.
    pub addresses: Vec<String>,
    /// Who issued the certificate it was served, when it served one.
    pub issuer: Option<String>,
    /// What failed, as the system or the proxy said it: "ENOTFOUND", "HTTP/1.1 403 Forbidden".
    pub error: Option<String>,
}

/// What one check found (`NetworkCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCheckResult {
    pub checked_at: String,
    /// The name servers `/etc/resolv.conf` names: whom the containers ask.
    pub resolvers: Vec<String>,
    pub hosts: Vec<NetworkCheckHostResult>,
}

const DNS_CODES: [&str; 9] = [
    "ENOTFOUND",
    "EAI_AGAIN",
    "EAI_FAIL",
    "EAI_NODATA",
    "EAI_NONAME",
    "ENODATA",
    "ESERVFAIL",
    "ETIMEOUT",
    "ECONNREFUSED_DNS",
];
const REFUSED_CODES: [&str; 3] = ["ECONNREFUSED", "ECONNRESET", "EPIPE"];
const TIMED_OUT_CODES: [&str; 2] = ["ETIMEDOUT", "ESOCKETTIMEDOUT"];
const NO_ROUTE_CODES: [&str; 5] = [
    "ENETUNREACH",
    "EHOSTUNREACH",
    "EHOSTDOWN",
    "EADDRNOTAVAIL",
    "ENETDOWN",
];
/// The names of a certificate not trusted, and of a handshake that failed (`TLS_CODE`).
const TLS_CODE_PREFIXES: [&str; 8] = [
    "CERT_",
    "UNABLE_TO_",
    "SELF_SIGNED_",
    "DEPTH_ZERO_SELF_SIGNED_CERT",
    "ERR_TLS_",
    "ERR_SSL_",
    "HOSTNAME_MISMATCH",
    "ERR_OSSL_",
];

/// What a failed step's error code means for the host (`getOutcomeOfError`):
/// a name that did not resolve, a connection refused, dropped or with no
/// route, a certificate not trusted, or something else.
pub fn outcome_of_error(code: &str) -> NetworkCheckOutcome {
    let name = code.trim().to_uppercase();
    let name = name.as_str();
    if DNS_CODES.contains(&name) {
        NetworkCheckOutcome::DnsFailed
    } else if REFUSED_CODES.contains(&name) {
        NetworkCheckOutcome::Refused
    } else if TIMED_OUT_CODES.contains(&name) {
        NetworkCheckOutcome::TimedOut
    } else if NO_ROUTE_CODES.contains(&name) {
        NetworkCheckOutcome::NoRoute
    } else if TLS_CODE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        NetworkCheckOutcome::TlsFailed
    } else {
        NetworkCheckOutcome::Failed
    }
}

/// A host the check found something wrong with (`isFailure`).
pub fn is_failure(outcome: NetworkCheckOutcome) -> bool {
    !matches!(
        outcome,
        NetworkCheckOutcome::Reachable | NetworkCheckOutcome::NotChecked
    )
}

/// Found within the last [`NETWORK_CHECK_KEEP_FOR_MS`]: still shown (`isFresh`).
pub fn is_fresh(result: &NetworkCheckResult, now: DateTime<Utc>) -> bool {
    let Ok(checked_at) = DateTime::parse_from_rfc3339(&result.checked_at) else {
        return false;
    };
    let checked_ms = checked_at.timestamp_millis();
    let now_ms = now.timestamp_millis();
    now_ms - checked_ms < NETWORK_CHECK_KEEP_FOR_MS && checked_ms <= now_ms + 60 * 1000
}

/// The targets, each service, host and port once, in the order given, at most
/// [`NETWORK_CHECK_MAX_HOSTS`] (`withoutRepeats`).
pub fn without_repeats(targets: Vec<NetworkCheckTarget>) -> Vec<NetworkCheckTarget> {
    let mut seen = std::collections::HashSet::new();
    targets
        .into_iter()
        .filter(|target| {
            seen.insert(format!(
                "{} {}:{}",
                target.service.as_str(),
                target.host.to_lowercase(),
                target.port
            ))
        })
        .take(NETWORK_CHECK_MAX_HOSTS)
        .collect()
}

/// A target for a URL a setting holds - "https://api.example.com/v1" - or
/// `None` for one that is not an http or https URL with a host (`getTargetOfUrl`).
pub fn target_of_url(
    service: NetworkCheckService,
    url: Option<&str>,
) -> Option<NetworkCheckTarget> {
    let parsed = Url::parse(url?.trim()).ok()?;
    let is_tls = match parsed.scheme() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let host = parsed
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if host.is_empty() {
        return None;
    }
    Some(NetworkCheckTarget {
        service,
        host,
        port: parsed.port().unwrap_or(if is_tls { 443 } else { 80 }),
        is_tls,
        uses_proxy: true,
    })
}

/// Text as the answer keeps it: trimmed, cut to `limit`, `None` when blank (`readText`).
fn read_text(value: Option<&Value>, limit: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(limit).collect())
}

/// Whether a host is a name or an address as a URL writes it (`HOST_NAME`).
fn is_host_name(host: &str) -> bool {
    let host = host.replace(':', "");
    (1..=253).contains(&host.len())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// A stored or answered result, read back; `None` when it is not one (`parse`).
pub fn parse(value: &Value) -> Option<NetworkCheckResult> {
    let fields = value.as_object()?;
    let checked_at = read_text(fields.get("checkedAt"), 64)?;
    DateTime::parse_from_rfc3339(&checked_at).ok()?;
    let texts = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|each| read_text(Some(each), 64))
            .take(10)
            .collect()
    };
    let hosts = fields
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let row = row.as_object()?;
            let host = read_text(row.get("host"), 253)?;
            let port = row.get("port")?.as_u64()?;
            if !is_host_name(&host) || !(1..=65535).contains(&port) {
                return None;
            }
            let service = serde_json::from_value(row.get("service")?.clone()).ok()?;
            let outcome = serde_json::from_value(row.get("outcome")?.clone()).ok()?;
            Some(NetworkCheckHostResult {
                target: NetworkCheckTarget {
                    service,
                    host,
                    port: u16::try_from(port).ok()?,
                    is_tls: row.get("isTls") == Some(&Value::Bool(true)),
                    uses_proxy: row.get("usesProxy") == Some(&Value::Bool(true)),
                },
                outcome,
                via: read_text(row.get("via"), 300),
                latency_ms: row
                    .get("latencyMs")
                    .and_then(Value::as_f64)
                    .filter(|ms| ms.is_finite() && *ms >= 0.0)
                    .map(|ms| ms.round() as u64),
                addresses: texts(row.get("addresses")),
                issuer: read_text(row.get("issuer"), 300),
                error: read_text(row.get("error"), 300),
            })
        })
        .take(NETWORK_CHECK_MAX_HOSTS)
        .collect();
    Some(NetworkCheckResult {
        checked_at,
        resolvers: texts(fields.get("resolvers")),
        hosts,
    })
}

// ---------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------

/// How the check reaches each host (`NetworkCheckOptions`).
#[derive(Debug, Clone)]
pub struct NetworkCheckOptions {
    /// How long each step may take.
    pub step_timeout: Duration,
    /// The outbound proxies every request of the server takes.
    pub proxies: ProxyConfig,
    /// The PEM file `TWILIO_CA_BUNDLE` names: the certificates Twilio's client
    /// trusts, and so the check of Twilio's host too.
    pub twilio_ca_bundle: Option<String>,
    /// The name servers the containers ask; `/etc/resolv.conf`'s when `None`.
    pub resolvers: Option<Vec<String>>,
}

impl Default for NetworkCheckOptions {
    /// Directly, each step within [`NETWORK_CHECK_STEP_TIMEOUT`].
    fn default() -> Self {
        Self {
            step_timeout: NETWORK_CHECK_STEP_TIMEOUT,
            proxies: ProxyConfig::default(),
            twilio_ca_bundle: None,
            resolvers: None,
        }
    }
}

impl NetworkCheckOptions {
    /// As the server's own requests go, from its environment.
    pub fn from_env(env: &ou_config::EnvSource) -> Self {
        let pairs: std::collections::BTreeMap<String, String> = [
            "http_proxy",
            "HTTP_PROXY",
            "https_proxy",
            "HTTPS_PROXY",
            "all_proxy",
            "ALL_PROXY",
            "no_proxy",
            "NO_PROXY",
            "SERVER_APP_HOSTNAME",
            "SERVER_HOME_HOSTNAME",
            "DATABASE_HOST",
            "DATABASE_DIRECT_HOST",
            "DATABASE_READ_REPLICA_HOST",
            "CLICKHOUSE_HOST",
            "CLICKHOUSE_READ_HOST",
            "VALKEY_HOST",
            "REDIS_HOST",
            "KUBERNETES_CLUSTER_DOMAIN",
        ]
        .into_iter()
        .filter_map(|name| {
            env.get_non_empty(name)
                .map(|value| (name.to_string(), value))
        })
        .collect();
        Self {
            step_timeout: NETWORK_CHECK_STEP_TIMEOUT,
            proxies: ProxyConfig::from_map(&pairs),
            twilio_ca_bundle: env.get_non_empty("TWILIO_CA_BUNDLE"),
            resolvers: None,
        }
    }

    /// The proxy a request to `target` goes through (`getProxyFor`): the one
    /// every request takes, and for Twilio's API, as Twilio's client sends
    /// them, `HTTP_PROXY` too when it is the only proxy set.
    fn proxy_for(&self, target: &NetworkCheckTarget) -> Result<Option<Url>, String> {
        let scheme = if target.is_tls { "https" } else { "http" };
        let url = Url::parse(&format!(
            "{scheme}://{}:{}",
            url_host(&target.host),
            target.port
        ))
        .map_err(|err| err.to_string())?;
        let mut proxy = self.proxies.proxy_for(&url).map(str::to_string);
        if proxy.is_none() && target.is_tls && is_twilio_host(target) {
            let twin = Url::parse(&format!(
                "http://{}:{}",
                url_host(&target.host),
                target.port
            ))
            .map_err(|err| err.to_string())?;
            proxy = self.proxies.proxy_for(&twin).map(str::to_string);
        }
        proxy
            .map(|proxy| Url::parse(&proxy).map_err(|err| format!("Invalid proxy URL: {err}")))
            .transpose()
    }
}

/// Twilio's API: SMS and calls through the server's Twilio account (`isTwilioHost`).
fn is_twilio_host(target: &NetworkCheckTarget) -> bool {
    let host = target.host.to_lowercase();
    target.service == NetworkCheckService::SmsAndCalls
        && (host == "twilio.com" || host.ends_with(".twilio.com"))
}

/// A host as a URL writes it: an IPv6 address in brackets (`toUrlHost`).
fn url_host(host: &str) -> String {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) => format!("[{host}]"),
        _ => host.to_string(),
    }
}

/// A proxy as the result shows it: its host and port, never its user name or
/// password (`describeProxy`).
fn describe_proxy(proxy: &Url) -> String {
    format!(
        "{}:{}",
        proxy
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']'),
        proxy
            .port()
            .unwrap_or(if proxy.scheme() == "https" { 443 } else { 80 })
    )
}

/// The proxy's user name and password, as `user:password` (`getProxyCredentials`).
fn proxy_credentials(proxy: &Url) -> Option<String> {
    if proxy.username().is_empty() && proxy.password().is_none() {
        return None;
    }
    let decode = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
    Some(format!(
        "{}:{}",
        decode(proxy.username()),
        decode(proxy.password().unwrap_or_default())
    ))
}

/// The name servers `/etc/resolv.conf` names - whom the containers ask -
/// at most ten (`readResolvers`).
pub fn read_resolvers() -> Vec<String> {
    std::fs::read_to_string(RESOLV_CONF)
        .map(|conf| resolvers_of(&conf))
        .unwrap_or_default()
}

/// The `nameserver` lines of a `resolv.conf`.
pub fn resolvers_of(conf: &str) -> Vec<String> {
    conf.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            (words.next() == Some("nameserver"))
                .then(|| words.next())
                .flatten()
                .map(str::to_string)
        })
        .take(10)
        .collect()
}

/// The code of an I/O error, as Node names it.
pub(crate) fn io_code(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => {
            "ECONNRESET"
        }
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        ErrorKind::NetworkDown => "ENETDOWN",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::PermissionDenied => "EACCES",
        _ => "Error",
    }
    .to_string()
}

/// Why a name did not resolve, as Node's `dns.lookup` names it.
pub(crate) fn lookup_code(error: &std::io::Error) -> String {
    if error.to_string().contains("Temporary failure") {
        "EAI_AGAIN".to_string()
    } else {
        "ENOTFOUND".to_string()
    }
}

/// A failed step: its outcome and code.
struct StepFailure(String);

/// A connection the check speaks on: a TCP socket, or TLS on one.
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Every address `host` resolves to, within `limit` (`dns.lookup` with `all`).
async fn lookup(host: &str, port: u16, limit: Duration) -> Result<Vec<IpAddr>, StepFailure> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return Ok(vec![address]);
    }
    match tokio::time::timeout(limit, tokio::net::lookup_host((host, port))).await {
        Err(_) => Err(StepFailure("ETIMEOUT".to_string())),
        Ok(Err(err)) => Err(StepFailure(lookup_code(&err))),
        Ok(Ok(addresses)) => {
            let mut found: Vec<IpAddr> = Vec::new();
            for address in addresses {
                if !found.contains(&address.ip()) {
                    found.push(address.ip());
                }
            }
            if found.is_empty() {
                Err(StepFailure("ENOTFOUND".to_string()))
            } else {
                Ok(found)
            }
        }
    }
}

/// A TCP connection to the addresses `host` resolved to, each tried in turn,
/// the whole within `limit`; a refusal is said before any other failure, as
/// something answered.
async fn connect(
    addresses: &[IpAddr],
    port: u16,
    limit: Duration,
) -> Result<TcpStream, StepFailure> {
    let attempt = async {
        let mut codes: Vec<String> = Vec::new();
        for address in addresses {
            match TcpStream::connect((*address, port)).await {
                Ok(stream) => return Ok(stream),
                Err(err) => codes.push(io_code(&err)),
            }
        }
        let code = if codes.iter().any(|code| code == "ECONNREFUSED") {
            "ECONNREFUSED".to_string()
        } else {
            codes
                .into_iter()
                .next()
                .unwrap_or_else(|| "Error".to_string())
        };
        Err(StepFailure(code))
    };
    tokio::time::timeout(limit, attempt)
        .await
        .unwrap_or_else(|_| Err(StepFailure("ETIMEDOUT".to_string())))
}

/// A refused, dropped or unroutable connection, by its code (`getConnectOutcome`).
fn connect_outcome(code: &str) -> NetworkCheckOutcome {
    match outcome_of_error(code) {
        outcome @ (NetworkCheckOutcome::Refused
        | NetworkCheckOutcome::TimedOut
        | NetworkCheckOutcome::NoRoute) => outcome,
        _ => NetworkCheckOutcome::Failed,
    }
}

/// The name a certificate is checked for, as rustls takes it.
fn server_name(host: &str) -> Result<ServerName<'static>, StepFailure> {
    ServerName::try_from(host.to_string())
        .map_err(|_| StepFailure("ERR_INVALID_ARG_VALUE".to_string()))
}

/// Who issued a certificate, as people read it: "Corp Inspection CA (Corp
/// Ltd)" (`describeIssuer`).
fn describe_issuer(certificate: &CertificateDer<'_>) -> Option<String> {
    let (_, parsed) = X509Certificate::from_der(certificate.as_ref()).ok()?;
    let issuer = parsed.issuer();
    let first = |values: Vec<String>| values.into_iter().next().unwrap_or_default();
    let common_name = first(
        issuer
            .iter_common_name()
            .filter_map(|name| name.as_str().ok().map(|text| text.trim().to_string()))
            .collect(),
    );
    let organization = first(
        issuer
            .iter_organization()
            .filter_map(|name| name.as_str().ok().map(|text| text.trim().to_string()))
            .collect(),
    );
    match (common_name.is_empty(), organization.is_empty()) {
        (false, false) if common_name != organization => {
            Some(format!("{common_name} ({organization})"))
        }
        (false, _) => Some(common_name),
        (true, false) => Some(organization),
        (true, true) => None,
    }
}

/// What the TLS handshake with a host found (`shakeHands`).
struct Handshake {
    outcome: NetworkCheckOutcome,
    latency_ms: Option<u64>,
    issuer: Option<String>,
    error: Option<String>,
}

/// The TLS handshake with `target`, on its connection: reachable when its
/// certificate is one the server trusts, for its name; TLS failed, with the
/// certificate's issuer, when it is not; the handshake's own error when there
/// was none. The connection is closed either way.
async fn shake_hands(
    target: &NetworkCheckTarget,
    stream: Box<dyn Stream>,
    roots: &TrustRoots,
    limit: Duration,
    started_at: Instant,
) -> Handshake {
    let failed = |error: String| Handshake {
        outcome: NetworkCheckOutcome::TlsFailed,
        latency_ms: None,
        issuer: None,
        error: Some(error),
    };
    let (config, presented) = match node_tls_config_reading(roots) {
        Ok(read) => read,
        Err(err) => return failed(err),
    };
    let name = match server_name(&target.host) {
        Ok(name) => name,
        Err(StepFailure(code)) => return failed(code),
    };
    let connector = TlsConnector::from(Arc::new(config));
    match tokio::time::timeout(limit, connector.connect(name, stream)).await {
        Err(_) => failed("ETIMEDOUT".to_string()),
        Ok(Err(err)) => failed(tls_error_code(&err)),
        Ok(Ok(mut secured)) => {
            let _ = secured.shutdown().await;
            let read = presented.take().unwrap_or_default();
            let issuer = read.chain.first().and_then(describe_issuer);
            match read.authorization_error {
                None => Handshake {
                    outcome: NetworkCheckOutcome::Reachable,
                    latency_ms: Some(
                        u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                    ),
                    issuer,
                    error: None,
                },
                Some(problem) => Handshake {
                    outcome: NetworkCheckOutcome::TlsFailed,
                    latency_ms: None,
                    issuer,
                    error: Some(problem),
                },
            }
        }
    }
}

/// A handshake's failure, as a code: the connection's own, else TLS's.
fn tls_error_code(error: &std::io::Error) -> String {
    match io_code(error).as_str() {
        "Error" => "ERR_SSL_HANDSHAKE_FAILURE".to_string(),
        code => code.to_string(),
    }
}

/// Asks the proxy on `stream` for a tunnel to `destination` ("host:port"):
/// done once it answers 2xx; what it answered otherwise ("HTTP/1.1 403
/// Forbidden"), or why it said nothing (`openTunnel`).
async fn open_tunnel(
    stream: &mut Box<dyn Stream>,
    destination: &str,
    credentials: Option<&str>,
    limit: Duration,
) -> Result<(), StepFailure> {
    let ask = async {
        let mut request = format!("CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\n");
        if let Some(credentials) = credentials {
            request.push_str(&format!(
                "Proxy-Authorization: Basic {}\r\n",
                STANDARD.encode(credentials.as_bytes())
            ));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|err| StepFailure(io_code(&err)))?;
        let mut answer: Vec<u8> = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            let read = stream
                .read(&mut buffer)
                .await
                .map_err(|err| StepFailure(io_code(&err)))?;
            if read == 0 {
                return Err(StepFailure("ECONNRESET".to_string()));
            }
            answer.extend_from_slice(&buffer[..read]);
            if let Some(end) = answer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head: String = answer[..end].iter().map(|b| char::from(*b)).collect();
                let status_line = head
                    .split("\r\n")
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                return match proxy_status(&status_line) {
                    Some(status) if status.starts_with('2') => Ok(()),
                    _ => Err(StepFailure(if status_line.is_empty() {
                        "ERR_PROXY_TUNNEL".to_string()
                    } else {
                        status_line.chars().take(MAX_PROXY_STATUS_LINE).collect()
                    })),
                };
            }
            if answer.len() > MAX_PROXY_ANSWER_BYTES {
                return Err(StepFailure("ERR_PROXY_ANSWER_TOO_LONG".to_string()));
            }
        }
    };
    tokio::time::timeout(limit, ask)
        .await
        .unwrap_or_else(|_| Err(StepFailure("ETIMEDOUT".to_string())))
}

/// The status a proxy answered a `CONNECT` with, from its status line
/// (`STATUS_LINE`: "HTTP/1.1 200 Connection established").
fn proxy_status(line: &str) -> Option<String> {
    let rest = line.strip_prefix("HTTP/")?;
    let (version, rest) = rest.split_once(char::is_whitespace)?;
    let version_ok = match version.split_once('.') {
        Some((major, minor)) => {
            major.len() == 1
                && major.bytes().all(|b| b.is_ascii_digit())
                && minor.len() == 1
                && minor.bytes().all(|b| b.is_ascii_digit())
        }
        None => version.len() == 1 && version.bytes().all(|b| b.is_ascii_digit()),
    };
    let rest = rest.trim_start();
    let status: String = rest.chars().take(3).collect();
    let after = rest.get(3..).unwrap_or_default();
    (version_ok
        && status.len() == 3
        && status.bytes().all(|b| b.is_ascii_digit())
        && (after.is_empty() || after.starts_with(char::is_whitespace)))
    .then_some(status)
}

/// The certificates a TLS host is checked against: the server's, and Twilio's
/// bundle beside them for Twilio's host when `TWILIO_CA_BUNDLE` names one.
fn roots_for(target: &NetworkCheckTarget, options: &NetworkCheckOptions) -> TrustRoots {
    let roots = TrustRoots::of_process();
    let Some(path) = options
        .twilio_ca_bundle
        .as_deref()
        .filter(|_| is_twilio_host(target))
    else {
        return roots;
    };
    // A bundle that cannot be read fails Twilio's own client too: the server's roots are kept.
    match std::fs::read(path) {
        Ok(pem) => roots.with_extra(
            CertificateDer::pem_slice_iter(&pem)
                .map_while(Result::ok)
                .collect::<Vec<CertificateDer<'static>>>(),
        ),
        Err(_) => roots,
    }
}

/// One host. Never fails: what went wrong is its outcome (`checkHost`).
pub async fn check_host(
    target: &NetworkCheckTarget,
    options: &NetworkCheckOptions,
) -> NetworkCheckHostResult {
    let blank = NetworkCheckHostResult {
        target: target.clone(),
        outcome: NetworkCheckOutcome::Failed,
        via: None,
        latency_ms: None,
        addresses: Vec::new(),
        issuer: None,
        error: None,
    };
    let proxy = if target.uses_proxy {
        match options.proxy_for(target) {
            Ok(proxy) => proxy,
            // A proxy setting that is not usable fails every request it would carry.
            Err(error) => {
                return NetworkCheckHostResult {
                    outcome: NetworkCheckOutcome::ProxyFailed,
                    error: Some(error),
                    ..blank
                }
            }
        }
    } else {
        None
    };
    match proxy {
        Some(proxy) if !target.is_tls => NetworkCheckHostResult {
            outcome: NetworkCheckOutcome::NotChecked,
            via: Some(describe_proxy(&proxy)),
            ..blank
        },
        Some(proxy) => check_through_proxy(target, &proxy, options, blank).await,
        None => check_directly(target, options, blank).await,
    }
}

async fn check_directly(
    target: &NetworkCheckTarget,
    options: &NetworkCheckOptions,
    blank: NetworkCheckHostResult,
) -> NetworkCheckHostResult {
    let limit = options.step_timeout;
    // 1. The name: an address is its own.
    let addresses = match lookup(&target.host, target.port, limit).await {
        Ok(addresses) => addresses,
        Err(StepFailure(code)) => {
            let outcome = if outcome_of_error(&code) == NetworkCheckOutcome::DnsFailed {
                NetworkCheckOutcome::DnsFailed
            } else {
                NetworkCheckOutcome::Failed
            };
            return NetworkCheckHostResult {
                outcome,
                error: Some(code),
                ..blank
            };
        }
    };
    let result = NetworkCheckHostResult {
        addresses: addresses.iter().take(10).map(IpAddr::to_string).collect(),
        ..blank
    };
    // 2. The connection.
    let started_at = Instant::now();
    let stream = match connect(&addresses, target.port, limit).await {
        Ok(stream) => stream,
        Err(StepFailure(code)) => {
            return NetworkCheckHostResult {
                outcome: connect_outcome(&code),
                error: Some(code),
                ..result
            }
        }
    };
    if !target.is_tls {
        drop(stream);
        return NetworkCheckHostResult {
            outcome: NetworkCheckOutcome::Reachable,
            latency_ms: Some(u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX)),
            ..result
        };
    }
    // 3. The handshake.
    let roots = roots_for(target, options);
    let shook = shake_hands(target, Box::new(stream), &roots, limit, started_at).await;
    NetworkCheckHostResult {
        outcome: shook.outcome,
        latency_ms: shook.latency_ms,
        issuer: shook.issuer,
        error: shook.error,
        ..result
    }
}

async fn check_through_proxy(
    target: &NetworkCheckTarget,
    proxy: &Url,
    options: &NetworkCheckOptions,
    blank: NetworkCheckHostResult,
) -> NetworkCheckHostResult {
    let limit = options.step_timeout;
    let result = NetworkCheckHostResult {
        outcome: NetworkCheckOutcome::ProxyFailed,
        via: Some(describe_proxy(proxy)),
        ..blank
    };
    let proxy_host = proxy
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let proxy_port = proxy
        .port()
        .unwrap_or(if proxy.scheme() == "https" { 443 } else { 80 });
    let started_at = Instant::now();
    // 1. The proxy: its name, a connection to it, and TLS to an https:// one.
    let reached = async {
        let addresses = lookup(&proxy_host, proxy_port, limit).await?;
        let socket = connect(&addresses, proxy_port, limit).await?;
        let stream: Box<dyn Stream> = if proxy.scheme() == "https" {
            let config = node_tls_config(CertificateCheck::Required).map_err(StepFailure)?;
            let name = server_name(&proxy_host)?;
            let connector = TlsConnector::from(Arc::new(config));
            match tokio::time::timeout(limit, connector.connect(name, socket)).await {
                Err(_) => return Err(StepFailure("ETIMEDOUT".to_string())),
                Ok(Err(err)) => return Err(StepFailure(tls_error_code(&err))),
                Ok(Ok(secured)) => Box::new(secured),
            }
        } else {
            Box::new(socket)
        };
        Ok(stream)
    };
    let mut stream = match reached.await {
        Ok(stream) => stream,
        Err(StepFailure(code)) => {
            return NetworkCheckHostResult {
                error: Some(code),
                ..result
            }
        }
    };
    // 2. The tunnel.
    let destination = format!("{}:{}", url_host(&target.host), target.port);
    if let Err(StepFailure(said)) = open_tunnel(
        &mut stream,
        &destination,
        proxy_credentials(proxy).as_deref(),
        limit,
    )
    .await
    {
        return NetworkCheckHostResult {
            error: Some(said),
            ..result
        };
    }
    // 3. The handshake with the host, inside it.
    let roots = roots_for(target, options);
    let shook = shake_hands(target, stream, &roots, limit, started_at).await;
    NetworkCheckHostResult {
        outcome: shook.outcome,
        latency_ms: shook.latency_ms,
        issuer: shook.issuer,
        error: shook.error,
        ..result
    }
}

/// Every host, at once (`run`).
pub async fn run(
    targets: Vec<NetworkCheckTarget>,
    options: &NetworkCheckOptions,
) -> NetworkCheckResult {
    let targets = without_repeats(targets);
    let hosts =
        futures::future::join_all(targets.iter().map(|target| check_host(target, options))).await;
    NetworkCheckResult {
        checked_at: crate::health_history::iso(Utc::now()),
        resolvers: options.resolvers.clone().unwrap_or_else(read_resolvers),
        hosts,
    }
}

// ---------------------------------------------------------------------------
// What the last check found, kept for a day
// ---------------------------------------------------------------------------

/// What the last check found, kept for a day (`NetworkCheckStore`): in Valkey,
/// so every App server reads the same answer, and in this process too.
#[derive(Clone, Default)]
pub struct NetworkCheckStore {
    cache: Option<Arc<dyn CacheBackend>>,
    key: String,
    kept: Arc<Mutex<Option<NetworkCheckResult>>>,
    running: Arc<Mutex<Option<Shared<BoxFuture<'static, NetworkCheckResult>>>>>,
}

impl std::fmt::Debug for NetworkCheckStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkCheckStore")
            .field("has_cache", &self.cache.is_some())
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl NetworkCheckStore {
    /// The answer kept in `cache` under the Node release's key, and in this process.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            cache,
            key: NETWORK_CHECK_CACHE_KEY.to_string(),
            ..Self::default()
        }
    }

    /// The answer kept under `key`: a test's own.
    #[must_use]
    pub fn with_key(mut self, key: &str) -> Self {
        self.key = key.to_string();
        self
    }

    /// The same store, kept in `cache` too: what this process keeps stays.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// What the last check found, while it is fresh: Valkey's answer, else
    /// this process's own; `None` when there is none (`read`).
    pub async fn read(&self, now: DateTime<Utc>) -> Option<NetworkCheckResult> {
        if let Some(cache) = &self.cache {
            match cache.get(&self.key).await {
                Ok(Some(stored)) => {
                    if let Some(result) = serde_json::from_str::<Value>(&stored)
                        .ok()
                        .as_ref()
                        .and_then(parse)
                        .filter(|result| is_fresh(result, now))
                    {
                        return Some(result);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::debug!("Could not read the last Network check from Valkey: {err}")
                }
            }
        }
        self.kept
            .lock()
            .clone()
            .filter(|result| is_fresh(result, now))
    }

    /// Keeps what a check found. Never fails (`save`).
    pub async fn save(&self, result: &NetworkCheckResult) {
        *self.kept.lock() = Some(result.clone());
        let Some(cache) = &self.cache else {
            return;
        };
        let Ok(stored) = serde_json::to_string(result) else {
            return;
        };
        let keep_for = Duration::from_millis(u64::try_from(NETWORK_CHECK_KEEP_FOR_MS).unwrap_or(0));
        if let Err(err) = cache.set(&self.key, stored, keep_for).await {
            tracing::debug!("Could not keep the Network check in Valkey: {err}");
        }
    }

    /// Runs `check` and keeps what it found; a run already under way in this
    /// process is joined, not started again (`run`).
    pub async fn run(
        &self,
        check: impl std::future::Future<Output = NetworkCheckResult> + Send + 'static,
    ) -> NetworkCheckResult {
        let shared = {
            let mut running = self.running.lock();
            match running.as_ref() {
                Some(shared) => shared.clone(),
                None => {
                    let store = self.clone();
                    let shared = async move {
                        let result = check.await;
                        store.save(&result).await;
                        *store.running.lock() = None;
                        result
                    }
                    .boxed()
                    .shared();
                    *running = Some(shared.clone());
                    shared
                }
            }
        };
        shared.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(service: NetworkCheckService, host: &str, port: u16) -> NetworkCheckTarget {
        NetworkCheckTarget {
            service,
            host: host.to_string(),
            port,
            is_tls: true,
            uses_proxy: true,
        }
    }

    #[test]
    fn an_error_code_is_read_as_node_read_it() {
        assert_eq!(
            outcome_of_error("ENOTFOUND"),
            NetworkCheckOutcome::DnsFailed
        );
        assert_eq!(outcome_of_error("etimeout"), NetworkCheckOutcome::DnsFailed);
        assert_eq!(
            outcome_of_error("ECONNREFUSED"),
            NetworkCheckOutcome::Refused
        );
        assert_eq!(outcome_of_error("ETIMEDOUT"), NetworkCheckOutcome::TimedOut);
        assert_eq!(
            outcome_of_error("EHOSTUNREACH"),
            NetworkCheckOutcome::NoRoute
        );
        assert_eq!(
            outcome_of_error("UNABLE_TO_GET_ISSUER_CERT_LOCALLY"),
            NetworkCheckOutcome::TlsFailed
        );
        assert_eq!(
            outcome_of_error("ERR_TLS_CERT_ALTNAME_INVALID"),
            NetworkCheckOutcome::TlsFailed
        );
        assert_eq!(outcome_of_error("EWHATEVER"), NetworkCheckOutcome::Failed);
        assert!(is_failure(NetworkCheckOutcome::Refused));
        assert!(!is_failure(NetworkCheckOutcome::Reachable));
        assert!(!is_failure(NetworkCheckOutcome::NotChecked));
    }

    #[test]
    fn a_url_is_a_target_of_its_host_and_port() {
        assert_eq!(
            target_of_url(NetworkCheckService::Ai, Some(" https://api.openai.com/v1 ")),
            Some(target(NetworkCheckService::Ai, "api.openai.com", 443))
        );
        let plain = target_of_url(
            NetworkCheckService::Updates,
            Some("http://updates.example:8080/x"),
        );
        assert_eq!(
            plain.as_ref().map(|t| (t.port, t.is_tls)),
            Some((8080, false))
        );
        assert_eq!(
            target_of_url(NetworkCheckService::Push, Some("https://[2001:db8::1]/"))
                .map(|t| t.host),
            Some("2001:db8::1".to_string())
        );
        assert_eq!(
            target_of_url(NetworkCheckService::Ai, Some("ftp://example.com")),
            None
        );
        assert_eq!(
            target_of_url(NetworkCheckService::Ai, Some("not a url")),
            None
        );
        assert_eq!(target_of_url(NetworkCheckService::Ai, None), None);
    }

    #[test]
    fn each_service_host_and_port_is_checked_once() {
        let targets = vec![
            target(NetworkCheckService::Ai, "API.example.com", 443),
            target(NetworkCheckService::Ai, "api.example.com", 443),
            target(NetworkCheckService::Updates, "api.example.com", 443),
        ];
        assert_eq!(without_repeats(targets).len(), 2);
        let many: Vec<NetworkCheckTarget> = (0..40)
            .map(|n| target(NetworkCheckService::Ai, &format!("h{n}.example.com"), 443))
            .collect();
        assert_eq!(without_repeats(many).len(), NETWORK_CHECK_MAX_HOSTS);
    }

    #[test]
    fn a_result_is_written_and_read_back_in_the_keys_the_page_reads() {
        let result = NetworkCheckResult {
            checked_at: "2026-12-18T10:00:00.000Z".to_string(),
            resolvers: vec!["10.0.0.2".to_string()],
            hosts: vec![NetworkCheckHostResult {
                target: target(NetworkCheckService::SmsAndCalls, "api.twilio.com", 443),
                outcome: NetworkCheckOutcome::TlsFailed,
                via: Some("proxy.corp:3128".to_string()),
                latency_ms: None,
                addresses: Vec::new(),
                issuer: Some("Corp Inspection CA (Corp Ltd)".to_string()),
                error: Some("UNABLE_TO_GET_ISSUER_CERT_LOCALLY".to_string()),
            }],
        };
        let json = serde_json::to_value(&result).unwrap_or_default();
        assert_eq!(json["hosts"][0]["service"], "sms-and-calls");
        assert_eq!(json["hosts"][0]["outcome"], "tls-failed");
        assert_eq!(json["hosts"][0]["isTls"], true);
        assert_eq!(json["hosts"][0]["usesProxy"], true);
        assert_eq!(json["hosts"][0]["latencyMs"], Value::Null);
        assert_eq!(json["checkedAt"], "2026-12-18T10:00:00.000Z");
        assert_eq!(parse(&json), Some(result));
        // What is not a result reads as none, and a row that is not a host is left out.
        assert_eq!(
            parse(&serde_json::json!({ "checkedAt": "yesterday" })),
            None
        );
        let odd = serde_json::json!({
            "checkedAt": "2026-12-18T10:00:00.000Z",
            "hosts": [{ "service": "fax", "host": "x", "port": 1, "outcome": "reachable" },
                      { "service": "ai", "host": "bad host", "port": 1, "outcome": "reachable" },
                      { "service": "ai", "host": "ok.example", "port": 70000, "outcome": "reachable" }]
        });
        assert_eq!(parse(&odd).map(|read| read.hosts.len()), Some(0));
    }

    #[test]
    fn a_result_is_shown_for_a_day() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|t| t.with_timezone(&Utc))
                .unwrap_or_default()
        };
        let result = NetworkCheckResult {
            checked_at: "2026-12-18T10:00:00.000Z".to_string(),
            resolvers: Vec::new(),
            hosts: Vec::new(),
        };
        assert!(is_fresh(&result, at("2026-12-18T12:00:00Z")));
        assert!(!is_fresh(&result, at("2026-12-19T10:00:01Z")));
        // From the future, by more than a minute: a clock that is wrong.
        assert!(!is_fresh(&result, at("2026-12-18T09:58:00Z")));
    }

    #[test]
    fn a_proxy_is_shown_without_its_credentials_and_its_answer_is_read(
    ) -> Result<(), url::ParseError> {
        let proxy = Url::parse("http://user:p%40ss@proxy.corp:3128")?;
        assert_eq!(describe_proxy(&proxy), "proxy.corp:3128");
        assert_eq!(proxy_credentials(&proxy).as_deref(), Some("user:p@ss"));
        assert_eq!(
            proxy_status("HTTP/1.1 200 Connection established").as_deref(),
            Some("200")
        );
        assert_eq!(proxy_status("HTTP/1.0 407").as_deref(), Some("407"));
        assert_eq!(proxy_status("HTTP/2 403 Forbidden").as_deref(), Some("403"));
        assert_eq!(proxy_status("SSH-2.0-OpenSSH"), None);
        assert_eq!(
            resolvers_of("# comment\nnameserver 10.0.0.2\nsearch svc\nnameserver 1.1.1.1\n"),
            vec!["10.0.0.2", "1.1.1.1"]
        );
        assert_eq!(url_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(url_host("::1"), "[::1]");
        assert_eq!(url_host("api.twilio.com"), "api.twilio.com");
        assert!(is_twilio_host(&target(
            NetworkCheckService::SmsAndCalls,
            "api.twilio.com",
            443
        )));
        assert!(!is_twilio_host(&target(
            NetworkCheckService::Ai,
            "api.twilio.com",
            443
        )));
        assert_eq!(
            proxy_credentials(&Url::parse("http://proxy.corp:3128")?),
            None
        );
        let _ = read_resolvers();

        // io_code, lookup_code, connect_outcome, tls_error_code
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [
            (ErrorKind::ConnectionRefused, "ECONNREFUSED"),
            (ErrorKind::ConnectionReset, "ECONNRESET"),
            (ErrorKind::ConnectionAborted, "ECONNRESET"),
            (ErrorKind::UnexpectedEof, "ECONNRESET"),
            (ErrorKind::TimedOut, "ETIMEDOUT"),
            (ErrorKind::NetworkUnreachable, "ENETUNREACH"),
            (ErrorKind::HostUnreachable, "EHOSTUNREACH"),
            (ErrorKind::AddrNotAvailable, "EADDRNOTAVAIL"),
            (ErrorKind::NetworkDown, "ENETDOWN"),
            (ErrorKind::BrokenPipe, "EPIPE"),
            (ErrorKind::PermissionDenied, "EACCES"),
            (ErrorKind::Other, "Error"),
        ] {
            assert_eq!(io_code(&Error::new(kind, "x")), expected);
        }
        assert_eq!(
            lookup_code(&Error::other("Temporary failure in name resolution")),
            "EAI_AGAIN"
        );
        assert_eq!(lookup_code(&Error::other("no such host")), "ENOTFOUND");
        assert_eq!(
            connect_outcome("ECONNREFUSED"),
            NetworkCheckOutcome::Refused
        );
        assert_eq!(connect_outcome("ETIMEDOUT"), NetworkCheckOutcome::TimedOut);
        assert_eq!(connect_outcome("ENETUNREACH"), NetworkCheckOutcome::NoRoute);
        assert_eq!(connect_outcome("EPIPE"), NetworkCheckOutcome::Refused);
        assert_eq!(connect_outcome("EWHATEVER"), NetworkCheckOutcome::Failed);
        assert_eq!(
            tls_error_code(&Error::other("handshake")),
            "ERR_SSL_HANDSHAKE_FAILURE"
        );
        assert_eq!(
            tls_error_code(&Error::new(ErrorKind::ConnectionReset, "rst")),
            "ECONNRESET"
        );

        // describe_issuer with CN+Org, CN-only, Org-only, neither, and invalid DER
        let make_cert =
            |cn: Option<&str>, org: Option<&str>| -> Result<CertificateDer<'static>, String> {
                let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()])
                    .map_err(|e| e.to_string())?;
                let mut dn = rcgen::DistinguishedName::new();
                if let Some(cn) = cn {
                    dn.push(rcgen::DnType::CommonName, cn);
                }
                if let Some(org) = org {
                    dn.push(rcgen::DnType::OrganizationName, org);
                }
                params.distinguished_name = dn;
                let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
                let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
                Ok(cert.der().clone())
            };
        if let Ok(c) = make_cert(Some("Corp CA"), Some("Corp Ltd")) {
            assert_eq!(describe_issuer(&c).as_deref(), Some("Corp CA (Corp Ltd)"));
        }
        if let Ok(c) = make_cert(Some("Corp CA"), None) {
            assert_eq!(describe_issuer(&c).as_deref(), Some("Corp CA"));
        }
        if let Ok(c) = make_cert(None, Some("Corp Ltd")) {
            assert_eq!(describe_issuer(&c).as_deref(), Some("Corp Ltd"));
        }
        if let Ok(c) = make_cert(None, None) {
            assert_eq!(describe_issuer(&c), None);
        }
        assert_eq!(describe_issuer(&CertificateDer::from(vec![0u8; 4])), None);

        // from_env & proxy_for (including Twilio HTTP_PROXY fallback and invalid proxy)
        let env = ou_config::EnvSource::from_pairs([
            ("HTTP_PROXY", "http://proxy.corp:3128"),
            ("NO_PROXY", "internal.local"),
            ("TWILIO_CA_BUNDLE", "/nonexistent/twilio-ca.pem"),
        ]);
        let opts = NetworkCheckOptions::from_env(&env);
        let twilio_t = target(NetworkCheckService::SmsAndCalls, "api.twilio.com", 443);
        assert_eq!(
            opts.proxy_for(&twilio_t)
                .ok()
                .flatten()
                .map(|u| describe_proxy(&u)),
            Some("proxy.corp:3128".to_string())
        );
        let _ = roots_for(&twilio_t, &opts);
        Ok(())
    }

    #[tokio::test]
    async fn check_host_covers_direct_tcp_refused_tls_proxy_tunnel_and_store() -> Result<(), String>
    {
        // 1. Direct plain TCP reachable on loopback listener
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let open_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let accept_task = tokio::spawn(async move {
            let _ = listener.accept().await;
        });
        let plain_target = NetworkCheckTarget {
            service: NetworkCheckService::Updates,
            host: "127.0.0.1".to_string(),
            port: open_port,
            is_tls: false,
            uses_proxy: false,
        };
        let opts = NetworkCheckOptions {
            step_timeout: Duration::from_secs(2),
            resolvers: Some(vec!["127.0.0.1".to_string()]),
            ..NetworkCheckOptions::default()
        };
        let res = check_host(&plain_target, &opts).await;
        assert_eq!(res.outcome, NetworkCheckOutcome::Reachable);
        assert!(res.latency_ms.is_some());
        let _ = accept_task.await;

        // 2. Direct plain TCP refused on closed port
        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let closed_port = closed_listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .port();
        drop(closed_listener);
        let refused_res = check_host(
            &NetworkCheckTarget {
                port: closed_port,
                ..plain_target.clone()
            },
            &opts,
        )
        .await;
        assert_eq!(refused_res.outcome, NetworkCheckOutcome::Refused);
        assert_eq!(refused_res.error.as_deref(), Some("ECONNREFUSED"));

        // 3. Direct TLS against a self-signed loopback server reports TlsFailed + issuer
        let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .map_err(|e| e.to_string())?;
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, "Untrusted Test CA");
        params.distinguished_name = dn;
        let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
        let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
        let server_cfg = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            tokio_rustls::rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .map_err(|e| e.to_string())?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
        let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let tls_port = tls_listener.local_addr().map_err(|e| e.to_string())?.port();
        let tls_task = tokio::spawn(async move {
            if let Ok((sock, _)) = tls_listener.accept().await {
                let _ = acceptor.accept(sock).await;
            }
        });
        let tls_target = NetworkCheckTarget {
            service: NetworkCheckService::Ai,
            host: "127.0.0.1".to_string(),
            port: tls_port,
            is_tls: true,
            uses_proxy: false,
        };
        let tls_res = check_host(&tls_target, &opts).await;
        assert_eq!(tls_res.outcome, NetworkCheckOutcome::TlsFailed);
        assert_eq!(tls_res.issuer.as_deref(), Some("Untrusted Test CA"));
        let _ = tls_task.await;

        // 4. Plain target with proxy returns NotChecked; TLS target through mock HTTP CONNECT proxy
        //    covers 403 refusal, EOF reset, empty status, oversized header, and 200 -> TLS failure.
        let spawn_proxy = |reply: Vec<u8>| async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await;
            let Ok(l) = l else {
                return Err("bind proxy".to_string());
            };
            let port = l.local_addr().map_err(|e| e.to_string())?.port();
            tokio::spawn(async move {
                if let Ok((mut sock, _)) = l.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    if !reply.is_empty() {
                        let _ = sock.write_all(&reply).await;
                    }
                    let _ = sock.shutdown().await;
                }
            });
            Ok::<u16, String>(port)
        };

        let proxy_403_port = spawn_proxy(b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec()).await?;
        let mut p_map = std::collections::BTreeMap::new();
        p_map.insert(
            "HTTPS_PROXY".to_string(),
            format!("http://alice:s%40cret@127.0.0.1:{proxy_403_port}"),
        );
        p_map.insert(
            "HTTP_PROXY".to_string(),
            format!("http://127.0.0.1:{proxy_403_port}"),
        );
        let proxy_opts = NetworkCheckOptions {
            step_timeout: Duration::from_secs(2),
            proxies: ProxyConfig::from_map(&p_map),
            twilio_ca_bundle: None,
            resolvers: Some(vec!["127.0.0.1".to_string()]),
        };
        let not_checked = check_host(
            &NetworkCheckTarget {
                host: "updates.example.com".to_string(),
                uses_proxy: true,
                ..plain_target.clone()
            },
            &proxy_opts,
        )
        .await;
        assert_eq!(not_checked.outcome, NetworkCheckOutcome::NotChecked);

        let proxied_tls_target = NetworkCheckTarget {
            service: NetworkCheckService::Ai,
            host: "api.openai.com".to_string(),
            port: 443,
            is_tls: true,
            uses_proxy: true,
        };
        let p403 = check_host(&proxied_tls_target, &proxy_opts).await;
        assert_eq!(p403.outcome, NetworkCheckOutcome::ProxyFailed);
        assert_eq!(p403.error.as_deref(), Some("HTTP/1.1 403 Forbidden"));

        // Proxy immediate EOF -> ECONNRESET; oversized response -> ERR_PROXY_ANSWER_TOO_LONG;
        // 200 Connection established followed by EOF -> TLS handshake failure.
        for (reply, expected_outcome, expected_err) in [
            (Vec::new(), NetworkCheckOutcome::ProxyFailed, "ECONNRESET"),
            (
                b"\r\n\r\n".to_vec(),
                NetworkCheckOutcome::ProxyFailed,
                "ERR_PROXY_TUNNEL",
            ),
            (
                vec![b'A'; MAX_PROXY_ANSWER_BYTES + 16],
                NetworkCheckOutcome::ProxyFailed,
                "ERR_PROXY_ANSWER_TOO_LONG",
            ),
            (
                b"HTTP/1.1 200 Connection established\r\n\r\n".to_vec(),
                NetworkCheckOutcome::TlsFailed,
                "ECONNRESET",
            ),
        ] {
            let port = spawn_proxy(reply).await?;
            let mut m = std::collections::BTreeMap::new();
            m.insert(
                "HTTPS_PROXY".to_string(),
                format!("http://127.0.0.1:{port}"),
            );
            let o = NetworkCheckOptions {
                step_timeout: Duration::from_secs(2),
                proxies: ProxyConfig::from_map(&m),
                ..NetworkCheckOptions::default()
            };
            let r = check_host(&proxied_tls_target, &o).await;
            assert_eq!(r.outcome, expected_outcome, "{r:?}");
            assert_eq!(r.error.as_deref(), Some(expected_err), "{r:?}");
        }

        // Unreachable proxy port -> ProxyFailed (ECONNREFUSED)
        let mut closed_proxy_map = std::collections::BTreeMap::new();
        closed_proxy_map.insert(
            "HTTPS_PROXY".to_string(),
            format!("http://127.0.0.1:{closed_port}"),
        );
        let closed_proxy_opts = NetworkCheckOptions {
            step_timeout: Duration::from_secs(1),
            proxies: ProxyConfig::from_map(&closed_proxy_map),
            ..NetworkCheckOptions::default()
        };
        let closed_proxy_res = check_host(&proxied_tls_target, &closed_proxy_opts).await;
        assert_eq!(closed_proxy_res.outcome, NetworkCheckOutcome::ProxyFailed);
        assert_eq!(closed_proxy_res.error.as_deref(), Some("ECONNREFUSED"));

        // Invalid target URL host -> ProxyFailed
        let invalid_host_res = check_host(
            &NetworkCheckTarget {
                host: "bad host".to_string(),
                ..proxied_tls_target.clone()
            },
            &closed_proxy_opts,
        )
        .await;
        assert_eq!(invalid_host_res.outcome, NetworkCheckOutcome::ProxyFailed);

        // 5. run() + NetworkCheckStore (cache read/save, in-memory fallback, coalescing concurrent run)
        let run_result = run(
            vec![NetworkCheckTarget {
                port: closed_port,
                ..plain_target.clone()
            }],
            &opts,
        )
        .await;
        assert_eq!(run_result.hosts.len(), 1);
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(32));
        let store = NetworkCheckStore::new(None)
            .with_key("test:network-check")
            .with_cache(cache);
        assert!(format!("{store:?}").contains("NetworkCheckStore"));
        assert!(store.read(Utc::now()).await.is_none());
        let r_clone = run_result.clone();
        let (a, b) = tokio::join!(
            store.run(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                r_clone
            }),
            store.run(async move { run_result })
        );
        assert_eq!(a.checked_at, b.checked_at);
        assert!(store.read(Utc::now()).await.is_some());
        Ok(())
    }
}
