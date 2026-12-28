//! Where the install scripts ask OneUptime on this server: the ingress, where
//! ONEUPTIME_HTTP_PORT publishes it (FollowIngressPort.js), never at HOST.

use std::net::IpAddr;

use crate::settings::{assigned_key_of, split_line_ending, unquoted, with_new_value, Settings};

/// The URL settings of the services that reach OneUptime over the host's network.
pub const BUNDLED_URL_SETTINGS: [&str; 2] = [
    "GLOBAL_PROBE_1_ONEUPTIME_URL",
    "GLOBAL_PROBE_2_ONEUPTIME_URL",
];

/// The setting that publishes the ingress.
pub const INGRESS_PORT_SETTING: &str = "ONEUPTIME_HTTP_PORT";
/// The setting that makes the ingress take the PROXY protocol.
pub const PROXY_PROTOCOL_SETTING: &str = "INGRESS_PROXY_PROTOCOL";
/// The ingress's port for this server's own requests under the PROXY protocol.
pub const LOCAL_INGRESS_PORT: u16 = 7848;

/// Whether the ingress takes the PROXY protocol: "true" alone.
pub fn reads_proxy_protocol(value: Option<&str>) -> bool {
    value.unwrap_or_default().trim() == "true"
}

fn is_port_number(text: &str) -> bool {
    (1..=5).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Where Compose publishes the ingress: (address, port), the address in
/// brackets for IPv6 and "" for none; `None` when the setting is neither a
/// port nor an IP address and a port.
pub fn published_ingress_of(value: Option<&str>) -> Option<(String, u32)> {
    let given = value.unwrap_or("80").trim();
    let text = if given.is_empty() { "80" } else { given };
    let (address, port) = if is_port_number(text) {
        ("", text)
    } else {
        let colon = text.rfind(':')?;
        let port = &text[colon + 1..];
        if !is_port_number(port) {
            return None;
        }
        (&text[..colon], port)
    };
    let port_num: u32 = port.parse().ok()?;
    if !(1..=65535).contains(&port_num) {
        return None;
    }
    let bare = address
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(address);
    if !bare.is_empty() && bare.parse::<IpAddr>().is_err() {
        return None;
    }
    let address = if bare.contains(':') {
        format!("[{bare}]")
    } else {
        bare.to_string()
    };
    Some((address, port_num))
}

/// The address this server reaches the ingress at.
pub fn connectable_address_of(address: &str) -> String {
    match address {
        "" | "0.0.0.0" => "localhost".to_string(),
        "[::]" => "[::1]".to_string(),
        other => other.to_string(),
    }
}

fn port_suffix_of(port: u32) -> String {
    if port == 80 {
        String::new()
    } else {
        format!(":{port}")
    }
}

/// Where to ask, and the Host header to ask with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressRequest {
    /// `http://127.0.0.1:8080`.
    pub url: String,
    /// `localhost:8080`.
    pub host: String,
}

/// FollowIngressPort.js's `ingressRequestOf`.
pub fn ingress_request_of(value: Option<&str>, proxy_protocol: bool) -> Option<IngressRequest> {
    if proxy_protocol {
        return Some(IngressRequest {
            url: format!("http://127.0.0.1:{LOCAL_INGRESS_PORT}"),
            host: format!("localhost:{LOCAL_INGRESS_PORT}"),
        });
    }
    let (address, port) = published_ingress_of(value)?;
    let suffix = port_suffix_of(port);
    Some(IngressRequest {
        url: format!("http://{}{suffix}", connectable_address_of(&address)),
        host: format!("localhost{suffix}"),
    })
}

/// Where the install scripts ask OneUptime with these settings:
/// `http://localhost` and `localhost` when ONEUPTIME_HTTP_PORT is neither.
pub fn ingress_of(settings: &Settings) -> IngressRequest {
    ingress_request_of(
        settings.get(INGRESS_PORT_SETTING),
        reads_proxy_protocol(settings.get(PROXY_PROTOCOL_SETTING)),
    )
    .unwrap_or_else(|| IngressRequest {
        url: "http://localhost".to_string(),
        host: "localhost".to_string(),
    })
}

/// Where the ingress answers as a URL bundled probes can call (`ingressUrlOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressUrl {
    /// `http://localhost:8080`, `http://[::1]:8080`, `http://10.0.0.5:8080`.
    pub url: String,
    /// The published port.
    pub port: u32,
    /// Published bind address (bracketed for IPv6, `""` for every address).
    pub address: String,
}

/// `FollowIngressPort.js`'s `ingressUrlOf`.
pub fn ingress_url_of(value: Option<&str>, proxy_protocol: bool) -> Option<IngressUrl> {
    if proxy_protocol {
        return Some(IngressUrl {
            url: format!("http://localhost:{LOCAL_INGRESS_PORT}"),
            port: u32::from(LOCAL_INGRESS_PORT),
            address: "127.0.0.1".to_string(),
        });
    }
    let (address, port) = published_ingress_of(value)?;
    let hostname = if address == "127.0.0.1" {
        "localhost".to_string()
    } else {
        connectable_address_of(&address)
    };
    Some(IngressUrl {
        url: format!("http://{hostname}{}", port_suffix_of(port)),
        port,
        address,
    })
}

fn reaches_ingress(hostname: &str, address: &str) -> bool {
    if address.is_empty() {
        return true;
    }
    if address == "0.0.0.0" || address == "127.0.0.1" {
        return hostname == "localhost" || hostname == "127.0.0.1";
    }
    if address == "[::]" || address == "[::1]" {
        return hostname == "[::1]";
    }
    false
}

/// Parses `http://<loopback>[:port][/]` (`LOOPBACK_URL`).
fn parse_loopback_url(value: &str) -> Option<(String, u32)> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower.strip_prefix("http://")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        if let Some(after) = rest.strip_prefix(host) {
            if after.is_empty() {
                return Some((host.to_string(), 80));
            }
            if let Some(port_str) = after.strip_prefix(':') {
                if is_port_number(port_str) {
                    return Some((host.to_string(), port_str.parse().ok()?));
                }
            }
        }
    }
    None
}

/// `FollowIngressPort.js`'s `followedUrl`.
pub fn followed_url(value: &str, ingress: Option<&IngressUrl>) -> Option<String> {
    let ingress = ingress?;
    let (hostname, port) = parse_loopback_url(value)?;
    if port == ingress.port && reaches_ingress(&hostname, &ingress.address) {
        return None;
    }
    Some(ingress.url.clone())
}

/// Result of [`follow_ingress_port`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowResult {
    /// Updated `config.env` contents.
    pub contents: String,
    /// Setting keys whose URLs were moved.
    pub moved: Vec<String>,
    /// The ingress URL they were pointed at, when determinable.
    pub url: Option<String>,
}

/// `FollowIngressPort.js`'s `followIngressPort`: moves bundled probe loopback
/// URLs in `config.env` to match `ONEUPTIME_HTTP_PORT` / `INGRESS_PROXY_PROTOCOL`.
pub fn follow_ingress_port(contents: &str) -> FollowResult {
    let settings = Settings::parse(contents);
    let ingress = ingress_url_of(
        settings.get(INGRESS_PORT_SETTING),
        reads_proxy_protocol(settings.get(PROXY_PROTOCOL_SETTING)),
    );
    let mut moved: Vec<String> = Vec::new();
    let lines: Vec<String> = contents
        .split('\n')
        .map(|line| {
            let Some(key) =
                assigned_key_of(line).filter(|k| BUNDLED_URL_SETTINGS.contains(&k.as_str()))
            else {
                return line.to_string();
            };
            let (body, _) = split_line_ending(line);
            let value = unquoted(body.split_once('=').map_or("", |(_, v)| v).trim());
            let Some(url) = followed_url(&value, ingress.as_ref()) else {
                return line.to_string();
            };
            if !moved.contains(&key) {
                moved.push(key);
            }
            with_new_value(line, &url)
        })
        .collect();
    FollowResult {
        contents: lines.join("\n"),
        moved,
        url: ingress.map(|i| i.url),
    }
}
