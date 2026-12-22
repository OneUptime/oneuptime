//! How a device management service is reached: one guarded request at a time.
//!
//! A Workspace ONE or SOTI server is an address a project member typed, so every request goes
//! through OneUptime's egress guard (Node's `DataSourceHttpFetch` behind
//! `DataSourceEgressGuard`): the host is looked up and checked before each request, and only
//! the addresses that were checked are dialled; loopback, link-local and metadata addresses are
//! never reached, and private networks not where the server keeps off them
//! (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and always on OneUptime Cloud). https only, and a
//! redirect is an answer like any other: following one is the caller's to decide.

use async_trait::async_trait;
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::{send_pinned_request, HttpClientError, RetryConfig, SsrfPolicy};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Method, Url};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest answer read: a page of a thousand devices is a few megabytes.
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// What OneUptime names itself as (`OutboundUserAgent`).
const OUTBOUND_USER_AGENT: &str = "OneUptime (+https://oneuptime.com)";

/// A request to a service.
#[derive(Clone)]
pub struct Request {
    /// `GET` or `POST`.
    pub method: Method,
    /// Where.
    pub url: String,
    /// Its headers, the sign-in's among them.
    pub headers: Vec<(&'static str, String)>,
    /// Its body.
    pub body: Option<String>,
    /// What the guard calls the service.
    pub label: &'static str,
    /// What is added to a refusal of a private address.
    pub private_network_hint: &'static str,
}

/// The headers carry the sign-in: none is printed, nor is the body.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// What a service answered.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    /// The status.
    pub status: u16,
    /// The headers, names lower case.
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub text: String,
    /// The body, when it is JSON.
    pub json: Option<Value>,
}

impl Answer {
    /// An answer with this body.
    pub fn new(status: u16, text: String) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            json: serde_json::from_str(&text).ok(),
            text,
        }
    }

    /// Whether it is an answer to the request: 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// A header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsent {
    /// OneUptime may not reach the address, or it is none: the guard's words.
    Refused(String),
    /// The service did not answer.
    Failed(String),
}

impl Unsent {
    /// The words.
    pub fn message(&self) -> &str {
        match self {
            Self::Refused(message) | Self::Failed(message) => message,
        }
    }
}

/// What sends the requests: the guarded one in production, a service's fake in tests.
#[async_trait]
pub trait Transport: Send + Sync + std::fmt::Debug {
    /// Checks whether `request.url` is allowed by this transport's egress policy without dialing
    /// a socket. Used before requesting a token from an external auth host so disallowed tenant
    /// servers fail immediately (#16094).
    async fn check_allowed(&self, request: &Request) -> Result<(), Unsent> {
        let _ = request;
        Ok(())
    }

    /// Sends one request.
    async fn send(&self, request: Request) -> Result<Answer, Unsent>;
}

fn parse_https_url(raw: &str) -> Result<Url, Unsent> {
    Url::parse(raw)
        .ok()
        .filter(|url| {
            url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        })
        .ok_or_else(|| Unsent::Refused("That is not an https address.".to_string()))
}

/// The server's transport.
#[derive(Debug, Clone, Copy)]
pub struct Guarded {
    block_private_addresses: bool,
}

impl Guarded {
    /// Of a server that keeps off private networks, or not.
    pub fn new(block_private_addresses: bool) -> Self {
        Self {
            block_private_addresses,
        }
    }

    /// The addresses `host` may be reached at, or why it may not be
    /// (`assertUrlAllowedAndPin`).
    async fn allowed_addresses(&self, url: &Url, request: &Request) -> Result<Vec<IpAddr>, String> {
        let label = request.label;
        let raw = url.host_str().unwrap_or("");
        let host = raw
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(raw);
        let block = self.block_private_addresses;
        let hint = |is_private_network: bool| {
            if is_private_network {
                request.private_network_hint
            } else {
                ""
            }
        };
        if let Some(ip) = ip_literal(host) {
            return match check_address(ip, block) {
                Some(blocked) => Err(format!(
                    "{label} host {host} is not allowed: {}.{}",
                    blocked.reason,
                    hint(blocked.is_private_network)
                )),
                None => Ok(vec![ip]),
            };
        }
        // What a name resolved to is said only where private networks are not kept off: the
        // words would tell of the server's own network.
        let unreachable = || format!("{label} host {host} could not be reached.");
        let mut addresses: Vec<IpAddr> = Vec::new();
        match tokio::net::lookup_host((host, 443)).await {
            Ok(found) => {
                for address in found {
                    if !addresses.contains(&address.ip()) {
                        addresses.push(address.ip());
                    }
                }
            }
            Err(error) if block => {
                tracing::debug!("Could not resolve {host}: {error}");
                return Err(unreachable());
            }
            Err(error) => {
                return Err(format!(
                    "Could not resolve {} host {host}: {error}",
                    label.to_lowercase()
                ));
            }
        }
        if addresses.is_empty() {
            return Err(unreachable());
        }
        let blocked = addresses
            .iter()
            .find_map(|ip| check_address(*ip, block).map(|blocked| (*ip, blocked)));
        match blocked {
            None => Ok(addresses),
            Some(_) if block => Err(unreachable()),
            Some((ip, blocked)) => Err(format!(
                "{label} host {host} resolves to {ip}, which is not allowed: {}.{}",
                blocked.reason,
                hint(blocked.is_private_network)
            )),
        }
    }
}

#[async_trait]
impl Transport for Guarded {
    async fn check_allowed(&self, request: &Request) -> Result<(), Unsent> {
        let url = parse_https_url(&request.url)?;
        self.allowed_addresses(&url, request)
            .await
            .map(|_| ())
            .map_err(Unsent::Refused)
    }

    async fn send(&self, request: Request) -> Result<Answer, Unsent> {
        let refused = |message: String| Unsent::Refused(message);
        let url = parse_https_url(&request.url)?;
        let resolved_ips = self
            .allowed_addresses(&url, &request)
            .await
            .map_err(refused)?;
        let policy = SsrfPolicy {
            allowed_protocols: vec!["https".to_string()],
            allow_private_networks: !self.block_private_addresses,
            allowlist: Vec::new(),
            opaque_errors: true,
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: REQUEST_TIMEOUT,
            max_response_bytes: MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(OUTBOUND_USER_AGENT));
        for (name, value) in &request.headers {
            let name = HeaderName::from_bytes(name.as_bytes());
            if let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(value)) {
                headers.insert(name, value);
            }
        }
        // Through the outbound proxy the server is configured with, as Node's. The whole
        // request is held to its time: the pinned client counts each address it dials apart.
        let sending = send_pinned_request(
            &policy,
            &retry,
            request.method,
            url.as_str(),
            resolved_ips,
            headers,
            request.body.map(Into::into),
        );
        let answer = match tokio::time::timeout(REQUEST_TIMEOUT, sending).await {
            Err(_) => return Err(Unsent::Failed("it did not answer in time.".to_string())),
            Ok(Err(error @ HttpClientError::Ssrf(_))) => return Err(refused(error.to_string())),
            Ok(Err(error)) => return Err(Unsent::Failed(error.to_string())),
            Ok(Ok(answer)) => answer,
        };
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        let headers = answer
            .headers
            .iter()
            .filter_map(|(name, value)| {
                Some((
                    name.as_str().to_lowercase(),
                    value.to_str().ok()?.to_string(),
                ))
            })
            .collect();
        Ok(Answer {
            headers,
            ..Answer::new(answer.status.as_u16(), text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn refusal(guard: Guarded, url: &str) -> Option<Unsent> {
        let request = Request {
            method: Method::GET,
            url: url.to_string(),
            headers: vec![("authorization", "Bearer secret-token".to_string())],
            body: None,
            label: "SOTI MobiControl server",
            private_network_hint: " It is on a private network.",
        };
        assert!(!format!("{request:?}").contains("secret-token"));
        guard.send(request).await.err()
    }

    #[tokio::test]
    async fn addresses_oneuptime_may_not_reach_are_refused_before_anything_is_sent() {
        let refused = |message: &str| Some(Unsent::Refused(message.to_string()));
        for guard in [Guarded::new(true), Guarded::new(false)] {
            assert_eq!(
                refusal(guard, "https://169.254.169.254/latest").await,
                refused("SOTI MobiControl server host 169.254.169.254 is not allowed: link-local address (cloud metadata range).")
            );
            assert_eq!(
                refusal(guard, "https://127.0.0.1/api").await,
                refused("SOTI MobiControl server host 127.0.0.1 is not allowed: loopback address.")
            );
            for address in [
                "http://93.184.216.34/api",
                "https://user:pw@93.184.216.34/api",
                "ftp",
            ] {
                assert_eq!(
                    refusal(guard, address).await,
                    refused("That is not an https address."),
                    "{address}"
                );
            }
        }
        assert_eq!(
            refusal(Guarded::new(true), "https://10.0.0.5/api").await,
            refused("SOTI MobiControl server host 10.0.0.5 is not allowed: private network address. It is on a private network.")
        );
    }

    #[tokio::test]
    async fn device_management_transport_coverage_push_helpers_and_check_allowed() {
        let mut ans = Answer::new(201, r#"{"ok":true}"#.to_string());
        ans.headers.insert("x-rate".to_string(), "10".to_string());
        assert!(ans.is_success());
        assert_eq!(ans.header("x-rate"), Some("10"));
        assert_eq!(ans.header("missing"), None);
        assert!(!Answer::new(404, "not found".to_string()).is_success());
        assert_eq!(Unsent::Refused("no".into()).message(), "no");
        assert_eq!(Unsent::Failed("err".into()).message(), "err");

        let mk = |url: &str| Request {
            method: Method::GET,
            url: url.to_string(),
            headers: vec![("accept", "application/json".to_string())],
            body: None,
            label: "Workspace ONE",
            private_network_hint: " Private network.",
        };
        // Public IP allowed by check_allowed
        assert!(Guarded::new(true)
            .check_allowed(&mk("https://93.184.216.34/api"))
            .await
            .is_ok());
        // Private IP allowed when block=false, refused when block=true
        assert!(Guarded::new(false)
            .check_allowed(&mk("https://10.0.0.5/api"))
            .await
            .is_ok());
        assert!(Guarded::new(true)
            .check_allowed(&mk("https://10.0.0.5/api"))
            .await
            .is_err());
        // localhost DNS resolution blocked under both block=true (opaque) and block=false (detailed)
        assert!(Guarded::new(true)
            .check_allowed(&mk("https://localhost/api"))
            .await
            .is_err());
        assert!(Guarded::new(false)
            .check_allowed(&mk("https://localhost/api"))
            .await
            .is_err());
        // Unresolvable invalid TLD fails under both block=true and block=false
        assert!(Guarded::new(true)
            .check_allowed(&mk("https://nonexistent.invalid/api"))
            .await
            .is_err());
        assert!(Guarded::new(false)
            .check_allowed(&mk("https://nonexistent.invalid/api"))
            .await
            .is_err());
        // Guarded::send refuses non-https and invalid domain immediately
        assert!(Guarded::new(false)
            .send(mk("https://nonexistent.invalid/api"))
            .await
            .is_err());
    }
}
