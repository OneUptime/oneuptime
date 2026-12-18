//! What the proxy in front of OneUptime lets through (#12976, #15383): the Node
//! release's address check (`Server/Utils/Network/AddressCheck`), its pure half
//! (`Types/InstallationHealth/AddressCheck`) and its `AddressCheckStore` (what
//! the last check found, kept for a day).
//!
//! A reverse proxy, load balancer, CDN or ingress controller in front of
//! OneUptime can open the dashboard and still break whatever is not an
//! ordinary request: Nginx passes no Upgrade header unless told to, so live
//! updates never get a WebSocket; Nginx and ingress-nginx refuse a body over
//! 1 MB, so an attachment, a probe's screenshot or a telemetry batch fails
//! with HTTP 413; a proxy that speaks no HTTP/2 to its clients cannot carry
//! OTLP over gRPC.
//!
//! The check opens `HTTP_PROTOCOL://HOST` from the server the way a visitor
//! does, through whatever stands in front of OneUptime, with a proof only this
//! installation answers (the custom domains' readiness proof), step by step:
//!
//! 1. HOST's name resolves;
//! 2. `GET <address>/status-page-api/custom-domain-readiness/<proof>` reaches
//!    this OneUptime, which says the host name and scheme it arrived with, the
//!    addresses `X-Forwarded-For` held, and the proxies' headers - and the
//!    answer says whether HSTS is sent;
//! 3. a WebSocket request for live updates (`/realtime/`) is switched;
//! 4. a body of 5 MB, then of 50 MB, gets through to OneUptime, which counts it
//!    and keeps none ([`ADDRESS_CHECK_BODY_PATH`]);
//! 5. over HTTPS, an HTTP/2 gRPC call - the one every OTLP exporter makes,
//!    without a key - gets a gRPC answer.
//!
//! 3 to 5 run at once, and only once 2 reached this OneUptime with HOST's name,
//! or a name of the ingress's own: any other is routed as a custom domain, and
//! what failed there would be said of the wrong thing. Each request is a
//! connection of its own, made directly - never through the outbound proxy,
//! which visitors do not use - and takes whatever certificate it is shown: the
//! certificate check says what is wrong with that. Nothing fails the check: a
//! step that could not be made says why, and never counts as a failure. A HOST
//! of this server's own - localhost, a loopback address - is not asked at all.
//!
//! Run only when someone asks - `npm run doctor`, diagnose.sh, Admin > Health >
//! Network & domains - never on its own. What it found is kept in Valkey for
//! [`ADDRESS_CHECK_KEEP_FOR_MS`], so every App server's page shows the same
//! answer, and in this process too, for when Valkey cannot be reached.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, FutureExt, Shared};
use http::{header, HeaderMap, Method, Request, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Empty, Full, StreamBody};
use hyper::body::Frame;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_cache::CacheBackend;
use ou_http_kit::tls::{node_tls_config, CertificateCheck};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;

use crate::network_check::{io_code, lookup_code};

/// The host names OneUptime's ingress serves the whole application on besides
/// HOST (`server_name` in `Nginx/default.conf.template`): a request that names
/// one still reaches the dashboard, and any other name is served as a status
/// page's custom domain (`ADDRESS_CHECK_INGRESS_OWN_NAMES`).
pub const ADDRESS_CHECK_INGRESS_OWN_NAMES: [&str; 2] = ["localhost", "ingress"];

/// The bodies the request size step sends: the first, then the second only if
/// the first got through (`ADDRESS_CHECK_BODY_SIZES`).
pub const ADDRESS_CHECK_BODY_SIZES: [u64; 2] = [5 * 1000 * 1000, 50 * 1000 * 1000];

/// The most a refused body may be for the finding to be one to fix: what every
/// upload and batch needs. Over it, only the largest uploads fail
/// (`ADDRESS_CHECK_FIX_BODY_BYTES`).
pub const ADDRESS_CHECK_FIX_BODY_BYTES: u64 = 5 * 1000 * 1000;

/// Each request but the bodies waits this long at most (`ADDRESS_CHECK_STEP_TIMEOUT_MS`).
pub const ADDRESS_CHECK_STEP_TIMEOUT: Duration = Duration::from_secs(5);

/// The bodies, together, are sent within this long; a slower link is not
/// checked (`ADDRESS_CHECK_BODY_TIMEOUT_MS`).
pub const ADDRESS_CHECK_BODY_TIMEOUT: Duration = Duration::from_secs(15);

/// What the check found is kept, and shown, this long (`ADDRESS_CHECK_KEEP_FOR_MS`).
pub const ADDRESS_CHECK_KEEP_FOR_MS: i64 = 24 * 60 * 60 * 1000;

/// Live updates' path, asked as a browser asks for a WebSocket
/// (`ADDRESS_CHECK_WEBSOCKET_PATH`).
pub const ADDRESS_CHECK_WEBSOCKET_PATH: &str = "/realtime/?EIO=4&transport=websocket";

/// Where the bodies go: the readiness proof's own address under `/api`, which
/// OneUptime's ingress takes 50 MB on, so a refusal is the proxy's. Followed by
/// the proof (`ADDRESS_CHECK_BODY_PATH`).
pub const ADDRESS_CHECK_BODY_PATH: &str = "/api/status-page/custom-domain-readiness/";

/// Where the proof goes (`CustomDomainServerReadiness.PROOF_PATH`).
pub const ADDRESS_CHECK_PROOF_PATH: &str = "/status-page-api/custom-domain-readiness/";

/// A gRPC call any OTLP exporter makes: OneUptime answers it with a
/// `grpc-status` (`ADDRESS_CHECK_GRPC_PATH`).
pub const ADDRESS_CHECK_GRPC_PATH: &str =
    "/opentelemetry.proto.collector.trace.v1.TraceService/Export";

/// The request headers that say which proxy carried a request, beyond those
/// OneUptime's own ingress writes: the readiness proof's answer names those it
/// arrived with, never their values but Via's (`ADDRESS_CHECK_PROXY_HEADERS`).
pub const ADDRESS_CHECK_PROXY_HEADERS: [&str; 13] = [
    "cf-ray",
    "cf-connecting-ip",
    "x-amzn-trace-id",
    "x-cloud-trace-context",
    "via",
    "x-forwarded-server",
    "x-forwarded-port",
    "x-forwarded-host",
    "x-scheme",
    "x-forwarded-scheme",
    "x-original-forwarded-for",
    "x-envoy-external-address",
    "x-envoy-expected-rq-timeout-ms",
];

/// Where the last check is kept in Valkey: Node's `GlobalCache("address-check", "last")`.
pub const ADDRESS_CHECK_CACHE_KEY: &str = "address-check-last";

/// The most of an answer's body read: enough for an error page, or a small JSON.
const ANSWER_BODY_LIMIT: usize = 4 * 1024;

/// What the bodies are sent in: zeros, a piece at a time.
static BODY_CHUNK: [u8; 64 * 1024] = [0; 64 * 1024];

/// An empty gRPC message: no compression, length zero.
const EMPTY_GRPC_MESSAGE: [u8; 5] = [0, 0, 0, 0, 0];

/// What Node names a request that did not finish in time.
const TIMED_OUT: &str = "ETIMEDOUT";

/// The codes of a request that did not finish in time (`NODE_TIMEOUT_CODES`).
const TIMEOUT_CODES: [&str; 3] = ["ETIMEDOUT", "ESOCKETTIMEDOUT", "TIMEOUT"];

/// The proxies whose fix the findings say in their own terms (`AddressCheckProxy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddressCheckProxy {
    #[serde(rename = "nginx")]
    Nginx,
    #[serde(rename = "ingress-nginx")]
    IngressNginx,
    #[serde(rename = "traefik")]
    Traefik,
    #[serde(rename = "caddy")]
    Caddy,
    #[serde(rename = "apache")]
    Apache,
    #[serde(rename = "haproxy")]
    HaProxy,
    #[serde(rename = "envoy")]
    Envoy,
    #[serde(rename = "cloudflare")]
    Cloudflare,
    #[serde(rename = "aws-load-balancer")]
    AwsLoadBalancer,
    #[serde(rename = "google-load-balancer")]
    GoogleLoadBalancer,
}

impl AddressCheckProxy {
    /// Every proxy, in the order Node lists them.
    pub const ALL: [Self; 10] = [
        Self::Nginx,
        Self::IngressNginx,
        Self::Traefik,
        Self::Caddy,
        Self::Apache,
        Self::HaProxy,
        Self::Envoy,
        Self::Cloudflare,
        Self::AwsLoadBalancer,
        Self::GoogleLoadBalancer,
    ];

    /// As the answer writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nginx => "nginx",
            Self::IngressNginx => "ingress-nginx",
            Self::Traefik => "traefik",
            Self::Caddy => "caddy",
            Self::Apache => "apache",
            Self::HaProxy => "haproxy",
            Self::Envoy => "envoy",
            Self::Cloudflare => "cloudflare",
            Self::AwsLoadBalancer => "aws-load-balancer",
            Self::GoogleLoadBalancer => "google-load-balancer",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|proxy| proxy.as_str() == value)
    }
}

/// What the check tries, in the order it tries them (`AddressCheckStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddressCheckStep {
    #[serde(rename = "dns")]
    Dns,
    #[serde(rename = "reach")]
    Reach,
    #[serde(rename = "host")]
    Host,
    #[serde(rename = "forwarded-proto")]
    ForwardedProto,
    #[serde(rename = "websocket")]
    WebSocket,
    #[serde(rename = "request-size")]
    RequestSize,
    #[serde(rename = "grpc")]
    Grpc,
    #[serde(rename = "hsts")]
    Hsts,
}

impl AddressCheckStep {
    /// Every step, in the order the check makes them.
    pub const ALL: [Self; 8] = [
        Self::Dns,
        Self::Reach,
        Self::Host,
        Self::ForwardedProto,
        Self::WebSocket,
        Self::RequestSize,
        Self::Grpc,
        Self::Hsts,
    ];

    /// As the answer writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Reach => "reach",
            Self::Host => "host",
            Self::ForwardedProto => "forwarded-proto",
            Self::WebSocket => "websocket",
            Self::RequestSize => "request-size",
            Self::Grpc => "grpc",
            Self::Hsts => "hsts",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|step| step.as_str() == value)
    }
}

/// How a step came out (`AddressCheckOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddressCheckOutcome {
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "failed")]
    Failed,
    /// Worth knowing, nothing to fix: gRPC not passed on, no HSTS header.
    #[serde(rename = "info")]
    Info,
    /// Not tried, or no answer to judge by: never a failure.
    #[serde(rename = "not-checked")]
    NotChecked,
}

impl AddressCheckOutcome {
    const ALL: [Self; 4] = [Self::Ok, Self::Failed, Self::Info, Self::NotChecked];

    /// As the answer writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Info => "info",
            Self::NotChecked => "not-checked",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == value)
    }
}

/// Why a step came out as it did, beyond its outcome (`AddressCheckReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddressCheckReason {
    /// HOST is empty, localhost or a loopback address: nobody outside opens it.
    #[serde(rename = "loopback-host")]
    LoopbackHost,
    /// The address could not be opened from this server, or not as this OneUptime.
    #[serde(rename = "unreachable")]
    Unreachable,
    /// The request reached OneUptime as another host, so later requests may be
    /// routed elsewhere.
    #[serde(rename = "host-rewritten")]
    HostRewritten,
    #[serde(rename = "not-https")]
    NotHttps,
    /// Nothing answered within the step's time.
    #[serde(rename = "timed-out")]
    TimedOut,
    /// An error, such as a connection reset, before any answer.
    #[serde(rename = "no-answer")]
    NoAnswer,
    /// The WebSocket request reached OneUptime as a plain request: the proxy
    /// dropped its Upgrade and Connection headers (engine.io's 400, code 3).
    #[serde(rename = "upgrade-dropped")]
    UpgradeDropped,
    /// Something other than OneUptime answered the request: its status says what.
    #[serde(rename = "not-passed-on")]
    NotPassedOn,
    /// HTTP 413: a limit on request bodies.
    #[serde(rename = "too-large")]
    TooLarge,
    /// The connection was closed while the body was being sent.
    #[serde(rename = "closed-while-sending")]
    ClosedWhileSending,
    /// The address speaks no HTTP/2 over TLS (no "h2" in ALPN).
    #[serde(rename = "no-http2")]
    NoHttp2,
}

impl AddressCheckReason {
    const ALL: [Self; 11] = [
        Self::LoopbackHost,
        Self::Unreachable,
        Self::HostRewritten,
        Self::NotHttps,
        Self::TimedOut,
        Self::NoAnswer,
        Self::UpgradeDropped,
        Self::NotPassedOn,
        Self::TooLarge,
        Self::ClosedWhileSending,
        Self::NoHttp2,
    ];

    /// As the answer writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LoopbackHost => "loopback-host",
            Self::Unreachable => "unreachable",
            Self::HostRewritten => "host-rewritten",
            Self::NotHttps => "not-https",
            Self::TimedOut => "timed-out",
            Self::NoAnswer => "no-answer",
            Self::UpgradeDropped => "upgrade-dropped",
            Self::NotPassedOn => "not-passed-on",
            Self::TooLarge => "too-large",
            Self::ClosedWhileSending => "closed-while-sending",
            Self::NoHttp2 => "no-http2",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == value)
    }
}

/// What one request of the check got: an answer, or an error before one
/// (`AddressCheckAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressCheckAnswer {
    /// The HTTP status; 101 for a WebSocket upgrade. `None` when nothing answered.
    pub status: Option<u16>,
    /// The answer's headers, lower case: those [`get_proxy`] reads.
    pub headers: BTreeMap<String, String>,
    /// The first few kilobytes of the answer's body.
    pub body: String,
    /// What failed, as Node said it (`ECONNRESET`, `ETIMEDOUT`), when nothing answered.
    pub error: Option<String>,
    /// Over TLS, the protocol ALPN chose: `h2`, `http/1.1`.
    pub alpn: Option<String>,
}

impl AddressCheckAnswer {
    /// Nothing answered, for `error`.
    pub fn none(error: &str) -> Self {
        Self {
            error: Some(error.to_string()),
            ..Self::default()
        }
    }
}

/// One step's result (`AddressCheckStepResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressCheckStepResult {
    pub step: AddressCheckStep,
    pub outcome: AddressCheckOutcome,
    pub reason: Option<AddressCheckReason>,
    /// The HTTP status that answered, when one did.
    pub status: Option<u16>,
    /// What failed, as Node said it.
    pub error: Option<String>,
    /// The request size step: the body that was refused, or the largest that got through.
    pub bytes: Option<u64>,
    /// What was seen: the addresses HOST resolved to (dns), the host name the
    /// request reached OneUptime with (host), the Strict-Transport-Security
    /// header (hsts).
    pub value: Option<String>,
}

impl AddressCheckStepResult {
    /// A step's result, with nothing else said (`stepOf`).
    pub fn of(step: AddressCheckStep, outcome: AddressCheckOutcome) -> Self {
        Self {
            step,
            outcome,
            reason: None,
            status: None,
            error: None,
            bytes: None,
            value: None,
        }
    }

    /// A step that was not tried, and why (`notChecked`).
    pub fn not_checked(
        step: AddressCheckStep,
        reason: AddressCheckReason,
        error: Option<&str>,
    ) -> Self {
        Self {
            reason: Some(reason),
            error: error.filter(|error| !error.is_empty()).map(str::to_string),
            ..Self::of(step, AddressCheckOutcome::NotChecked)
        }
    }

    fn reason(mut self, reason: AddressCheckReason) -> Self {
        self.reason = Some(reason);
        self
    }

    fn status(mut self, status: Option<u16>) -> Self {
        self.status = status;
        self
    }

    fn error(mut self, error: Option<&str>) -> Self {
        self.error = error.filter(|error| !error.is_empty()).map(str::to_string);
        self
    }

    fn bytes(mut self, bytes: Option<u64>) -> Self {
        self.bytes = bytes;
        self
    }

    fn value(mut self, value: Option<String>) -> Self {
        self.value = value.filter(|value| !value.is_empty());
        self
    }
}

/// What a check found (`AddressCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressCheckResult {
    pub checked_at: String,
    /// `HTTP_PROTOCOL://HOST`: what was opened.
    pub address: String,
    /// The proxy in front, as its answers named it; `None` when none did.
    pub proxy: Option<AddressCheckProxy>,
    /// The Server header the address answered with.
    pub server: Option<String>,
    /// The proxy headers the request reached OneUptime with ([`ADDRESS_CHECK_PROXY_HEADERS`]).
    pub proxy_headers: Vec<String>,
    /// How many addresses X-Forwarded-For held when the request reached
    /// OneUptime: one is OneUptime's own ingress's, each further one a proxy's
    /// in front of it. `None` when it did not reach OneUptime.
    pub forwarded_for_count: Option<u64>,
    pub steps: Vec<AddressCheckStepResult>,
}

impl AddressCheckResult {
    /// One step's result, when the check made it (`getStep`).
    pub fn step(&self, step: AddressCheckStep) -> Option<&AddressCheckStepResult> {
        self.steps.iter().find(|entry| entry.step == step)
    }

    /// The steps not made yet, each not checked, for `reason` (`withTheRest`).
    fn with_the_rest(mut self, reason: AddressCheckReason) -> Self {
        for step in AddressCheckStep::ALL {
            if self.step(step).is_none() {
                self.steps
                    .push(AddressCheckStepResult::not_checked(step, reason, None));
            }
        }
        self
    }
}

/// What [`get_proxy`] reads: the answers' headers, and the proxy headers a
/// request arrived with (`AddressCheckProxySigns`).
#[derive(Debug, Clone, Default)]
pub struct AddressCheckProxySigns<'a> {
    /// The proof request's answer's headers, and the refused body's.
    pub answers: Vec<Option<&'a AddressCheckAnswer>>,
    pub proxy_headers: &'a [String],
    pub via: Option<&'a str>,
    pub forwarded_for_count: Option<u64>,
}

/// Why nothing answered: in time, or not at all (`reasonOfError`).
pub fn reason_of_error(error: Option<&str>) -> AddressCheckReason {
    let code = error.unwrap_or_default().to_uppercase();
    if TIMEOUT_CODES.contains(&code.as_str()) {
        AddressCheckReason::TimedOut
    } else {
        AddressCheckReason::NoAnswer
    }
}

/// How many addresses an X-Forwarded-For header holds: "a, b" is two. A header
/// that came more than once, as Node joins it, counts each (`countForwardedFor`).
pub fn count_forwarded_for(header: Option<&str>) -> u64 {
    let count = header
        .unwrap_or_default()
        .split(',')
        .filter(|entry| !entry.trim().is_empty())
        .count();
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// Whether `word` stands on its own in `text`, as `\bword\b` finds it.
fn has_word(text: &str, word: &str) -> bool {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    text.match_indices(word).any(|(at, found)| {
        let before = text.get(..at).and_then(|head| head.chars().next_back());
        let after = text
            .get(at + found.len()..)
            .and_then(|tail| tail.chars().next());
        !is_word(before) && !is_word(after)
    })
}

/// A server header of Nginx with its version: "nginx/1.24.0", "openresty/1.21".
fn is_nginx_with_version(server: &str) -> bool {
    ["nginx/", "openresty/"].iter().any(|prefix| {
        server
            .strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// engine.io's answer to a WebSocket request that came without its Upgrade
/// header: 400, `"code": 3` (`ENGINE_IO_BAD_REQUEST`).
fn is_engine_io_bad_request(body: &str) -> bool {
    body.match_indices("\"code\"").any(|(at, found)| {
        let rest = body.get(at + found.len()..).unwrap_or_default();
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix(':') else {
            return false;
        };
        let Some(rest) = rest.trim_start().strip_prefix('3') else {
            return false;
        };
        !rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The proxy in front of OneUptime, from what answered and what the request
/// arrived with; `None` when nothing names one, as when OneUptime's own ingress
/// answers: its Server header is a bare "nginx" (`server_tokens off`), and it
/// writes no header of its own beyond those every request carries (`getProxy`).
pub fn get_proxy(signs: &AddressCheckProxySigns<'_>) -> Option<AddressCheckProxy> {
    let headers: Vec<String> = signs
        .proxy_headers
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    let has_header = |name: &str| headers.iter().any(|header| header == name);
    let mut servers: Vec<String> = Vec::new();
    let mut bodies: Vec<String> = Vec::new();
    // Via, as the request arrived with it and as each answer came back with it.
    let mut vias: Vec<String> = vec![signs.via.unwrap_or_default().to_string()];
    for answer in signs.answers.iter().flatten() {
        let server = answer
            .headers
            .get("server")
            .map(|server| server.trim().to_lowercase())
            .unwrap_or_default();
        if !server.is_empty() {
            servers.push(server);
        }
        if answer.headers.contains_key("cf-ray") {
            servers.push("cloudflare".to_string());
        }
        vias.push(answer.headers.get("via").cloned().unwrap_or_default());
        bodies.push(answer.body.to_lowercase());
    }
    let via = vias.join(" ").to_lowercase();
    let has_server = |test: &dyn Fn(&str) -> bool| servers.iter().any(|server| test(server));

    if has_server(&|server| server.contains("cloudflare"))
        || has_header("cf-ray")
        || has_header("cf-connecting-ip")
    {
        return Some(AddressCheckProxy::Cloudflare);
    }
    if has_server(&|server| server.starts_with("awselb")) || has_header("x-amzn-trace-id") {
        return Some(AddressCheckProxy::AwsLoadBalancer);
    }
    if has_word(&via, "google")
        || has_server(&|server| server.starts_with("google frontend"))
        || has_header("x-cloud-trace-context")
    {
        return Some(AddressCheckProxy::GoogleLoadBalancer);
    }
    if has_header("x-scheme")
        || has_header("x-forwarded-scheme")
        || has_header("x-original-forwarded-for")
    {
        return Some(AddressCheckProxy::IngressNginx);
    }
    if has_server(&|server| server.starts_with("caddy")) {
        return Some(AddressCheckProxy::Caddy);
    }
    if has_server(&|server| server.starts_with("traefik")) {
        return Some(AddressCheckProxy::Traefik);
    }
    if has_server(&|server| server.starts_with("envoy"))
        || has_header("x-envoy-external-address")
        || has_header("x-envoy-expected-rq-timeout-ms")
    {
        return Some(AddressCheckProxy::Envoy);
    }
    if has_server(&|server| server.starts_with("apache")) {
        return Some(AddressCheckProxy::Apache);
    }
    // Traefik writes both, Apache's mod_proxy the first alone.
    if has_header("x-forwarded-server") {
        return Some(if has_header("x-forwarded-port") {
            AddressCheckProxy::Traefik
        } else {
            AddressCheckProxy::Apache
        });
    }
    if has_server(&|server| server.contains("haproxy")) {
        return Some(AddressCheckProxy::HaProxy);
    }
    // Nginx with its version, which OneUptime's ingress never sends, or a bare
    // "nginx" - in a header or an error page - when the request passed a proxy
    // before OneUptime's ingress: X-Forwarded-For held an address more than
    // the ingress's own.
    if has_server(&is_nginx_with_version) {
        return Some(AddressCheckProxy::Nginx);
    }
    let is_behind_another = signs.forwarded_for_count.unwrap_or(0) > 1;
    if is_behind_another
        && (has_server(&|server| server.starts_with("nginx") || server.starts_with("openresty"))
            || bodies
                .iter()
                .any(|body| body.contains("<center>nginx") || body.contains("<center>openresty")))
    {
        return Some(AddressCheckProxy::Nginx);
    }
    None
}

/// A WebSocket request for live updates: switched (101), or reached OneUptime
/// without its Upgrade header (engine.io's 400, code 3), or answered by
/// something else (`getWebSocketStep`).
pub fn web_socket_step(answer: &AddressCheckAnswer) -> AddressCheckStepResult {
    let Some(status) = answer.status else {
        return AddressCheckStepResult::not_checked(
            AddressCheckStep::WebSocket,
            reason_of_error(answer.error.as_deref()),
            answer.error.as_deref(),
        );
    };
    if status == 101 {
        return AddressCheckStepResult::of(AddressCheckStep::WebSocket, AddressCheckOutcome::Ok)
            .status(Some(101));
    }
    let reason = if status == 400 && is_engine_io_bad_request(&answer.body) {
        AddressCheckReason::UpgradeDropped
    } else {
        AddressCheckReason::NotPassedOn
    };
    AddressCheckStepResult::of(AddressCheckStep::WebSocket, AddressCheckOutcome::Failed)
        .reason(reason)
        .status(Some(status))
}

/// One body the request size step sent: its size, its answer, and how much of
/// it OneUptime said it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentBody {
    pub bytes: u64,
    pub answer: AddressCheckAnswer,
    pub read: Option<u64>,
}

/// The bodies, in the order sent: each that OneUptime read whole got through;
/// the first that did not says why - a 413, another answer, or the connection
/// closed while it was sent. A body that did not finish in time says nothing
/// of a limit (`getRequestSizeStep`).
pub fn request_size_step(sent: &[SentBody]) -> AddressCheckStepResult {
    let step =
        || AddressCheckStepResult::of(AddressCheckStep::RequestSize, AddressCheckOutcome::Failed);
    let mut largest: Option<u64> = None;
    for body in sent {
        if body.answer.status == Some(200) && body.read == Some(body.bytes) {
            largest = Some(body.bytes);
            continue;
        }
        if body.answer.status == Some(413) {
            return step()
                .reason(AddressCheckReason::TooLarge)
                .status(Some(413))
                .bytes(Some(body.bytes));
        }
        let Some(status) = body.answer.status else {
            let reason = reason_of_error(body.answer.error.as_deref());
            if reason == AddressCheckReason::TimedOut {
                return AddressCheckStepResult {
                    outcome: AddressCheckOutcome::NotChecked,
                    ..step()
                        .reason(reason)
                        .error(body.answer.error.as_deref())
                        .bytes(largest)
                };
            }
            return step()
                .reason(AddressCheckReason::ClosedWhileSending)
                .error(body.answer.error.as_deref())
                .bytes(Some(body.bytes));
        };
        return step()
            .reason(AddressCheckReason::NotPassedOn)
            .status(Some(status))
            .bytes(Some(body.bytes));
    }
    match largest {
        Some(bytes) => {
            AddressCheckStepResult::of(AddressCheckStep::RequestSize, AddressCheckOutcome::Ok)
                .bytes(Some(bytes))
        }
        None => AddressCheckStepResult::of(
            AddressCheckStep::RequestSize,
            AddressCheckOutcome::NotChecked,
        )
        .reason(AddressCheckReason::NoAnswer),
    }
}

/// A gRPC call over HTTPS: OneUptime answers every call with a `grpc-status`,
/// a refusal of the missing key included. Speaking no HTTP/2, or answering
/// without a `grpc-status`, the address carries no OTLP over gRPC: worth
/// knowing, for whoever sends it there (`getGrpcStep`).
pub fn grpc_step(answer: &AddressCheckAnswer) -> AddressCheckStepResult {
    if let Some(alpn) = answer.alpn.as_deref().filter(|alpn| *alpn != "h2") {
        return AddressCheckStepResult::of(AddressCheckStep::Grpc, AddressCheckOutcome::Info)
            .reason(AddressCheckReason::NoHttp2)
            .value(Some(alpn.to_string()));
    }
    let Some(status) = answer.status else {
        return AddressCheckStepResult::not_checked(
            AddressCheckStep::Grpc,
            reason_of_error(answer.error.as_deref()),
            answer.error.as_deref(),
        );
    };
    if answer.headers.contains_key("grpc-status") {
        return AddressCheckStepResult::of(AddressCheckStep::Grpc, AddressCheckOutcome::Ok)
            .status(Some(status));
    }
    AddressCheckStepResult::of(AddressCheckStep::Grpc, AddressCheckOutcome::Info)
        .reason(AddressCheckReason::NotPassedOn)
        .status(Some(status))
}

/// Found within the last [`ADDRESS_CHECK_KEEP_FOR_MS`]: still shown (`isFresh`).
pub fn is_fresh(result: &AddressCheckResult, now: DateTime<Utc>) -> bool {
    let Ok(checked_at) = DateTime::parse_from_rfc3339(&result.checked_at) else {
        return false;
    };
    let checked_at = checked_at.timestamp_millis();
    let now = now.timestamp_millis();
    now - checked_at < ADDRESS_CHECK_KEEP_FOR_MS && checked_at <= now + 60 * 1000
}

/// A trimmed text of at most `limit` characters, or `None` (`readText`).
fn read_text(value: Option<&Value>, limit: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(limit).collect())
}

/// A whole count, rounded, or `None` (`readCount`).
fn read_count(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    (number.is_finite() && number >= 0.0).then(|| number.round() as u64)
}

/// A stored or answered result, read back; `None` when it is not one (`parse`).
pub fn parse(value: &Value) -> Option<AddressCheckResult> {
    let object = value.as_object()?;
    let checked_at = read_text(object.get("checkedAt"), 64)?;
    DateTime::parse_from_rfc3339(&checked_at).ok()?;
    let address = read_text(object.get("address"), 300)?;
    if !(address.starts_with("http://") || address.starts_with("https://")) {
        return None;
    }
    let mut steps: Vec<AddressCheckStepResult> = Vec::new();
    for row in object
        .get("steps")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let Some(row) = row.as_object() else {
            continue;
        };
        let (Some(step), Some(outcome)) = (
            row.get("step")
                .and_then(Value::as_str)
                .and_then(AddressCheckStep::parse),
            row.get("outcome")
                .and_then(Value::as_str)
                .and_then(AddressCheckOutcome::parse),
        ) else {
            continue;
        };
        let status = read_count(row.get("status"))
            .filter(|status| (100..=599).contains(status))
            .and_then(|status| u16::try_from(status).ok());
        steps.push(AddressCheckStepResult {
            step,
            outcome,
            reason: row
                .get("reason")
                .and_then(Value::as_str)
                .and_then(AddressCheckReason::parse),
            status,
            error: read_text(row.get("error"), 120),
            bytes: read_count(row.get("bytes")),
            value: read_text(row.get("value"), 300),
        });
    }
    steps.truncate(AddressCheckStep::ALL.len());
    Some(AddressCheckResult {
        checked_at,
        address,
        proxy: object
            .get("proxy")
            .and_then(Value::as_str)
            .and_then(AddressCheckProxy::parse),
        server: read_text(object.get("server"), 120),
        proxy_headers: object
            .get("proxyHeaders")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|name| name.as_str().unwrap_or_default().to_lowercase())
            .filter(|name| ADDRESS_CHECK_PROXY_HEADERS.contains(&name.as_str()))
            .collect(),
        forwarded_for_count: read_count(object.get("forwardedForCount")),
        steps,
    })
}

// ---------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------

/// Makes a proof only this installation answers (`CustomDomainServerReadiness.createProof`).
pub type CreateProof = Arc<dyn Fn(DateTime<Utc>) -> String + Send + Sync>;

/// How the check is made (`AddressCheckOptions`).
#[derive(Clone)]
pub struct AddressCheckOptions {
    /// `HTTP_PROTOCOL` is https.
    pub is_https: bool,
    /// HOST: a name or an address, and a port when it is not the scheme's.
    pub host: String,
    pub create_proof: CreateProof,
    /// Ask a loopback HOST too: for tests, which serve it themselves.
    pub allow_loopback: bool,
    pub step_timeout: Duration,
    pub body_timeout: Duration,
    pub body_sizes: Vec<u64>,
}

impl std::fmt::Debug for AddressCheckOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressCheckOptions")
            .field("is_https", &self.is_https)
            .field("host", &self.host)
            .field("allow_loopback", &self.allow_loopback)
            .field("step_timeout", &self.step_timeout)
            .field("body_timeout", &self.body_timeout)
            .field("body_sizes", &self.body_sizes)
            .finish_non_exhaustive()
    }
}

impl AddressCheckOptions {
    /// The check of `HTTP_PROTOCOL://HOST` as this server is set up, with the
    /// proofs `create_proof` makes (`defaultOptions`).
    pub fn new(is_https: bool, host: &str, create_proof: CreateProof) -> Self {
        Self {
            is_https,
            host: host.to_string(),
            create_proof,
            allow_loopback: false,
            step_timeout: ADDRESS_CHECK_STEP_TIMEOUT,
            body_timeout: ADDRESS_CHECK_BODY_TIMEOUT,
            body_sizes: ADDRESS_CHECK_BODY_SIZES.to_vec(),
        }
    }
}

/// HOST as the check opens it (`AddressCheckTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressCheckTarget {
    /// `HTTP_PROTOCOL://HOST`.
    pub address: String,
    /// HOST as a request names it: with its port, when it has one.
    pub authority: String,
    /// The name or address alone, without brackets.
    pub hostname: String,
    pub port: u16,
    pub is_https: bool,
}

/// A host with an IPv6 address's brackets taken off, when what is inside them
/// is one (`HostAddressUtil.stripBrackets`).
fn strip_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    match trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
    {
        Some(inner) if inner.parse::<std::net::Ipv6Addr>().is_ok() => inner,
        _ => trimmed,
    }
}

/// A host without its port (`HostAddressUtil.stripPort`): a bracketed address
/// keeps its brackets, a bare IPv6 address is left whole.
fn strip_port(host: &str) -> &str {
    let value = host.trim();
    if value.starts_with('[') {
        if let Some(closing) = value.find(']') {
            return value.get(..=closing).unwrap_or(value);
        }
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => value.get(..first).unwrap_or(value),
        _ => value,
    }
}

/// HOST as the check opens it; `None` for a HOST that is no address (`targetOf`).
pub fn target_of(is_https: bool, host: &str) -> Option<AddressCheckTarget> {
    let host = host.trim().to_lowercase();
    let bare = strip_port(&host);
    let hostname = strip_brackets(bare).trim();
    if hostname.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    let rest = host.get(bare.len()..).unwrap_or_default();
    let port = match rest.strip_prefix(':') {
        Some(digits)
            if !digits.is_empty()
                && digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            digits.parse::<u32>().ok()?
        }
        _ => {
            if is_https {
                443
            } else {
                80
            }
        }
    };
    let port = u16::try_from(port).ok().filter(|port| *port >= 1)?;
    Some(AddressCheckTarget {
        address: format!("{}://{host}", if is_https { "https" } else { "http" }),
        authority: host.clone(),
        hostname: hostname.to_string(),
        port,
        is_https,
    })
}

/// A HOST of this server's own: nobody outside opens it (`isLoopbackName`).
fn is_loopback_name(hostname: &str) -> bool {
    let name = hostname.to_lowercase();
    if name == "localhost"
        || name.ends_with(".localhost")
        || name == "0.0.0.0"
        || name == "::"
        || name == "::1"
    {
        return true;
    }
    name.parse::<std::net::Ipv4Addr>().is_ok() && name.starts_with("127.")
}

/// A host name as two are compared: lower case, without brackets or a final
/// dot (`comparableHostname`).
fn comparable_hostname(hostname: Option<&str>) -> String {
    let lowered = hostname.unwrap_or_default().trim().to_lowercase();
    let text = strip_brackets(&lowered);
    text.strip_suffix('.').unwrap_or(text).to_string()
}

/// What the readiness proof's answer says of how the request arrived (`ArrivedAs`).
#[derive(Debug, Clone, Default)]
struct ArrivedAs {
    host: Option<String>,
    is_https: Option<bool>,
    forwarded_for: Option<u64>,
    proxy_headers: Vec<String>,
    via: Option<String>,
}

/// What the readiness proof's answer says of how the request arrived; `None`
/// when it was not this OneUptime's (`arrivedAs`).
fn arrived_as(answer: &AddressCheckAnswer, proof: &str) -> Option<ArrivedAs> {
    if answer.status != Some(200) {
        return None;
    }
    let json: Value = serde_json::from_str(&answer.body).ok()?;
    if json.get("proof").and_then(Value::as_str) != Some(proof) {
        return None;
    }
    let request = json.get("request").filter(|request| request.is_object());
    let field = |name: &str| request.and_then(|request| request.get(name));
    Some(ArrivedAs {
        host: field("host").and_then(Value::as_str).map(str::to_string),
        is_https: field("isHttps").and_then(Value::as_bool),
        forwarded_for: field("forwardedFor")
            .and_then(Value::as_f64)
            .filter(|count| count.is_finite() && *count >= 0.0)
            .map(|count| count as u64),
        proxy_headers: field("proxyHeaders")
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        via: field("via").and_then(Value::as_str).map(str::to_string),
    })
}

/// The check: never fails; a step that could not be made says why (`run`).
pub async fn run(options: &AddressCheckOptions) -> AddressCheckResult {
    let target = target_of(options.is_https, &options.host);
    let result = AddressCheckResult {
        checked_at: crate::health_history::iso(Utc::now()),
        address: target.as_ref().map_or_else(
            || {
                format!(
                    "{}://{}",
                    if options.is_https { "https" } else { "http" },
                    options.host.trim()
                )
            },
            |target| target.address.clone(),
        ),
        proxy: None,
        server: None,
        proxy_headers: Vec::new(),
        forwarded_for_count: None,
        steps: Vec::new(),
    };
    let Some(target) =
        target.filter(|target| !is_loopback_name(&target.hostname) || options.allow_loopback)
    else {
        return result.with_the_rest(AddressCheckReason::LoopbackHost);
    };
    run_steps(result, &target, options).await
}

async fn run_steps(
    mut result: AddressCheckResult,
    target: &AddressCheckTarget,
    options: &AddressCheckOptions,
) -> AddressCheckResult {
    // 1. The name.
    let resolved = resolve(&target.hostname, target.port, options.step_timeout).await;
    let resolves = resolved.outcome == AddressCheckOutcome::Ok;
    result.steps.push(resolved);
    if !resolves {
        return result.with_the_rest(AddressCheckReason::Unreachable);
    }

    // 2. This OneUptime, and how the request reached it.
    let proof = (options.create_proof)(Utc::now());
    let reach = send(
        target,
        Ask {
            method: Method::GET,
            path: format!("{ADDRESS_CHECK_PROOF_PATH}{proof}"),
            timeout: options.step_timeout,
            headers: Vec::new(),
            body_bytes: None,
        },
    )
    .await;
    let arrived = arrived_as(&reach, &proof);
    result.server = reach.headers.get("server").cloned();
    let Some(arrived) = arrived else {
        result.steps.push(match reach.status {
            None => AddressCheckStepResult::not_checked(
                AddressCheckStep::Reach,
                reason_of_error(reach.error.as_deref()),
                reach.error.as_deref(),
            ),
            Some(status) => {
                AddressCheckStepResult::of(AddressCheckStep::Reach, AddressCheckOutcome::Failed)
                    .reason(AddressCheckReason::NotPassedOn)
                    .status(Some(status))
            }
        });
        result.proxy = get_proxy(&AddressCheckProxySigns {
            answers: vec![Some(&reach)],
            ..AddressCheckProxySigns::default()
        });
        return result.with_the_rest(AddressCheckReason::Unreachable);
    };
    result.steps.push(
        AddressCheckStepResult::of(AddressCheckStep::Reach, AddressCheckOutcome::Ok)
            .status(reach.status),
    );
    result.forwarded_for_count = arrived.forwarded_for;
    result.proxy_headers = arrived.proxy_headers.clone();

    let seen = comparable_hostname(arrived.host.as_deref());
    let is_host_right = seen == comparable_hostname(Some(&target.hostname));
    result.steps.push(
        AddressCheckStepResult::of(
            AddressCheckStep::Host,
            if is_host_right {
                AddressCheckOutcome::Ok
            } else {
                AddressCheckOutcome::Failed
            },
        )
        .value(Some(seen.clone())),
    );
    result.steps.push(if !target.is_https {
        AddressCheckStepResult::not_checked(
            AddressCheckStep::ForwardedProto,
            AddressCheckReason::NotHttps,
            None,
        )
    } else {
        match arrived.is_https {
            None => AddressCheckStepResult::not_checked(
                AddressCheckStep::ForwardedProto,
                AddressCheckReason::NoAnswer,
                None,
            ),
            Some(is_https) => AddressCheckStepResult::of(
                AddressCheckStep::ForwardedProto,
                if is_https {
                    AddressCheckOutcome::Ok
                } else {
                    AddressCheckOutcome::Failed
                },
            ),
        }
    });

    // Routed as a custom domain: what fails there would be said of the wrong thing.
    if !is_host_right && !ADDRESS_CHECK_INGRESS_OWN_NAMES.contains(&seen.as_str()) {
        result.proxy = get_proxy(&AddressCheckProxySigns {
            answers: vec![Some(&reach)],
            proxy_headers: &arrived.proxy_headers,
            via: arrived.via.as_deref(),
            forwarded_for_count: arrived.forwarded_for,
        });
        add_hsts(&mut result, target, &reach);
        return result.with_the_rest(AddressCheckReason::HostRewritten);
    }

    // 3 to 5, at once.
    let (web_socket, bodies, grpc) = tokio::join!(
        ask_web_socket(target, options.step_timeout),
        send_bodies(target, &proof, options),
        async {
            if target.is_https {
                Some(ask_grpc(target, options.step_timeout).await)
            } else {
                None
            }
        }
    );
    result.steps.push(web_socket_step(&web_socket));
    result.steps.push(request_size_step(&bodies));
    result.steps.push(match &grpc {
        Some(grpc) => grpc_step(grpc),
        None => AddressCheckStepResult::not_checked(
            AddressCheckStep::Grpc,
            AddressCheckReason::NotHttps,
            None,
        ),
    });
    add_hsts(&mut result, target, &reach);

    // The proxy, by every answer that may name it: a refusal's error page above all.
    let refused = bodies
        .iter()
        .find(|body| body.answer.status.is_some_and(|status| status != 200))
        .map(|body| &body.answer);
    let web_socket_refusal =
        (web_socket.status.is_some_and(|status| status != 101)).then_some(&web_socket);
    result.proxy = get_proxy(&AddressCheckProxySigns {
        answers: vec![Some(&reach), refused, web_socket_refusal],
        proxy_headers: &arrived.proxy_headers,
        via: arrived.via.as_deref(),
        forwarded_for_count: arrived.forwarded_for,
    });
    result
}

/// Whether HSTS is sent over HTTPS: worth knowing, never a failure (`addHsts`).
fn add_hsts(
    result: &mut AddressCheckResult,
    target: &AddressCheckTarget,
    reach: &AddressCheckAnswer,
) {
    if !target.is_https {
        result.steps.push(AddressCheckStepResult::not_checked(
            AddressCheckStep::Hsts,
            AddressCheckReason::NotHttps,
            None,
        ));
        return;
    }
    let hsts = reach.headers.get("strict-transport-security");
    result.steps.push(
        AddressCheckStepResult::of(
            AddressCheckStep::Hsts,
            if hsts.is_some() {
                AddressCheckOutcome::Ok
            } else {
                AddressCheckOutcome::Info
            },
        )
        .value(hsts.map(|hsts| hsts.chars().take(200).collect())),
    );
}

/// The name's addresses, as this server's resolver gives them (`resolve`).
async fn resolve(hostname: &str, port: u16, limit: Duration) -> AddressCheckStepResult {
    if hostname.parse::<IpAddr>().is_ok() {
        return AddressCheckStepResult::of(AddressCheckStep::Dns, AddressCheckOutcome::Ok)
            .value(Some(hostname.to_string()));
    }
    match tokio::time::timeout(limit, tokio::net::lookup_host((hostname, port))).await {
        Err(_) => AddressCheckStepResult::not_checked(
            AddressCheckStep::Dns,
            AddressCheckReason::TimedOut,
            Some(TIMED_OUT),
        ),
        Ok(Ok(addresses)) => {
            let mut found: Vec<String> = Vec::new();
            for address in addresses {
                let address = address.ip().to_string();
                if !found.contains(&address) {
                    found.push(address);
                }
            }
            AddressCheckStepResult::of(
                AddressCheckStep::Dns,
                if found.is_empty() {
                    AddressCheckOutcome::Failed
                } else {
                    AddressCheckOutcome::Ok
                },
            )
            .value(Some(
                found.into_iter().take(4).collect::<Vec<_>>().join(", "),
            ))
        }
        Ok(Err(err)) => {
            let code = lookup_code(&err);
            // A name that does not exist is wrong; a resolver that did not answer says nothing.
            if ["ENOTFOUND", "ENODATA", "EAI_NONAME"].contains(&code.as_str()) {
                AddressCheckStepResult::of(AddressCheckStep::Dns, AddressCheckOutcome::Failed)
                    .error(Some(&code))
            } else {
                AddressCheckStepResult::not_checked(
                    AddressCheckStep::Dns,
                    reason_of_error(Some(&code)),
                    Some(&code),
                )
            }
        }
    }
}

/// A connection the check speaks on: a TCP socket, or TLS on one.
trait Connection: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Connection for T {}

/// The connection's TLS: whatever certificate it is shown, its name sent when
/// it is one (`rejectUnauthorized: false`, `servername`), asking for `alpn`.
async fn open(
    target: &AddressCheckTarget,
    alpn: &[&[u8]],
) -> Result<(Box<dyn Connection>, Option<String>), String> {
    let stream = TcpStream::connect((target.hostname.as_str(), target.port))
        .await
        .map_err(|err| io_code(&err))?;
    let _ = stream.set_nodelay(true);
    if !target.is_https {
        return Ok((Box::new(stream), None));
    }
    let mut config = node_tls_config(CertificateCheck::Skipped).map_err(|_| "ERROR".to_string())?;
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    let name = match target.hostname.parse::<IpAddr>() {
        Ok(address) => ServerName::IpAddress(address.into()),
        Err(_) => ServerName::try_from(target.hostname.clone())
            .map_err(|_| "ERR_INVALID_ARG_VALUE".to_string())?,
    };
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|err| tls_code(&err))?;
    let negotiated = tls
        .get_ref()
        .1
        .alpn_protocol()
        .map(|protocol| String::from_utf8_lossy(protocol).into_owned());
    Ok((Box::new(tls), negotiated))
}

/// A TLS handshake's failure, as Node names it: `EPROTO` for what TLS refused.
fn tls_code(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::Other => "EPROTO".to_string(),
        _ => io_code(error),
    }
}

/// A hyper failure, as Node names it: the I/O error under it, when there is one.
fn hyper_code(error: &hyper::Error) -> String {
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io_code(io);
        }
        source = cause.source();
    }
    if error.is_timeout() {
        TIMED_OUT.to_string()
    } else {
        // The connection closed before the answer came.
        "ECONNRESET".to_string()
    }
}

/// An answer's headers, lower case, a header given more than once joined with
/// `, ` (`headersOf`).
fn headers_of(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut result: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        result
            .entry(name.as_str().to_lowercase())
            .and_modify(|joined| {
                joined.push_str(", ");
                joined.push_str(&value);
            })
            .or_insert(value);
    }
    result
}

/// One request the check makes.
struct Ask {
    method: Method,
    path: String,
    timeout: Duration,
    headers: Vec<(&'static str, String)>,
    /// A body of this many zeros.
    body_bytes: Option<u64>,
}

type AskBody = UnsyncBoxBody<Bytes, std::io::Error>;

/// What an HTTP/1.1 request offers in ALPN.
const ALPN_HTTP1: &[&[u8]] = &[b"http/1.1"];

/// What the gRPC call offers in ALPN: HTTP/2 first.
const ALPN_H2: &[&[u8]] = &[b"h2", b"http/1.1"];

/// `bytes` zeros, a piece at a time.
fn zeros(bytes: u64) -> AskBody {
    let chunk = u64::try_from(BODY_CHUNK.len()).unwrap_or(u64::MAX);
    let pieces = futures::stream::unfold(bytes, move |left| async move {
        if left == 0 {
            return None;
        }
        let piece = left.min(chunk);
        let length = usize::try_from(piece).unwrap_or(BODY_CHUNK.len());
        let data = Bytes::from_static(BODY_CHUNK.get(..length).unwrap_or(&BODY_CHUNK[..]));
        Some((Ok::<_, std::io::Error>(Frame::data(data)), left - piece))
    });
    StreamBody::new(pieces).boxed_unsync()
}

/// One request on a connection of its own, its answer's first few kilobytes
/// read. With a body, `body_bytes` of zeros are sent; an answer that comes
/// before they are all sent - a 413 - is the answer, whatever happens to the
/// connection after (`send`).
async fn send(target: &AddressCheckTarget, ask: Ask) -> AddressCheckAnswer {
    let limit = ask.timeout;
    tokio::time::timeout(limit, send_within(target, ask))
        .await
        .unwrap_or_else(|_| AddressCheckAnswer::none(TIMED_OUT))
}

async fn send_within(target: &AddressCheckTarget, ask: Ask) -> AddressCheckAnswer {
    let (connection, _) = match open(target, ALPN_HTTP1).await {
        Ok(opened) => opened,
        Err(code) => return AddressCheckAnswer::none(&code),
    };
    let (mut sender, conn) = match hyper::client::conn::http1::Builder::new()
        .handshake::<_, AskBody>(TokioIo::new(connection))
        .await
    {
        Ok(handshake) => handshake,
        Err(err) => return AddressCheckAnswer::none(&hyper_code(&err)),
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    let mut request = Request::builder()
        .method(ask.method)
        .uri(ask.path)
        .header(header::HOST, target.authority.as_str())
        .header(header::USER_AGENT, "OneUptime-Address-Check");
    for (name, value) in &ask.headers {
        request = request.header(*name, value.as_str());
    }
    let body = match ask.body_bytes {
        Some(bytes) => {
            request = request
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CONTENT_LENGTH, bytes.to_string());
            zeros(bytes)
        }
        None => Empty::<Bytes>::new()
            .map_err(|never: std::convert::Infallible| -> std::io::Error { match never {} })
            .boxed_unsync(),
    };
    let Ok(request) = request.body(body) else {
        return AddressCheckAnswer::none("ERR_INVALID_ARG_VALUE");
    };
    let response = match sender.send_request(request).await {
        Ok(response) => response,
        Err(err) => return AddressCheckAnswer::none(&hyper_code(&err)),
    };
    let status = response.status().as_u16();
    let headers = headers_of(response.headers());
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return AddressCheckAnswer {
            status: Some(status),
            headers,
            ..AddressCheckAnswer::default()
        };
    }
    let mut body = response.into_body();
    let mut read: Vec<u8> = Vec::new();
    // The answer as far as it came, for a connection that breaks after it began.
    while read.len() < ANSWER_BODY_LIMIT {
        match body.frame().await {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    read.extend_from_slice(data);
                }
            }
            Some(Err(_)) | None => break,
        }
    }
    let text: String = String::from_utf8_lossy(&read)
        .chars()
        .take(ANSWER_BODY_LIMIT)
        .collect();
    AddressCheckAnswer {
        status: Some(status),
        headers,
        body: text,
        ..AddressCheckAnswer::default()
    }
}

/// A WebSocket request for live updates, as a browser's (`askWebSocket`).
async fn ask_web_socket(target: &AddressCheckTarget, limit: Duration) -> AddressCheckAnswer {
    let key: [u8; 16] = rand_key();
    send(
        target,
        Ask {
            method: Method::GET,
            path: ADDRESS_CHECK_WEBSOCKET_PATH.to_string(),
            timeout: limit,
            headers: vec![
                ("connection", "Upgrade".to_string()),
                ("upgrade", "websocket".to_string()),
                ("sec-websocket-version", "13".to_string()),
                ("sec-websocket-key", STANDARD.encode(key)),
            ],
            body_bytes: None,
        },
    )
    .await
}

/// 16 random bytes for a WebSocket's key.
fn rand_key() -> [u8; 16] {
    *uuid::Uuid::new_v4().as_bytes()
}

/// The bodies, the larger only once the smaller got through, all within the
/// body timeout: a slower link is not checked, rather than taken for a limit
/// (`sendBodies`).
async fn send_bodies(
    target: &AddressCheckTarget,
    proof: &str,
    options: &AddressCheckOptions,
) -> Vec<SentBody> {
    let mut sent: Vec<SentBody> = Vec::new();
    let deadline = Instant::now() + options.body_timeout;
    for bytes in options.body_sizes.iter().copied() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            sent.push(SentBody {
                bytes,
                answer: AddressCheckAnswer::none(TIMED_OUT),
                read: None,
            });
            break;
        }
        let answer = send(
            target,
            Ask {
                method: Method::POST,
                path: format!("{ADDRESS_CHECK_BODY_PATH}{proof}"),
                timeout: left,
                headers: Vec::new(),
                body_bytes: Some(bytes),
            },
        )
        .await;
        let read = (answer.status == Some(200))
            .then(|| serde_json::from_str::<Value>(&answer.body).ok())
            .flatten()
            .and_then(|json| json.get("received").and_then(Value::as_u64));
        let got_through = answer.status == Some(200) && read == Some(bytes);
        sent.push(SentBody {
            bytes,
            answer,
            read,
        });
        if !got_through {
            break;
        }
    }
    sent
}

/// An OTLP gRPC call over HTTPS: TLS with ALPN first, so a proxy that speaks no
/// HTTP/2 is told apart from one that does not pass gRPC on (`askGrpc`).
async fn ask_grpc(target: &AddressCheckTarget, limit: Duration) -> AddressCheckAnswer {
    tokio::time::timeout(limit, ask_grpc_within(target))
        .await
        .unwrap_or_else(|_| AddressCheckAnswer::none(TIMED_OUT))
}

async fn ask_grpc_within(target: &AddressCheckTarget) -> AddressCheckAnswer {
    let (connection, negotiated) = match open(target, ALPN_H2).await {
        Ok(opened) => opened,
        Err(code) => return AddressCheckAnswer::none(&code),
    };
    let alpn = negotiated
        .filter(|alpn| !alpn.is_empty())
        .unwrap_or_else(|| "http/1.1".to_string());
    if alpn != "h2" {
        return AddressCheckAnswer {
            alpn: Some(alpn),
            ..AddressCheckAnswer::default()
        };
    }
    let failed = |code: &str| AddressCheckAnswer {
        alpn: Some("h2".to_string()),
        ..AddressCheckAnswer::none(code)
    };
    let (mut sender, conn) = match hyper::client::conn::http2::Builder::new(TokioExecutor::new())
        .handshake::<_, Full<Bytes>>(TokioIo::new(connection))
        .await
    {
        Ok(handshake) => handshake,
        Err(err) => return failed(&hyper_code(&err)),
    };
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let Ok(request) = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "https://{}{ADDRESS_CHECK_GRPC_PATH}",
            target.authority
        ))
        .header(header::CONTENT_TYPE, "application/grpc")
        .header(header::TE, "trailers")
        .body(Full::new(Bytes::from_static(&EMPTY_GRPC_MESSAGE)))
    else {
        return failed("ERR_INVALID_ARG_VALUE");
    };
    let response = match sender.send_request(request).await {
        Ok(response) => response,
        Err(err) => return failed(&hyper_code(&err)),
    };
    let status = response.status().as_u16();
    let mut headers = headers_of(response.headers());
    let mut body = response.into_body();
    loop {
        match body.frame().await {
            Some(Ok(frame)) => {
                if let Some(trailers) = frame.trailers_ref() {
                    headers.extend(headers_of(trailers));
                }
            }
            // Read and dropped: the answer's status is all that counts.
            Some(Err(_)) | None => break,
        }
    }
    AddressCheckAnswer {
        status: Some(status),
        headers,
        alpn: Some(alpn),
        ..AddressCheckAnswer::default()
    }
}

// ---------------------------------------------------------------------------
// What the last check found, kept for a day
// ---------------------------------------------------------------------------

/// What the last check found, kept for a day (`AddressCheckStore`): in Valkey,
/// so every App server reads the same answer, and in this process too. Two
/// requests for a check at once in one process share the one run: it sends
/// 55 MB through the proxy.
#[derive(Clone, Default)]
pub struct AddressCheckStore {
    cache: Option<Arc<dyn CacheBackend>>,
    key: String,
    kept: Arc<Mutex<Option<AddressCheckResult>>>,
    running: Arc<Mutex<Option<Shared<BoxFuture<'static, AddressCheckResult>>>>>,
}

impl std::fmt::Debug for AddressCheckStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressCheckStore")
            .field("has_cache", &self.cache.is_some())
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl AddressCheckStore {
    /// The answer kept in `cache` under the Node release's key, and in this process.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            cache,
            key: ADDRESS_CHECK_CACHE_KEY.to_string(),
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

    /// What the last check found, while it is fresh: Valkey's answer, else this
    /// process's own; `None` when there is none. Never runs a check (`read`).
    pub async fn read(&self, now: DateTime<Utc>) -> Option<AddressCheckResult> {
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
                    tracing::debug!("Could not read the last address check from Valkey: {err}")
                }
            }
        }
        self.kept
            .lock()
            .clone()
            .filter(|result| is_fresh(result, now))
    }

    /// Keeps what a check found. Never fails (`save`).
    pub async fn save(&self, result: &AddressCheckResult) {
        *self.kept.lock() = Some(result.clone());
        let Some(cache) = &self.cache else {
            return;
        };
        let Ok(stored) = serde_json::to_string(result) else {
            return;
        };
        let keep_for = Duration::from_millis(u64::try_from(ADDRESS_CHECK_KEEP_FOR_MS).unwrap_or(0));
        if let Err(err) = cache.set(&self.key, stored, keep_for).await {
            tracing::debug!("Could not keep the address check in Valkey: {err}");
        }
    }

    /// Runs `check` and keeps what it found; a run already under way in this
    /// process is joined, not started again (`run`).
    pub async fn run(
        &self,
        check: impl std::future::Future<Output = AddressCheckResult> + Send + 'static,
    ) -> AddressCheckResult {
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
mod tests;
