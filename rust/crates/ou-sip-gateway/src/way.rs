//! The way to the other end of a call: the address it named in its Contact, by way of the proxies
//! that asked to stay between the two (RFC 3261, 12.1, 12.2.1.1 and 16.12.1).

use std::net::SocketAddr;
use std::time::Duration;

use ou_config::js::{is_whitespace, trim};
use tokio::time::timeout;

use crate::js;
use crate::sip_message::SipMessage;
use crate::transport::resolve_host_ipv4;

/// For how long the name of a station is looked up.
const FINDS_A_NAME_WITHIN: Duration = Duration::from_secs(1);

/// Where a `sip:` or `sips:` (any case) that `text` starts with ends.
fn scheme_at_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if !bytes.get(..3)?.eq_ignore_ascii_case(b"sip") {
        return None;
    }
    match (bytes.get(3), bytes.get(4)) {
        (Some(b's' | b'S'), Some(b':')) => Some(5),
        (Some(b':'), _) => Some(4),
        _ => None,
    }
}

/// The URI a Contact, a From or a Record-Route names (`extractSipContactUri`): the one in angle
/// brackets, else the first bare `sip:` or `sips:` URI. Empty when there is none.
pub(crate) fn uri_in(header_value: &str) -> String {
    let raw = trim(header_value);
    // /<(sips?:[^>]+)>/i
    for (index, _) in raw.match_indices('<') {
        let inner = &raw[index + 1..];
        let Some(scheme_end) = scheme_at_start(inner) else {
            continue;
        };
        match inner[scheme_end..].find('>') {
            Some(0) => {}
            Some(close) => return js::trim_string(&inner[..scheme_end + close]),
            // None of those that follow is closed either.
            None => break,
        }
    }
    // /(sips?:[^\s;>]+)/i
    for (index, _) in raw.char_indices() {
        let rest = &raw[index..];
        let Some(scheme_end) = scheme_at_start(rest) else {
            continue;
        };
        let uri = &rest[scheme_end..];
        let end = uri
            .find(|ch: char| ch == ';' || ch == '>' || is_whitespace(ch))
            .unwrap_or(uri.len());
        if end > 0 {
            return js::trim_string(&rest[..scheme_end + end]);
        }
    }
    String::new()
}

/// `line` cut at its commas, but for those in a URI or in a quoted name.
fn elements(line: &str) -> Vec<&str> {
    let (mut elements, mut start) = (Vec::new(), 0);
    let (mut is_in_uri, mut is_quoted, mut is_escaped) = (false, false, false);
    for (at, ch) in line.char_indices() {
        match ch {
            _ if is_escaped => is_escaped = false,
            '\\' if is_quoted => is_escaped = true,
            '"' if !is_in_uri => is_quoted = !is_quoted,
            '<' if !is_quoted => is_in_uri = true,
            '>' if !is_quoted => is_in_uri = false,
            ',' if !is_in_uri && !is_quoted => {
                elements.push(trim(&line[start..at]));
                start = at + 1;
            }
            _ => {}
        }
    }
    elements.push(trim(&line[start..]));
    elements.retain(|element| !element.is_empty());
    elements
}

/// What a header names, on several lines or as one list (RFC 3261, 7.3.1).
fn listed(message: &SipMessage, name: &str) -> Vec<String> {
    let lines = message.header_values(name).iter();
    lines
        .flat_map(|line| elements(line))
        .map(str::to_string)
        .collect()
}

/// The Contact of whoever sent `message`.
fn contact_of(message: &SipMessage) -> Option<String> {
    let contact = listed(message, "contact");
    Some(uri_in(contact.first()?)).filter(|uri| !uri.is_empty())
}

/// What a URI says of how its address is reached.
struct Station<'a> {
    host: &'a str,
    port: Option<u16>,
    transport: &'a str,
    /// Whether it leaves the Request-URI to the other end, as proxies do since RFC 3261.
    is_loose: bool,
}

impl<'a> Station<'a> {
    fn of(uri: &'a str) -> Option<Self> {
        let address = uri.get(scheme_at_start(uri)?..)?;
        // A user may have the signs that follow an address in its name.
        let address = address.split_once('@').map_or(address, |(_, at)| at);
        let address = address.split('?').next()?;
        let mut parts = address.split(';').map(trim);
        let at = parts.next()?;
        let (host, port) = match at.strip_prefix('[') {
            Some(at) => {
                let (host, port) = at.split_once(']')?;
                (host, port.strip_prefix(':'))
            }
            None => match at.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (at, None),
            },
        };
        let mut station = Self {
            host,
            port: match port {
                Some(port) => Some(port.parse().ok()?),
                None => None,
            },
            transport: if scheme_at_start(uri) == Some(5) {
                "tls"
            } else {
                "udp"
            },
            is_loose: false,
        };
        for part in parts {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            if name.eq_ignore_ascii_case("transport") {
                station.transport = value;
            }
            station.is_loose |= name.eq_ignore_ascii_case("lr");
        }
        Some(station)
    }
}

/// The way of what the gateway sends inside a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Way {
    /// The other end.
    target: String,
    /// Whether that is its Contact. Else it is only whom the call is with, and what is sent goes
    /// the way the call began.
    is_contact: bool,
    /// The proxies between the two, the nearest first.
    proxies: Vec<String>,
}

impl Way {
    /// To whoever took a call of the gateway's with `answer`. `dialled` is who was called, for an
    /// answer that names nobody.
    pub(crate) fn of_answer(answer: &SipMessage, dialled: &str) -> Self {
        let mut proxies = listed(answer, "record-route");
        proxies.reverse();
        let contact = contact_of(answer);
        Self {
            is_contact: contact.is_some(),
            target: contact.unwrap_or_else(|| dialled.to_string()),
            proxies,
        }
    }

    /// To the caller `invite` is of. `caller` is their address, for an INVITE that names none.
    pub(crate) fn of_invite(invite: &SipMessage, caller: String) -> Self {
        let from = || Some(uri_in(invite.header("from")?)).filter(|uri| !uri.is_empty());
        let contact = contact_of(invite);
        Self {
            is_contact: contact.is_some(),
            target: contact.or_else(from).unwrap_or(caller),
            proxies: listed(invite, "record-route"),
        }
    }

    /// The other end may be somewhere else from `request` on (RFC 3261, 12.2.2).
    pub(crate) fn follow(&mut self, request: &SipMessage) {
        if let Some(target) = contact_of(request) {
            self.target = target;
            self.is_contact = true;
        }
    }

    /// The Request-URI of a request that goes this way, and its Route lines.
    pub(crate) fn head(&self) -> (String, Vec<String>) {
        let Some((nearest, others)) = self.proxies.split_first() else {
            return (self.target.clone(), Vec::new());
        };
        let uri = uri_in(nearest);
        if Station::of(&uri).is_none_or(|station| station.is_loose) {
            return (self.target.clone(), self.proxies.clone());
        }
        // One of before RFC 3261 takes the Request-URI for its own.
        let mut routes = others.to_vec();
        routes.push(format!("<{}>", self.target));
        (
            uri.split('?').next().unwrap_or_default().to_string(),
            routes,
        )
    }

    /// Where a request that goes this way over UDP is sent: to the nearest station. None when
    /// the other end names none, when that is not reached over UDP, when its resolved address
    /// is blocked by the egress guard, or its name is not known.
    pub(crate) async fn station(&self) -> Option<SocketAddr> {
        let nearest = match self.proxies.first() {
            Some(proxy) => uri_in(proxy),
            None if self.is_contact => self.target.clone(),
            None => return None,
        };
        let station = Station::of(&nearest)?;
        if !station.transport.eq_ignore_ascii_case("udp") {
            return None;
        }
        let address = resolve_host_ipv4(station.host, station.port.unwrap_or(5060));
        let resolved = timeout(FINDS_A_NAME_WITHIN, address).await.ok()?.ok()?;
        if !is_allowed_media_or_route_ip(resolved.ip()) {
            tracing::warn!(
                "Refused SIP Record-Route/Contact target {} blocked by egress guard",
                resolved
            );
            return None;
        }
        Some(resolved)
    }
}

/// Whether `ip` is safe for outbound RTP media or SIP Record-Route/Contact UDP packets under
/// strict production rules (blocking loopback, unspecified, link-local, cloud metadata,
/// multicast, broadcast, and Kubernetes API host addresses).
pub(crate) fn is_allowed_media_or_route_ip_strict(ip: std::net::IpAddr) -> bool {
    ou_http_kit::ssrf::classify_ip(ip) != ou_http_kit::ssrf::AddressTier::Forbidden
}

pub(crate) fn is_allowed_media_or_route_ip(ip: std::net::IpAddr) -> bool {
    (ip.is_loopback() && crate::own_pbx::may_be_called()) || is_allowed_media_or_route_ip_strict(ip)
}

/// The Contact of the gateway: where it takes what the other end asks for inside a call. One that
/// names no transport means UDP (RFC 3263, 4.1).
pub(crate) fn own_contact(user: &str, host: &str, port: u16, transport: &str) -> String {
    match transport {
        "UDP" => format!("<sip:{user}@{host}:{port}>"),
        other => format!(
            "<sip:{user}@{host}:{port};transport={}>",
            other.to_lowercase()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sip_message::parse_sip_message;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn uris() {
        assert_eq!(
            uri_in("\"A\" <sip:a@10.0.0.1:5060;transport=tcp>;expires=60"),
            "sip:a@10.0.0.1:5060;transport=tcp"
        );
        assert_eq!(uri_in("sip:a@10.0.0.1;tag=x"), "sip:a@10.0.0.1");
        assert_eq!(uri_in("<mailto:a@b> sips:z@q"), "sips:z@q");
        assert_eq!(uri_in("nothing"), "");

        assert_eq!(
            own_contact("a", "10.0.0.1", 5060, "UDP"),
            "<sip:a@10.0.0.1:5060>"
        );
        assert_eq!(
            own_contact("a", "10.0.0.1", 49_152, "TLS"),
            "<sip:a@10.0.0.1:49152;transport=tls>"
        );
    }

    #[test]
    fn a_header_with_many_open_brackets_is_read_once() {
        let many = "<sip:".repeat(1_000_000);
        let started = std::time::Instant::now();
        assert_eq!(uri_in(&format!("{many}a@h")).len(), many.len() - 1 + 3);
        assert_eq!(uri_in(&format!("<sip:>{many}")).len(), many.len() - 1);
        assert_eq!(uri_in("<sip:> <sip:a@h> <sip:b@h>"), "sip:a@h");
        assert_eq!(uri_in("<sip:a@h"), "sip:a@h");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_list_is_cut_between_its_elements() {
        assert_eq!(
            elements(r#""A, \"B\", C" <sip:a,b@h;lr>;x=1 , <sip:p2;lr>,"#),
            [r#""A, \"B\", C" <sip:a,b@h;lr>;x=1"#, "<sip:p2;lr>"]
        );
        assert_eq!(elements(" "), [""; 0]);
    }

    /// Host, port, transport, and whether it is loose.
    fn station(uri: &str) -> Option<(&str, Option<u16>, &str, bool)> {
        let station = Station::of(uri)?;
        Some((
            station.host,
            station.port,
            station.transport,
            station.is_loose,
        ))
    }

    #[test]
    fn stations() {
        assert_eq!(
            station("sip:a;b=c?d@pbx.example.com:5070;transport=TCP;lr"),
            Some(("pbx.example.com", Some(5070), "TCP", true))
        );
        assert_eq!(
            station("sip:10.0.0.1;LR=on?x=y"),
            Some(("10.0.0.1", None, "udp", true))
        );
        assert_eq!(
            station("sips:a@[2001:db8::1]:5061"),
            Some(("2001:db8::1", Some(5061), "tls", false))
        );
        assert_eq!(station("sip:a@h:x"), None);
        assert_eq!(station("tel:+14155550100"), None);
    }

    fn message(start: &str, lines: &str) -> Result<SipMessage, crate::GatewayError> {
        parse_sip_message(format!("{start}\r\n{lines}\r\n\r\n").as_bytes())
    }

    fn head(way: &Way) -> (String, String) {
        let (request_uri, routes) = way.head();
        (request_uri, routes.join(" "))
    }

    #[tokio::test]
    async fn the_way_to_a_phone_goes_back_through_the_proxies_of_its_answer() -> TestResult {
        let answer = message(
            "SIP/2.0 200 OK",
            "Record-Route: <sip:10.0.0.3;lr>, <sip:10.0.0.2:5062;lr>\r\nRecord-Route: <sip:10.0.0.1:5061;lr>\r\nContact: <sip:phone@10.0.0.4:5064>",
        )?;
        let mut way = Way::of_answer(&answer, "sip:5001@pbx.example.com");
        let proxies = "<sip:10.0.0.1:5061;lr> <sip:10.0.0.2:5062;lr> <sip:10.0.0.3;lr>";
        assert_eq!(
            head(&way),
            ("sip:phone@10.0.0.4:5064".to_string(), proxies.to_string())
        );
        assert_eq!(way.station().await, Some("10.0.0.1:5061".parse()?));

        // The phone moves, the proxies stay.
        way.follow(&message("INVITE sip:a@b SIP/2.0", "Contact: <sip:new@h>")?);
        way.follow(&message("UPDATE sip:a@b SIP/2.0", "Subject: Nothing")?);
        assert_eq!(head(&way), ("sip:new@h".to_string(), proxies.to_string()));

        // One that names nobody is where the call was placed.
        let answer = message("SIP/2.0 200 OK", "To: <sip:a@b>")?;
        let way = Way::of_answer(&answer, "sip:5001@10.0.0.5");
        assert_eq!(head(&way), ("sip:5001@10.0.0.5".to_string(), String::new()));
        assert_eq!(way.station().await, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_way_to_a_caller_goes_back_through_the_proxies_of_their_invite() -> TestResult {
        let invite = message(
            "INVITE sip:oncall@gateway SIP/2.0",
            "Record-Route: <sip:10.0.0.1;lr>\r\nRecord-Route: <sip:10.0.0.2;lr>\r\nContact: <sip:caller@10.0.0.3>\r\nFrom: <sip:caller@pbx.example.com>;tag=1",
        )?;
        let way = Way::of_invite(&invite, "sip:unknown@10.0.0.9".to_string());
        assert_eq!(
            head(&way),
            (
                "sip:caller@10.0.0.3".to_string(),
                "<sip:10.0.0.1;lr> <sip:10.0.0.2;lr>".to_string()
            )
        );
        assert_eq!(way.station().await, Some("10.0.0.1:5060".parse()?));

        for (lines, target) in [
            ("From: <sip:caller@10.0.0.6>;tag=1", "sip:caller@10.0.0.6"),
            ("From: nobody", "sip:unknown@10.0.0.9"),
        ] {
            let invite = message("INVITE sip:oncall@gateway SIP/2.0", lines)?;
            let way = Way::of_invite(&invite, "sip:unknown@10.0.0.9".to_string());
            assert_eq!(head(&way), (target.to_string(), String::new()));
            assert_eq!(way.station().await, None);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_proxy_of_before_rfc_3261_gets_the_request_uri() -> TestResult {
        let answer = message(
            "SIP/2.0 200 OK",
            "Record-Route: <sip:10.0.0.2;lr>\r\nRecord-Route: <sip:a@10.0.0.1:5061?x=y>\r\nContact: <sip:phone@10.0.0.3>",
        )?;
        let way = Way::of_answer(&answer, "sip:5001@h");
        assert_eq!(
            head(&way),
            (
                "sip:a@10.0.0.1:5061".to_string(),
                "<sip:10.0.0.2;lr> <sip:phone@10.0.0.3>".to_string()
            )
        );
        assert_eq!(way.station().await, Some("10.0.0.1:5061".parse()?));
        Ok(())
    }

    #[tokio::test]
    async fn a_station_that_is_not_reached_over_udp_has_no_address() -> TestResult {
        for contact in [
            "<sip:phone@10.0.0.4;transport=tcp>",
            "<sips:phone@10.0.0.4>",
            "<sip:phone@phone.invalid>",
            "<sip:phone@169.254.169.254:5060>",
            "<sip:phone@224.0.0.1:5060>",
            "<sip:phone@0.0.0.0:5060>",
        ] {
            let answer = message("SIP/2.0 200 OK", &format!("Contact: {contact}"))?;
            assert_eq!(
                Way::of_answer(&answer, "").station().await,
                None,
                "{contact}"
            );
        }
        for blocked in [
            "127.0.0.1",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "0.0.0.0",
            "::1",
            "fd00:ec2::254",
        ] {
            assert!(
                !is_allowed_media_or_route_ip_strict(blocked.parse()?),
                "must block {blocked}"
            );
        }
        assert!(is_allowed_media_or_route_ip_strict("10.0.0.5".parse()?));
        assert!(is_allowed_media_or_route_ip_strict(
            "93.184.216.34".parse()?
        ));
        Ok(())
    }
}
