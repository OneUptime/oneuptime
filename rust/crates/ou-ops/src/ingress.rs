//! Where the install scripts ask OneUptime on this server: the ingress, where
//! ONEUPTIME_HTTP_PORT publishes it (FollowIngressPort.js), never at HOST.

use crate::settings::Settings;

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
/// port nor an address and a port.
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
    let bare = address
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(address);
    let address = if bare.contains(':') {
        format!("[{bare}]")
    } else {
        bare.to_string()
    };
    Some((address, port.parse().unwrap_or_default()))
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
