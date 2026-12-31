//! Which outbound proxy a request goes through, if any: decided here for every URL (Node's
//! `OutboundProxyAgents.getProxyFor`, with its `OutboundProxy` and `OwnServiceHosts`).
//!
//! `HTTPS_PROXY`, `HTTP_PROXY` and `ALL_PROXY` name the proxy, and `NO_PROXY` the hosts that are
//! reached without it. OneUptime's own services are reached directly whatever `NO_PROXY` says, and
//! so is this machine, unless the proxy runs on it.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Once};
use std::time::Instant;

use bytes::Bytes;
use chrono::Utc;
use http::{HeaderMap, Method, StatusCode};
use ou_config::EnvSource;
use ou_connect::{BoxError, Whose};
use ou_runtime::job_places::WaitsOutside;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::{redirect, Client, ClientBuilder, Proxy};
use thiserror::Error;
use url::{Host, Url};

use crate::client::{
    backoff_delay, causes, is_retryable_status, parse_retry_after, read_answer, refused_tunnel,
    unanswered_reason, BoundedResponse, HttpClientError, RetryConfig, Unanswered,
};
use crate::connect::{resolved, SystemResolver};
use crate::ssrf::{SsrfError, SsrfPolicy};
use crate::step_failure::{
    no_tls_with_the_proxy, proxy_not_reached, proxy_opened_no_connection, proxy_refused,
    proxy_wants_a_login,
};
use crate::tls::{trusting_process_roots, Failure};

/// The settings that name a host of one of OneUptime's own services, as `host` or `host:port`, or
/// several of them with commas in between (`OWN_SERVICE_HOST_SETTINGS`).
const OWN_SERVICE_HOST_SETTINGS: [&str; 9] = [
    "SERVER_APP_HOSTNAME",
    "SERVER_HOME_HOSTNAME",
    "DATABASE_HOST",
    "DATABASE_DIRECT_HOST",
    "DATABASE_READ_REPLICA_HOST",
    "CLICKHOUSE_HOST",
    "CLICKHOUSE_READ_HOST",
    "VALKEY_HOST",
    "REDIS_HOST",
];
/// The setting that names one by its URL (`OWN_SERVICE_URL_SETTINGS`).
const OWN_SERVICE_URL_SETTING: &str = "TELEMETRY_WRITER_URL";
/// What the server logs once when Twilio's requests alone go through `HTTP_PROXY`
/// (`TWILIO_HTTP_PROXY_FALLBACK_MESSAGE`).
const TWILIO_TAKES_HTTP_PROXY: &str = "Twilio's SMS and calls go through the outbound proxy set in HTTP_PROXY, because neither HTTPS_PROXY nor ALL_PROXY is set: Twilio's own client read HTTP_PROXY alone, so they keep going where they went. Every other HTTPS request of this server goes directly. To send them all through a proxy, set HTTPS_PROXY to it too.";
/// The host a request is sent to whose own proxy cannot be used. No host has this name, and its
/// lookup is answered with what is wrong with the setting ([`NoWayOut`]).
const NO_WAY_OUT: &str = "outbound-proxy.invalid";

/// Why a request that has to go through the outbound proxy cannot. The words name the settings
/// and not what they hold: a proxy's URL may hold its password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ProxySettingError {
    /// The setting holds no URL.
    #[error("The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not a URL.")]
    NotAUrl,
    /// It names a proxy of another kind, such as a SOCKS one.
    #[error("The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not an http or https proxy.")]
    NotHttp,
}

/// The outbound proxies the settings name, and what is reached without them.
#[derive(Clone, Default)]
pub struct ProxyConfig {
    /// `HTTP_PROXY`: the proxy of `http:` requests.
    pub http_proxy: Option<String>,
    /// Whether it is set in capitals too, the one spelling Twilio's own client read.
    pub http_proxy_in_capitals: bool,
    /// `HTTPS_PROXY`: the proxy of `https:` requests.
    pub https_proxy: Option<String>,
    /// `ALL_PROXY`: the proxy of requests that have none of their own.
    pub all_proxy: Option<String>,
    /// The entries of `NO_PROXY`, in lower case.
    pub no_proxy: Vec<String>,
    /// OneUptime's own services.
    pub own_services: OwnServices,
}

fn redact_proxy_url_for_debug(raw: &Option<String>) -> Option<String> {
    raw.as_deref().map(|value| match Url::parse(value) {
        Ok(mut parsed)
            if matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
                && parsed.host_str().is_some() =>
        {
            if !parsed.username().is_empty() || parsed.password().is_some() {
                let _ = parsed.set_username("redacted");
                let _ = parsed.set_password(Some("redacted"));
            }
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        _ => "<redacted>".to_string(),
    })
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyConfig")
            .field("http_proxy", &redact_proxy_url_for_debug(&self.http_proxy))
            .field("http_proxy_in_capitals", &self.http_proxy_in_capitals)
            .field(
                "https_proxy",
                &redact_proxy_url_for_debug(&self.https_proxy),
            )
            .field("all_proxy", &redact_proxy_url_for_debug(&self.all_proxy))
            .field("no_proxy", &self.no_proxy)
            .field("own_services", &self.own_services)
            .finish()
    }
}

/// OneUptime's own services, as the settings name them (`OwnServiceHosts.read`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnServices {
    /// Their hosts.
    pub hosts: Vec<String>,
    /// What the name of a Kubernetes Service ends in: `.svc`, or `.svc.` and the cluster's domain.
    pub suffixes: Vec<String>,
}

impl Default for OwnServices {
    fn default() -> Self {
        Self {
            hosts: Vec::new(),
            suffixes: vec![".svc".to_string(), ".svc.cluster.local".to_string()],
        }
    }
}

impl OwnServices {
    fn read(setting: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut own = Self::default();
        for name in OWN_SERVICE_HOST_SETTINGS {
            for entry in setting(name).unwrap_or_default().split(',') {
                let (host, _) = host_and_port(entry.trim());
                own.add(&bare_host(host).to_ascii_lowercase());
            }
        }
        let url = setting(OWN_SERVICE_URL_SETTING).and_then(|url| Url::parse(url.trim()).ok());
        if let Some(host) = url.as_ref().and_then(Url::host_str) {
            own.add(bare_host(host));
        }
        own
    }

    /// Adds the service on `host`, and with a Kubernetes name, `<name>.<namespace>.svc.<domain>`,
    /// every other service of that cluster.
    fn add(&mut self, host: &str) {
        let parts: Vec<&str> = host.splitn(4, '.').collect();
        if let [_, _, "svc", domain] = parts[..] {
            let suffix = format!(".svc.{domain}");
            if !self.suffixes.contains(&suffix) {
                self.suffixes.push(suffix);
            }
        }
        if !host.is_empty() && !self.hosts.iter().any(|own| own == host) {
            self.hosts.push(host.to_string());
        }
    }

    fn include(&self, host: &str) -> bool {
        self.hosts.iter().any(|own| own == host)
            || self.suffixes.iter().any(|suffix| host.ends_with(suffix))
    }
}

impl ProxyConfig {
    /// The proxies a map of settings names.
    pub fn from_map(env: &BTreeMap<String, String>) -> Self {
        Self::read(&|name| env.get(name).cloned())
    }

    /// The proxies the server's settings name.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::read(&|name| env.get(name).map(str::to_string))
    }

    /// The proxies this process's environment names.
    pub fn of_process() -> Self {
        Self::read(&|name| Some(std::env::var_os(name)?.to_string_lossy().into_owned()))
    }

    fn read(setting: &dyn Fn(&str) -> Option<String>) -> Self {
        // In lower case first, as axios reads them.
        let set = |name: &str| {
            [name.to_ascii_lowercase(), name.to_string()]
                .iter()
                .filter_map(|name| setting(name))
                .map(|value| value.trim().to_string())
                .find(|value| !value.is_empty())
        };
        Self {
            http_proxy: set("HTTP_PROXY"),
            http_proxy_in_capitals: setting("HTTP_PROXY")
                .is_some_and(|value| !value.trim().is_empty()),
            https_proxy: set("HTTPS_PROXY"),
            all_proxy: set("ALL_PROXY"),
            no_proxy: set("NO_PROXY")
                .unwrap_or_default()
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|entry| !entry.is_empty())
                .map(str::to_lowercase)
                .collect(),
            own_services: OwnServices::read(setting),
        }
    }

    /// The same as the programs outside the server read it, the command line and the agents. They
    /// run on a customer's machine, whose settings curl and others read too, and so do they: a name
    /// in `NO_PROXY` stands for its whole domain, `example.com` and `.example.com` alike for
    /// `example.com` and every host under it, and a proxy written without a scheme is an `http`
    /// one. To the server a plain name is that one host.
    #[must_use]
    pub fn outside_the_server(mut self) -> Self {
        let set = [
            &mut self.http_proxy,
            &mut self.https_proxy,
            &mut self.all_proxy,
        ];
        for proxy in set.into_iter().flatten() {
            if !proxy.contains("://") {
                proxy.insert_str(0, "http://");
            }
        }
        let others: Vec<String> = self
            .no_proxy
            .iter()
            .map(|entry| match entry.strip_prefix('.') {
                Some(name) => name.to_string(),
                None => format!(".{entry}"),
            })
            .collect();
        self.no_proxy.extend(others);
        self
    }

    /// The proxy a request to `url` goes through, or `None` for one that goes directly. A request
    /// whose proxy cannot be used must fail: it may not go around the proxy unseen.
    pub fn proxy_for(&self, url: &Url) -> Result<Option<Url>, ProxySettingError> {
        self.proxy_over(url.scheme(), url)
    }

    /// The same for a request to Twilio (`TwilioHttpClient.getProxyFor`). Twilio's own client read
    /// `HTTP_PROXY` alone, so where neither `HTTPS_PROXY` nor `ALL_PROXY` is set, texts and calls
    /// take that one still, unless `NO_PROXY` names Twilio. The log says so once.
    pub fn proxy_for_twilio(&self, url: &Url) -> Result<Option<Url>, ProxySettingError> {
        let proxy = self.proxy_for(url)?;
        if proxy.is_some() || url.scheme() != "https" || !self.http_proxy_in_capitals {
            return Ok(proxy);
        }
        let proxy = self.proxy_over("http", url)?;
        if proxy.is_some() {
            static SAID: Once = Once::new();
            SAID.call_once(|| tracing::warn!("{TWILIO_TAKES_HTTP_PROXY}"));
        }
        Ok(proxy)
    }

    /// The proxy a request over `scheme` takes to the host and port of `url`.
    fn proxy_over(&self, scheme: &str, url: &Url) -> Result<Option<Url>, ProxySettingError> {
        let host = bare_host(url.host_str().unwrap_or_default());
        let port = url.port_or_known_default().unwrap_or_default();
        if self.own_services.include(host)
            || self.no_proxy.iter().any(|entry| names(entry, host, port))
        {
            return Ok(None);
        }
        let Some(proxy) = self.proxy_of(scheme)? else {
            return Ok(None);
        };
        // A proxy on another machine that is asked for `localhost` reaches its own.
        if is_this_machine(host) && !is_this_machine(proxy.host_str().unwrap_or_default()) {
            return Ok(None);
        }
        if !is_http(&proxy) {
            return Err(ProxySettingError::NotHttp);
        }
        Ok(Some(proxy))
    }

    /// The proxy that is set for the requests of `scheme`. One written without a scheme of its own
    /// takes theirs, as axios reads it.
    pub(crate) fn proxy_of(&self, scheme: &str) -> Result<Option<Url>, ProxySettingError> {
        let own = match scheme {
            "http" => &self.http_proxy,
            "https" => &self.https_proxy,
            _ => return Ok(None),
        };
        let Some(set) = own.as_ref().or(self.all_proxy.as_ref()) else {
            return Ok(None);
        };
        let proxy = if set.contains("://") {
            Url::parse(set)
        } else {
            Url::parse(&format!("{scheme}://{set}"))
        };
        proxy.map(Some).map_err(|_| ProxySettingError::NotAUrl)
    }

    /// Every proxy that is set.
    pub(crate) fn all(&self) -> Vec<Url> {
        let of = |scheme: &&str| self.proxy_of(scheme).ok().flatten();
        ["http", "https"].iter().filter_map(of).collect()
    }

    /// What is wrong with a proxy that is set, if any of them cannot be used.
    pub fn problem(&self) -> Option<ProxySettingError> {
        ["https", "http"]
            .iter()
            .find_map(|scheme| match self.proxy_of(scheme) {
                Ok(Some(proxy)) if !is_http(&proxy) => Some(ProxySettingError::NotHttp),
                Ok(_) => None,
                Err(problem) => Some(problem),
            })
    }

    /// `builder`, its client sending each request where `way` says, asked for every connection.
    fn lead(self, builder: ClientBuilder, way: Way) -> ClientBuilder {
        let builder = builder.no_proxy();
        let set = [&self.http_proxy, &self.https_proxy, &self.all_proxy];
        if set.iter().all(|proxy| proxy.is_none()) {
            return builder;
        }
        let problem = self.problem();
        let builder = builder.proxy(Proxy::custom(move |url| match way(&self, url) {
            Ok(proxy) => proxy.map(String::from),
            Err(_) => Some(format!("http://{NO_WAY_OUT}")),
        }));
        match problem {
            Some(problem) => builder.dns_resolver(Arc::new(NoWayOut(problem))),
            None => builder,
        }
    }
}

/// Which proxy of the settings a request takes: [`ProxyConfig::proxy_for`] or Twilio's.
type Way = fn(&ProxyConfig, &Url) -> Result<Option<Url>, ProxySettingError>;

/// `builder`, its client sending each request through the outbound proxy this process's settings
/// name for it, or directly ([`ProxyConfig::proxy_for`]). reqwest is not left to read the settings
/// itself: a blank `HTTPS_PROXY`, which `docker-compose.yml` hands every container, hides an
/// `https_proxy` from it, and it knows neither OneUptime's own services nor every form of
/// `NO_PROXY`. A client that must go directly says `.no_proxy()` after this.
pub fn through_the_outbound_proxy(builder: ClientBuilder) -> ClientBuilder {
    through_the_proxies(ProxyConfig::of_process(), builder)
}

/// The same by `proxies`, for a program that reads the settings in a way of its own.
pub fn through_the_proxies(proxies: ProxyConfig, builder: ClientBuilder) -> ClientBuilder {
    proxies.lead(builder, ProxyConfig::proxy_for)
}

/// `builder`, a client's for Twilio, going by [`ProxyConfig::proxy_for_twilio`].
pub fn through_twilios_proxy(builder: ClientBuilder) -> ClientBuilder {
    ProxyConfig::of_process().lead(builder, ProxyConfig::proxy_for_twilio)
}

fn is_http(proxy: &Url) -> bool {
    matches!(proxy.scheme(), "http" | "https")
}

/// Whether `raw_url` has a domain host that routes through an outbound proxy
/// configured in the process environment (`HTTPS_PROXY` / `HTTP_PROXY` /
/// `NO_PROXY`). Returns `false` for IP literals (which need no local DNS
/// lookup) and when the URL bypasses the proxy.
pub fn routes_domain_through_outbound_proxy(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if !matches!(parsed.host(), Some(Host::Domain(_))) {
        return false;
    }
    !matches!(ProxyConfig::of_process().proxy_for(&parsed), Ok(None))
}

/// Executes an HTTP request to a fixed provider host through the configured
/// outbound proxy without resolving the hostname in local DNS (the proxy looks
/// the name up itself, #21680).
///
/// The URL's scheme, hostname rules, and any IP literal are still checked
/// against `policy`, and the call refuses to send if no outbound proxy applies
/// to the URL so callers cannot accidentally bypass DNS-pinned SSRF checks.
pub async fn send_through_outbound_proxy(
    policy: &SsrfPolicy,
    retry: &RetryConfig,
    method: Method,
    raw_url: &str,
    headers: HeaderMap,
    body: Option<Bytes>,
) -> Result<BoundedResponse, HttpClientError> {
    let validated_url = policy.validate_url(raw_url)?;
    let proxy = ProxyConfig::of_process()
        .proxy_for(&validated_url)
        .map_err(|problem| HttpClientError::Transport(problem.to_string()))?;
    let Some(proxy) = proxy else {
        return Err(HttpClientError::Transport(
            "No outbound proxy is configured for this host.".to_string(),
        ));
    };

    let client = client_through(
        trusting_process_roots(
            Client::builder()
                .redirect(redirect::Policy::none())
                .timeout(retry.request_timeout),
        ),
        proxy,
    )
    .build()
    .map_err(|error| HttpClientError::Transport(unanswered_reason(&error, &[]).to_string()))?;

    let attempts = retry.max_attempts.max(1);
    let mut attempt = 0u32;
    loop {
        let attempt_started = Instant::now();
        let mut req = client
            .request(method.clone(), validated_url.clone())
            .headers(headers.clone());
        if let Some(ref payload) = body {
            req = req.body(payload.clone());
        }
        let resp = match req.send().outside().await {
            Ok(resp) => {
                crate::metrics::record_request(
                    method.as_str(),
                    raw_url,
                    resp.status().as_u16(),
                    attempt_started.elapsed(),
                );
                resp
            }
            Err(error) => {
                crate::metrics::record_request(
                    method.as_str(),
                    raw_url,
                    0,
                    attempt_started.elapsed(),
                );
                return Err(HttpClientError::Transport(
                    unanswered_through_proxy(&error, &validated_url).to_string(),
                ));
            }
        };
        let status = resp.status();
        let resp_headers = resp.headers().clone();

        if validated_url.scheme() == "http" && status == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
            return Err(HttpClientError::Transport(proxy_wants_a_login(
                &validated_url,
            )));
        }

        if is_retryable_status(status) && attempt + 1 < attempts {
            let delay = resp_headers
                .get(http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after(s, Utc::now(), retry.max_delay))
                .unwrap_or_else(|| backoff_delay(retry.base_delay, retry.max_delay, attempt));
            tokio::time::sleep(delay).await;
            attempt += 1;
            continue;
        }

        let bytes = read_answer(resp, retry.max_response_bytes)
            .await
            .map_err(HttpClientError::from)?;
        return Ok(BoundedResponse {
            status,
            headers: resp_headers,
            body: bytes,
        });
    }
}

fn unanswered_through_proxy(error: &reqwest::Error, url: &Url) -> Unanswered {
    if let Some(failure) = causes(error).find_map(Failure::of_a_proxy) {
        return Unanswered::NotSent(no_tls_with_the_proxy(&failure, url));
    }
    if let Some(refused) = refused_tunnel(error) {
        return Unanswered::NotSent(proxy_opened_no_connection(Some(refused), url));
    }
    let is_http = url.scheme() == "http";
    match unanswered_reason(error, &[]) {
        Unanswered::Refused(_) => Unanswered::NotSent(proxy_not_reached(url)),
        Unanswered::Other(_) if is_http && error.is_connect() => {
            Unanswered::NotSent(proxy_not_reached(url))
        }
        Unanswered::Other(words) => {
            proxy_refused(&words, url).map_or(Unanswered::Other(words), Unanswered::NotSent)
        }
        reason => reason,
    }
}

/// `builder`, its client going through `proxy` and nowhere else.
pub(crate) fn client_through(builder: ClientBuilder, proxy: Url) -> ClientBuilder {
    let names = ProxyNames::of([&proxy]);
    builder
        .no_proxy()
        .proxy(Proxy::custom(move |_| Some(proxy.clone())))
        .dns_resolver(Arc::new(names))
}

/// `builder`, its client reaching nobody: every request fails with the words of `problem`.
pub(crate) fn client_without_a_way_out(
    builder: ClientBuilder,
    problem: ProxySettingError,
) -> ClientBuilder {
    // Whatever a request's URL holds, a name is looked up, which gives the words.
    builder
        .no_proxy()
        .proxy(Proxy::custom(|_| Some(format!("http://{NO_WAY_OUT}"))))
        .dns_resolver(Arc::new(NoWayOut(problem)))
}

/// Finds the outbound proxies by their names, which the operator chose and no check is about, and
/// refuses every other name: a proxy looks the name of a request's server up itself.
#[derive(Debug)]
pub(crate) struct ProxyNames(Vec<String>);

impl ProxyNames {
    pub(crate) fn of<'a>(proxies: impl IntoIterator<Item = &'a Url>) -> Self {
        let names = proxies.into_iter().filter_map(Url::host_str);
        Self(names.map(str::to_string).collect())
    }

    /// Whether `name` is that of one of them.
    pub(crate) fn is_one(&self, name: &str) -> bool {
        self.0.iter().any(|proxy| proxy.eq_ignore_ascii_case(name))
    }
}

impl Resolve for ProxyNames {
    fn resolve(&self, name: Name) -> Resolving {
        let name = name.as_str().to_ascii_lowercase();
        let is_a_proxy = self.is_one(&name);
        resolved(Whose::Proxy, async move {
            if !is_a_proxy {
                let refused = format!("host '{name}' is not a configured outbound proxy");
                return Err(BoxError::from(SsrfError::Blocked(refused)));
            }
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(found.collect())
        })
    }
}

/// Answers the name [`NO_WAY_OUT`] with why the outbound proxy cannot be used, and looks every
/// other one up: what `NO_PROXY` names is still reached.
#[derive(Debug)]
struct NoWayOut(ProxySettingError);

impl Resolve for NoWayOut {
    fn resolve(&self, name: Name) -> Resolving {
        if name.as_str() != NO_WAY_OUT {
            return SystemResolver.resolve(name);
        }
        let problem = self.0;
        Box::pin(async move { Err(problem.into()) })
    }
}

/// Whether `host`, as a URL has it, is this machine, by name or by address
/// (`OwnServiceHosts.isThisMachine`).
pub fn is_this_machine(host: &str) -> bool {
    let host = bare_host(host).to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || address_of(&host).is_some_and(is_loopback)
}

/// Whether an entry of `NO_PROXY` names the host `host` on `port`. A request of Node's went
/// directly when either reader it passed took it so, proxy-from-env or axios: this is both.
fn names(entry: &str, host: &str, port: u16) -> bool {
    let address = address_of(host);
    if let Some((base, prefix)) = entry.rsplit_once('/') {
        return address.is_some_and(|address| is_in_range(address, base, prefix));
    }
    let (named, named_port) = host_and_port(entry);
    if named_port.is_some_and(|named| named.parse() != Ok(port)) {
        return false;
    }
    if named == "*" {
        return true;
    }
    let named = bare_host(named);
    // `*.example.com`, `.example.com` or `*example.com`: whatever ends so.
    let ending = named.strip_prefix('*').unwrap_or(named);
    if ending.is_empty() {
        return false;
    }
    let is_an_ending = named.starts_with(['*', '.']);
    let named_address = address_of(ending);
    ending == host
        || (is_an_ending && host.ends_with(ending))
        || (named_address.is_some() && named_address == address)
        || (is_loopback_host(ending, named_address) && is_loopback_host(host, address))
}

/// Whether `address` is in the range `base/prefix`, such as `10.0.0.0/8` or `[fd00::]/8`.
fn is_in_range(address: IpAddr, base: &str, prefix: &str) -> bool {
    let is_v6 = base.contains(':');
    // Only an IPv6 address is written in brackets.
    let base = if is_v6 { bare_host(base) } else { base };
    let is_written_plainly = prefix == "0" || prefix.starts_with(|c: char| matches!(c, '1'..='9'));
    let (Some(base), Ok(prefix), true) =
        (address_of(base), prefix.parse::<u32>(), is_written_plainly)
    else {
        return false;
    };
    // An IPv4 range written as an IPv6 one counts the 96 bits before it too.
    let Some(prefix) = prefix.checked_sub(if is_v6 && base.is_ipv4() { 96 } else { 0 }) else {
        return false;
    };
    match (address, base) {
        (IpAddr::V4(address), IpAddr::V4(base)) => {
            prefix <= 32 && (address.to_bits() ^ base.to_bits()).leading_zeros() >= prefix
        }
        (IpAddr::V6(address), IpAddr::V6(base)) => {
            prefix <= 128 && (address.to_bits() ^ base.to_bits()).leading_zeros() >= prefix
        }
        _ => false,
    }
}

/// The host an entry names, and what is written as its port: `host:8080`, `[::1]:8080` or `::1`.
fn host_and_port(entry: &str) -> (&str, Option<&str>) {
    let in_brackets = entry.strip_prefix('[');
    if let Some((inside, rest)) = in_brackets.and_then(|rest| rest.split_once(']')) {
        return (inside, rest.strip_prefix(':'));
    }
    match entry.split_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => (host, Some(port)),
        _ => (entry, None),
    }
}

/// A host without the brackets of an IPv6 address and the dot a full name may end in.
fn bare_host(host: &str) -> &str {
    let host = host.trim_end_matches('.');
    let in_brackets = host.strip_prefix('[');
    in_brackets
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

/// The address `host` is, if it is one: an IPv4 address that is written as an IPv6 one, or in
/// short, octal or hexadecimal (`127.1`), as the IPv4 address it is.
fn address_of(host: &str) -> Option<IpAddr> {
    if host.contains(':') {
        let address: Ipv6Addr = host.parse().ok()?;
        return Some(address.to_canonical());
    }
    if !host.starts_with(|c: char| c.is_ascii_digit()) || !host.contains('.') {
        return None;
    }
    match Host::parse(host) {
        Ok(Host::Ipv4(address)) => Some(IpAddr::V4(address)),
        _ => None,
    }
}

fn is_loopback_host(host: &str, address: Option<IpAddr>) -> bool {
    host == "localhost" || address.is_some_and(is_loopback)
}

fn is_loopback(address: IpAddr) -> bool {
    address.is_loopback() || address.is_unspecified()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[tokio::test]
    async fn only_a_proxys_own_name_is_found(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // As the settings name them: in capitals, without a scheme, with a login.
        for set in ["LocalHost:3128", "http://us%40er:p%40ss%3Aword@localhost"] {
            let proxies = ProxyConfig {
                all_proxy: Some(set.to_string()),
                ..ProxyConfig::default()
            };
            let proxy = proxies.proxy_of("https")?.ok_or("no proxy")?;
            let names = ProxyNames::of([&proxy]);
            let found: Vec<SocketAddr> = names.resolve("localhost".parse()?).await?.collect();
            assert!(!found.is_empty() && found.iter().all(|at| at.ip().is_loopback()));
            let refused = names.resolve("hooks.example.com".parse()?).await.err();
            let refused = refused.ok_or("another name was found")?;
            assert!(refused.is::<SsrfError>(), "{refused}");
        }
        Ok(())
    }

    #[test]
    fn proxy_config_debug_redacts_credentials() {
        let proxies = ProxyConfig {
            http_proxy: Some("http://alice:super-secret-pass@proxy.internal:3128".to_string()),
            https_proxy: Some("https://bob:another-secret@proxy.internal:3129".to_string()),
            all_proxy: Some("not-a-valid-url:secret-token".to_string()),
            ..ProxyConfig::default()
        };
        let rendered = format!("{proxies:?}");
        assert!(!rendered.contains("super-secret-pass"), "{rendered}");
        assert!(!rendered.contains("another-secret"), "{rendered}");
        assert!(!rendered.contains("secret-token"), "{rendered}");
        assert!(rendered.contains("proxy.internal:3128"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
    }
}
