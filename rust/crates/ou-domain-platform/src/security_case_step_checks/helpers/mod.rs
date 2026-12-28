//! Pure security-case step-check helpers:
//! - Proxy & CDN address classification (`ProxyAddresses.ts`)
//! - Route attack scope matching (`RouteAttackScope.ts`)
//! - AWS IAM trust & inline policy parsing, provider reach, and equivalence (`AwsTrustPolicy.ts`)
//! - Attack account change extraction across Okta, Entra ID, Google Workspace, and AWS IAM
//!   (`AttackAccountChanges.ts`)

mod account_changes;
mod aws_policy;

pub use account_changes::*;
pub use aws_policy::*;

use crate::security_case_connections::match_rules::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use crate::security_case_context::matches::{
    SecurityCaseMatchedDetectionJson, SecurityCaseMatchesJson,
};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::web_attack::{request_attributes, WEB_ATTACK_KIND_ATTRIBUTE};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

// ============================================================================
// 1. ProxyAddresses (`ProxyAddresses.ts`)
// ============================================================================

/// What stands in front of an app when requests arrive from a proxy address (`ProxyKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// A CDN or edge in front of the app: Cloudflare.
    Cloudflare,
    /// A private address: the load balancer or reverse proxy in front of the app.
    LoadBalancer,
}

/// Cloudflare's published edge ranges (`CLOUDFLARE_RANGES`).
pub const CLOUDFLARE_RANGES: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

pub(super) fn address_to_bits(address: &str) -> Option<Vec<u8>> {
    let canonical = canonical_address(address)?;
    if canonical.contains('.') {
        let mut bits = Vec::with_capacity(32);
        for part in canonical.split('.') {
            let octet: u8 = part.parse().ok()?;
            for shift in (0..8).rev() {
                bits.push((octet >> shift) & 1);
            }
        }
        return (bits.len() == 32).then_some(bits);
    }
    let ip: std::net::Ipv6Addr = canonical.parse().ok()?;
    let mut bits = Vec::with_capacity(128);
    for segment in ip.segments() {
        for shift in (0..16).rev() {
            bits.push(((segment >> shift) & 1) as u8);
        }
    }
    Some(bits)
}

/// Whether `address` falls inside CIDR `range` (`isAddressInRange`).
pub fn is_address_in_range(address: &str, range: &str) -> bool {
    let Some((base, prefix_text)) = range.split_once('/') else {
        return false;
    };
    let (Some(addr_bits), Some(base_bits)) = (address_to_bits(address), address_to_bits(base))
    else {
        return false;
    };
    if addr_bits.len() != base_bits.len() {
        return false;
    }
    let Ok(prefix) = prefix_text.trim().parse::<usize>() else {
        return false;
    };
    if prefix > base_bits.len() {
        return false;
    }
    addr_bits[..prefix] == base_bits[..prefix]
}

/// Proxy kind for one address, or `None` for a visitor's public address (`getProxyKind`).
pub fn get_proxy_kind(address: &str) -> Option<ProxyKind> {
    if CLOUDFLARE_RANGES
        .iter()
        .any(|range| is_address_in_range(address, range))
    {
        return Some(ProxyKind::Cloudflare);
    }
    match get_security_address_scope(address) {
        Some(SecurityAddressScope::Private | SecurityAddressScope::Local) => {
            Some(ProxyKind::LoadBalancer)
        }
        _ => None,
    }
}

/// Proxy kind if every valid address in `addresses` belongs to that single proxy kind
/// (`getProxyOfAddresses`).
pub fn get_proxy_of_addresses(addresses: &[String]) -> Option<ProxyKind> {
    let mut kinds: HashSet<Option<ProxyKind>> = HashSet::new();
    for address in addresses {
        if canonical_address(address).is_some() {
            kinds.insert(get_proxy_kind(address));
        }
    }
    if kinds.len() != 1 {
        return None;
    }
    kinds.into_iter().next().flatten()
}

// ============================================================================
// 2. RouteAttackScope (`RouteAttackScope.ts`)
// ============================================================================

/// How a request's path is held against a route (`RouteMatchKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMatchKind {
    /// The path is the route (with optional trailing slash).
    Exact,
    /// The path starts with it (traversal prefix or truncated long route).
    Prefix,
}

/// Path matching rule for a route (`RouteMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMatch {
    /// Exact or Prefix.
    pub kind: RouteMatchKind,
    /// Path or prefix.
    pub path: String,
}

/// The route, attack kinds, and services for a route-fix check (`RouteAttackScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteAttackScope {
    /// Route as the plan names it.
    pub route: String,
    /// Path match rule.
    pub rule: RouteMatch,
    /// Sorted lowercased `web.attack.kind` values; empty means any.
    pub kinds: Vec<String>,
    /// Sorted OpenTelemetry service UUIDs; empty means any.
    pub service_ids: Vec<String>,
}

/// Longest route the plan names (`ROUTE_MAX_LENGTH`).
pub const ROUTE_MAX_LENGTH: usize = 200;

pub(super) const PATH_ATTACK_MARKERS: &[&str] = &[
    "..", "%2e%2e", "%2e.", ".%2e", "%252e", "%c0%ae", "\\", "%5c",
];

/// Opening matched detection on `SecurityCaseMatchesJson` (`getOpeningMatchedDetection`).
pub fn get_opening_matched_detection_json(
    matches: &SecurityCaseMatchesJson,
) -> Option<&SecurityCaseMatchedDetectionJson> {
    matches
        .detections
        .iter()
        .find(|d| d.is_opening)
        .or_else(|| matches.detections.first())
}

/// Reads an event snapshot's `attributes` object.
pub fn event_attributes(event: &Value) -> Option<&Map<String, Value>> {
    event.get("attributes").and_then(Value::as_object)
}

/// Reads a trimmed string attribute from an event snapshot JSON.
pub fn event_attr(event: &Value, key: &str) -> String {
    event_attributes(event)
        .and_then(|attrs| attrs.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// Reads a top-level trimmed string field from an event snapshot JSON.
pub fn event_field(event: &Value, key: &str) -> String {
    event
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// Reads `(resource_type, resource_id)` from event attributes (`readSecurityLogResource`).
pub fn read_security_log_resource(attributes: &Map<String, Value>) -> Option<(String, String)> {
    let id = attributes
        .get(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
        .and_then(Value::as_str)
        .map(str::trim)?;
    let kind = attributes
        .get(SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE)
        .and_then(Value::as_str)
        .map(str::trim)?;
    if kind.is_empty() || Uuid::try_parse(id).is_err() {
        return None;
    }
    Some((kind.to_string(), id.to_string()))
}

/// Path portion of a URL (strips scheme/host, query, and fragment; `getUrlPath`).
pub fn get_url_path(url: &str) -> String {
    let mut path = url.trim();
    if let Some(scheme_end) = path.find("://") {
        let after_scheme = &path[scheme_end + 3..];
        path = match after_scheme.find('/') {
            Some(pos) => &after_scheme[pos..],
            None => "/",
        };
    }
    let end = path.find(['?', '#']).unwrap_or(path.len());
    path[..end].to_string()
}

/// Path a matched request went to: its `http.route`, else its `url.original` path
/// (`getEventRequestPath`).
pub fn get_event_request_path(event: &Value) -> String {
    let route = event_attr(event, request_attributes::ROUTE);
    if !route.is_empty() {
        return get_url_path(&route);
    }
    let url = event_attr(event, request_attributes::URL);
    get_url_path(&url)
}

/// How requests are held against `route` (`getRouteMatch`).
pub fn get_route_match(route: &str) -> RouteMatch {
    let lowered = route.to_ascii_lowercase();
    let mut attack_at: Option<usize> = None;
    for marker in PATH_ATTACK_MARKERS {
        if let Some(idx) = lowered.find(marker) {
            if attack_at.is_none_or(|cur| idx < cur) {
                attack_at = Some(idx);
            }
        }
    }
    let Some(attack_idx) = attack_at else {
        return RouteMatch {
            kind: RouteMatchKind::Exact,
            path: route.to_string(),
        };
    };
    let slash_pos = route[..attack_idx].rfind('/');
    let prefix = match slash_pos {
        Some(pos) => &route[..=pos],
        None => "",
    };
    if prefix.len() > 1 && prefix.starts_with('/') {
        RouteMatch {
            kind: RouteMatchKind::Prefix,
            path: prefix.to_string(),
        }
    } else {
        RouteMatch {
            kind: RouteMatchKind::Exact,
            path: route.to_string(),
        }
    }
}

/// Whether `path` matches `rule` (`isPathOnRoute`).
pub fn is_path_on_route(path: &str, rule: &RouteMatch) -> bool {
    if path.is_empty() {
        return false;
    }
    match rule.kind {
        RouteMatchKind::Prefix => path.starts_with(&rule.path),
        RouteMatchKind::Exact => {
            path == rule.path || path.strip_suffix('/').is_some_and(|p| p == rule.path)
        }
    }
}

/// Builds a [`RouteAttackScope`] from a case's matched detections and route (`getRouteAttackScope`).
pub fn get_route_attack_scope(
    matches: Option<&SecurityCaseMatchesJson>,
    route: &str,
) -> Option<RouteAttackScope> {
    let route = route.trim();
    let matches = matches?;
    if route.is_empty() {
        return None;
    }
    let opening = get_opening_matched_detection_json(matches);
    let rule = get_route_match(route);
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    let mut service_ids: BTreeSet<String> = BTreeSet::new();
    let truncated_prefix = route.strip_suffix('…');

    if let Some(opening) = opening {
        for event in &opening.events {
            let path = get_event_request_path(event);
            let is_on_route = is_path_on_route(&path, &rule)
                || truncated_prefix.is_some_and(|prefix| path.starts_with(prefix));
            if !is_on_route {
                continue;
            }
            let kind = event_attr(event, WEB_ATTACK_KIND_ATTRIBUTE).to_lowercase();
            if !kind.is_empty() {
                kinds.insert(kind);
            }
            if let Some(attrs) = event_attributes(event) {
                if let Some((res_type, res_id)) = read_security_log_resource(attrs) {
                    if res_type == "OpenTelemetry" {
                        service_ids.insert(res_id);
                    }
                }
            }
        }
    }

    let final_rule = match truncated_prefix {
        Some(prefix) => RouteMatch {
            kind: RouteMatchKind::Prefix,
            path: prefix.to_string(),
        },
        None => rule,
    };

    Some(RouteAttackScope {
        route: route.to_string(),
        rule: final_rule,
        kinds: kinds.into_iter().collect(),
        service_ids: service_ids.into_iter().collect(),
    })
}
