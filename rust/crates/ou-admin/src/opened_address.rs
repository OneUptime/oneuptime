//! Where OneUptime was opened, against HOST and HTTP_PROTOCOL (#14998, the
//! Node release's `OpenedAddressUtil` and `addressMismatchFinding`, #12777).
//!
//! Every link OneUptime builds - in an email, an SMS, a page's own requests
//! to the API - starts with `HTTP_PROTOCOL://HOST`. An admin who opens the
//! Admin Dashboard at `https://oneuptime.example.com` while HOST is
//! `localhost` and HTTP_PROTOCOL is `http` gets emails whose links point at
//! `http://localhost`, and nothing said so.
//!
//! The Admin Dashboard sends where it was opened (`window.location.origin`)
//! to `GET /api/admin/health/doctor` as `openedAt`, and the answer then says
//! the mismatch, with the fix for how this server was installed
//! ([`with_address_mismatch`]). The request's own Host and protocol are not
//! compared, and the doctors' cluster-key POST never carries an address.
//! Opened on this computer (localhost, 127.0.0.0/8, `[::1]`) while HOST is
//! another name is not a mismatch: that is the server itself, or a tunnel to
//! it.

use std::net::Ipv6Addr;

use ou_config::setup::InstallKind;
use serde_json::Value;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The finding (`InstallationHealthFindingId.AddressMismatch`).
pub const ADDRESS_MISMATCH: &str = "address-mismatch";

/// The longest address read: a host name's 253 characters, a protocol and a port.
const MAX_ADDRESS_LENGTH: usize = 300;

/// An address as a browser opens it (`OpenedAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedAddress {
    /// `http` or `https`.
    pub protocol: &'static str,
    /// Lower case, without a trailing dot; an IPv6 address in its brackets.
    pub hostname: String,
    /// The port written, or none for the protocol's own (80, 443).
    pub port: Option<u16>,
}

/// Where OneUptime was opened, and what HOST and HTTP_PROTOCOL make of it
/// (`InstallationHealthAddressMismatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressMismatch {
    /// Where it was opened: `https://oneuptime.example.com`.
    pub opened_at: String,
    /// HOST, as set.
    pub host: String,
    /// HTTP_PROTOCOL, as OneUptime reads it.
    pub http_protocol: &'static str,
    /// Where OneUptime's links point: `http://localhost`.
    pub links_at: String,
    /// What HOST and HTTP_PROTOCOL would be, to match where it was opened.
    pub opened_host: String,
    pub opened_protocol: &'static str,
}

fn default_port(protocol: &str) -> u16 {
    if protocol == "https" {
        443
    } else {
        80
    }
}

/// HTTP_PROTOCOL as OneUptime reads it: `https` only when it says https (`readHttpProtocol`).
pub fn read_http_protocol(value: &str) -> &'static str {
    if value.trim() == "https" {
        "https"
    } else {
        "http"
    }
}

/// Whether `hostname` is a host name a browser opens, as Node's `HOSTNAME` pattern reads one.
fn is_host_name(hostname: &str) -> bool {
    !hostname.is_empty()
        && hostname.split('.').all(|label| {
            let bytes = label.as_bytes();
            let is_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
            let is_inner = |b: u8| is_edge(b) || b == b'-';
            !bytes.is_empty()
                && bytes.len() <= 63
                && bytes.first().copied().is_some_and(is_edge)
                && bytes.last().copied().is_some_and(is_edge)
                && bytes.iter().copied().all(is_inner)
        })
}

/// A port as an authority writes it: 1 to 65535, from one to five digits.
fn read_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok().filter(|port| *port >= 1)
}

/// A host with an optional port, as HOST holds it and an address's authority
/// writes it: `oneuptime.example.com`, `localhost:8080`, `[2001:db8::1]:8080`
/// (`readAuthority`). None for anything else.
pub fn read_authority(value: &str) -> Option<(String, Option<u16>)> {
    let authority = value.trim().to_ascii_lowercase();
    if authority.is_empty() || authority.len() > MAX_ADDRESS_LENGTH {
        return None;
    }
    let (hostname, port_text) = if let Some(rest) = authority.strip_prefix('[') {
        let closing = rest.find(']')?;
        let address = &rest[..closing];
        address.parse::<Ipv6Addr>().ok()?;
        let after = &rest[closing + 1..];
        let port = match after.strip_prefix(':') {
            Some(port) => port.to_string(),
            None if after.is_empty() => String::new(),
            None => return None,
        };
        (format!("[{address}]"), port)
    } else if authority.matches(':').count() > 1 && authority.parse::<Ipv6Addr>().is_ok() {
        // An IPv6 address without brackets has no port: its colons are its own.
        (format!("[{authority}]"), String::new())
    } else {
        let (hostname, port) = match authority.split_once(':') {
            Some((hostname, port)) => (hostname.to_string(), port.to_string()),
            None => (authority.clone(), String::new()),
        };
        let hostname = hostname.strip_suffix('.').unwrap_or(&hostname).to_string();
        if !is_host_name(&hostname) {
            return None;
        }
        (hostname, port)
    };
    if port_text.is_empty() {
        return Some((hostname, None));
    }
    Some((hostname, Some(read_port(&port_text)?)))
}

/// An address a browser opened, as `window.location.origin` writes it
/// (`readOrigin`): none for anything that is not an http or https origin.
pub fn read_origin(value: &str) -> Option<OpenedAddress> {
    if value.len() > MAX_ADDRESS_LENGTH {
        return None;
    }
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let (protocol, rest) = if lower.starts_with("https://") {
        ("https", &value["https://".len()..])
    } else if lower.starts_with("http://") {
        ("http", &value["http://".len()..])
    } else {
        return None;
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| matches!(c, '/' | '?' | '#' | '@' | '\\') || c.is_whitespace())
    {
        return None;
    }
    let (hostname, port) = read_authority(authority)?;
    Some(OpenedAddress {
        protocol,
        hostname,
        port: port.filter(|port| *port != default_port(protocol)),
    })
}

/// The host and the port people would set HOST to: `localhost:8080` (`toHost`).
fn to_host(address: &OpenedAddress) -> String {
    match address.port {
        Some(port) => format!("{}:{port}", address.hostname),
        None => address.hostname.clone(),
    }
}

/// This computer: localhost, 127.0.0.0/8, `[::1]` (`isLoopback`).
pub fn is_loopback(hostname: &str) -> bool {
    let is_ipv4_loopback = || {
        let parts: Vec<&str> = hostname.split('.').collect();
        parts.len() == 4
            && parts[0] == "127"
            && parts.iter().all(|part| {
                !part.is_empty() && part.len() <= 3 && part.bytes().all(|b| b.is_ascii_digit())
            })
    };
    hostname == "localhost"
        || hostname.ends_with(".localhost")
        || is_ipv4_loopback()
        || hostname == "[::1]"
}

/// Where OneUptime was opened, when HOST and HTTP_PROTOCOL make its links
/// point somewhere else (`getMismatch`); none when they agree, and when
/// either side cannot be read.
pub fn address_mismatch(
    opened_at: &str,
    host: &str,
    http_protocol: &str,
) -> Option<AddressMismatch> {
    let opened = read_origin(opened_at)?;
    let host = host.trim();
    let http_protocol = read_http_protocol(http_protocol);
    let (configured_host, configured_port) = read_authority(host)?;
    if is_loopback(&opened.hostname) && !is_loopback(&configured_host) {
        return None;
    }
    let opened_port = opened.port.unwrap_or(default_port(opened.protocol));
    let configured_port = configured_port.unwrap_or(default_port(http_protocol));
    if opened.protocol == http_protocol
        && opened.hostname == configured_host
        && opened_port == configured_port
    {
        return None;
    }
    let opened_host = to_host(&opened);
    Some(AddressMismatch {
        opened_at: format!("{}://{opened_host}", opened.protocol),
        host: host.to_string(),
        http_protocol,
        links_at: format!("{http_protocol}://{host}"),
        opened_host,
        opened_protocol: opened.protocol,
    })
}

/// An address mismatch's finding, worth a look, with the fix for how the
/// server was installed (`addressMismatchFinding`).
pub fn address_mismatch_finding(
    mismatch: &AddressMismatch,
    install_kind: InstallKind,
) -> HealthFinding {
    let catalogue = catalogue();
    let mut built = finding(
        ADDRESS_MISMATCH,
        InstallationHealthLevel::Warn,
        install_kind,
    )
    .value("openedAt", mismatch.opened_at.clone())
    .value("host", mismatch.host.clone())
    .value("httpProtocol", mismatch.http_protocol)
    .value("linksAt", mismatch.links_at.clone())
    .value("openedHost", mismatch.opened_host.clone())
    .value("openedProtocol", mismatch.opened_protocol);
    let own_fix = match install_kind {
        InstallKind::DockerCompose => Some("addressMismatchFix.dockerCompose"),
        InstallKind::Kubernetes => Some("addressMismatchFix.kubernetes"),
        InstallKind::DockerComposeQuickstart => Some("addressMismatchFix.dockerComposeQuickstart"),
        _ => None,
    };
    if let Some(own_fix) = own_fix {
        built = built.fix(catalogue.word(own_fix));
    }
    built.build()
}

/// The level a finding of the answer asks for: a fix first, info last (`worstFirst`).
fn rank(finding: &Value) -> u8 {
    match finding.get("level").and_then(Value::as_str) {
        Some("fix") => 0,
        Some("info") => 2,
        _ => 1,
    }
}

/// `answer` with the address mismatch of the Admin Dashboard that asks, as
/// the check would have found it, in place of any it holds
/// (`withAddressMismatch`): the answer the Workers kept was checked for no
/// one browser.
pub fn with_address_mismatch(mut answer: Value, finding: &HealthFinding) -> Value {
    let Ok(said) = serde_json::to_value(finding) else {
        return answer;
    };
    let Some(findings) = answer.get_mut("findings").and_then(Value::as_array_mut) else {
        return answer;
    };
    findings.retain(|kept| kept.get("id").and_then(Value::as_str) != Some(ADDRESS_MISMATCH));
    findings.push(said);
    // A stable sort keeps each level's order.
    findings.sort_by_key(rank);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_and_host_are_read_as_a_browser_and_host_write_them() {
        assert_eq!(
            read_origin("https://OneUptime.Example.com/"),
            Some(OpenedAddress {
                protocol: "https",
                hostname: "oneuptime.example.com".to_string(),
                port: None,
            })
        );
        assert_eq!(
            read_origin("http://localhost:8080").map(|a| a.port),
            Some(Some(8080))
        );
        // The protocol's own port is no port.
        assert_eq!(
            read_origin("https://a.example:443").map(|a| a.port),
            Some(None)
        );
        assert_eq!(
            read_origin("http://[2001:db8::1]:8080").map(|a| a.hostname),
            Some("[2001:db8::1]".to_string())
        );
        for refused in [
            "null",
            "ftp://a.example",
            "https://a.example/path",
            "https://user@a.example",
            "https://a.example:99999",
            "https://bad host",
        ] {
            assert_eq!(read_origin(refused), None, "{refused}");
        }
        assert_eq!(
            read_authority("[2001:db8::1]:8443"),
            Some(("[2001:db8::1]".to_string(), Some(8443)))
        );
        assert_eq!(
            read_authority("2001:db8::1"),
            Some(("[2001:db8::1]".to_string(), None))
        );
        assert_eq!(
            read_authority("status.example.com."),
            Some(("status.example.com".to_string(), None))
        );
    }

    #[test]
    fn a_mismatch_is_where_the_links_do_not_point_where_it_was_opened() {
        let found = address_mismatch("https://oneuptime.example.com", "localhost", "http")
            .unwrap_or_else(|| AddressMismatch {
                opened_at: String::new(),
                host: String::new(),
                http_protocol: "http",
                links_at: String::new(),
                opened_host: String::new(),
                opened_protocol: "http",
            });
        assert_eq!(found.opened_at, "https://oneuptime.example.com");
        assert_eq!(found.links_at, "http://localhost");
        assert_eq!(found.opened_host, "oneuptime.example.com");
        assert_eq!(found.opened_protocol, "https");
        // They agree, with the protocol's port written or not.
        assert_eq!(
            address_mismatch("https://a.example", "a.example:443", "https"),
            None
        );
        // Opened on the server itself, while HOST is another name.
        assert_eq!(
            address_mismatch("http://127.0.0.1:8080", "status.example.com", "https"),
            None
        );
        // A HOST that cannot be read is another check's to say.
        assert_eq!(address_mismatch("https://a.example", "", "https"), None);
        assert!(address_mismatch("http://localhost:8080", "localhost", "http").is_some());
    }

    #[test]
    fn the_finding_has_the_fix_of_the_install_and_takes_the_place_of_any_kept() {
        let Some(mismatch) = address_mismatch("https://oneuptime.example.com", "localhost", "http")
        else {
            return;
        };
        let said = address_mismatch_finding(&mismatch, InstallKind::Kubernetes);
        assert_eq!(said.level, InstallationHealthLevel::Warn);
        assert_eq!(
            said.sentence,
            "You opened OneUptime at https://oneuptime.example.com (HOST oneuptime.example.com, HTTP_PROTOCOL https), but HOST is localhost and HTTP_PROTOCOL is http, so links in emails and SMS point to http://localhost."
        );
        assert_eq!(
            said.fix_sentence.as_deref(),
            Some("If people open OneUptime at https://oneuptime.example.com, set host to oneuptime.example.com and httpProtocol to https in your Helm values, then run helm upgrade. Otherwise, open OneUptime at http://localhost.")
        );
        let answer = serde_json::json!({
            "findings": [
                { "id": "postgres", "level": "fix" },
                { "id": "address-mismatch", "level": "warn" },
                { "id": "update-available", "level": "info" },
            ]
        });
        let answer = with_address_mismatch(answer, &said);
        let ids: Vec<&str> = answer["findings"]
            .as_array()
            .map(|findings| {
                findings
                    .iter()
                    .filter_map(|finding| finding["id"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            ids,
            vec!["postgres", "address-mismatch", "update-available"]
        );
        assert_eq!(
            answer["findings"][1]["values"]["openedAt"],
            "https://oneuptime.example.com"
        );
    }
}
