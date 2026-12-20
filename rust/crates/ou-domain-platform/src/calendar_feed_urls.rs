//! Subscription URLs and host/protocol deployment warnings for on-call and
//! scheduled-maintenance calendar feeds.
//!
//! Direct port of Node's `OnCallCalendarFeedUrls`, `MaintenanceCalendarFeedUrls`,
//! `CalendarSubscriptionLinks`, and `HostAddressUtil.stripPort` (at `9d77202ce4e`):
//!
//! - Every URL is built from the installation's own `HOST` and `HTTP_PROTOCOL`,
//!   never from a caller-supplied `Host` header.
//! - `webcal` always uses `webcal://` (never `webcals://`, which iOS refuses).
//! - `googleAdd` encodes the `webcal://` address into Google Calendar's `cid`
//!   query parameter (given `https://`, Google answers "Unable to add calendar").
//! - `hostWarning`, `protocolWarning`, and `privateHost` match Node's exact
//!   messages and classification rules.

use crate::state::CalendarFeedKind;
use serde::Serialize;

/// Public API prefix mounted under `/api` for on-call calendar feeds.
pub const ON_CALL_CALENDAR_ROUTE_PREFIX: &str = "/on-call-calendar";
/// Public API prefix mounted under `/api` for scheduled-maintenance calendar feeds.
pub const SCHEDULED_MAINTENANCE_CALENDAR_ROUTE_PREFIX: &str = "/scheduled-maintenance-calendar";

/// File name of a personal on-call calendar feed.
pub const PERSONAL_FEED_FILE_NAME: &str = "shifts.ics";
/// File name of a schedule on-call calendar feed.
pub const SCHEDULE_FEED_FILE_NAME: &str = "schedule.ics";
/// File name of a project-wide on-call calendar feed.
pub const PROJECT_FEED_FILE_NAME: &str = "project.ics";
/// File name of a project-wide scheduled-maintenance calendar feed.
pub const MAINTENANCE_FEED_FILE_NAME: &str = "maintenance.ics";

/// Google Calendar add-by-URL deep link prefix (`GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX`).
pub const GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX: &str =
    "https://calendar.google.com/calendar/r?cid=";

/// The subscription scheme handed to Apple Calendar and Outlook (`WEBCAL_SCHEME`).
pub const WEBCAL_SCHEME: &str = "webcal://";

/// Warning shown when `HOST` is empty or a loopback address (`OnCallCalendarFeedUrls.HOST_WARNING`).
pub const HOST_WARNING: &str = "HOST is not set to a public address, so calendar apps outside this machine cannot reach this link. Set HOST to the address your team uses to open OneUptime.";

/// Warning shown for on-call feeds when `HTTP_PROTOCOL` is plain `http`
/// (`OnCallCalendarFeedUrls.PROTOCOL_WARNING`).
pub const ON_CALL_PROTOCOL_WARNING: &str = "HTTP_PROTOCOL is http, so this link travels unencrypted. Anyone who can see the traffic can read the link and the shifts it serves; serve OneUptime over https to fix this.";

/// Warning shown for scheduled-maintenance feeds when `HTTP_PROTOCOL` is plain `http`
/// (`MaintenanceCalendarFeedUrls.MAINTENANCE_CALENDAR_PROTOCOL_WARNING`).
pub const MAINTENANCE_PROTOCOL_WARNING: &str = "HTTP_PROTOCOL is http, so this link travels unencrypted. Anyone who can see the traffic can read the link and the maintenance events it serves; serve OneUptime over https to fix this.";

/// Hosts that only ever resolve to the local machine (`LOCAL_HOST_NAMES`).
const LOCAL_HOST_NAMES: &[&str] = &["localhost", "127.0.0.1", "0.0.0.0", "::1", "[::1]"];

/// DNS suffixes that only resolve inside a private network (`PRIVATE_NAME_SUFFIXES`).
const PRIVATE_NAME_SUFFIXES: &[&str] = &[
    ".local",
    ".localdomain",
    ".localhost",
    ".internal",
    ".intranet",
    ".lan",
    ".home",
    ".home.arpa",
    ".corp",
    ".private",
    ".test",
    ".example",
    ".invalid",
];

/// The three subscription URLs of a calendar feed (`FeedUrls` / `CalendarSubscriptionLinkSet`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarSubscriptionLinks {
    /// The feed address as the server serves it (`http://` on a plain-http install).
    pub https: String,
    /// The same address under `webcal://` (never `webcals://`).
    pub webcal: String,
    /// Google Calendar's add-by-URL deep link with the `webcal://` URL encoded in `cid`.
    pub google_add: String,
}

/// Normalizes `HOST` by trimming whitespace, stripping any leading URL scheme
/// (`^[a-zA-Z][a-zA-Z0-9+.-]*://`), and removing trailing slashes
/// (`OnCallCalendarFeedUrls.normalizeHost`).
pub fn normalize_host(host: &str) -> String {
    let mut value = host.trim();
    if let Some((scheme, rest)) = value.split_once("://") {
        let mut bytes = scheme.bytes();
        let valid_scheme = bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
        if valid_scheme {
            value = rest;
        }
    }
    value.trim_end_matches('/').to_string()
}

/// Strips an optional `:port` from a host string (`HostAddressUtil.stripPort`):
/// - a bracketed IPv6 host keeps its brackets (`"[2001:db8::1]:8443"` -> `"[2001:db8::1]"`);
/// - an unbracketed IPv6 literal with multiple colons is returned untouched;
/// - a hostname or IPv4 literal loses its single `:port` suffix.
pub fn strip_port(host_and_port: &str) -> &str {
    let value = host_and_port.trim();
    if value.starts_with('[') {
        if let Some(closing) = value.find(']') {
            return &value[..=closing];
        }
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => &value[..first],
        _ => value,
    }
}

/// Percent-encodes `input` identically to JavaScript's `encodeURIComponent`
/// (ECMA-262: leaves `A-Z a-z 0-9 - _ . ! ~ * ' ( )` unencoded).
pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Normalizes configured `HTTP_PROTOCOL` to `"https"` or `"http"`.
fn normalize_protocol(http_protocol: &str) -> &'static str {
    if http_protocol
        .trim()
        .trim_end_matches("://")
        .eq_ignore_ascii_case("https")
    {
        "https"
    } else {
        "http"
    }
}

/// Rewrites `http://`, `https://`, `webcal://`, or `webcals://` (case-insensitive)
/// to `webcal://`, leaving any other scheme untouched (`CalendarSubscriptionLinks.toWebcalUrl`).
pub fn to_webcal_url(feed_url: &str) -> String {
    let value = feed_url.trim();
    if let Some((scheme, rest)) = value.split_once("://") {
        if scheme.eq_ignore_ascii_case("http")
            || scheme.eq_ignore_ascii_case("https")
            || scheme.eq_ignore_ascii_case("webcal")
            || scheme.eq_ignore_ascii_case("webcals")
        {
            return format!("{WEBCAL_SCHEME}{rest}");
        }
    }
    value.to_string()
}

/// Builds Google Calendar's add-by-URL deep link with the `webcal://` address
/// percent-encoded into `cid` (`CalendarSubscriptionLinks.buildGoogleCalendarUrl`).
pub fn build_google_calendar_url(feed_url: &str) -> String {
    let webcal = to_webcal_url(feed_url);
    format!(
        "{GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX}{}",
        encode_uri_component(&webcal)
    )
}

/// Builds the full `{ https, webcal, googleAdd }` link set from a feed URL
/// (`CalendarSubscriptionLinks.build`).
pub fn build_subscription_links(feed_url: &str) -> CalendarSubscriptionLinks {
    let https = feed_url.trim().to_string();
    let webcal = to_webcal_url(&https);
    let google_add = format!(
        "{GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX}{}",
        encode_uri_component(&webcal)
    );
    CalendarSubscriptionLinks {
        https,
        webcal,
        google_add,
    }
}

/// Returns the route path (without `/api`) for a feed kind and capability token.
pub fn get_feed_route_path(kind: CalendarFeedKind, token: &str) -> String {
    let encoded = encode_uri_component(token);
    match kind {
        CalendarFeedKind::OnCallUser => {
            format!("{ON_CALL_CALENDAR_ROUTE_PREFIX}/user/{encoded}/{PERSONAL_FEED_FILE_NAME}")
        }
        CalendarFeedKind::OnCallSchedule => {
            format!("{ON_CALL_CALENDAR_ROUTE_PREFIX}/schedule/{encoded}/{SCHEDULE_FEED_FILE_NAME}")
        }
        CalendarFeedKind::OnCallProject => {
            format!("{ON_CALL_CALENDAR_ROUTE_PREFIX}/project/{encoded}/{PROJECT_FEED_FILE_NAME}")
        }
        CalendarFeedKind::ScheduledMaintenanceProject => format!(
            "{SCHEDULED_MAINTENANCE_CALENDAR_ROUTE_PREFIX}/project/{encoded}/{MAINTENANCE_FEED_FILE_NAME}"
        ),
    }
}

/// Returns the public path including the `/api` prefix for a feed kind and token.
pub fn get_feed_path(kind: CalendarFeedKind, token: &str) -> String {
    format!("/api{}", get_feed_route_path(kind, token))
}

/// Builds `{ https, webcal, googleAdd }` from the instance's `host` and `http_protocol`
/// (`OnCallCalendarFeedUrls.buildFeedUrls` / `MaintenanceCalendarFeedUrls.buildFeedUrls`).
pub fn build_feed_urls(
    kind: CalendarFeedKind,
    token: &str,
    host: &str,
    http_protocol: &str,
) -> CalendarSubscriptionLinks {
    let protocol = normalize_protocol(http_protocol);
    let host = normalize_host(host);
    let path = get_feed_path(kind, token);
    build_subscription_links(&format!("{protocol}://{host}{path}"))
}

/// Non-`None` when `HOST` is empty or a loopback address (`OnCallCalendarFeedUrls.getHostWarning`).
pub fn get_host_warning(host: &str) -> Option<&'static str> {
    let value = normalize_host(host);
    if value.is_empty() {
        return Some(HOST_WARNING);
    }
    let without_port = strip_port(&value).to_ascii_lowercase();
    if LOCAL_HOST_NAMES.contains(&without_port.as_str()) {
        return Some(HOST_WARNING);
    }
    None
}

/// Returns the host without its port when it is a private address that remote
/// calendar servers (Google Calendar, Outlook on the web) cannot reach, or `None`
/// when it is public or already warned about by [`get_host_warning`]
/// (`OnCallCalendarFeedUrls.getPrivateHost`).
pub fn get_private_host(host: &str) -> Option<String> {
    let value = normalize_host(host);
    if value.is_empty() || get_host_warning(&value).is_some() {
        return None;
    }

    let without_port = strip_port(&value);
    if without_port.is_empty() {
        return None;
    }

    let name = without_port.to_ascii_lowercase();

    if name.starts_with('[') {
        let address = name
            .strip_prefix('[')
            .map(|s| s.strip_suffix(']').unwrap_or(s))
            .unwrap_or("");
        return is_private_ipv6_prefix(address).then(|| without_port.to_string());
    }

    // Unbracketed IPv6 literal (no port can follow it).
    if name.contains(':') {
        return is_private_ipv6_prefix(&name).then(|| without_port.to_string());
    }

    if let Some((first, second)) = parse_ipv4_first_two_octets(&name) {
        let is_private = first == 10
            || (first == 172 && (16..=31).contains(&second))
            || (first == 192 && second == 168)
            || (first == 100 && (64..=127).contains(&second))
            || (first == 169 && second == 254)
            || first == 127
            || first == 0;
        return is_private.then(|| without_port.to_string());
    }

    let bare_name = name.strip_suffix('.').unwrap_or(&name);
    if !bare_name.contains('.') {
        return Some(without_port.to_string());
    }

    for suffix in PRIVATE_NAME_SUFFIXES {
        if bare_name.ends_with(suffix) {
            return Some(without_port.to_string());
        }
    }

    None
}

/// Non-`None` when `HTTP_PROTOCOL` is not `https`
/// (`OnCallCalendarFeedUrls.getProtocolWarning` / `MaintenanceCalendarFeedUrls.getProtocolWarning`).
pub fn get_protocol_warning(kind: CalendarFeedKind, http_protocol: &str) -> Option<&'static str> {
    if normalize_protocol(http_protocol) == "https" {
        return None;
    }
    Some(match kind {
        CalendarFeedKind::ScheduledMaintenanceProject => MAINTENANCE_PROTOCOL_WARNING,
        CalendarFeedKind::OnCallUser
        | CalendarFeedKind::OnCallSchedule
        | CalendarFeedKind::OnCallProject => ON_CALL_PROTOCOL_WARNING,
    })
}

/// Matches Node's `/^(f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):/` on a lowercased address:
/// `fc00::/7` (unique local) and `fe80::/10` (link local) with all 4 hex digits
/// in the first group (`"fc::1"` is `00fc::1`, public).
fn is_private_ipv6_prefix(address: &str) -> bool {
    let bytes = address.as_bytes();
    if bytes.len() < 5 || bytes[0] != b'f' || bytes[4] != b':' {
        return false;
    }
    let is_lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let is_ula =
        matches!(bytes[1], b'c' | b'd') && is_lower_hex(bytes[2]) && is_lower_hex(bytes[3]);
    let is_link_local =
        bytes[1] == b'e' && matches!(bytes[2], b'8' | b'9' | b'a' | b'b') && is_lower_hex(bytes[3]);
    is_ula || is_link_local
}

/// Matches Node's `/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/` and returns the first
/// two numeric groups.
fn parse_ipv4_first_two_octets(name: &str) -> Option<(u16, u16)> {
    let mut parts = name.split('.');
    let p0 = parts.next()?;
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let p3 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let is_1_to_3_digits =
        |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !is_1_to_3_digits(p0)
        || !is_1_to_3_digits(p1)
        || !is_1_to_3_digits(p2)
        || !is_1_to_3_digits(p3)
    {
        return None;
    }
    Some((p0.parse().ok()?, p1.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOP_";

    #[test]
    fn route_and_public_paths_match_node_and_encode_unsafe_tokens() {
        assert_eq!(
            get_feed_route_path(CalendarFeedKind::OnCallUser, TOKEN),
            format!("/on-call-calendar/user/{TOKEN}/shifts.ics")
        );
        assert_eq!(
            get_feed_route_path(CalendarFeedKind::OnCallSchedule, TOKEN),
            format!("/on-call-calendar/schedule/{TOKEN}/schedule.ics")
        );
        assert_eq!(
            get_feed_route_path(CalendarFeedKind::OnCallProject, TOKEN),
            format!("/on-call-calendar/project/{TOKEN}/project.ics")
        );
        assert_eq!(
            get_feed_route_path(CalendarFeedKind::ScheduledMaintenanceProject, TOKEN),
            format!("/scheduled-maintenance-calendar/project/{TOKEN}/maintenance.ics")
        );
        assert_eq!(
            get_feed_path(CalendarFeedKind::OnCallUser, TOKEN),
            format!("/api/on-call-calendar/user/{TOKEN}/shifts.ics")
        );
        assert_eq!(
            get_feed_route_path(CalendarFeedKind::OnCallUser, "a/b?c"),
            "/on-call-calendar/user/a%2Fb%3Fc/shifts.ics"
        );
    }

    #[test]
    fn build_feed_urls_produces_https_webcal_and_google_add_for_https_and_http() {
        for kind in [
            CalendarFeedKind::OnCallUser,
            CalendarFeedKind::OnCallSchedule,
            CalendarFeedKind::OnCallProject,
            CalendarFeedKind::ScheduledMaintenanceProject,
        ] {
            let urls = build_feed_urls(kind, TOKEN, "oneuptime.example.com", "https");
            let path = get_feed_path(kind, TOKEN);
            assert_eq!(urls.https, format!("https://oneuptime.example.com{path}"));
            assert_eq!(urls.webcal, format!("webcal://oneuptime.example.com{path}"));
            assert!(!urls.webcal.starts_with("webcals://"));
            assert_eq!(
                urls.google_add,
                format!(
                    "{GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX}{}",
                    encode_uri_component(&urls.webcal)
                )
            );
            let cid = urls
                .google_add
                .strip_prefix(GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX)
                .unwrap_or_default();
            assert!(!cid.contains('/'));
            assert!(!cid.contains(':'));
            assert!(cid.starts_with("webcal%3A%2F%2F"));
        }

        // Plain http install: https key still holds http://, webcal is webcal://, never webcals://.
        let http_urls = build_feed_urls(
            CalendarFeedKind::OnCallSchedule,
            TOKEN,
            "oneuptime.internal:3002",
            "http",
        );
        assert_eq!(
            http_urls.https,
            format!(
                "http://oneuptime.internal:3002/api/on-call-calendar/schedule/{TOKEN}/schedule.ics"
            )
        );
        assert_eq!(
            http_urls.webcal,
            format!("webcal://oneuptime.internal:3002/api/on-call-calendar/schedule/{TOKEN}/schedule.ics")
        );
        assert!(!http_urls.webcal.starts_with("webcals://"));

        // Scheme and trailing slashes on HOST are stripped.
        let normalized = build_feed_urls(
            CalendarFeedKind::OnCallUser,
            TOKEN,
            "https://oneuptime.example.com/",
            "https://",
        );
        assert_eq!(
            normalized.https,
            format!("https://oneuptime.example.com/api/on-call-calendar/user/{TOKEN}/shifts.ics")
        );
        assert!(!normalized.https.contains("//api"));
        assert!(!normalized.https.contains("https://https://"));

        // IPv6 host keeps brackets and port intact.
        let ipv6 = build_feed_urls(
            CalendarFeedKind::OnCallSchedule,
            TOKEN,
            "[2001:db8::1]:8443",
            "https",
        );
        assert_eq!(
            ipv6.https,
            format!(
                "https://[2001:db8::1]:8443/api/on-call-calendar/schedule/{TOKEN}/schedule.ics"
            )
        );
        assert_eq!(
            ipv6.webcal,
            format!(
                "webcal://[2001:db8::1]:8443/api/on-call-calendar/schedule/{TOKEN}/schedule.ics"
            )
        );
    }

    #[test]
    fn to_webcal_url_never_produces_webcals_and_keeps_non_web_schemes() {
        assert_eq!(
            to_webcal_url("webcals://oneuptime.example.com/a.ics"),
            "webcal://oneuptime.example.com/a.ics"
        );
        assert_eq!(
            to_webcal_url("HTTPS://oneuptime.example.com/a.ics?schedule=1"),
            "webcal://oneuptime.example.com/a.ics?schedule=1"
        );
        assert_eq!(
            to_webcal_url("ftp://oneuptime.example.com/a.ics"),
            "ftp://oneuptime.example.com/a.ics"
        );
    }

    #[test]
    fn host_warning_matches_node_cases() {
        for host in [
            "",
            "   ",
            "localhost",
            "localhost:3002",
            "127.0.0.1",
            "127.0.0.1:80",
            "0.0.0.0",
            "[::1]:3002",
            "[::1]",
            "::1",
            "http://localhost/",
        ] {
            assert_eq!(get_host_warning(host), Some(HOST_WARNING), "{host:?}");
            // Never reported twice by privateHost.
            assert_eq!(get_private_host(host), None, "{host:?}");
        }

        for host in [
            "oneuptime.example.com",
            "oneuptime.example.com:8443",
            "10.0.0.12",
            "10.0.0.12:3002",
            "oneuptime.internal",
            "[2001:db8::1]",
            "[2001:db8::1]:8443",
            "2001:db8::1",
            "localhost.example.com",
        ] {
            assert_eq!(get_host_warning(host), None, "{host:?}");
        }
    }

    #[test]
    fn private_host_matches_node_cases() {
        for (host, expected) in [
            ("10.0.0.12", "10.0.0.12"),
            ("10.0.0.12:3002", "10.0.0.12"),
            ("172.16.4.2", "172.16.4.2"),
            ("172.31.255.1:443", "172.31.255.1"),
            ("192.168.1.20", "192.168.1.20"),
            ("100.64.0.7", "100.64.0.7"),
            ("169.254.10.10", "169.254.10.10"),
            ("[fd00::1]", "[fd00::1]"),
            ("[fd12:3456:789a::1]:8443", "[fd12:3456:789a::1]"),
            ("[fe80::1]", "[fe80::1]"),
            ("[FE80::1]:8080", "[FE80::1]"),
            ("fd00:1234::7", "fd00:1234::7"),
            ("oneuptime", "oneuptime"),
            ("ingress:7849", "ingress"),
            ("oneuptime.internal", "oneuptime.internal"),
            ("status.acme.local", "status.acme.local"),
            ("oneuptime.lan", "oneuptime.lan"),
            ("oneuptime.home.arpa", "oneuptime.home.arpa"),
            ("oneuptime.corp", "oneuptime.corp"),
            ("oneuptime.test", "oneuptime.test"),
            ("http://oneuptime.internal:8080/", "oneuptime.internal"),
            ("OneUptime.Internal", "OneUptime.Internal"),
            ("OneUptime.Internal:8080", "OneUptime.Internal"),
        ] {
            assert_eq!(
                get_private_host(host).as_deref(),
                Some(expected),
                "{host:?}"
            );
        }

        for host in [
            "oneuptime.com",
            "oneuptime.example.com",
            "status.acme.io:8443",
            "8.8.8.8",
            "172.32.0.1",
            "172.15.0.1",
            "100.128.0.1",
            "192.169.0.1",
            "[2001:db8::1]",
            "2001:db8::1",
            "[fc::1]",
            "internal.acme.com",
            "local.acme.com",
            "lan.party.org",
            ":8080",
        ] {
            assert_eq!(get_private_host(host), None, "{host:?}");
        }
    }

    #[test]
    fn protocol_warning_matches_node_cases() {
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::OnCallUser, "http"),
            Some(ON_CALL_PROTOCOL_WARNING)
        );
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::OnCallSchedule, "http://"),
            Some(ON_CALL_PROTOCOL_WARNING)
        );
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::OnCallProject, "https"),
            None
        );
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::OnCallProject, "HTTPS://"),
            None
        );
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::ScheduledMaintenanceProject, "http"),
            Some(MAINTENANCE_PROTOCOL_WARNING)
        );
        assert_eq!(
            get_protocol_warning(CalendarFeedKind::ScheduledMaintenanceProject, "https"),
            None
        );
    }

    #[test]
    fn normalize_host_matches_node_cases() {
        for (input, expected) in [
            ("example.com", "example.com"),
            ("https://example.com", "example.com"),
            ("http://example.com/", "example.com"),
            ("example.com///", "example.com"),
            ("  example.com:3002  ", "example.com:3002"),
            ("", ""),
        ] {
            assert_eq!(normalize_host(input), expected, "{input:?}");
        }
    }
}
