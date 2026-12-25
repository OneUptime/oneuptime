//! The proxy the probe's requests go out through, and the hosts it reaches
//! directly, as the Node probe read them (#14006).
//!
//! `HTTPS_PROXY_URL` names the proxy for `https:` requests and `HTTP_PROXY_URL`
//! the one for `http:` requests (else `https_proxy` or `HTTPS_PROXY`, and
//! `http_proxy` or `HTTP_PROXY`, as `packages/Probe/Config.ts` reads them).
//! `NO_PROXY` (else `no_proxy`) names the hosts reached directly. A proxy
//! setting is read as the Node probe's proxy agents (`http-proxy-agent`,
//! `https-proxy-agent`) read it: any URL names an HTTP proxy, whatever its
//! scheme (see `reached`). They apply
//! where the Node probe applied them: its requests to OneUptime, and its
//! Website, API, External Status Page, SSL Certificate and Domain checks and
//! the website round of its online check. A Custom Code check's requests go
//! directly, as the Node probe's did; synthetic checks go out from the browser
//! runner, which reads the same settings.
//!
//! An entry of `NO_PROXY` names a host as the Node probe's
//! `NoProxyList.findEntry` reads it, so an entry means the same to every
//! check of a probe:
//!
//!   - the probe's own reading: `*`, a host name or an address,
//!     `.example.com` or `*.example.com` for that domain and every name under
//!     it, each with an optional `:port`, or a URL for its host and port;
//!   - or the server's, as proxy-from-env and axios read it: address ranges
//!     (`10.0.0.0/8`, `fd00::/8`), IPv6 addresses in or out of brackets, IPv4
//!     addresses written as IPv6, names with a trailing dot, and `localhost`
//!     for every loopback address.
//!
//! The decision is made before any name is looked up: a range names the URLs
//! that hold an address in it, not a host name that resolves into it.

use ou_config::{ConfigError, ConfigWarning, EnvSource};
use serde_json::{json, Value};
use std::sync::Arc;
use url::Url;

/// Where the proxy for `http:` requests is read from, first to last.
const HTTP_PROXY_SETTINGS: [&str; 3] = ["HTTP_PROXY_URL", "http_proxy", "HTTP_PROXY"];

/// Where the proxy for `https:` requests is read from, first to last.
const HTTPS_PROXY_SETTINGS: [&str; 3] = ["HTTPS_PROXY_URL", "https_proxy", "HTTPS_PROXY"];

/// Where the hosts reached directly are read from, first to last.
const NO_PROXY_SETTINGS: [&str; 2] = ["NO_PROXY", "no_proxy"];

/// Where the environment's proxy for every scheme is read from, first to last.
const ALL_PROXY_SETTINGS: [&str; 2] = ["ALL_PROXY", "all_proxy"];

/// What the probe says of an entry with `://` that is not a URL.
const NOT_A_URL: &str =
    "it holds \"://\" but is not a URL. Write the host alone, such as api.internal or api.internal:8443.";

/// What it says of an entry with `/` that is not an address range.
const NOT_A_RANGE: &str = "it is neither a host name nor an address range: a host name has no \"/\", and a range is an address and a prefix length, such as 10.0.0.0/8 or fd00::/8.";

/// What it says of an entry that is neither a host nor an address.
const NOT_A_HOST: &str = "it is not a host name, an address or an address range.";

/// What it says of an entry with a `*` past its start.
const WILDCARD_INSIDE: &str = "a \"*\" stands for every name only at the start of an entry, as in *.example.com. Write addresses as a range, such as 10.0.0.0/8.";

/// The proxies the probe's requests go through, and the hosts they skip.
/// Empty when no proxy is set: requests then go directly, as on the Node probe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeProxy {
    http: Option<Url>,
    https: Option<Url>,
    no_proxy: Arc<Vec<String>>,
    /// `ALL_PROXY`, when it is an `http://` or `https://` URL: what a request to OneUptime
    /// of a scheme the probe has no proxy for goes through.
    all: Option<Url>,
}

/// What a request connects to: its proxy, else the host of its URL.
pub(crate) struct FirstHop<'a> {
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) is_proxy: bool,
}

impl ProbeProxy {
    /// The proxies `env` names. A proxy setting that is no URL at all stops
    /// the probe, as one Node.js could not read stopped the Node probe; a URL
    /// of another scheme than `http:` and `https:` names an HTTP proxy, as it
    /// did on the Node probe. A `NO_PROXY` entry that can name no host is
    /// ignored, and said so in `warnings`, as the Node probe logged it.
    pub fn from_env(
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Result<Self, ConfigError> {
        let http = read_proxy(env, &HTTP_PROXY_SETTINGS)?;
        let https = read_proxy(env, &HTTPS_PROXY_SETTINGS)?;
        let no_proxy: Vec<String> = NO_PROXY_SETTINGS
            .iter()
            .find_map(|name| env.get_non_empty(name))
            .map(|value| {
                value
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if http.is_some() || https.is_some() {
            for entry in &no_proxy {
                if let Some(problem) = problem_of(entry) {
                    warnings.push(ConfigWarning {
                        key: "NO_PROXY".to_string(),
                        message: format!("Ignoring NO_PROXY entry \"{entry}\": {problem}"),
                    });
                }
            }
        }
        let all = ALL_PROXY_SETTINGS
            .iter()
            .find_map(|name| env.get_non_empty(name))
            .and_then(|value| Url::parse(&value).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some());
        Ok(Self {
            http,
            https,
            no_proxy: Arc::new(no_proxy),
            all,
        })
    }

    /// Whether a proxy is set for either scheme.
    pub fn is_configured(&self) -> bool {
        self.http.is_some() || self.https.is_some()
    }

    /// The proxies and the hosts reached directly, for the probe's log and its page: that a proxy
    /// wants a user name and a password, and not which.
    pub(crate) fn settings_json(&self) -> Value {
        let shown = |proxy: &Option<Url>| proxy.as_ref().map(without_credentials);
        json!({
            "http": shown(&self.http),
            "https": shown(&self.https),
            "all": shown(&self.all),
            "noProxy": *self.no_proxy,
        })
    }

    /// The entry of `NO_PROXY` that sends a request to `url` directly, if any.
    pub fn bypass_entry(&self, url: &Url) -> Option<&str> {
        let host = url.host_str()?;
        let port = url.port_or_known_default();
        self.no_proxy
            .iter()
            .map(String::as_str)
            .find(|entry| names(entry.trim(), host, port))
    }

    /// The proxy a request to `url` goes through, or `None` to go directly: no
    /// proxy is set for its scheme, or `NO_PROXY` names its host.
    pub fn proxy_for(&self, url: &Url) -> Option<&Url> {
        let proxy = match url.scheme() {
            "http" => self.http.as_ref(),
            "https" => self.https.as_ref(),
            _ => None,
        }?;
        self.bypass_entry(url).is_none().then_some(proxy)
    }

    /// The proxy an SSL Certificate check of `host:port` tunnels through, or
    /// `None` to connect directly: the `https:` proxy, else the `http:` one, as
    /// the Node probe's `SSLMonitor` chose, unless `NO_PROXY` names the host.
    pub fn tunnel_for(&self, host: &str, port: u16) -> Option<&Url> {
        let proxy = self.https.as_ref().or(self.http.as_ref())?;
        let bracketed = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let target = Url::parse(&format!("https://{bracketed}:{port}/")).ok()?;
        self.bypass_entry(&target).is_none().then_some(proxy)
    }

    /// `builder`, its requests going through the proxy `proxy_for` names, as a
    /// check's requests did on the Node probe: directly, whatever else the
    /// environment holds, when no proxy is set.
    pub fn for_checks(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        if !self.is_configured() {
            return builder.no_proxy();
        }
        let proxy = self.clone();
        builder.proxy(reqwest::Proxy::custom(move |url| {
            proxy.proxy_for(url).cloned()
        }))
    }

    /// `builder`, its requests to OneUptime going through the proxy
    /// `proxy_for` names, else through `ALL_PROXY` unless `NO_PROXY` names
    /// their host. With no proxy set they take the environment's own, as the
    /// Node probe's requests to OneUptime did.
    pub fn for_oneuptime(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        if !self.is_configured() {
            return builder;
        }
        let proxy = self.clone();
        builder.proxy(reqwest::Proxy::custom(move |url| {
            proxy.oneuptime_proxy_for(url).cloned()
        }))
    }

    /// The proxy that a request to OneUptime at `url` goes through, if any.
    pub(crate) fn oneuptime_proxy_for(&self, url: &Url) -> Option<&Url> {
        let for_every_scheme = || {
            let all = self.all.as_ref();
            all.filter(|_| self.bypass_entry(url).is_none())
        };
        self.proxy_for(url).or_else(for_every_scheme)
    }

    /// Where the connection for a request to OneUptime at `url` goes first.
    pub(crate) fn first_hop<'a>(&'a self, url: &'a Url) -> FirstHop<'a> {
        let proxy = self.oneuptime_proxy_for(url);
        let first = proxy.unwrap_or(url);
        let host = first.host_str().unwrap_or_default();
        FirstHop {
            host: host.trim_start_matches('[').trim_end_matches(']'),
            port: first.port_or_known_default().unwrap_or(80),
            is_proxy: proxy.is_some(),
        }
    }
}

/// `url` with `***` for its user name and password, if it has them.
fn without_credentials(url: &Url) -> String {
    let mut shown = url.clone();
    if !url.username().is_empty() || url.password().is_some() {
        // Only a URL without a host refuses them, and that holds none.
        let _ = shown.set_username("***");
        let _ = shown.set_password(Some("***"));
    }
    shown.to_string()
}

/// The proxy the first of `names` holds, if any of them is set, as the Node
/// probe's proxy agents reached it (`reached`). A value that is no URL stops
/// the probe: Node.js's `new URL` threw on it, and the Node probe stopped at
/// start ("Failed to configure proxy: TypeError: Invalid URL"). The value is
/// not repeated: it may hold the proxy's password.
fn read_proxy(env: &EnvSource, names: &[&str]) -> Result<Option<Url>, ConfigError> {
    // Node's `||` passed over an unset or empty value, not one of spaces.
    let Some((name, value)) = names.iter().find_map(|name| {
        env.get(name)
            .filter(|value| !value.is_empty())
            .map(|value| (*name, value))
    }) else {
        return Ok(None);
    };
    let invalid = |reason: String| ConfigError::InvalidValue {
        key: name.to_string(),
        reason,
    };
    let url = Url::parse(value).map_err(|_| {
        invalid(
            "Failed to configure proxy: TypeError: Invalid URL. Write it as http://proxy.example.com:8080, with the user name and password in it if the proxy wants them".to_string(),
        )
    })?;
    let reached = reached(&url).ok_or_else(|| {
        invalid(format!(
            "the proxy's host \"{}\" is no name or address a resolver can find: write it as http://proxy.example.com:8080",
            url.host_str().unwrap_or_default()
        ))
    })?;
    Ok(Some(reached))
}

/// The proxy `url` names as the Node probe's agents reached it, as the URL
/// reqwest takes for it. They took any URL for an HTTP proxy's, whatever its
/// scheme: `socks5://proxy.internal:1080` was spoken to as an HTTP proxy, and
/// `proxy.internal:3128`, a URL of the scheme `proxy.internal:` with no host,
/// was reached at `localhost`. Over TLS for `https:` and over plain TCP for
/// every other scheme, at the URL's port, else 443 for `https:` and 80 for the
/// rest, with the URL's user name and password.
///
/// `None` for the host of another scheme's URL that only a resolver could
/// have refused, which no `http:` URL can name: one written with `%` escapes
/// (as every non-ASCII one is), or a dotted number that is no IPv4 address.
/// Every request through it failed on the Node probe.
fn reached(url: &Url) -> Option<Url> {
    let tls = url.scheme() == "https";
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .unwrap_or("localhost");
    if host.contains('%') {
        return None;
    }
    let port = url.port().unwrap_or(if tls { 443 } else { 80 });
    let scheme = if tls { "https" } else { "http" };
    let mut reached = Url::parse(&format!("{scheme}://{host}:{port}/")).ok()?;
    reached.set_username(url.username()).ok()?;
    reached.set_password(url.password()).ok()?;
    Some(reached)
}

/// Whether `entry` names the host `host` (as `Url::host_str` gives it, an IPv6
/// address in its brackets) on `port`, in either reading.
fn names(entry: &str, host: &str, port: Option<u16>) -> bool {
    !entry.is_empty()
        && (probe_names(entry, host, port)
            || proxy_from_env_names(entry, host, port.unwrap_or(0))
            || axios_names(entry, host, port.unwrap_or(0)))
}

/// The host as the probe's reading compares it: lower case, an IPv6 address
/// without its brackets.
fn bare_host(host: &str) -> String {
    let host = host.trim().to_lowercase();
    let host = host.strip_prefix('[').unwrap_or(&host);
    host.strip_suffix(']').unwrap_or(host).to_string()
}

/// An entry's host and port as the probe's reading splits them: `[::1]:80`
/// and `host:80` carry a port, an IPv6 address out of brackets none.
fn split_host_and_port(value: &str) -> (&str, Option<&str>) {
    let value = value.trim();
    if let (true, Some(close)) = (value.starts_with('['), value.find(']')) {
        let (host, rest) = value.split_at(close + 1);
        let port = rest
            .trim()
            .strip_prefix(':')
            .map(str::trim)
            .filter(|port| !port.is_empty());
        return (host, port);
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => {
            let port = value[first + 1..].trim();
            (value[..first].trim(), (!port.is_empty()).then_some(port))
        }
        _ => (value, None),
    }
}

/// The probe's own reading of `entry` (`NoProxyList.namesTarget`).
fn probe_names(entry: &str, host: &str, port: Option<u16>) -> bool {
    let entry = entry.to_lowercase();
    if entry == "*" {
        return true;
    }
    let mut pattern = entry.clone();
    if pattern.contains("://") {
        if let Ok(url) = Url::parse(&pattern) {
            let port = url
                .port()
                .map(|port| format!(":{port}"))
                .unwrap_or_default();
            pattern = format!("{}{port}", url.host_str().unwrap_or_default());
        }
    }
    let (subdomains, pattern) = match pattern.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => match pattern.strip_prefix('.') {
            Some(rest) => (true, rest),
            None => (false, pattern.as_str()),
        },
    };
    let (pattern_host, pattern_port) = split_host_and_port(pattern);
    let pattern_host = bare_host(pattern_host);
    let target_port = port.map(|port| port.to_string()).unwrap_or_default();
    let target = bare_host(host);
    !pattern_host.is_empty()
        && pattern_port.is_none_or(|pattern_port| pattern_port == target_port)
        && (target == pattern_host || (subdomains && target.ends_with(&format!(".{pattern_host}"))))
}

/// An entry's host and port as `/^(.+):(\d+)$/` splits them; port 0 for none.
fn trailing_port(entry: &str) -> (&str, u64) {
    match entry.rfind(':') {
        Some(colon)
            if colon > 0
                && colon + 1 < entry.len()
                && entry[colon + 1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            let port = entry[colon + 1..].parse().unwrap_or(u64::MAX);
            (&entry[..colon], port)
        }
        _ => (entry, 0),
    }
}

/// proxy-from-env's reading of `entry` (`OutboundProxy.isNamedByProxyFromEnv`):
/// `host` is the URL's, an IPv6 address in its brackets.
fn proxy_from_env_names(entry: &str, host: &str, port: u16) -> bool {
    let entry = entry.to_lowercase();
    if entry == "*" {
        return true;
    }
    let (entry_host, entry_port) = trailing_port(&entry);
    if entry_port != 0 && entry_port != u64::from(port) {
        return false;
    }
    match entry_host.strip_prefix('*') {
        Some(suffix) => host.ends_with(suffix),
        None if entry_host.starts_with('.') => host.ends_with(entry_host),
        None => host == entry_host,
    }
}

/// axios's reading of `entry` (`OutboundProxy.isNamedByAxios`).
fn axios_names(entry: &str, host: &str, port: u16) -> bool {
    let entry = entry.to_lowercase();
    if entry == "*" {
        return true;
    }
    let host = normalize_host(&host.to_lowercase());
    if entry.contains('/') {
        return match (read_cidr(&entry), ip_to_bytes(&host)) {
            (Some((range, prefix)), Some(address)) => {
                range.len() == address.len() && in_range(&address, &range, prefix)
            }
            _ => false,
        };
    }
    let (written_host, entry_port) = read_entry(&entry);
    let entry_host = normalize_host(written_host);
    let entry_host = entry_host.strip_prefix('*').unwrap_or(&entry_host);
    if entry_host.is_empty() || (entry_port != 0 && entry_port != u64::from(port)) {
        return false;
    }
    if entry_host.starts_with('.') {
        return host.ends_with(entry_host);
    }
    host == entry_host || (is_loopback(&host) && is_loopback(entry_host))
}

/// An entry's host and port as axios splits them: `host:8080` and
/// `[::1]:8080` carry one; port 0 for none.
fn read_entry(entry: &str) -> (&str, u64) {
    if let (Some(rest), Some(close)) = (entry.strip_prefix('['), entry.find(']')) {
        let after = &entry[close + 1..];
        let port = after
            .strip_prefix(':')
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .map_or(0, |digits| digits.parse().unwrap_or(u64::MAX));
        return (&rest[..close - 1], port);
    }
    match (entry.find(':'), entry.rfind(':')) {
        (Some(first), Some(last))
            if first == last
                && entry.len() > last + 1
                && entry[last + 1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            (
                &entry[..last],
                entry[last + 1..].parse().unwrap_or(u64::MAX),
            )
        }
        _ => (entry, 0),
    }
}

/// A host name or an entry's host as the server's reading compares them:
/// without brackets or trailing dots, an IPv4 address in shorthand, octal or
/// hex as its dotted form, and one written as IPv6 as that IPv4 address.
fn normalize_host(value: &str) -> String {
    let host = match (value.strip_prefix('['), value.ends_with(']')) {
        (Some(inner), true) => &inner[..inner.len() - 1],
        _ => value,
    };
    let trimmed = host.trim_end_matches('.');
    normalize_ipv4(trimmed).unwrap_or_else(|| unmap_ipv4(trimmed))
}

/// One part of an IPv4 address as a URL parser reads it: `0x` for hex, a
/// leading 0 for octal, decimal otherwise; `None` for anything else.
fn read_ipv4_part(text: &str) -> Option<u128> {
    let (digits, radix) = match text.get(..2) {
        Some("0x" | "0X") => (&text[2..], 16),
        _ if text.len() > 1 && text.starts_with('0') => (&text[1..], 8),
        _ => (text, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    // Too long to hold: larger than any address part, as JavaScript's number is.
    Some(u128::from_str_radix(digits, radix).unwrap_or(u128::MAX))
}

/// An IPv4 address in shorthand, octal or hex (`127.1`, `0177.0.0.1`,
/// `0x7f.0.0.1`) as its dotted form, or `None` for anything else, a single
/// part included, as axios leaves those.
fn normalize_ipv4(host: &str) -> Option<String> {
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c == '.' || c == 'x' || c == 'X' || c.is_ascii_hexdigit())
    {
        return None;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 || parts.len() > 4 || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let values: Vec<u128> = parts
        .iter()
        .map(|part| read_ipv4_part(part))
        .collect::<Option<_>>()?;
    let (last, leading) = values.split_last()?;
    let slots = 4 - leading.len();
    if leading.iter().any(|part| *part > 255) || *last >= 1u128 << (8 * slots) {
        return None;
    }
    let filled = (0..slots).rev().map(|slot| (*last >> (8 * slot)) & 0xff);
    let octets: Vec<String> = leading
        .iter()
        .copied()
        .chain(filled)
        .map(|octet| octet.to_string())
        .collect();
    let dotted = octets.join(".");
    (dotted != host).then_some(dotted)
}

/// What follows `::ffff:` in an IPv4 address written as IPv6, in any of the
/// zero spellings the server's reading takes.
fn mapped_tail(host: &str) -> Option<&str> {
    let mut rest = host;
    let mut zero_groups = 0;
    if let Some(after) = rest.strip_prefix("::") {
        rest = after;
    } else {
        while zero_groups < 5 {
            let zeros = rest.bytes().take_while(|b| *b == b'0').count();
            match rest.get(zeros..zeros + 1) {
                Some(":") if (1..=4).contains(&zeros) => {
                    rest = &rest[zeros + 1..];
                    zero_groups += 1;
                }
                _ => break,
            }
        }
        rest = match (zero_groups, rest.strip_prefix(':')) {
            (1..=4, Some(after)) => after,
            (5, _) => rest,
            _ => return None,
        };
    }
    rest.get(..5)
        .filter(|ffff| ffff.eq_ignore_ascii_case("ffff:"))
        .map(|_| &rest[5..])
}

/// An IPv4 address written as IPv6 (`::ffff:10.0.0.5`, `::ffff:a00:5`) as that
/// IPv4 address; anything else as given.
fn unmap_ipv4(host: &str) -> String {
    let Some(tail) = host.contains(':').then(|| mapped_tail(host)).flatten() else {
        return host.to_string();
    };
    let dotted: Vec<&str> = tail.split('.').collect();
    if dotted.len() == 4
        && dotted
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return tail.to_string();
    }
    match tail.split_once(':').map(|(high, low)| {
        (
            hex_group(high).map(u32::from),
            hex_group(low).map(u32::from),
        )
    }) {
        Some((Some(high), Some(low))) => {
            format!("{}.{}.{}.{}", high >> 8, high & 0xff, low >> 8, low & 0xff)
        }
        _ => host.to_string(),
    }
}

/// One to four hex digits as their value.
fn hex_group(group: &str) -> Option<u16> {
    let hex = (1..=4).contains(&group.len()) && group.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| u16::from_str_radix(group, 16).ok()).flatten()
}

/// The bytes of an IPv4 address in dotted form or an IPv6 address of hex
/// groups, or `None` for anything else.
fn ip_to_bytes(host: &str) -> Option<Vec<u8>> {
    if host.contains(':') {
        let halves: Vec<&str> = host.split("::").collect();
        let groups_of = |half: &str| -> Vec<String> {
            if half.is_empty() {
                Vec::new()
            } else {
                half.split(':').map(str::to_string).collect()
            }
        };
        let mut groups = groups_of(halves.first().copied().unwrap_or_default());
        match halves.as_slice() {
            [_] => {}
            [_, rear] => {
                let rear = groups_of(rear);
                let missing = 8usize.checked_sub(groups.len() + rear.len())?;
                if missing < 1 {
                    return None;
                }
                groups.extend(std::iter::repeat_n("0".to_string(), missing));
                groups.extend(rear);
            }
            _ => return None,
        }
        if groups.len() != 8 {
            return None;
        }
        let values: Vec<u16> = groups
            .iter()
            .map(|group| hex_group(group))
            .collect::<Option<_>>()?;
        return Some(
            values
                .iter()
                .flat_map(|value| value.to_be_bytes())
                .collect(),
        );
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    parts
        .iter()
        .map(|part| {
            let decimal = part.len() <= 3
                && part.bytes().all(|b| b.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'));
            decimal.then(|| part.parse::<u8>().ok()).flatten()
        })
        .collect()
}

/// The range a CIDR entry names, as its address's bytes and its prefix
/// length, or `None` for one that names none.
fn read_cidr(entry: &str) -> Option<(Vec<u8>, usize)> {
    let (base, prefix) = entry.rsplit_once('/')?;
    let prefix_ok = prefix == "0"
        || (!prefix.is_empty()
            && prefix.len() <= 3
            && !prefix.starts_with('0')
            && prefix.bytes().all(|b| b.is_ascii_digit()));
    if !prefix_ok {
        return None;
    }
    let mut prefix: usize = prefix.parse().ok()?;
    let bracketed = base.starts_with('[') || base.ends_with(']');
    let base = if bracketed {
        let inner = base.strip_prefix('[')?.strip_suffix(']')?;
        if !inner.contains(':') || inner.contains('[') || inner.contains(']') {
            return None;
        }
        inner
    } else if base.contains('[') || base.contains(']') {
        return None;
    } else {
        base
    };
    if base.is_empty() || base.ends_with('.') {
        return None;
    }
    let was_ipv6 = base.contains(':');
    let canonical = if was_ipv6 {
        let url = Url::parse(&format!("http://[{base}]/")).ok()?;
        bare_host(url.host_str().unwrap_or_default())
    } else {
        let dotted = normalize_ipv4(base).unwrap_or_else(|| base.to_string());
        ip_to_bytes(&dotted)?;
        dotted
    };
    let address = unmap_ipv4(&canonical);
    // An IPv4-mapped range (::ffff:10.0.0.0/104) is the IPv4 range it maps.
    if was_ipv6 && !address.contains(':') {
        prefix = prefix.checked_sub(96)?;
    }
    let bytes = ip_to_bytes(&address)?;
    (prefix <= bytes.len() * 8).then_some((bytes, prefix))
}

/// Whether `address` lies in the range of `range`'s first `prefix` bits.
fn in_range(address: &[u8], range: &[u8], prefix: usize) -> bool {
    let whole = prefix / 8;
    let bits = prefix % 8;
    let mask = if bits == 0 { 0 } else { 0xffu8 << (8 - bits) };
    address.get(..whole) == range.get(..whole)
        && address.get(whole).map(|byte| byte & mask) == range.get(whole).map(|byte| byte & mask)
}

/// This machine, by any name or address (`isLoopback` in Common's
/// `OutboundProxy`): `localhost`, `0.0.0.0`, `127.x.x.x`, `::` and `::1` as
/// the server's reading spells them.
fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host == "0.0.0.0"
        || is_ipv4_loopback(host)
        || is_ipv6_unspecified(host)
        || is_ipv6_loopback(host)
}

/// `127.x.x.x`, each part decimal.
fn is_ipv4_loopback(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.first() == Some(&"127")
        && parts.iter().all(|part| {
            part.bytes().all(|b| b.is_ascii_digit()) && part.parse::<u32>().is_ok_and(|n| n <= 255)
        })
}

/// A group of one to four zeros.
fn is_zero_group(group: &str) -> bool {
    (1..=4).contains(&group.len()) && group.bytes().all(|b| b == b'0')
}

/// `::`, in any spelling of its groups.
fn is_ipv6_unspecified(host: &str) -> bool {
    let groups_of = |half: &str| -> Vec<String> {
        if half.is_empty() {
            Vec::new()
        } else {
            half.split(':').map(str::to_string).collect()
        }
    };
    match host.find("::") {
        Some(gap) if host.rfind("::") == Some(gap) => {
            let left = groups_of(&host[..gap]);
            let right = groups_of(&host[gap + 2..]);
            left.len() + right.len() < 8
                && left.iter().chain(&right).all(|group| is_zero_group(group))
        }
        Some(_) => false,
        None => {
            let groups = groups_of(host);
            groups.len() == 8 && groups.iter().all(|group| is_zero_group(group))
        }
    }
}

/// `::1`, written out in eight groups, or a loopback IPv4 address after
/// `::ffff:`.
fn is_ipv6_loopback(host: &str) -> bool {
    if host == "::1" {
        return true;
    }
    if let Some(mapped) = host
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("::ffff:"))
        .map(|_| &host[7..])
    {
        let dotted: Vec<&str> = mapped.split('.').collect();
        if dotted.len() == 4
            && dotted
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return is_ipv4_loopback(mapped);
        }
        if let Some((Some(high), Some(_))) = mapped
            .split_once(':')
            .map(|(high, low)| (hex_group(high), hex_group(low)))
        {
            return (0x7f00..=0x7fff).contains(&high);
        }
    }
    let groups: Vec<&str> = host.split(':').collect();
    match groups.split_last() {
        Some((last, head)) if groups.len() == 8 => {
            head.iter()
                .all(|group| !group.is_empty() && group.bytes().all(|b| b == b'0'))
                && last.trim_start_matches('0') == "1"
        }
        _ => false,
    }
}

/// Why an entry of `NO_PROXY` can name no host (`NoProxyList.getProblem`), or
/// `None` when it can name one.
fn problem_of(entry: &str) -> Option<String> {
    let entry = entry.to_lowercase();
    if entry == "*" {
        return None;
    }
    if entry.contains("://") {
        return match Url::parse(&entry) {
            Ok(url) if url.host_str().is_some_and(|host| !host.is_empty()) => None,
            _ => Some(NOT_A_URL.to_string()),
        };
    }
    if entry.contains('/') {
        return read_cidr(&entry).is_none().then(|| NOT_A_RANGE.to_string());
    }
    let pattern = entry
        .strip_prefix("*.")
        .or_else(|| entry.strip_prefix('.'))
        .or_else(|| entry.strip_prefix('*'))
        .unwrap_or(&entry);
    let (host, port) = split_host_and_port(pattern);
    if let Some(port) = port {
        let valid = port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port
                .parse::<u32>()
                .is_ok_and(|port| (1..=65535).contains(&port));
        if !valid {
            return Some(format!("\"{port}\" is not a port number from 1 to 65535."));
        }
    }
    let host = bare_host(host);
    if host.is_empty() {
        return Some("it names no host.".to_string());
    }
    if host.contains('*') {
        return Some(WILDCARD_INSIDE.to_string());
    }
    if host.contains(':') {
        return host
            .parse::<std::net::Ipv6Addr>()
            .is_err()
            .then(|| NOT_A_HOST.to_string());
    }
    let label_ok = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let name = host.strip_suffix('.').unwrap_or(&host);
    (!name.split('.').all(label_ok)).then(|| NOT_A_HOST.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), crate::test_support::BoxError>;

    fn proxy(pairs: &[(&str, &str)]) -> Result<(ProbeProxy, Vec<ConfigWarning>), ConfigError> {
        let mut warnings = Vec::new();
        let proxy = ProbeProxy::from_env(&EnvSource::from_pairs(pairs.to_vec()), &mut warnings)?;
        Ok((proxy, warnings))
    }

    #[test]
    fn the_settings_a_probe_shows_name_its_proxies_without_their_passwords() -> TestResult {
        let (set, _) = proxy(&[
            (
                "HTTPS_PROXY_URL",
                "http://probe:a-password@proxy.example.com:3128",
            ),
            ("ALL_PROXY", "http://other.example.com:8080"),
            ("NO_PROXY", "10.0.0.0/8, oneuptime.example.com"),
        ])?;
        assert_eq!(
            set.settings_json(),
            json!({
                "http": null,
                "https": "http://***:***@proxy.example.com:3128/",
                "all": "http://other.example.com:8080/",
                "noProxy": ["10.0.0.0/8", "oneuptime.example.com"],
            })
        );
        Ok(())
    }

    /// A probe with an http proxy and `entries` as its NO_PROXY.
    fn skipping(entries: &[&str]) -> Result<ProbeProxy, url::ParseError> {
        Ok(ProbeProxy {
            http: Some(Url::parse("http://proxy.internal:3128")?),
            https: None,
            no_proxy: Arc::new(entries.iter().map(|entry| entry.to_string()).collect()),
            all: None,
        })
    }

    /// Every entry `node_answers` tries on each URL.
    const ENTRIES: [&str; 35] = [
        "*",
        "example.com",
        ".example.com",
        "*.example.com",
        "*example.com",
        "example.com:8080",
        "example.com:443",
        "api.example.com:8443",
        "https://api.example.com:8443",
        "https://example.com",
        "http://example.com:80",
        "10.0.0.0/8",
        "10.1.2.3",
        "192.168.0.0/16",
        "192.168.1.10:3000",
        "127.0.0.1",
        "localhost",
        "::1",
        "[::1]",
        "[::1]:80",
        "fd00::/8",
        "::ffff:10.0.0.0/104",
        "0x7f.0.0.1",
        "127.1",
        "internal",
        "example.com.",
        "EXAMPLE.ORG",
        "2001:db8::1",
        "[2001:db8::1]:8080",
        "10.0.0.0/33",
        "10.0.0.0/",
        "[fd00::]/8",
        "not a host/8",
        "0.0.0.0",
        "*.org",
    ];

    const LOOPBACK: [&str; 9] = [
        "*",
        "127.0.0.1",
        "localhost",
        "::1",
        "[::1]",
        "[::1]:80",
        "0x7f.0.0.1",
        "127.1",
        "0.0.0.0",
    ];

    const EXAMPLE_COM: [&str; 8] = [
        "*",
        "example.com",
        ".example.com",
        "*.example.com",
        "*example.com",
        "https://example.com",
        "http://example.com:80",
        "example.com.",
    ];

    /// The Node probe's own answers (`NoProxyList.findEntry`, run over each URL
    /// with each entry of `ENTRIES` alone): for each URL, the entries that send
    /// it directly. Every other entry sends it through the proxy.
    fn node_answers() -> Vec<(&'static str, Vec<&'static str>)> {
        let with = |base: &[&'static str], more: &[&'static str]| {
            base.iter().chain(more).copied().collect::<Vec<_>>()
        };
        vec![
            ("http://example.com/", EXAMPLE_COM.to_vec()),
            (
                "https://example.com/",
                with(&EXAMPLE_COM, &["example.com:443"]),
            ),
            (
                "https://api.example.com:8443/x",
                vec![
                    "*",
                    ".example.com",
                    "*.example.com",
                    "*example.com",
                    "api.example.com:8443",
                    "https://api.example.com:8443",
                ],
            ),
            (
                "http://sub.api.example.com/",
                vec!["*", ".example.com", "*.example.com", "*example.com"],
            ),
            ("http://badexample.com/", vec!["*", "*example.com"]),
            (
                "http://example.com:8080/",
                with(&EXAMPLE_COM, &["example.com:8080"]),
            ),
            (
                "https://10.1.2.3/",
                vec!["*", "10.0.0.0/8", "10.1.2.3", "::ffff:10.0.0.0/104"],
            ),
            (
                "http://10.255.0.1/",
                vec!["*", "10.0.0.0/8", "::ffff:10.0.0.0/104"],
            ),
            (
                "http://192.168.1.10:3000/",
                vec!["*", "192.168.0.0/16", "192.168.1.10:3000"],
            ),
            ("http://127.0.0.1/", LOOPBACK.to_vec()),
            ("http://127.0.0.2/", LOOPBACK.to_vec()),
            (
                "http://localhost:8080/",
                LOOPBACK
                    .iter()
                    .copied()
                    .filter(|e| *e != "[::1]:80")
                    .collect(),
            ),
            ("http://[::1]/", LOOPBACK.to_vec()),
            (
                "http://[::ffff:10.0.0.5]/",
                vec!["*", "10.0.0.0/8", "::ffff:10.0.0.0/104"],
            ),
            ("http://[fd00::1]/", vec!["*", "fd00::/8", "[fd00::]/8"]),
            (
                "http://[2001:db8::1]:8080/",
                vec!["*", "2001:db8::1", "[2001:db8::1]:8080"],
            ),
            ("http://0x7f.1/", LOOPBACK.to_vec()),
            ("http://internal/", vec!["*", "internal"]),
            (
                "http://example.com./",
                vec!["*", "example.com", "*example.com", "example.com."],
            ),
            ("http://EXAMPLE.org/", vec!["*", "EXAMPLE.ORG", "*.org"]),
            ("ws://example.com/", EXAMPLE_COM.to_vec()),
            // Loopback spellings, as Node reads them.
            (
                "http://127.0.0.1/",
                vec![
                    "0:0:0:0:0:0:0:1",
                    "::",
                    "0:0::0",
                    "127.000.0.1",
                    "*::ffff:127.0.0.1",
                ],
            ),
        ]
    }

    #[test]
    fn no_proxy_entries_name_the_hosts_node_names() -> TestResult {
        let loopback_spellings = [
            "0::1",
            "0:0:0:0:0:0:0:1",
            "::",
            "0:0::0",
            "127.000.0.1",
            "*::ffff:127.0.0.1",
        ];
        for (url, expected) in node_answers() {
            let url = Url::parse(url)?;
            let tried: Vec<&str> = if expected.contains(&"0:0::0") {
                loopback_spellings.to_vec()
            } else {
                ENTRIES.to_vec()
            };
            for entry in tried {
                let proxy = skipping(&[entry])?;
                assert_eq!(
                    (url.as_str(), entry, proxy.bypass_entry(&url).is_some()),
                    (url.as_str(), entry, expected.contains(&entry)),
                );
                assert_eq!(
                    proxy.proxy_for(&url).is_none(),
                    expected.contains(&entry) || url.scheme() != "http"
                );
            }
        }
        // The entry that names it is the one reported, as written.
        let proxy = skipping(&["other.internal", " Example.COM "])?;
        assert_eq!(
            proxy.bypass_entry(&Url::parse("http://example.com/")?),
            Some(" Example.COM ")
        );
        Ok(())
    }

    #[test]
    fn settings_are_read_under_node_s_names_in_its_order() -> TestResult {
        // ALL_PROXY alone sets no proxy of the probe's: reqwest reads it for requests to
        // OneUptime, and checks go directly, as on the Node probe.
        let (none, _) = proxy(&[("ALL_PROXY", "http://all.internal:1")])?;
        assert!(!none.is_configured());
        assert_eq!((none.http, none.https), (None, None));
        assert_eq!(
            none.all.as_ref().map(Url::as_str),
            Some("http://all.internal:1/")
        );

        let (first, _) = proxy(&[
            ("HTTP_PROXY_URL", "http://first.internal:1"),
            ("http_proxy", "http://second.internal:2"),
            ("HTTPS_PROXY", "https://user:secret@third.internal:3"),
            ("NO_PROXY", "a.internal, b.internal\tc.internal"),
            ("no_proxy", "ignored.internal"),
        ])?;
        assert!(first.is_configured());
        assert_eq!(
            first.http.as_ref().map(Url::as_str),
            Some("http://first.internal:1/")
        );
        assert_eq!(
            first.https.as_ref().map(Url::as_str),
            Some("https://user:secret@third.internal:3/")
        );
        assert_eq!(
            first.no_proxy.as_slice(),
            ["a.internal", "b.internal", "c.internal"]
        );

        let (lower, _) = proxy(&[
            ("http_proxy", "http://second.internal:2"),
            ("HTTP_PROXY", "http://third.internal:3"),
            ("https_proxy", "http://fourth.internal:4"),
            ("no_proxy", "d.internal"),
        ])?;
        assert_eq!(
            lower.http.as_ref().map(Url::as_str),
            Some("http://second.internal:2/")
        );
        assert_eq!(
            lower.https.as_ref().map(Url::as_str),
            Some("http://fourth.internal:4/")
        );
        assert_eq!(lower.no_proxy.as_slice(), ["d.internal"]);

        // An empty setting is passed over, as Node's `||` passed over it; one of spaces is not.
        let (skipped, _) = proxy(&[
            ("HTTP_PROXY_URL", ""),
            ("http_proxy", "http://second.internal:2"),
        ])?;
        assert_eq!(
            skipped.http.as_ref().map(Url::as_str),
            Some("http://second.internal:2/")
        );
        assert!(proxy(&[
            ("HTTP_PROXY_URL", " "),
            ("http_proxy", "http://second.internal:2"),
        ])
        .is_err());
        Ok(())
    }

    #[test]
    fn a_setting_of_any_scheme_names_the_proxy_node_s_agents_reached() -> TestResult {
        // Where http-proxy-agent 7.0.2 and https-proxy-agent 7.0.6, the Node probe's, connected
        // for each value: over TLS for https: only, at the URL's port, else 443 for https: and
        // 80 for every other scheme, and at localhost when the URL has no host.
        for (value, reached) in [
            (
                "socks5://proxy.internal:1080",
                "http://proxy.internal:1080/",
            ),
            ("socks5h://u:p@proxy.internal", "http://u:p@proxy.internal/"),
            ("ftp://proxy.internal:21", "http://proxy.internal/"),
            ("ftp://proxy.internal:2121", "http://proxy.internal:2121/"),
            ("wss://proxy.internal", "http://proxy.internal/"),
            ("ws://proxy.internal:3128", "http://proxy.internal:3128/"),
            ("tcp://[fd00::1]:3128", "http://[fd00::1]:3128/"),
            ("tcp://Proxy.Internal:3128", "http://proxy.internal:3128/"),
            (
                "socks5://u%40corp:p%3Ass@127.0.0.1:9",
                "http://u%40corp:p%3Ass@127.0.0.1:9/",
            ),
            // Dotted numbers, as the system's resolver read them.
            ("socks5://0x7f.1:9", "http://127.0.0.1:9/"),
            ("socks5://1.2.3:1080", "http://1.2.0.3:1080/"),
            // No host: a URL of the scheme "proxy.internal:", or "user:".
            ("proxy.internal:3128", "http://localhost/"),
            ("user:pass@10.0.0.1:3128", "http://localhost/"),
            ("file:///tmp/proxy", "http://localhost/"),
            ("socks5://", "http://localhost/"),
            // http: and https: URLs in each form a URL can take.
            (
                "  http://proxy.internal:3128 ",
                "http://proxy.internal:3128/",
            ),
            (
                "HTTP://Proxy.Internal:3128/path?q",
                "http://proxy.internal:3128/",
            ),
            ("http:proxy.internal:3128", "http://proxy.internal:3128/"),
            ("https:proxy.internal", "https://proxy.internal/"),
            (
                "https://proxy.internal:8443",
                "https://proxy.internal:8443/",
            ),
        ] {
            let (read, _) = proxy(&[("HTTP_PROXY_URL", value), ("HTTPS_PROXY_URL", value)])?;
            assert_eq!(
                read.http.as_ref().map(Url::as_str),
                Some(reached),
                "{value}"
            );
            assert_eq!(
                read.https.as_ref().map(Url::as_str),
                Some(reached),
                "{value}"
            );
        }

        // No URL at all stops the probe, as Node.js threw on it and the Node probe stopped,
        // without repeating the value.
        for value in [
            "10.0.0.1:3128",
            "proxy.internal",
            "http://user:secret@proxy.internal:99999",
            " ",
            "http://",
            "socks5://:1080",
        ] {
            let error = proxy(&[("HTTPS_PROXY_URL", value)])
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(
                error.starts_with(
                    "invalid configuration for 'HTTPS_PROXY_URL': Failed to configure proxy: TypeError: Invalid URL. "
                ),
                "{value:?}: {error}"
            );
            assert!(!error.contains("secret"), "{error}");
        }

        // A host only a resolver could have refused, which no http: URL can name, stops it too.
        for (value, host) in [
            ("socks5://b%C3%BCcher:1080", "b%C3%BCcher"),
            ("socks5://b\u{fc}cher:1080", "b%C3%BCcher"),
            ("socks5://999.1.1.1:1080", "999.1.1.1"),
        ] {
            let error = proxy(&[("HTTP_PROXY_URL", value)])
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert_eq!(
                error,
                format!(
                    "invalid configuration for 'HTTP_PROXY_URL': the proxy's host \"{host}\" is no name or address a resolver can find: write it as http://proxy.example.com:8080"
                )
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_proxy_of_another_scheme_is_sent_requests_as_an_http_proxy() -> TestResult {
        use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
        let unused: std::net::SocketAddr = "127.0.0.1:9".parse()?;
        let fake = FakeProxy::start(
            unused,
            ProxyAnswer::Answers(
                "HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\nproxied",
            ),
            None,
        )
        .await?;
        // As the Node probe's agents did with it: an HTTP proxy, with its user name and password.
        let socks = fake.url.as_str().replacen("http://", "socks5://", 1);
        let (probe_proxy, _) = proxy(&[("HTTP_PROXY_URL", socks.as_str())])?;
        let checks = probe_proxy.for_checks(reqwest::Client::builder()).build()?;
        let answer = checks.get("http://checked.example/page").send().await?;
        assert_eq!(answer.text().await?, "proxied");
        let requests: Vec<String> = fake
            .requests()
            .iter()
            .map(|head| head.to_lowercase())
            .collect();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].starts_with("get http://checked.example/page http/1.1\r\n"),
            "{}",
            requests[0]
        );
        let credentials =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "user@corp:p:ss")
                .to_lowercase();
        assert!(requests[0].contains(&format!("\r\nproxy-authorization: basic {credentials}\r\n")));
        Ok(())
    }

    #[test]
    fn entries_that_name_no_host_are_ignored_and_said_so() -> TestResult {
        let entries = "*,api.internal:8443,https://api.internal,10.0.0.0/8,[fd00::]/8,.example.com,*.example.com,\
                       *internal,fd00::1,[::1]:80,host.example.,://nothing,file:///x,10.0.0.0/33,not a/8,host:0,\
                       host:x,host:99999,:80,a*b,fd00:::1,bad!host,[::1]:,a..";
        let (proxy, warnings) = proxy(&[
            ("HTTPS_PROXY_URL", "http://proxy.internal:3128"),
            ("NO_PROXY", entries),
        ])?;
        assert_eq!(proxy.no_proxy.len(), 25);
        assert!(warnings.iter().all(|warning| warning.key == "NO_PROXY"));
        // What the Node probe logged of the same NO_PROXY (NoProxyList.describe).
        let messages: Vec<&str> = warnings.iter().map(|w| w.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                format!("Ignoring NO_PROXY entry \"://nothing\": {NOT_A_URL}"),
                format!("Ignoring NO_PROXY entry \"file:///x\": {NOT_A_URL}"),
                format!("Ignoring NO_PROXY entry \"10.0.0.0/33\": {NOT_A_RANGE}"),
                format!("Ignoring NO_PROXY entry \"a/8\": {NOT_A_RANGE}"),
                "Ignoring NO_PROXY entry \"host:0\": \"0\" is not a port number from 1 to 65535.".to_string(),
                "Ignoring NO_PROXY entry \"host:x\": \"x\" is not a port number from 1 to 65535.".to_string(),
                "Ignoring NO_PROXY entry \"host:99999\": \"99999\" is not a port number from 1 to 65535.".to_string(),
                "Ignoring NO_PROXY entry \":80\": it names no host.".to_string(),
                format!("Ignoring NO_PROXY entry \"a*b\": {WILDCARD_INSIDE}"),
                format!("Ignoring NO_PROXY entry \"fd00:::1\": {NOT_A_HOST}"),
                format!("Ignoring NO_PROXY entry \"bad!host\": {NOT_A_HOST}"),
                format!("Ignoring NO_PROXY entry \"a..\": {NOT_A_HOST}"),
            ]
        );
        // Without a proxy nothing is said: NO_PROXY is not read.
        let (_, quiet) = super::tests::proxy(&[("NO_PROXY", "a*b")])?;
        assert!(quiet.is_empty());
        Ok(())
    }

    #[test]
    fn requests_go_through_the_proxy_for_their_scheme_unless_no_proxy_names_them() -> TestResult {
        let (both, _) = proxy(&[
            ("HTTP_PROXY_URL", "http://plain.internal:3128"),
            ("HTTPS_PROXY_URL", "http://secure.internal:3129"),
            ("NO_PROXY", "direct.example.com"),
        ])?;
        let via = |proxy: &ProbeProxy, url: &str| -> Result<Option<String>, url::ParseError> {
            Ok(proxy
                .proxy_for(&Url::parse(url)?)
                .map(|url| url.to_string()))
        };
        assert_eq!(
            via(&both, "http://example.com/")?.as_deref(),
            Some("http://plain.internal:3128/")
        );
        assert_eq!(
            via(&both, "https://example.com/")?.as_deref(),
            Some("http://secure.internal:3129/")
        );
        assert_eq!(via(&both, "https://direct.example.com/")?, None);
        assert_eq!(via(&both, "ftp://example.com/")?, None);
        assert_eq!(both.bypass_entry(&Url::parse("unix:/run/socket")?), None);

        // Only an https proxy: http requests go directly.
        let (secure, _) = proxy(&[("HTTPS_PROXY_URL", "http://secure.internal:3129")])?;
        assert_eq!(via(&secure, "http://example.com/")?, None);

        // The SSL check tunnels through the https proxy, else the http one.
        assert_eq!(
            both.tunnel_for("example.com", 443).map(Url::as_str),
            Some("http://secure.internal:3129/")
        );
        assert_eq!(both.tunnel_for("direct.example.com", 443), None);
        let (plain, _) = proxy(&[
            ("HTTP_PROXY_URL", "http://plain.internal:3128"),
            ("NO_PROXY", "[2001:db8::1]:8443"),
        ])?;
        assert_eq!(
            plain.tunnel_for("2001:db8::1", 443).map(Url::as_str),
            Some("http://plain.internal:3128/")
        );
        assert_eq!(plain.tunnel_for("2001:db8::1", 8443), None);
        assert_eq!(plain.tunnel_for("bad host", 443), None);
        assert_eq!(ProbeProxy::default().tunnel_for("example.com", 443), None);
        Ok(())
    }

    #[tokio::test]
    async fn clients_send_requests_through_the_proxy_unless_no_proxy_names_their_host() -> TestResult
    {
        use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
        use axum::{routing::get, Router};
        let direct =
            crate::test_support::serve(Router::new().route("/", get(|| async { "direct" })))
                .await?;
        let fake = FakeProxy::start(
            direct,
            ProxyAnswer::Answers(
                "HTTP/1.1 203 Non-Authoritative Information\r\ncontent-length: 7\r\nconnection: close\r\n\r\nproxied",
            ),
            None,
        )
        .await?;
        let (probe_proxy, _) = proxy(&[
            ("HTTP_PROXY_URL", fake.url.as_str()),
            ("NO_PROXY", "127.0.0.1"),
        ])?;
        let checks = probe_proxy.for_checks(reqwest::Client::builder()).build()?;
        let oneuptime = probe_proxy
            .for_oneuptime(reqwest::Client::builder())
            .build()?;

        for (client, url) in [
            (&checks, "http://checked.example/path?q=1"),
            (&oneuptime, "http://oneuptime.example/api"),
        ] {
            let answer = client.get(url).send().await?;
            assert_eq!(answer.status(), 203);
            assert_eq!(answer.text().await?, "proxied");
        }
        let requests: Vec<String> = fake
            .requests()
            .iter()
            .map(|head| head.to_lowercase())
            .collect();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].starts_with("get http://checked.example/path?q=1 http/1.1\r\n"),
            "{}",
            requests[0]
        );
        assert!(
            requests[1].starts_with("get http://oneuptime.example/api http/1.1\r\n"),
            "{}",
            requests[1]
        );
        // With the proxy's user name and password.
        let credentials =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "user@corp:p:ss")
                .to_lowercase();
        assert!(requests[0].contains(&format!("\r\nproxy-authorization: basic {credentials}\r\n")));

        // NO_PROXY names this one: directly.
        assert_eq!(
            checks
                .get(format!("http://{direct}/"))
                .send()
                .await?
                .text()
                .await?,
            "direct"
        );
        // No proxy: checks go directly too.
        let unproxied = ProbeProxy::default()
            .for_checks(reqwest::Client::builder())
            .build()?;
        assert_eq!(
            unproxied
                .get(format!("http://{direct}/"))
                .send()
                .await?
                .text()
                .await?,
            "direct"
        );
        assert_eq!(fake.requests().len(), 2);

        // A request to OneUptime of a scheme the probe has no proxy for goes through ALL_PROXY,
        // unless NO_PROXY names its host; a check's goes directly.
        let (https_only, _) = proxy(&[
            ("HTTPS_PROXY_URL", "http://unused.internal:1"),
            ("ALL_PROXY", fake.url.as_str()),
            ("NO_PROXY", "127.0.0.1"),
        ])?;
        let oneuptime = https_only
            .for_oneuptime(reqwest::Client::builder())
            .build()?;
        let answer = oneuptime.get("http://oneuptime.example/all").send().await?;
        assert_eq!(answer.text().await?, "proxied");
        assert_eq!(
            oneuptime
                .get(format!("http://{direct}/"))
                .send()
                .await?
                .text()
                .await?,
            "direct"
        );
        let checks = https_only.for_checks(reqwest::Client::builder()).build()?;
        assert_eq!(
            checks
                .get(format!("http://{direct}/"))
                .send()
                .await?
                .text()
                .await?,
            "direct"
        );
        let requests = fake.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].starts_with("GET http://oneuptime.example/all HTTP/1.1\r\n"));
        // ALL_PROXY that is not an http or https proxy is not used.
        let (socks, _) = proxy(&[
            ("HTTPS_PROXY_URL", "http://unused.internal:1"),
            ("ALL_PROXY", "socks5://socks.internal:1080"),
        ])?;
        assert_eq!(socks.all, None);
        Ok(())
    }

    #[test]
    fn every_reading_takes_a_star_for_every_host() {
        assert!(probe_names("*", "a.example", Some(443)));
        assert!(proxy_from_env_names("*", "a.example", 443));
        assert!(axios_names("*", "a.example", 443));
    }

    #[test]
    fn an_entry_with_a_scheme_that_is_not_a_url_names_no_host() -> TestResult {
        // As the Node probe answered for each of these entries on each URL.
        for url in [
            "http://example.com/",
            "https://api.internal/",
            "http://[::1]/",
            "http://foo/",
            "http://bar/",
        ] {
            let url = Url::parse(url)?;
            for entry in ["://api.internal", "foo://bar:baz", "http://[::1"] {
                assert_eq!(
                    skipping(&[entry])?.bypass_entry(&url),
                    None,
                    "{entry} on {url}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn addresses_are_read_as_the_server_reads_them() {
        assert_eq!(normalize_ipv4("127.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(normalize_ipv4("0x7f.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(normalize_ipv4("0177.0.0.01").as_deref(), Some("127.0.0.1"));
        assert_eq!(normalize_ipv4("10.65535").as_deref(), Some("10.0.255.255"));
        // Already dotted, a single part, a part too large or not a number: as given.
        for host in [
            "127.0.0.1",
            "2130706433",
            "10.65536.1",
            "1.2.3.4.5",
            "1..2",
            "08.1",
            "0x.1",
            "a.b",
            "256.1",
            "1.0xffffffffffffffffffffffffffffffffff",
            "",
            "example.com",
        ] {
            assert_eq!((host, normalize_ipv4(host)), (host, None));
        }
        assert_eq!(normalize_host("[::ffff:10.0.0.5]"), "10.0.0.5");
        assert_eq!(normalize_host("example.com.."), "example.com");
        assert_eq!(unmap_ipv4("::ffff:a00:5"), "10.0.0.5");
        assert_eq!(unmap_ipv4("0:0:0:0:0:ffff:a00:5"), "10.0.0.5");
        assert_eq!(unmap_ipv4("0:0::FFFF:10.0.0.5"), "10.0.0.5");
        for host in [
            "::1",
            "fd00::1",
            "0:0:0:0:0::ffff:a00:5",
            "00000::ffff:a00:5",
            "::ffff:1.2.3",
            "::ffff:a00:12345",
            "::ffff:+a0:5",
            "::ffff:a00",
            "::ffff:",
            "example.com",
        ] {
            assert_eq!(unmap_ipv4(host), host);
        }
        assert_eq!(ip_to_bytes("10.0.0.1"), Some(vec![10, 0, 0, 1]));
        assert_eq!(ip_to_bytes("::"), Some(vec![0; 16]));
        for host in [
            "010.0.0.1",
            "1.2.3",
            "1.2.3.256",
            "1::2::3",
            "1:2:3:4:5:6:7:8::",
            "1:2:3",
            "::g",
        ] {
            assert_eq!((host, ip_to_bytes(host)), (host, None));
        }
        for host in [
            "::",
            "0:0:0:0:0:0:0:0",
            "0:0:0:0:0:0:0:1",
            "::ffff:7f00:1",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_loopback(host), "{host}");
        }
        for host in [
            "",
            "0::1",
            ":::",
            "0::0::0",
            "::ffff:10.0.0.1",
            "::ffff:a00:1",
            "::ffff:x",
            "10.0.0.1",
            "127.0.0.256",
            "1:0:0:0:0:0:0:1",
            "example.com",
        ] {
            assert!(!is_loopback(host), "{host}");
        }
        assert_eq!(read_cidr("::ffff:10.0.0.0/95"), None);
        assert_eq!(read_cidr("10.0.0.0/08"), None);
        assert_eq!(read_cidr("[10.0.0.0]/8"), None);
        assert_eq!(read_cidr("[fd00::/8"), None);
        assert_eq!(read_cidr("[fd[00::]/8"), None);
        assert_eq!(read_cidr("fd[00::/8"), None);
        assert_eq!(read_cidr("10.0.0./8"), None);
        assert_eq!(read_cidr("[fd00::g]/8"), None);
        assert_eq!(read_cidr("10.0.0.0"), None);
        assert_eq!(read_cidr("10.1/16"), Some((vec![10, 0, 0, 1], 16)));
        assert_eq!(read_entry("[::1]:x"), ("::1", 0));
        assert_eq!(
            read_entry("host:99999999999999999999999"),
            ("host", u64::MAX)
        );
        assert_eq!(
            trailing_port("host:99999999999999999999999"),
            ("host", u64::MAX)
        );
        assert_eq!(trailing_port(":80"), (":80", 0));
        assert_eq!(split_host_and_port("[::1] : 80"), ("[::1]", Some("80")));
        assert_eq!(split_host_and_port("[::1]"), ("[::1]", None));
        assert_eq!(split_host_and_port("host:"), ("host", None));
        assert!(!names("", "example.com", Some(80)));
        assert!(!probe_names("example.com:80", "example.com", None));
        assert!(probe_names("example.com:80", "example.com", Some(80)));
    }
}
