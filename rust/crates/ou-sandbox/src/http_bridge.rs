//! SSRF-guarded, DNS-pinned, budget-bounded HTTP bridge (`axios` host backend)
//! matching `VMHttpBridge.ts` and ADR-004 invariants.

use crate::error::SandboxError;
use crate::js::eval::parse_int;
use crate::js::value::JsValue;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, BodyBudget,
    CertificateCheck, PinnedRequest, PinnedRequestError, RetryConfig, SsrfPolicy, TlsOptions,
    TrustRoots,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// Maximum cumulative HTTP request bytes per sandbox execution (`10 MiB`).
pub const MAX_HTTP_REQUEST_BYTES: usize = 10 * 1024 * 1024;
/// Maximum cumulative HTTP response bytes per sandbox execution (`10 MiB`).
pub const MAX_HTTP_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// Maximum JSON config size per HTTP call (`256 KiB`).
pub const MAX_HTTP_CONFIG_BYTES: usize = 256 * 1024;
/// Maximum URL byte length per HTTP call (`16 KiB`).
pub const MAX_HTTP_URL_BYTES: usize = 16 * 1024;
/// Maximum concurrent in-flight HTTP calls per sandbox execution.
pub const MAX_PENDING_HTTP_REQUESTS: usize = 100;
/// The largest body VMHttpBridge hands the isolate: what fits, as base64, in
/// its 10 MiB envelope beside 64 KiB of status, headers and config.
pub const MAX_SERIALIZED_RESPONSE_BYTES: usize = (MAX_HTTP_RESPONSE_BYTES - 64 * 1024) * 3 / 4;

/// Node's words for a body over the request's limit (HTTPResponseBodyReader).
const RESPONSE_TOO_LARGE: &str = "Remote response exceeded the allowed size.";
/// Node's words for any response once the run's response budget is spent.
const RESPONSES_TOO_LARGE: &str = "Remote response exceeded the allowed cumulative size.";
/// VMHttpBridge's words for a body over [`MAX_SERIALIZED_RESPONSE_BYTES`].
const RESPONSE_TOO_LARGE_TO_SERIALIZE: &str =
    "Remote response exceeded the allowed serialized size.";
/// Node's words for a body the connection ended in the middle of.
const RESPONSE_ABORTED: &str = "aborted";

/// Config keys that represent JS callback hooks or unsafe socket steering options
/// and must never cross the host boundary.
const FORBIDDEN_CONFIG_KEYS: &[&str] = &[
    "adapter",
    "transformRequest",
    "transformResponse",
    "validateStatus",
    "paramsSerializer",
    "onUploadProgress",
    "onDownloadProgress",
    "socketPath",
    "httpAgent",
    "transport",
    "lookup",
    "proxy",
    "cancelToken",
];

/// Serializable TLS options extracted from a script's `new https.Agent({...})`,
/// matching the 12 TLS keys `VMHttpBridge.ts` forwards to Node's `https.Agent`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTlsOptions {
    /// Custom root CA PEM bundle(s) (`ca`).
    #[serde(default)]
    pub ca: Option<Vec<String>>,
    /// Client certificate chain PEM(s) (`cert`).
    #[serde(default)]
    pub cert: Vec<String>,
    /// Client private key PEM(s) (`key`).
    #[serde(default)]
    pub key: Vec<String>,
    /// Optional PKCS#12 (`pfx`) bytes.
    #[serde(default)]
    pub pfx: Option<Vec<u8>>,
    /// Optional passphrase for encrypted key / `pfx`.
    #[serde(default)]
    pub passphrase: Option<String>,
    /// OpenSSL / IANA cipher suite list (`ciphers`).
    #[serde(default)]
    pub ciphers: Option<String>,
    /// Minimum TLS protocol version (`minVersion`).
    #[serde(default)]
    pub min_version: Option<String>,
    /// Maximum TLS protocol version (`maxVersion`).
    #[serde(default)]
    pub max_version: Option<String>,
    /// Legacy OpenSSL protocol method (`secureProtocol`).
    #[serde(default)]
    pub secure_protocol: Option<String>,
    /// OpenSSL `honorCipherOrder` flag.
    #[serde(default)]
    pub honor_cipher_order: Option<bool>,
    /// Custom ALPN protocols (`ALPNProtocols`).
    #[serde(default)]
    pub alpn_protocols: Vec<Vec<u8>>,
    /// Custom SNI server name (`servername`).
    #[serde(default)]
    pub servername: Option<String>,
}

impl AgentTlsOptions {
    /// Converts these sandbox agent options into [`ou_http_kit::TlsOptions`].
    pub fn into_tls_options(self) -> TlsOptions {
        TlsOptions {
            ca_pems: self.ca,
            cert_pems: self.cert,
            key_pems: self.key,
            pfx: self.pfx,
            passphrase: self.passphrase,
            ciphers: self.ciphers,
            min_version: self.min_version,
            max_version: self.max_version,
            secure_protocol: self.secure_protocol,
            honor_cipher_order: self.honor_cipher_order,
            alpn_protocols: self.alpn_protocols,
            servername: self.servername,
        }
    }
}

/// Validated outbound HTTP request sent across the sandbox `HttpBridge` trait.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpBridgeRequest {
    /// Uppercase HTTP verb (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`).
    pub method: String,
    /// Effective absolute `http://` or `https://` URL.
    pub url: String,
    /// Request headers.
    pub headers: BTreeMap<String, String>,
    /// Optional serialized request body bytes.
    pub body: Option<Vec<u8>>,
    /// Per-request timeout in milliseconds (clamped to remaining script budget).
    pub timeout_ms: u64,
    /// Maximum remaining response bytes allowed for this call.
    pub max_response_bytes: usize,
    /// Optional TLS verification flag from `httpsAgent` (`true` by default).
    pub reject_unauthorized: bool,
    /// Optional TLS configuration extracted from `httpsAgent` (`ca`, `cert`,
    /// `key`, `pfx`, `passphrase`, `ciphers`, `minVersion`, `maxVersion`,
    /// `secureProtocol`, `honorCipherOrder`, `ALPNProtocols`, `servername`).
    #[serde(default)]
    pub tls_options: AgentTlsOptions,
}

/// Bounded HTTP response returned to sandboxed code, as it came: the script's
/// axios merges its headers and decodes its body as the request asks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpBridgeResponse {
    /// HTTP status code.
    pub status: u16,
    /// HTTP status reason phrase.
    pub status_text: String,
    /// The header lines, a repeated header once per line: lowercase names,
    /// and values read as Latin-1, as Node's http module reads them.
    pub headers: Vec<(String, String)>,
    /// The body's bytes, counted against the execution's cumulative
    /// response budget.
    pub body: Vec<u8>,
    /// Set when the body could not be read in full; `body` is then empty.
    #[serde(default)]
    pub body_failure: Option<BodyFailure>,
}

/// Why a response's body could not be handed over. Node's VMHttpBridge then
/// sends the response's status and headers with an empty body and the
/// error, and VMRunner's shim rejects with an AxiosError holding that
/// response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BodyFailure {
    /// The connection ended before the body did, `received` bytes into it.
    Aborted {
        /// The bytes of the body read before it ended.
        received: usize,
    },
    /// A compressed response body failed decompression (e.g. bad gzip header).
    DecodeFailed {
        /// The decoded bytes read before decoding failed.
        received: usize,
        /// Node's message for the failure (e.g. `"incorrect header check"`).
        message: String,
    },
    /// The body is over the request's `max_response_bytes`.
    TooLarge {
        /// The bytes of it read before reading stopped: none when its
        /// `Content-Length` said it was over.
        received: usize,
    },
    /// The run's other answers had left too little of its budget for the body, or nothing.
    BudgetSpent {
        /// The bytes of it read before.
        received: usize,
    },
}

impl BodyFailure {
    /// The bytes of the body read before it failed.
    pub fn received(&self) -> usize {
        match self {
            Self::Aborted { received }
            | Self::DecodeFailed { received, .. }
            | Self::TooLarge { received }
            | Self::BudgetSpent { received } => *received,
        }
    }
}

/// An answer to one of a run's requests.
#[derive(Debug)]
pub struct HttpBridgeAnswer {
    /// The answer.
    pub response: HttpBridgeResponse,
    /// Whether its body was taken from the run's budget while it was read.
    pub is_counted: bool,
}

/// Host-side HTTP transport trait backing `axios` inside `ou-sandbox`.
#[async_trait]
pub trait HttpBridge: Send + Sync + Debug {
    /// Executes a validated HTTP request under the host's SSRF and network policy.
    async fn execute(&self, request: HttpBridgeRequest)
        -> Result<HttpBridgeResponse, SandboxError>;

    /// [`HttpBridge::execute`] for one of a run's requests, whose answers hold no more than
    /// `budget` together. A bridge that reads the answers itself takes each piece of a body from
    /// it as the piece arrives; any other, as here, leaves the counting to its caller.
    async fn execute_within(
        &self,
        request: HttpBridgeRequest,
        _budget: &BodyBudget,
    ) -> Result<HttpBridgeAnswer, SandboxError> {
        let response = self.execute(request).await?;
        Ok(HttpBridgeAnswer {
            response,
            is_counted: false,
        })
    }

    /// Whether this bridge makes its requests from this process, on sockets of its own, as the
    /// default `PinnedHttpBridge` does: the script's runtime then has an I/O driver. A bridge
    /// that hands each request to another process says not, and the script then runs where a
    /// process may open no socket (a global Runner's JavaScript step, under its no-network
    /// filter): an I/O driver opens a socket pair as it starts.
    fn opens_sockets(&self) -> bool {
        true
    }

    /// Whether outbound HTTP (`axios`, `http`, `https`) is exposed to the script.
    /// When `false`, the `axios`, `http`, and `https` globals are omitted from the
    /// sandbox root environment and any request attempt is refused.
    fn is_enabled(&self) -> bool {
        true
    }
}

/// [`HttpBridge`] implementation that completely disables outbound HTTP requests,
/// hides the `axios`/`http`/`https` sandbox globals, and omits Tokio's socket I/O
/// driver on the interpreter thread.
#[derive(Debug, Default, Clone, Copy)]
pub struct DisabledHttpBridge;

#[async_trait]
impl HttpBridge for DisabledHttpBridge {
    async fn execute(
        &self,
        _request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        Err(SandboxError::HttpError(
            "HTTP requests are disabled in this sandbox.".to_string(),
        ))
    }

    fn opens_sockets(&self) -> bool {
        false
    }

    fn is_enabled(&self) -> bool {
        false
    }
}

/// DNS lookup abstraction for `PinnedHttpBridge` so unit tests can inject deterministic IPs.
#[async_trait]
pub trait DnsLookup: Send + Sync + Debug {
    /// Resolves `host` to its IP addresses.
    async fn lookup(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, SandboxError>;
}

/// Default system DNS lookup using Tokio's async resolver.
#[derive(Debug, Default, Clone, Copy)]
pub struct TokioDnsLookup;

#[async_trait]
impl DnsLookup for TokioDnsLookup {
    async fn lookup(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        // An address in the name is answered without asking DNS.
        let addrs = tokio::net::lookup_host((host, port)).await.map_err(|e| {
            SandboxError::HttpError(format!("DNS resolution failed for {host}: {e}"))
        })?;
        Ok(addrs.map(|sa| sa.ip()).collect())
    }
}

/// Default production `HttpBridge` backed by `ou-http-kit::send_pinned_request_direct`:
/// validates SSRF policy, pins resolved IPs, blocks redirects, and caps response bytes.
#[derive(Debug, Clone)]
pub struct PinnedHttpBridge {
    policy: SsrfPolicy,
    dns: Arc<dyn DnsLookup>,
    private_network_hint: String,
    trust_roots: TrustRoots,
}

impl PinnedHttpBridge {
    /// Creates a new SSRF-guarded DNS-pinned bridge using `policy` and system DNS.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self::with_dns(policy, Arc::new(TokioDnsLookup))
    }

    /// Creates a bridge with a custom `DnsLookup` (useful for deterministic testing).
    pub fn with_dns(policy: SsrfPolicy, dns: Arc<dyn DnsLookup>) -> Self {
        Self {
            policy,
            dns,
            private_network_hint: String::new(),
            trust_roots: TrustRoots::of_process(),
        }
    }

    /// The certificates an HTTPS server's must chain to (this process's, see
    /// [`TrustRoots::of_process`], unless given others).
    pub fn with_trust_roots(mut self, roots: TrustRoots) -> Self {
        self.trust_roots = roots;
        self
    }

    /// The sentence a refusal of a private network address ends with, saying
    /// what can reach one (VMRunner's `privateNetworkHint`; it starts with a
    /// space).
    pub fn with_private_network_hint(mut self, hint: impl Into<String>) -> Self {
        self.private_network_hint = hint.into();
        self
    }

    /// Refuses `host` and what it resolves to as VMHttpBridge's guard does
    /// (`SSRFProtection`, its target labelled "Request URL"): an address in
    /// the URL, or a name that is always local, is refused in full; a refusal
    /// DNS decided says only "could not be reached" when the policy keeps
    /// DNS answers out of errors. Returns the addresses to pin.
    async fn checked_target(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        let host_allowlisted = self.policy.allowlist.iter().any(|e| e.matches_host(host));
        let literal = host.parse::<IpAddr>().ok();
        if !host_allowlisted {
            let tier = match literal {
                _ if is_forbidden_hostname(host) => AddressTier::Forbidden,
                Some(ip) => self.tier_of(ip),
                None if is_private_hostname(host) => AddressTier::Private,
                None => AddressTier::Public,
            };
            if let Some(refusal) = self.refusal(tier, "points to") {
                return Err(SandboxError::HttpError(refusal));
            }
        }
        if let Some(ip) = literal {
            return Ok(vec![ip]);
        }
        let resolved = match self.dns.lookup(host, port).await {
            Ok(resolved) if !resolved.is_empty() => resolved,
            _ => {
                return Err(self.refused_by_dns(
                    "Request URL hostname could not be resolved via DNS.".to_string(),
                ))
            }
        };
        if !host_allowlisted {
            let refused = resolved
                .iter()
                .find_map(|ip| self.refusal(self.tier_of(*ip), "resolves to"));
            if let Some(refusal) = refused {
                return Err(self.refused_by_dns(refusal));
            }
        }
        Ok(resolved)
    }

    /// The tier of `ip`, which an allowlisted address is not refused by.
    fn tier_of(&self, ip: IpAddr) -> AddressTier {
        if self.policy.allowlist.iter().any(|e| e.matches_ip(ip)) {
            AddressTier::Public
        } else {
            classify_ip(ip)
        }
    }

    /// Why the target is refused, if its address's `tier` is: the URL
    /// `points to` it, or `resolves to` it.
    fn refusal(&self, tier: AddressTier, verb: &str) -> Option<String> {
        match tier {
            AddressTier::Public => None,
            AddressTier::Private if self.policy.allow_private_networks => None,
            AddressTier::Private => Some(format!(
                "Request URL {verb} a private network address and is not allowed.{}",
                self.private_network_hint
            )),
            AddressTier::Forbidden => Some(format!(
                "Request URL {verb} a private, loopback, or link-local address and is not allowed."
            )),
        }
    }

    /// A refusal DNS decided: in full, or the one sentence that tells a name
    /// that does not exist from one that is internal no better than not.
    fn refused_by_dns(&self, detail: String) -> SandboxError {
        if self.policy.opaque_errors {
            SandboxError::HttpError("Request URL could not be reached.".to_string())
        } else {
            SandboxError::HttpError(detail)
        }
    }
}

#[async_trait]
impl HttpBridge for PinnedHttpBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let unshared = BodyBudget::new(usize::MAX);
        let answer = self.execute_within(request, &unshared).await?;
        Ok(answer.response)
    }

    async fn execute_within(
        &self,
        request: HttpBridgeRequest,
        budget: &BodyBudget,
    ) -> Result<HttpBridgeAnswer, SandboxError> {
        // The URL in VMRunner's words, then its target, as VMHttpBridge
        // checks them before axios sends anything; then the method, as
        // Node's http module checks it.
        let (_, parsed) = resolve_request_target("get", Some(&request.url), None)?;
        // A URL `resolve_request_target` takes has a host.
        let host = parsed
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = parsed.port_or_known_default().unwrap_or(80);
        let resolved_ips = self.checked_target(host, port).await?;
        let method = Method::from_bytes(request.method.as_bytes()).map_err(|_| {
            SandboxError::HttpError(format!(
                "Method must be a valid HTTP token [\"{}\"]",
                request.method
            ))
        })?;

        let mut headers = HeaderMap::new();
        for (k, v) in &request.headers {
            let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| {
                SandboxError::HttpError(format!("Invalid character in header name [\"{k}\"]"))
            })?;
            let val = HeaderValue::from_str(v).map_err(|_| {
                SandboxError::HttpError(format!("Invalid character in header content [\"{k}\"]"))
            })?;
            headers.insert(name, val);
        }
        if !headers.contains_key(http::header::ACCEPT) {
            headers.insert(
                http::header::ACCEPT,
                HeaderValue::from_static("application/json, text/plain, */*"),
            );
        }
        if !headers.contains_key(http::header::USER_AGENT) {
            headers.insert(
                http::header::USER_AGENT,
                HeaderValue::from_static("axios/1.20.0"),
            );
        }

        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(0),
            max_delay: Duration::from_millis(0),
            request_timeout: Duration::from_millis(request.timeout_ms.max(1)),
            max_response_bytes: request.max_response_bytes,
        };
        // `rejectUnauthorized: false` turns the certificate check off for this
        // request only.
        let certificate_check = match request.reject_unauthorized {
            true => CertificateCheck::Required,
            false => CertificateCheck::Skipped,
        };
        let pinned = PinnedRequest {
            method,
            url: &request.url,
            resolved_ips,
            headers,
            body: request.body.map(Bytes::from),
            certificate_check,
            tls_options: request.tls_options.into_tls_options(),
        };

        // Never through a proxy, as VMHttpBridge's own agents never are: a proxy
        // would look the name up again, past the addresses checked above (#13957).
        let sent = pinned
            .send_direct_trusting(&self.policy, &retry, &self.trust_roots, Some(budget))
            .await;
        let (status, headers, body, failure) = match sent {
            Ok(response) => {
                let body = Vec::from(response.body);
                (response.status, response.headers, body, None)
            }
            Err(PinnedRequestError::Aborted {
                status,
                headers,
                received,
                ..
            }) => {
                let failure = BodyFailure::Aborted { received };
                (status, headers, Vec::new(), Some(failure))
            }
            Err(PinnedRequestError::DecodeFailed {
                status,
                headers,
                received,
                message,
                ..
            }) => {
                let failure = BodyFailure::DecodeFailed { received, message };
                (status, headers, Vec::new(), Some(failure))
            }
            Err(PinnedRequestError::TooLarge {
                status,
                headers,
                received,
                ..
            }) => {
                let failure = BodyFailure::TooLarge { received };
                (status, headers, Vec::new(), Some(failure))
            }
            Err(PinnedRequestError::BudgetSpent {
                status,
                headers,
                received,
            }) => {
                let failure = BodyFailure::BudgetSpent { received };
                (status, headers, Vec::new(), Some(failure))
            }
            // No response: a plain Error in Node's words.
            Err(error) => return Err(SandboxError::HttpError(error.to_string())),
        };
        Ok(HttpBridgeAnswer {
            response: bridge_response(status, &headers, body, failure),
            is_counted: true,
        })
    }
}

/// A response as the bridge hands it over: its status with the reason phrase
/// Node gives it, and its header lines read as Latin-1.
fn bridge_response(
    status: http::StatusCode,
    headers: &HeaderMap,
    body: Vec<u8>,
    body_failure: Option<BodyFailure>,
) -> HttpBridgeResponse {
    let headers = headers
        .iter()
        .map(|(name, value)| {
            let latin1 = value.as_bytes().iter().map(|&byte| char::from(byte));
            (name.as_str().to_string(), latin1.collect())
        })
        .collect();
    HttpBridgeResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        headers,
        body,
        body_failure,
    }
}

/// Resolves the effective absolute `http://` or `https://` URL for an `axios` call,
/// matching `VMHttpBridge.resolveEffectiveRequestUrl` semantics.
pub fn resolve_effective_request_url(
    method: &str,
    positional_url: Option<&str>,
    config: Option<&Map<String, Value>>,
) -> Result<String, SandboxError> {
    resolve_request_target(method, positional_url, config).map(|(url, _)| url)
}

/// The URL an `axios` call asks for, as given and as parsed: refused, as
/// `VMHttpBridge` and then `SSRFProtection` refuse it, unless it is an
/// absolute http or https URL with a host that parses.
pub(crate) fn resolve_request_target(
    method: &str,
    positional_url: Option<&str>,
    config: Option<&Map<String, Value>>,
) -> Result<(String, Url), SandboxError> {
    let base_url = config.and_then(|c| c.get("baseURL"));
    let requested_url = if method.eq_ignore_ascii_case("request") {
        config.and_then(|c| c.get("url")).and_then(Value::as_str)
    } else {
        positional_url
    };
    let allow_absolute = config
        .and_then(|c| c.get("allowAbsoluteUrls"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let is_axios_abs = requested_url.is_some_and(is_axios_absolute_url);

    let effective = if let Some(base_val) = base_url.filter(|v| !v.is_null()) {
        if !is_axios_abs || !allow_absolute {
            let base = base_val.as_str().ok_or_else(|| {
                SandboxError::HttpError(
                    "Request URL must be an absolute http or https URL.".to_string(),
                )
            })?;
            match requested_url {
                Some(rel) if !rel.is_empty() => {
                    // `baseUrl.replace(/\/?\/$/, "")`: one or two slashes.
                    let b = base.strip_suffix('/').unwrap_or(base);
                    let b = b.strip_suffix('/').unwrap_or(b);
                    let r = rel.trim_start_matches('/');
                    format!("{b}/{r}")
                }
                _ => base.to_string(),
            }
        } else {
            requested_url.unwrap_or("").to_string()
        }
    } else {
        requested_url.unwrap_or("").to_string()
    };

    let lower = effective.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(SandboxError::HttpError(
            "Request URL must be an absolute http or https URL.".to_string(),
        ));
    }

    // SSRFProtection's checks: an authority OneUptime's URL parser takes, a
    // host, then a URL that parses.
    let not_valid = || {
        SandboxError::HttpError(
            "Request URL is not a valid URL. Use the full address, such as https://example.com."
                .to_string(),
        )
    };
    let authority = effective[effective.find("//").map_or(0, |at| at + 2)..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() {
        return Err(SandboxError::HttpError(
            "Request URL must include a host.".to_string(),
        ));
    }
    if !authority_is_valid(authority) {
        return Err(not_valid());
    }
    let parsed = Url::parse(&effective).map_err(|_| not_valid())?;
    Ok((effective, parsed))
}

/// Whether OneUptime's URL parser (`Hostname.isValid`) takes `authority`, an
/// optional `userinfo@`, then a host and an optional port: a bracketed or
/// bare IPv6 address, or names of letters, digits, `_` and inner `-`, each
/// at most 63 long.
fn authority_is_valid(authority: &str) -> bool {
    let authority = authority.trim();
    if authority.encode_utf16().count() > 512 {
        return false;
    }
    let host_and_port = match authority.rfind('@') {
        Some(at) => {
            let user_info = &authority[..at];
            if user_info
                .chars()
                .any(|c| matches!(c, '@' | '/' | '?' | '#' | '[' | ']') || c.is_whitespace())
            {
                return false;
            }
            &authority[at + 1..]
        }
        None => authority,
    };
    if let Some(bracketed) = host_and_port.strip_prefix('[') {
        let Some((address, port)) = bracketed.split_once(']') else {
            return false;
        };
        let port_is_valid = port.is_empty() || port.strip_prefix(':').is_some_and(is_port);
        return port_is_valid
            && address
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
            && address.parse::<Ipv6Addr>().is_ok();
    }
    if host_and_port.matches(':').count() > 1 {
        return host_and_port.parse::<Ipv6Addr>().is_ok();
    }
    let (host, port) = host_and_port
        .split_once(':')
        .map_or((host_and_port, None), |(host, port)| (host, Some(port)));
    if port.is_some_and(|port| !is_port(port)) {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            let bytes = label.as_bytes();
            (1..=63).contains(&bytes.len())
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// One to five digits, as OneUptime's URL parser takes a port.
fn is_port(port: &str) -> bool {
    (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
}

fn is_axios_absolute_url(url: &str) -> bool {
    if url.starts_with("//") {
        return true;
    }
    if let Some(colon_pos) = url.find("://") {
        let scheme = &url[..colon_pos];
        let mut chars = scheme.chars();
        if let Some(first) = chars.next() {
            return first.is_ascii_alphabetic()
                && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        }
    }
    false
}

/// Validates and sanitizes an `axios` config JSON object, as `VMHttpBridge`
/// takes one: it strips the keys that would hook or steer the request,
/// extracts headers, params, timeout and TLS agent options, and reads
/// `validateStatus` and the byte limits.
///
/// A script cannot hand a function across (the caller refuses one before
/// this), so a callback key holds plain JSON here. `VMHttpBridge` passes such
/// values to axios, where the shim's own reading of the response makes them
/// no-ops; they are dropped. `maxRedirects` is whatever the script asks, but
/// `VMHttpBridge` forces it to 0 and so does the transport here: a redirect
/// is a response like any other, which `validateStatus` decides.
pub fn validate_and_strip_config(
    raw: Option<&Map<String, Value>>,
) -> Result<SanitizedAxiosConfig, SandboxError> {
    let mut sanitized = SanitizedAxiosConfig {
        headers: BTreeMap::new(),
        query_params: Vec::new(),
        timeout_ms: None,
        timeout_text: String::new(),
        reject_unauthorized: true,
        tls_options: AgentTlsOptions::default(),
        accepts_every_status: false,
        max_content_length: MAX_HTTP_RESPONSE_BYTES,
        max_body_length: MAX_HTTP_REQUEST_BYTES,
        response_type: None,
        response_encoding: None,
        forced_json_parsing: true,
        silent_json_parsing: true,
        clean_config: Map::new(),
    };
    let Some(map) = raw else {
        return Ok(sanitized);
    };

    for (key, val) in map {
        if FORBIDDEN_CONFIG_KEYS.contains(&key.as_str()) {
            continue;
        }
        sanitized.clean_config.insert(key.clone(), val.clone());
    }

    // axios accepts every status when `validateStatus` is falsy. A truthy
    // value that is no function is called all the same: V8's TypeError.
    match map.get("validateStatus") {
        None => {}
        Some(value) if !json_is_truthy(value) => sanitized.accepts_every_status = true,
        Some(_) => {
            return Err(SandboxError::RuntimeError(
                "TypeError: validateStatus is not a function".to_string(),
            ));
        }
    }
    sanitized.max_content_length =
        effective_byte_limit(map.get("maxContentLength"), MAX_HTTP_RESPONSE_BYTES);
    sanitized.max_body_length =
        effective_byte_limit(map.get("maxBodyLength"), MAX_HTTP_REQUEST_BYTES);
    let text_of = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_string);
    sanitized.response_type = text_of("responseType");
    sanitized.response_encoding = text_of("responseEncoding");
    if let Some(transitional) = map.get("transitional").and_then(Value::as_object) {
        let flag = |key: &str| transitional.get(key).and_then(Value::as_bool);
        sanitized.forced_json_parsing = flag("forcedJSONParsing").unwrap_or(true);
        sanitized.silent_json_parsing = flag("silentJSONParsing").unwrap_or(true);
    }

    if let Some(hdrs) = map.get("headers").and_then(Value::as_object) {
        for (k, v) in hdrs {
            if let Some(s) = value_to_header_string(v) {
                HeaderName::from_bytes(k.as_bytes()).map_err(|_| {
                    SandboxError::HttpError(format!("Invalid character in header name [\"{k}\"]"))
                })?;
                HeaderValue::from_str(&s).map_err(|_| {
                    SandboxError::HttpError(format!(
                        "Invalid character in header content [\"{k}\"]"
                    ))
                })?;
                sanitized.headers.insert(k.to_ascii_lowercase(), s);
            }
        }
    }

    // Axios `auth: { username, password }` -> Basic Authorization header unless caller set one.
    if let Some(auth_obj) = map.get("auth").and_then(Value::as_object) {
        if !sanitized.headers.contains_key("authorization") {
            let username = auth_obj
                .get("username")
                .and_then(value_to_header_string)
                .unwrap_or_default();
            let password = auth_obj
                .get("password")
                .and_then(value_to_header_string)
                .unwrap_or_default();
            let encoded = BASE64_STANDARD.encode(format!("{username}:{password}"));
            sanitized
                .headers
                .insert("authorization".to_owned(), format!("Basic {encoded}"));
        }
    }

    // Axios default headers (applied unless the caller supplied them).
    sanitized
        .headers
        .entry("accept".to_owned())
        .or_insert_with(|| "application/json, text/plain, */*".to_owned());
    sanitized
        .headers
        .entry("user-agent".to_owned())
        .or_insert_with(|| "axios/1.20.0".to_owned());

    if let Some(params) = map.get("params").and_then(Value::as_object) {
        for (k, v) in params {
            flatten_query_param(k, v, &mut sanitized.query_params);
        }
    }

    // axios reads a truthy `timeout` as `parseInt` of its text: one that is
    // no number fails there, a negative one fails Node's `setTimeout`, and 0
    // sets none.
    if let Some(given) = map.get("timeout").filter(|given| json_is_truthy(given)) {
        let text = JsValue::from_json(&given.into()).to_js_string();
        let ms = parse_int(&text, Some(&JsValue::Number(10.0)));
        if ms.is_nan() {
            return Err(SandboxError::HttpError(
                "error trying to parse `config.timeout` to int".to_string(),
            ));
        }
        if ms < 0.0 {
            return Err(SandboxError::HttpError(format!(
                "The value of \"msecs\" is out of range. It must be a non-negative finite number. Received {}",
                node_received(ms)
            )));
        }
        if ms > 0.0 {
            sanitized.timeout_ms = Some(ms as u64);
            sanitized.timeout_text = text;
        }
    }

    // As VMHttpBridge reads it: only an agent `https.Agent` made says how TLS
    // is configured, keeping only the 13 TLS keys and discarding network/socket
    // steering keys (`host`, `port`, `path`, `lookup`, `createConnection`, etc.).
    let agent_options = map
        .get("httpsAgent")
        .filter(|agent| agent.get("__agentType") == Some(&json!("__https_agent__")))
        .and_then(|agent| agent.get("options"));
    sanitized.reject_unauthorized =
        agent_options.and_then(|options| options.get("rejectUnauthorized")) != Some(&json!(false));
    if let Some(opts) = agent_options.and_then(Value::as_object) {
        sanitized.tls_options = extract_agent_tls_options(opts);
    }

    Ok(sanitized)
}

/// Extracts the 12 non-`rejectUnauthorized` TLS options from `httpsAgent.options`.
fn extract_agent_tls_options(opts: &Map<String, Value>) -> AgentTlsOptions {
    let string_opt = |key: &str| opts.get(key).and_then(Value::as_str).map(str::to_string);
    AgentTlsOptions {
        ca: opts.get("ca").and_then(extract_pem_list),
        cert: opts
            .get("cert")
            .and_then(extract_pem_list)
            .unwrap_or_default(),
        key: opts
            .get("key")
            .and_then(extract_pem_list)
            .unwrap_or_default(),
        pfx: opts.get("pfx").and_then(extract_byte_payload),
        passphrase: string_opt("passphrase"),
        ciphers: string_opt("ciphers"),
        min_version: string_opt("minVersion"),
        max_version: string_opt("maxVersion"),
        secure_protocol: string_opt("secureProtocol"),
        honor_cipher_order: opts.get("honorCipherOrder").and_then(Value::as_bool),
        alpn_protocols: opts
            .get("ALPNProtocols")
            .map(extract_alpn_protocols)
            .unwrap_or_default(),
        servername: string_opt("servername"),
    }
}

/// Extracts PEM string(s) from a string, Buffer-like object, byte array, or array
/// of strings/buffers. Returns `None` for `null` or empty array (matching Node's
/// `createSecureContext` semantics where omitted/empty-array `ca` keeps defaults).
fn extract_pem_list(val: &Value) -> Option<Vec<String>> {
    match val {
        Value::Null => None,
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(arr) => {
            if arr.is_empty() {
                return None;
            }
            if let Some(bytes) = try_as_byte_vec(arr) {
                return Some(vec![String::from_utf8_lossy(&bytes).into_owned()]);
            }
            let items: Vec<String> = arr.iter().filter_map(extract_single_pem).collect();
            (!items.is_empty()).then_some(items)
        }
        Value::Object(_) => extract_single_pem(val).map(|s| vec![s]),
        _ => None,
    }
}

fn extract_single_pem(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Array(arr) => try_as_byte_vec(arr).map(|b| String::from_utf8_lossy(&b).into_owned()),
        Value::Object(obj) => {
            extract_buffer_object(obj).map(|b| String::from_utf8_lossy(&b).into_owned())
        }
        _ => None,
    }
}

fn extract_byte_payload(val: &Value) -> Option<Vec<u8>> {
    match val {
        Value::Null => None,
        Value::String(s) => Some(s.as_bytes().to_vec()),
        Value::Array(arr) => {
            if let Some(bytes) = try_as_byte_vec(arr) {
                return Some(bytes);
            }
            let mut combined = Vec::new();
            for item in arr {
                if let Some(part) = extract_byte_payload(item) {
                    combined.extend_from_slice(&part);
                }
            }
            (!combined.is_empty()).then_some(combined)
        }
        Value::Object(obj) => extract_buffer_object(obj),
        _ => None,
    }
}

fn extract_alpn_protocols(val: &Value) -> Vec<Vec<u8>> {
    match val {
        Value::String(s) if !s.is_empty() => vec![s.as_bytes().to_vec()],
        Value::Array(arr) => {
            if let Some(bytes) = try_as_byte_vec(arr) {
                return if bytes.is_empty() {
                    Vec::new()
                } else {
                    vec![bytes]
                };
            }
            arr.iter()
                .filter_map(|item| extract_byte_payload(item).filter(|b| !b.is_empty()))
                .collect()
        }
        Value::Object(obj) => extract_buffer_object(obj)
            .filter(|b| !b.is_empty())
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn extract_buffer_object(obj: &Map<String, Value>) -> Option<Vec<u8>> {
    if obj.get("type").and_then(Value::as_str) == Some("Buffer") {
        return obj
            .get("data")
            .and_then(Value::as_array)
            .and_then(|arr| try_as_byte_vec(arr));
    }
    None
}

fn try_as_byte_vec(arr: &[Value]) -> Option<Vec<u8>> {
    if arr.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(arr.len());
    for item in arr {
        let n = item.as_u64()?;
        let b = u8::try_from(n).ok()?;
        bytes.push(b);
    }
    Some(bytes)
}

fn value_to_header_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(value_to_header_string).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => None,
    }
}

/// Recursively serializes axios `params` objects and arrays in axios 1.x bracket notation
/// (`ids[]=1&ids[]=2`, `filter[status]=open`, `#14459` Finding 3).
fn flatten_query_param(prefix: &str, val: &Value, out: &mut Vec<(String, String)>) {
    match val {
        Value::Null => {}
        Value::String(s) => out.push((prefix.to_owned(), s.clone())),
        Value::Number(n) => out.push((prefix.to_owned(), n.to_string())),
        Value::Bool(b) => out.push((prefix.to_owned(), b.to_string())),
        Value::Array(items) => {
            let arr_key = format!("{prefix}[]");
            for item in items {
                match item {
                    Value::Object(_) | Value::Array(_) => flatten_query_param(&arr_key, item, out),
                    other => {
                        if let Some(s) = value_to_header_string(other) {
                            out.push((arr_key.clone(), s));
                        }
                    }
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                let nested_key = format!("{prefix}[{k}]");
                flatten_query_param(&nested_key, v, out);
            }
        }
    }
}

/// A number as Node's range errors print it: an integer past 2^32 with its
/// digits in threes (`addNumericSeparator`), any other as `String()` does.
fn node_received(number: f64) -> String {
    let text = JsValue::Number(number).to_js_string();
    if number.fract() != 0.0 || number.abs() <= 4_294_967_296.0 {
        return text;
    }
    let start = usize::from(text.starts_with('-'));
    let mut end = text.len();
    let mut groups = String::new();
    while end >= start + 4 {
        groups = format!("_{}{groups}", &text[end - 3..end]);
        end -= 3;
    }
    format!("{}{groups}", &text[..end])
}

/// JavaScript's truthiness of a JSON value.
pub(crate) fn json_is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `VMHttpBridge.getEffectiveByteLimit`: a finite, non-negative number
/// floored and held to `security_limit`; anything else is `security_limit`.
fn effective_byte_limit(configured: Option<&Value>, security_limit: usize) -> usize {
    match configured.and_then(Value::as_f64) {
        Some(limit) if limit >= 0.0 => (limit.floor().min(security_limit as f64)) as usize,
        _ => security_limit,
    }
}

/// Sanitized subset of Axios configuration safe to hand to the host `HttpBridge`.
#[derive(Debug, Clone)]
pub struct SanitizedAxiosConfig {
    /// Request headers.
    pub headers: BTreeMap<String, String>,
    /// Query parameters appended to the effective URL.
    pub query_params: Vec<(String, String)>,
    /// Optional request timeout in milliseconds.
    pub timeout_ms: Option<u64>,
    /// The timeout as the script gave it, as axios names it in its error.
    pub timeout_text: String,
    /// Whether TLS certificate verification is enforced.
    pub reject_unauthorized: bool,
    /// Per-request TLS options extracted from `httpsAgent.options`.
    pub tls_options: AgentTlsOptions,
    /// Whether every status resolves: `validateStatus` given as a falsy value
    /// (`null`, `false`, `0`, `""`). Otherwise only a 2xx status does, as
    /// axios's default `validateStatus` says, and any other rejects.
    pub accepts_every_status: bool,
    /// The response bytes the script allows (`maxContentLength`), at most
    /// [`MAX_HTTP_RESPONSE_BYTES`].
    pub max_content_length: usize,
    /// The request body bytes the script allows (`maxBodyLength`), at most
    /// [`MAX_HTTP_REQUEST_BYTES`].
    pub max_body_length: usize,
    /// `responseType`, when a string: 'arraybuffer' keeps the body's bytes,
    /// 'json' or none reads its text as JSON, any other keeps the text.
    pub response_type: Option<String>,
    /// `responseEncoding`, when a string: how the body's bytes read as text.
    pub response_encoding: Option<String>,
    /// `transitional.forcedJSONParsing` (default true): with no
    /// `responseType`, read the text as JSON when it is JSON.
    pub forced_json_parsing: bool,
    /// `transitional.silentJSONParsing` (default true): with `responseType`
    /// 'json', keep text that is not JSON instead of rejecting.
    pub silent_json_parsing: bool,
    /// Cleaned config map (stripped of forbidden keys).
    pub clean_config: Map<String, Value>,
}

impl SanitizedAxiosConfig {
    /// Whether a response of `status` resolves; axios rejects any other.
    pub fn accepts_status(&self, status: u16) -> bool {
        self.accepts_every_status || (200..300).contains(&status)
    }
}

/// One axios call of a script's, sized as VMRunner's shim hands it to the
/// host: the URL as given, and the data and config as JSON, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpCallSize {
    /// `post`, `put` or `patch`, which hand over their data and their config
    /// apart.
    WithBody {
        /// The URL given.
        url: usize,
        /// The data, when it is truthy.
        data: usize,
        /// The config.
        config: usize,
    },
    /// `request`, or axios called itself, whose config holds its URL and its
    /// data.
    Request {
        /// The config.
        config: usize,
        /// The config without its data.
        config_without_data: usize,
    },
    /// Any other call, whose config holds its data.
    WithoutBody {
        /// The URL given.
        url: usize,
        /// The config.
        config: usize,
    },
}

/// Per-execution monotonic HTTP resource budget tracker enforcing `VMHttpBridge.ts` limits.
#[derive(Debug)]
pub struct HttpBudgetTracker {
    max_request_bytes: usize,
    max_config_bytes: usize,
    max_url_bytes: usize,
    max_pending_requests: usize,
    used_request_bytes: Mutex<usize>,
    answers: BodyBudget,
    in_flight: AtomicUsize,
}

impl Default for HttpBudgetTracker {
    fn default() -> Self {
        Self::new(
            MAX_HTTP_REQUEST_BYTES,
            MAX_HTTP_RESPONSE_BYTES,
            MAX_HTTP_CONFIG_BYTES,
            MAX_HTTP_URL_BYTES,
            MAX_PENDING_HTTP_REQUESTS,
        )
    }
}

impl HttpBudgetTracker {
    /// Constructs a budget tracker with custom limits.
    pub fn new(
        max_request_bytes: usize,
        max_response_bytes: usize,
        max_config_bytes: usize,
        max_url_bytes: usize,
        max_pending_requests: usize,
    ) -> Self {
        Self {
            max_request_bytes,
            max_config_bytes,
            max_url_bytes,
            max_pending_requests,
            used_request_bytes: Mutex::new(0),
            answers: BodyBudget::new(max_response_bytes),
            in_flight: AtomicUsize::new(0),
        }
    }

    /// Counts `call` against the run's limits as VMRunner does, and takes a
    /// slot among the pending requests for it: its URL, data and config each
    /// within theirs, every call of the run within `max_request_bytes`
    /// together (a total never given back), then a free slot, then, for a
    /// `request`, its config without its data within `max_config_bytes`.
    pub fn reserve_request(
        self: &Arc<Self>,
        call: HttpCallSize,
    ) -> Result<InFlightHttpGuard, SandboxError> {
        let refused = |message: &str| Err(SandboxError::HttpError(message.to_string()));
        let (url, arg1, arg2) = match call {
            HttpCallSize::WithBody { url, data, config } => (url, data, config),
            HttpCallSize::Request { config, .. } => (0, config, 0),
            HttpCallSize::WithoutBody { url, config } => (url, config, 0),
        };
        if url > self.max_url_bytes {
            return refused("HTTP request URL exceeded the allowed size.");
        }
        let too_big = match call {
            HttpCallSize::WithBody { data, .. } if data > self.max_request_bytes => {
                Some("HTTP request body exceeded the allowed size.")
            }
            HttpCallSize::WithBody { config, .. } | HttpCallSize::WithoutBody { config, .. }
                if config > self.max_config_bytes =>
            {
                Some("HTTP request config exceeded the allowed size.")
            }
            HttpCallSize::Request { config, .. }
                if config > self.max_request_bytes.saturating_add(self.max_config_bytes) =>
            {
                Some("HTTP request data exceeded the allowed size.")
            }
            _ => None,
        };
        if let Some(message) = too_big {
            return refused(message);
        }

        let call_bytes = url.saturating_add(arg1).saturating_add(arg2);
        {
            let mut used = self.used_request_bytes.lock();
            if used.saturating_add(call_bytes) > self.max_request_bytes {
                return refused(
                    "Sandbox HTTP requests exceeded the allowed cumulative request size.",
                );
            }
            *used = used.saturating_add(call_bytes);
        }

        // A slot among the pending requests, if one is free.
        self.in_flight
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                (current < self.max_pending_requests).then_some(current + 1)
            })
            .map_err(|_| SandboxError::HttpError("Too many pending HTTP requests".to_string()))?;
        let guard = InFlightHttpGuard {
            tracker: Arc::clone(self),
        };

        match call {
            HttpCallSize::Request {
                config_without_data,
                ..
            } if config_without_data > self.max_config_bytes => {
                refused("HTTP request config exceeded the allowed size.")
            }
            _ => Ok(guard),
        }
    }

    /// What the run's answers may still bring together.
    pub fn answers(&self) -> &BodyBudget {
        &self.answers
    }

    /// Returns the remaining response byte budget before issuing a call.
    pub fn remaining_response_bytes(&self) -> usize {
        self.answers.left()
    }

    /// Charges the body of a response that was not counted while it was read
    /// to the run's budget as Node's HTTPResponseBodyReader does, and returns
    /// the message of the error the response then rejects with, if any. Once
    /// the budget is spent, every response is refused, unread. A body over
    /// `max_content_length`, or over what is left, is refused, and what was
    /// read of it is charged, up to what is left; so is a body the connection
    /// ended in the middle of. A body taken whole is charged, and refused if
    /// VMHttpBridge could not hand it to the isolate.
    pub fn charge_response(
        &self,
        body_bytes: usize,
        failure: Option<BodyFailure>,
        max_content_length: usize,
    ) -> Option<Cow<'static, str>> {
        let left = self.answers.left();
        if left == 0 {
            return Some(Cow::Borrowed(RESPONSES_TOO_LARGE));
        }
        let failure = failure.or_else(|| {
            (body_bytes > left.min(max_content_length)).then_some(BodyFailure::TooLarge {
                received: body_bytes,
            })
        });
        let received = failure.as_ref().map_or(body_bytes, BodyFailure::received);
        self.answers.take_up_to(received);
        refusal_of(body_bytes, failure)
    }

    /// Current number of active in-flight HTTP requests.
    pub fn active_requests(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// The message of the error a counted response rejects with, if any: its body
/// failed, or is one VMHttpBridge could not hand to the isolate.
pub(crate) fn refusal_of(
    body_bytes: usize,
    failure: Option<BodyFailure>,
) -> Option<Cow<'static, str>> {
    Some(match failure {
        Some(BodyFailure::Aborted { .. }) => Cow::Borrowed(RESPONSE_ABORTED),
        Some(BodyFailure::DecodeFailed { message, .. }) => Cow::Owned(message),
        Some(BodyFailure::TooLarge { .. }) => Cow::Borrowed(RESPONSE_TOO_LARGE),
        Some(BodyFailure::BudgetSpent { .. }) => Cow::Borrowed(RESPONSES_TOO_LARGE),
        None if body_bytes > MAX_SERIALIZED_RESPONSE_BYTES => {
            Cow::Borrowed(RESPONSE_TOO_LARGE_TO_SERIALIZE)
        }
        None => return None,
    })
}

/// RAII guard that releases an in-flight HTTP concurrency slot on drop.
#[derive(Debug)]
pub struct InFlightHttpGuard {
    tracker: Arc<HttpBudgetTracker>,
}

impl Drop for InFlightHttpGuard {
    fn drop(&mut self) {
        self.tracker.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pem_byte_alpn_and_nested_query_param_helpers_handle_all_shapes() {
        assert_eq!(extract_pem_list(&Value::Null), None);
        assert_eq!(extract_pem_list(&json!([])), None);
        assert_eq!(extract_pem_list(&json!(42)), None);
        assert_eq!(
            extract_pem_list(&json!("PEM1")),
            Some(vec!["PEM1".to_string()])
        );
        assert_eq!(
            extract_pem_list(&json!([65, 66])),
            Some(vec!["AB".to_string()])
        );
        assert_eq!(
            extract_pem_list(&json!([
                "P1",
                [67, 68],
                { "type": "Buffer", "data": [69, 70] },
                42
            ])),
            Some(vec!["P1".to_string(), "CD".to_string(), "EF".to_string()])
        );
        assert_eq!(
            extract_pem_list(&json!({ "type": "Buffer", "data": [71, 72] })),
            Some(vec!["GH".to_string()])
        );
        assert_eq!(extract_pem_list(&json!({ "type": "Other" })), None);

        assert_eq!(extract_byte_payload(&Value::Null), None);
        assert_eq!(extract_byte_payload(&json!("hi")), Some(b"hi".to_vec()));
        assert_eq!(extract_byte_payload(&json!([1, 2])), Some(vec![1, 2]));
        assert_eq!(
            extract_byte_payload(&json!(["a", { "type": "Buffer", "data": [98] }, 999])),
            Some(b"ab".to_vec())
        );
        assert_eq!(extract_byte_payload(&json!([999])), None);
        assert_eq!(
            extract_byte_payload(&json!({ "type": "Buffer", "data": [3, 4] })),
            Some(vec![3, 4])
        );
        assert_eq!(extract_byte_payload(&json!(true)), None);

        assert_eq!(extract_alpn_protocols(&json!("h2")), vec![b"h2".to_vec()]);
        assert_eq!(
            extract_alpn_protocols(&json!([104, 50])),
            vec![b"h2".to_vec()]
        );
        assert_eq!(
            extract_alpn_protocols(&json!(["http/1.1", ""])),
            vec![b"http/1.1".to_vec()]
        );
        assert_eq!(
            extract_alpn_protocols(&json!({ "type": "Buffer", "data": [104, 50] })),
            vec![b"h2".to_vec()]
        );
        assert!(extract_alpn_protocols(&json!(123)).is_empty());
        assert!(try_as_byte_vec(&[]).is_none());
        assert!(try_as_byte_vec(&[json!(256)]).is_none());

        let mut pairs = Vec::new();
        flatten_query_param(
            "filter",
            &json!([{ "k": "v" }, [1, 2], "s", null, true]),
            &mut pairs,
        );
        assert_eq!(
            pairs,
            vec![
                ("filter[][k]".to_string(), "v".to_string()),
                ("filter[][]".to_string(), "1".to_string()),
                ("filter[][]".to_string(), "2".to_string()),
                ("filter[]".to_string(), "s".to_string()),
                ("filter[]".to_string(), "true".to_string()),
            ]
        );
    }
}
