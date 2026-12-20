//! Pure security-case step-check helpers:
//! - Proxy & CDN address classification (`ProxyAddresses.ts`)
//! - Route attack scope matching (`RouteAttackScope.ts`)
//! - AWS IAM trust & inline policy parsing, provider reach, and equivalence (`AwsTrustPolicy.ts`)
//! - Attack account change extraction across Okta, Entra ID, Google Workspace, and AWS IAM
//!   (`AttackAccountChanges.ts`)

use crate::security_case_connections::match_rules::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use crate::security_case_context::matches::{
    SecurityCaseMatchedDetectionJson, SecurityCaseMatchesJson,
};
use chrono::DateTime;
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::web_attack::{request_attributes, WEB_ATTACK_KIND_ATTRIBUTE};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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

fn address_to_bits(address: &str) -> Option<Vec<u8>> {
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

const PATH_ATTACK_MARKERS: &[&str] = &[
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
    let lowered = route.to_lowercase();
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

// ============================================================================
// 3. AwsTrustPolicy (`AwsTrustPolicy.ts`)
// ============================================================================

/// Every AWS account (`AWS_EVERY_ACCOUNT`).
pub const AWS_EVERY_ACCOUNT: &str = "*";

/// AWS STS audience carried by every token (`AWS_STS_AUDIENCE`).
const AWS_STS_AUDIENCE: &str = "sts.amazonaws.com";

/// Kind of AWS federated identity provider (`AwsIdentityProviderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsIdentityProviderKind {
    /// An OIDC provider in IAM, or one built into AWS.
    Oidc,
    /// A SAML provider in IAM.
    Saml,
}

/// How far a federated identity provider lets tokens in (`AwsIdentityProviderReach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsIdentityProviderReach {
    /// Only tokens whose claim matches the values named.
    Limited,
    /// Shared provider without its tenancy claim held: any organization.
    AnyOrganization,
    /// Own OIDC provider without `sub` or non-STS `aud` held: anyone.
    Anyone,
    /// SAML provider: whomever it signs in as the role.
    SignedIn,
}

/// An identity provider trusted by an AWS IAM role's trust policy (`AwsTrustedIdentityProvider`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsTrustedIdentityProvider {
    /// Provider ARN or built-in host as written in the policy.
    pub principal: String,
    /// Human-readable URL or SAML provider name.
    pub name: String,
    /// OIDC or SAML.
    pub kind: AwsIdentityProviderKind,
    /// How far it lets people in.
    pub reach: AwsIdentityProviderReach,
    /// Token claim that says who (`sub`, `aud`, `app_id`), or `""` for SAML.
    pub claim: String,
    /// Held claim values (empty unless `Limited`).
    pub values: Vec<String>,
}

/// Shared OIDC providers and their tenancy claims (`AWS_SHARED_IDENTITY_PROVIDERS`).
pub const AWS_SHARED_IDENTITY_PROVIDERS: &[(&str, &[&str])] = &[
    ("cognito-identity.amazonaws.com", &["aud"]),
    ("accounts.google.com", &["aud"]),
    ("graph.facebook.com", &["app_id"]),
    ("www.amazon.com", &["app_id"]),
    (
        "sts.windows.net/33e01921-4d64-4f8c-a055-5bdaffd5e33d",
        &["sts:RoleSessionName"],
    ),
    ("agent.buildkite.com", &["sub"]),
    ("oidc.codefresh.io", &["sub"]),
    ("studio.datachain.ai/api", &["sub"]),
    (
        "token.actions.githubusercontent.com",
        &["sub", "job_workflow_ref"],
    ),
    (
        "oidc-configuration.audit-log.githubusercontent.com",
        &["sub"],
    ),
    ("vstoken.actions.githubusercontent.com", &["sub"]),
    ("gitlab.com", &["sub"]),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/22ejnvnnturfmt6km08idd0nt4hekbn7",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/23e3sd27sju1hoou6ohfs68vbno607tr",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/23ne21h005qjl3n33d8dui5dlrmv2tmg",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/24jrf12m5dj7ljlfb4ta2frhrcoadm26",
        &["sub"],
    ),
    (
        "oidc.op1.openshiftapps.com/2f785sojlpb85i7402pk3qogugim5nfb",
        &["sub"],
    ),
    (
        "oidc.op1.openshiftapps.com/2c51blsaqa9gkjt0o9rt11mle8mmropu",
        &["sub"],
    ),
    ("api.pulumi.com/oidc", &["aud"]),
    ("sandboxes.cloud", &["aud"]),
    ("scalr.io", &["sub"]),
    ("tokens.cloud.shisho.dev", &["sub"]),
    ("app.terraform.io", &["sub"]),
    ("proidc.upbound.io", &["sub"]),
    ("oidc.vercel.com", &["aud"]),
];

const OWN_PROVIDER_CLAIMS: &[&str] = &["sub", "aud"];
const WHOLE_ORGANIZATION_CLAIMS: &[&str] = &["aud", "app_id", "sts:rolesessionname"];
const HOLDING_OPERATORS: &[&str] = &["stringequals", "stringequalsignorecase", "stringlike"];

fn is_aws_account_id(text: &str) -> bool {
    text.len() == 12 && text.bytes().all(|b| b.is_ascii_digit())
}

fn parse_aws_principal_arn_account(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("arn:")?;
    let (partition, rest) = rest.split_once(':')?;
    if partition.is_empty()
        || !partition
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return None;
    }
    let (service, rest) = rest.split_once(':')?;
    if service != "iam" && service != "sts" {
        return None;
    }
    let (region, rest) = rest.split_once(':')?;
    if !region.is_empty() {
        return None;
    }
    let (account, _resource) = rest.split_once(':')?;
    is_aws_account_id(account).then_some(account)
}

fn parse_aws_root_arn_account(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("arn:")?;
    let (partition, rest) = rest.split_once(':')?;
    if partition.is_empty()
        || !partition
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return None;
    }
    let rest = rest.strip_prefix("iam::")?;
    let account = rest.strip_suffix(":root")?;
    is_aws_account_id(account).then_some(account)
}

fn parse_policy_json(text: &str) -> Option<Map<String, Value>> {
    let parsed: Value = serde_json::from_str(text).ok()?;
    let obj = parsed.as_object()?;
    if obj.contains_key("Statement") {
        Some(obj.clone())
    } else {
        None
    }
}

/// Parses an AWS IAM policy document (raw JSON or URL-encoded as IAM `GetRole` returns;
/// `readAwsPolicyDocument`).
pub fn read_aws_policy_document(text: Option<&str>) -> Option<Map<String, Value>> {
    let trimmed = text.unwrap_or("").trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        return parse_policy_json(trimmed);
    }
    for candidate in [trimmed.to_string(), trimmed.replace('+', " ")] {
        if let Ok(decoded) = percent_decode_str(&candidate).decode_utf8() {
            if let Some(policy) = parse_policy_json(&decoded) {
                return Some(policy);
            }
        }
    }
    None
}

fn policy_statements(policy: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    match policy.get("Statement") {
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(obj)) => vec![obj],
        _ => Vec::new(),
    }
}

fn value_as_strings(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let slice: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    slice
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .collect()
}

/// Account id named by an IAM trust policy principal, `"*"` for every account, or `""`
/// (`readAwsPrincipalAccount`).
pub fn read_aws_principal_account(principal: &str) -> String {
    let text = principal.trim();
    if text == AWS_EVERY_ACCOUNT {
        return AWS_EVERY_ACCOUNT.to_string();
    }
    if is_aws_account_id(text) {
        return text.to_string();
    }
    parse_aws_principal_arn_account(text)
        .unwrap_or("")
        .to_string()
}

/// Outside AWS accounts trusted by `policy` (excluding `account_id`), in policy order, each once
/// (`getAwsTrustedOutsideAccounts`).
pub fn get_aws_trusted_outside_accounts(
    policy: &Map<String, Value>,
    account_id: &str,
) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for statement in policy_statements(policy) {
        let effect = statement
            .get("Effect")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !effect.eq_ignore_ascii_case("allow") {
            continue;
        }
        let named: Vec<String> = match statement.get("Principal") {
            Some(Value::String(s)) if s == AWS_EVERY_ACCOUNT => {
                vec![AWS_EVERY_ACCOUNT.to_string()]
            }
            Some(Value::Object(obj)) => value_as_strings(obj.get("AWS")),
            _ => Vec::new(),
        };
        for value in named {
            let account = read_aws_principal_account(&value);
            if !account.is_empty() && account != account_id && !accounts.contains(&account) {
                accounts.push(account);
            }
        }
    }
    accounts
}

fn read_provider_url(text: &str) -> String {
    let trimmed = text.trim();
    let without_scheme = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        trimmed
    };
    without_scheme.trim_end_matches('/').to_string()
}

/// Parses an AWS Federated principal into `(kind, display_name, lower_url)`
/// (`readAwsFederatedPrincipal`).
pub fn read_aws_federated_principal(principal: &str) -> (AwsIdentityProviderKind, String, String) {
    let trimmed = principal.trim();
    if let Some(rest) = trimmed.strip_prefix("arn:") {
        let parts: Vec<&str> = rest.splitn(5, ':').collect();
        if parts.len() == 5
            && !parts[0].is_empty()
            && parts[0]
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || b == b'-')
            && parts[1].eq_ignore_ascii_case("iam")
            && parts[2].is_empty()
            && is_aws_account_id(parts[3])
        {
            if let Some((provider_type, tail)) = parts[4].split_once('/') {
                if !tail.is_empty() {
                    if provider_type.eq_ignore_ascii_case("saml-provider") {
                        return (
                            AwsIdentityProviderKind::Saml,
                            tail.to_string(),
                            String::new(),
                        );
                    }
                    if provider_type.eq_ignore_ascii_case("oidc-provider") {
                        let name = read_provider_url(tail);
                        let url = name.to_lowercase();
                        return (AwsIdentityProviderKind::Oidc, name, url);
                    }
                }
            }
        }
    }
    let name = read_provider_url(trimmed);
    let url = name.to_lowercase();
    (AwsIdentityProviderKind::Oidc, name, url)
}

fn is_only_wildcards(value: &str) -> bool {
    value.trim().bytes().all(|b| b == b'*' || b == b'?')
}

fn has_wildcard(value: &str) -> bool {
    value.bytes().any(|b| b == b'*' || b == b'?')
}

fn read_organization(value: &str) -> &str {
    let text = value.trim();
    if let Some(colon) = text.find(':') {
        let rest = &text[colon + 1..];
        let end = rest.find(['/', ':']).unwrap_or(rest.len());
        &rest[..end]
    } else {
        let end = text.find('/').unwrap_or(text.len());
        &text[..end]
    }
}

fn is_loose_value(value: &str, is_like: bool, claim: &str, is_shared: bool) -> bool {
    let value = value.trim();
    let claim_lower = claim.to_lowercase();
    if !is_shared && claim_lower == "aud" && value == AWS_STS_AUDIENCE {
        return true;
    }
    if !is_like {
        return false;
    }
    if is_only_wildcards(value) {
        return true;
    }
    if !is_shared {
        return false;
    }
    if WHOLE_ORGANIZATION_CLAIMS.contains(&claim_lower.as_str()) {
        return has_wildcard(value);
    }
    let org = read_organization(value);
    org.is_empty() || has_wildcard(org)
}

fn read_condition_operator(operator: &str) -> String {
    let lowered = operator.trim().to_lowercase();
    let stripped = lowered
        .strip_prefix("foranyvalue:")
        .or_else(|| lowered.strip_prefix("forallvalues:"))
        .unwrap_or(&lowered);
    stripped
        .strip_suffix("ifexists")
        .unwrap_or(stripped)
        .to_string()
}

fn read_held_values(
    condition: Option<&Value>,
    target_key: &str,
    claim: &str,
    is_shared: bool,
) -> Option<Vec<String>> {
    let cond = condition.and_then(Value::as_object)?;
    let mut held: Option<Vec<String>> = None;
    for (operator, keys_val) in cond {
        let op = read_condition_operator(operator);
        if !HOLDING_OPERATORS.contains(&op.as_str()) {
            continue;
        }
        let Some(keys) = keys_val.as_object() else {
            continue;
        };
        for (key, raw_vals) in keys {
            if key.trim().to_lowercase() != target_key {
                continue;
            }
            let values = value_as_strings(Some(raw_vals));
            let is_holding = !values.is_empty()
                && !values
                    .iter()
                    .any(|v| is_loose_value(v, op == "stringlike", claim, is_shared));
            if is_holding {
                held.get_or_insert_with(Vec::new).extend(values);
            }
        }
    }
    held
}

fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

fn read_provider_reach(
    principal: &str,
    kind: AwsIdentityProviderKind,
    name: String,
    url: &str,
    condition: Option<&Value>,
) -> AwsTrustedIdentityProvider {
    if kind == AwsIdentityProviderKind::Saml {
        return AwsTrustedIdentityProvider {
            principal: principal.to_string(),
            name,
            kind,
            reach: AwsIdentityProviderReach::SignedIn,
            claim: String::new(),
            values: Vec::new(),
        };
    }
    let shared = AWS_SHARED_IDENTITY_PROVIDERS
        .iter()
        .find(|(u, _)| *u == url)
        .map(|(_, claims)| *claims);
    let claims = shared.unwrap_or(OWN_PROVIDER_CLAIMS);
    for &claim in claims {
        let key = if claim.contains(':') {
            claim.to_lowercase()
        } else {
            format!("{url}:{}", claim.to_lowercase())
        };
        if let Some(values) = read_held_values(condition, &key, claim, shared.is_some()) {
            return AwsTrustedIdentityProvider {
                principal: principal.to_string(),
                name,
                kind,
                reach: AwsIdentityProviderReach::Limited,
                claim: claim.to_string(),
                values: dedup_preserve_order(values),
            };
        }
    }
    AwsTrustedIdentityProvider {
        principal: principal.to_string(),
        name,
        kind,
        reach: if shared.is_some() {
            AwsIdentityProviderReach::AnyOrganization
        } else {
            AwsIdentityProviderReach::Anyone
        },
        claim: claims.first().copied().unwrap_or("").to_string(),
        values: Vec::new(),
    }
}

/// Stable comparison key for an identity provider (`getAwsIdentityProviderId`).
pub fn get_aws_identity_provider_id(kind: AwsIdentityProviderKind, name: &str) -> String {
    let k = match kind {
        AwsIdentityProviderKind::Oidc => "Oidc",
        AwsIdentityProviderKind::Saml => "Saml",
    };
    format!("{k}:{}", name.to_lowercase())
}

fn loosest_reach(
    left: AwsTrustedIdentityProvider,
    right: AwsTrustedIdentityProvider,
) -> AwsTrustedIdentityProvider {
    if right.reach != AwsIdentityProviderReach::Limited {
        return if left.reach == AwsIdentityProviderReach::Limited {
            right
        } else {
            left
        };
    }
    if left.reach != AwsIdentityProviderReach::Limited {
        return left;
    }
    if left.claim == right.claim {
        let mut values = left.values;
        values.extend(right.values);
        AwsTrustedIdentityProvider {
            values: dedup_preserve_order(values),
            ..left
        }
    } else {
        left
    }
}

/// Federated identity providers trusted by `policy`, each once, in policy order
/// (`getAwsTrustedIdentityProviders`).
pub fn get_aws_trusted_identity_providers(
    policy: &Map<String, Value>,
) -> Vec<AwsTrustedIdentityProvider> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, AwsTrustedIdentityProvider> = HashMap::new();

    for statement in policy_statements(policy) {
        let effect = statement
            .get("Effect")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !effect.eq_ignore_ascii_case("allow") {
            continue;
        }
        let federated = match statement.get("Principal") {
            Some(Value::Object(obj)) => value_as_strings(obj.get("Federated")),
            _ => Vec::new(),
        };
        for named in federated {
            if named.is_empty() {
                continue;
            }
            let (kind, name, url) = read_aws_federated_principal(&named);
            let id = get_aws_identity_provider_id(kind, &name);
            let found = read_provider_reach(&named, kind, name, &url, statement.get("Condition"));
            if let Some(existing) = map.remove(&id) {
                map.insert(id, loosest_reach(existing, found));
            } else {
                order.push(id.clone());
                map.insert(id, found);
            }
        }
    }

    order.into_iter().filter_map(|id| map.remove(&id)).collect()
}

/// Whether a provider lets in anyone (`isAwsIdentityProviderOpen`).
pub const fn is_aws_identity_provider_open(reach: AwsIdentityProviderReach) -> bool {
    matches!(
        reach,
        AwsIdentityProviderReach::AnyOrganization | AwsIdentityProviderReach::Anyone
    )
}

fn sorted_unique_strings(values: Vec<String>) -> Vec<Value> {
    let set: BTreeSet<String> = values.into_iter().collect();
    set.into_iter().map(Value::String).collect()
}

fn sorted_json(value: Option<&Value>) -> Value {
    match value {
        None => Value::Null,
        Some(Value::Array(arr)) => Value::Array(arr.iter().map(|v| sorted_json(Some(v))).collect()),
        Some(Value::Object(obj)) => {
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), sorted_json(obj.get(key)));
            }
            Value::Object(sorted)
        }
        Some(other) => other.clone(),
    }
}

fn canonical_principal(value: Option<&Value>) -> Value {
    if value.and_then(Value::as_str) == Some(AWS_EVERY_ACCOUNT) {
        let mut map = Map::new();
        map.insert(
            "AWS".to_string(),
            Value::Array(vec![Value::String(AWS_EVERY_ACCOUNT.to_string())]),
        );
        return Value::Object(map);
    }
    let mut out = Map::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return Value::Object(out);
    };
    let mut types: Vec<&String> = obj.keys().collect();
    types.sort();
    for ty in types {
        let names = value_as_strings(obj.get(ty))
            .into_iter()
            .map(|name| {
                if ty == "AWS" {
                    if let Some(root_acct) = parse_aws_root_arn_account(&name) {
                        return format!("account:{root_acct}");
                    }
                    if is_aws_account_id(&name) {
                        return format!("account:{name}");
                    }
                }
                name
            })
            .collect();
        out.insert(ty.clone(), Value::Array(sorted_unique_strings(names)));
    }
    Value::Object(out)
}

fn canonical_condition(value: Option<&Value>) -> Value {
    let mut out = Map::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return Value::Object(out);
    };
    let mut ops: Vec<&String> = obj.keys().collect();
    ops.sort();
    for op in ops {
        let mut by_key = Map::new();
        if let Some(keys_obj) = obj.get(op).and_then(Value::as_object) {
            let mut keys: Vec<&String> = keys_obj.keys().collect();
            keys.sort();
            for key in keys {
                by_key.insert(
                    key.clone(),
                    Value::Array(sorted_unique_strings(value_as_strings(keys_obj.get(key)))),
                );
            }
        }
        out.insert(op.clone(), Value::Object(by_key));
    }
    Value::Object(out)
}

fn canonical_statement(statement: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = statement.keys().collect();
    keys.sort();
    let mut read = Map::new();
    for key in keys {
        let val = statement.get(key);
        match key.as_str() {
            "Sid" => {}
            "Action" | "NotAction" => {
                let lowered = value_as_strings(val)
                    .into_iter()
                    .map(|a| a.to_lowercase())
                    .collect();
                read.insert(key.clone(), Value::Array(sorted_unique_strings(lowered)));
            }
            "Resource" | "NotResource" => {
                read.insert(
                    key.clone(),
                    Value::Array(sorted_unique_strings(value_as_strings(val))),
                );
            }
            "Principal" | "NotPrincipal" => {
                read.insert(key.clone(), canonical_principal(val));
            }
            "Condition" => {
                read.insert(key.clone(), canonical_condition(val));
            }
            _ => {
                read.insert(key.clone(), sorted_json(val));
            }
        }
    }
    Value::Object(read).to_string()
}

/// Whether two IAM policies grant the same permissions/trust (`isSameAwsPolicy`).
pub fn is_same_aws_policy(left: &Map<String, Value>, right: &Map<String, Value>) -> bool {
    let canonical = |policy: &Map<String, Value>| -> String {
        let version = policy
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let statements = sorted_unique_strings(
            policy_statements(policy)
                .into_iter()
                .map(canonical_statement)
                .collect(),
        );
        let mut obj = Map::new();
        obj.insert("Version".to_string(), Value::String(version));
        obj.insert("Statement".to_string(), Value::Array(statements));
        Value::Object(obj).to_string()
    };
    canonical(left) == canonical(right)
}

// ============================================================================
// 4. AttackAccountChanges (`AttackAccountChanges.ts`)
// ============================================================================

/// Product an account change happened in (`AccountChangeProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeProvider {
    /// Okta.
    Okta,
    /// Microsoft Entra ID.
    EntraId,
    /// Google Workspace.
    GoogleWorkspace,
    /// AWS IAM.
    Aws,
}

impl AccountChangeProvider {
    /// Display name matching Node enum values.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Okta => "Okta",
            Self::EntraId => "Microsoft Entra ID",
            Self::GoogleWorkspace => "Google Workspace",
            Self::Aws => "AWS",
        }
    }
}

/// What the attack change gave (`AccountChangeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeKind {
    /// Admin role or privilege.
    AdminRole,
    /// IAM policy (managed or inline).
    Policy,
    /// Group membership.
    Group,
    /// App assignment or OAuth consent.
    App,
    /// Second factor / MFA device.
    MfaDevice,
    /// API token, app secret/cert, or IAM access key.
    Key,
    /// IAM console login profile.
    Password,
    /// Created user account or IAM role.
    Account,
    /// IAM role trust policy update.
    Trust,
}

impl AccountChangeKind {
    /// Wire value matching Node enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdminRole => "AdminRole",
            Self::Policy => "Policy",
            Self::Group => "Group",
            Self::App => "App",
            Self::MfaDevice => "MfaDevice",
            Self::Key => "Key",
            Self::Password => "Password",
            Self::Account => "Account",
            Self::Trust => "Trust",
        }
    }
}

/// Whether the change was made to a user account or an IAM role (`AccountChangeSubject`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeSubject {
    /// User account.
    Account,
    /// IAM role.
    Role,
}

impl AccountChangeSubject {
    /// Wire value matching Node enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Role => "Role",
        }
    }
}

/// CloudTrail event metadata for a policy document write (`AccountChangePolicyEvent`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountChangePolicyEvent {
    /// CloudTrail `eventID`.
    pub event_id: String,
    /// CloudTrail `awsRegion`.
    pub region: String,
}

/// One persistence/access change recorded in a case's events (`AccountChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountChange {
    /// Product.
    pub provider: AccountChangeProvider,
    /// Change kind.
    pub kind: AccountChangeKind,
    /// User account or IAM role.
    pub subject: AccountChangeSubject,
    /// Account / app / role name.
    pub account: String,
    /// Product-internal id of the account/app/role.
    pub account_id: String,
    /// Object id (group id, role template id, policy ARN, access key id, etc.).
    pub object_id: String,
    /// Object display name.
    pub object_name: String,
    /// Secondary id (Entra app role id).
    pub detail_id: String,
    /// Entra key owner type (`"Application"` or `"ServicePrincipal"`).
    pub owner_type: String,
    /// 12-digit AWS account id (empty for non-AWS).
    pub cloud_account_id: String,
    /// CloudConnection UUID that ingested the event.
    pub cloud_connection_id: String,
    /// Policy documents set on this resource, oldest first.
    pub policy_documents: Vec<String>,
    /// CloudTrail event metadata parallel to `policy_documents`.
    pub policy_document_events: Vec<AccountChangePolicyEvent>,
    /// Source event name.
    pub event_name: String,
    /// Source event UID.
    pub event_uid: String,
    /// Event timestamp ISO text.
    pub time: String,
}

/// Maximum changes checked for one case (`ACCOUNT_CHANGES_MAX`).
pub const ACCOUNT_CHANGES_MAX: usize = 20;

/// AWS IAM calls that write an inline policy (`AWS_IAM_INLINE_POLICY_CALLS`).
pub const AWS_IAM_INLINE_POLICY_CALLS: &[&str] = &["PutUserPolicy", "PutRolePolicy"];

const OKTA_PRODUCT: &str = "Okta System Log";
const ENTRA_ID_PRODUCT: &str = "Microsoft Entra ID";
const GOOGLE_WORKSPACE_PRODUCT: &str = "Google Workspace";
const OKTA_PLACEHOLDER: &str = "unknown";
const CLOUD_AUDIT_ACCOUNT_ATTRIBUTE: &str = "oneuptime.cloud.account_id";
const CLOUD_AUDIT_CONNECTION_ATTRIBUTE: &str = "oneuptime.cloud.connection_id";
const CLOUDTRAIL_EVENT_UID_PREFIX: &str = "cloudtrail:";

/// Strips quotes and single-element brackets from an Entra ID modified property value
/// (`readEntraPropertyValue`).
pub fn read_entra_property_value(value: &str) -> String {
    let mut text = value.trim();
    if text.starts_with('[') && text.ends_with(']') && text.len() >= 2 {
        text = text[1..text.len() - 1].trim();
    }
    text.replace('"', "").trim().to_string()
}

/// Extracts a UUID `KeyIdentifier=...` from Entra ID's `KeyDescription` (`readEntraKeyIdentifier`).
pub fn read_entra_key_identifier(description: &str) -> String {
    let Some(idx) = description.find("KeyIdentifier=") else {
        return String::new();
    };
    let rest = &description[idx + "KeyIdentifier=".len()..];
    if rest.len() < 36 {
        return String::new();
    }
    let candidate = &rest[..36];
    if candidate
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        candidate.to_lowercase()
    } else {
        String::new()
    }
}

fn read_entra_key_display_name(description: &str) -> String {
    let Some(idx) = description.find("DisplayName=") else {
        return String::new();
    };
    let rest = &description[idx + "DisplayName=".len()..];
    let end = rest.find([']', ',']).unwrap_or(rest.len());
    rest[..end].trim().to_string()
}

/// Extracts a managed policy name from its ARN (`readAwsPolicyName`).
pub fn read_aws_policy_name(policy_arn: &str) -> String {
    let trimmed = policy_arn.trim();
    match trimmed.rfind('/') {
        Some(pos) => {
            let tail = trimmed[pos + 1..].trim();
            if tail.is_empty() {
                trimmed.to_string()
            } else {
                tail.to_string()
            }
        }
        None => trimmed.to_string(),
    }
}

fn read_indexed_attributes(event: &Value, prefix: &str) -> Vec<BTreeMap<String, String>> {
    let Some(attrs) = event_attributes(event) else {
        return Vec::new();
    };
    let start = format!("{prefix}.");
    let mut items: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
    for (key, val) in attrs {
        let Some(rest) = key.strip_prefix(&start) else {
            continue;
        };
        let Some((idx_str, field)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx > 50 {
            continue;
        }
        let text = val.as_str().map(str::trim).unwrap_or("").to_string();
        items
            .entry(idx)
            .or_default()
            .insert(field.to_string(), text);
    }
    items.into_values().collect()
}

fn is_event_product(event: &Value, product: &str) -> bool {
    event_field(event, "productName").eq_ignore_ascii_case(product)
}

#[derive(Default)]
struct ChangeDraft {
    subject: Option<AccountChangeSubject>,
    account: String,
    account_id: String,
    object_id: String,
    object_name: String,
    detail_id: String,
    owner_type: String,
    cloud_account_id: String,
    cloud_connection_id: String,
    policy_documents: Vec<String>,
    policy_document_events: Vec<AccountChangePolicyEvent>,
    event_name: String,
}

fn finalize_change(
    event: &Value,
    provider: AccountChangeProvider,
    kind: AccountChangeKind,
    draft: ChangeDraft,
) -> Option<AccountChange> {
    let account = draft.account.trim().to_string();
    if account.is_empty() {
        return None;
    }
    let mut docs = Vec::new();
    let mut doc_events = Vec::new();
    for (idx, policy) in draft.policy_documents.into_iter().enumerate() {
        if !policy.trim().is_empty() {
            docs.push(policy);
            doc_events.push(
                draft
                    .policy_document_events
                    .get(idx)
                    .cloned()
                    .unwrap_or_default(),
            );
        }
    }
    Some(AccountChange {
        provider,
        kind,
        subject: draft.subject.unwrap_or(AccountChangeSubject::Account),
        account,
        account_id: draft.account_id.trim().to_string(),
        object_id: draft.object_id.trim().to_string(),
        object_name: draft.object_name.trim().to_string(),
        detail_id: draft.detail_id.trim().to_string(),
        owner_type: draft.owner_type.trim().to_string(),
        cloud_account_id: draft.cloud_account_id.trim().to_string(),
        cloud_connection_id: draft.cloud_connection_id.trim().to_string(),
        policy_documents: docs,
        policy_document_events: doc_events,
        event_name: draft.event_name,
        event_uid: event_field(event, "eventUid"),
        time: event_field(event, "time"),
    })
}

struct OktaTarget {
    id: String,
    target_type: String,
    alternate_id: String,
    display_name: String,
}

fn okta_targets(event: &Value) -> Vec<OktaTarget> {
    read_indexed_attributes(event, "target")
        .into_iter()
        .map(|item| {
            let alt = item.get("alternateId").cloned().unwrap_or_default();
            OktaTarget {
                id: item.get("id").cloned().unwrap_or_default(),
                target_type: item
                    .get("type")
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default(),
                alternate_id: if alt.eq_ignore_ascii_case(OKTA_PLACEHOLDER) {
                    String::new()
                } else {
                    alt
                },
                display_name: item.get("displayName").cloned().unwrap_or_default(),
            }
        })
        .collect()
}

fn okta_target_name(target: Option<&OktaTarget>) -> String {
    let Some(t) = target else {
        return String::new();
    };
    if !t.alternate_id.is_empty() {
        t.alternate_id.clone()
    } else {
        t.display_name.clone()
    }
}

/// Reads an Okta System Log account change (`readOktaAccountChange`).
pub fn read_okta_account_change(event: &Value) -> Option<AccountChange> {
    let event_type = event_attr(event, "eventType").to_lowercase();
    let result = event_attr(event, "outcome.result").to_uppercase();
    if event_type.is_empty() || (!result.is_empty() && result != "SUCCESS" && result != "ALLOW") {
        return None;
    }
    let targets = okta_targets(event);
    let user = targets.iter().find(|t| t.target_type == "user");
    let other = targets.iter().find(|t| t.target_type != "user");
    let mut account = okta_target_name(user);
    if account.is_empty() {
        account = event_field(event, "targetUser");
    }
    let account_id = user.map(|u| u.id.clone()).unwrap_or_default();

    match event_type.as_str() {
        "group.user_membership.add" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::Group,
            ChangeDraft {
                account,
                account_id,
                object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                object_name: other
                    .map(|o| {
                        if !o.display_name.is_empty() {
                            o.display_name.clone()
                        } else {
                            o.alternate_id.clone()
                        }
                    })
                    .unwrap_or_default(),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "user.account.privilege.grant" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::AdminRole,
            ChangeDraft {
                account,
                account_id,
                object_name: event_attr(event, "debugContext.debugData.privilegeGranted"),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "user.mfa.factor.activate" => {
            let mut object_name = other.map(|o| o.display_name.clone()).unwrap_or_default();
            if object_name.is_empty() {
                object_name = event_attr(event, "debugContext.debugData.factor");
            }
            if object_name.is_empty() {
                object_name = event_attr(event, "debugContext.debugData.authenticatorType");
            }
            finalize_change(
                event,
                AccountChangeProvider::Okta,
                AccountChangeKind::MfaDevice,
                ChangeDraft {
                    account,
                    account_id,
                    object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                    object_name,
                    event_name: event_type,
                    ..ChangeDraft::default()
                },
            )
        }
        "application.user_membership.add" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::App,
            ChangeDraft {
                account,
                account_id,
                object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                object_name: other
                    .map(|o| {
                        if !o.display_name.is_empty() {
                            o.display_name.clone()
                        } else {
                            o.alternate_id.clone()
                        }
                    })
                    .unwrap_or_default(),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "system.api_token.create" => {
            let principal = event_field(event, "principalUser");
            finalize_change(
                event,
                AccountChangeProvider::Okta,
                AccountChangeKind::Key,
                ChangeDraft {
                    account: if !principal.is_empty() {
                        principal
                    } else {
                        account
                    },
                    account_id: event_attr(event, "actor.id"),
                    object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                    object_name: other.map(|o| o.display_name.clone()).unwrap_or_default(),
                    event_name: event_type,
                    ..ChangeDraft::default()
                },
            )
        }
        "user.lifecycle.create" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::Account,
            ChangeDraft {
                account,
                account_id,
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        _ => None,
    }
}

struct EntraTarget {
    id: String,
    target_type: String,
    name: String,
    properties: BTreeMap<String, String>,
}

fn entra_targets(event: &Value) -> Vec<EntraTarget> {
    read_indexed_attributes(event, "targetResources")
        .into_iter()
        .map(|item| {
            let mut properties = BTreeMap::new();
            for index in 0..50 {
                let name_key = format!("modifiedProperties.{index}.displayName");
                if let Some(prop_name) = item.get(&name_key) {
                    let val_key = format!("modifiedProperties.{index}.newValue");
                    let raw = item.get(&val_key).map(String::as_str).unwrap_or("");
                    properties.insert(prop_name.clone(), read_entra_property_value(raw));
                }
            }
            let upn = item.get("userPrincipalName").cloned().unwrap_or_default();
            let display = item.get("displayName").cloned().unwrap_or_default();
            EntraTarget {
                id: item.get("id").cloned().unwrap_or_default(),
                target_type: item
                    .get("type")
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default(),
                name: if !upn.is_empty() { upn } else { display },
                properties,
            }
        })
        .collect()
}

fn entra_find_property(targets: &[EntraTarget], name: &str) -> String {
    for target in targets {
        if let Some(val) = target.properties.get(name) {
            if !val.is_empty() {
                return val.clone();
            }
        }
    }
    String::new()
}

fn entra_activity_kind(activity_lower: &str) -> Option<AccountChangeKind> {
    Some(match activity_lower {
        "add member to role" => AccountChangeKind::AdminRole,
        "add member to group" => AccountChangeKind::Group,
        "add app role assignment to user" => AccountChangeKind::App,
        "user registered security info" | "admin registered security info" => {
            AccountChangeKind::MfaDevice
        }
        "add service principal credentials"
        | "update application – certificates and secrets management"
        | "update application - certificates and secrets management" => AccountChangeKind::Key,
        "add user" => AccountChangeKind::Account,
        _ => return None,
    })
}

/// Reads a Microsoft Entra ID audit-log account change (`readEntraIdAccountChange`).
pub fn read_entra_id_account_change(event: &Value) -> Option<AccountChange> {
    let entra_log = event_attr(event, "entra.log");
    if !entra_log.is_empty() && entra_log != "AuditLogs" {
        return None;
    }
    let raw_activity = {
        let a = event_attr(event, "activityDisplayName");
        if !a.is_empty() {
            a
        } else {
            event_field(event, "activityName")
        }
    };
    let kind = entra_activity_kind(&raw_activity.to_lowercase())?;
    let result = event_attr(event, "result").to_lowercase();
    if !result.is_empty() && result != "success" {
        return None;
    }

    let targets = entra_targets(event);
    let of_type = |ty: &str| targets.iter().find(|t| t.target_type == ty);
    let user = of_type("user");
    let account = user
        .map(|u| u.name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| event_field(event, "targetUser"));
    let account_id = user.map(|u| u.id.clone()).unwrap_or_default();

    match kind {
        AccountChangeKind::AdminRole => {
            let role = of_type("role");
            let object_id = [
                entra_find_property(&targets, "Role.TemplateId"),
                entra_find_property(&targets, "Role.ObjectID"),
                role.map(|r| r.id.clone()).unwrap_or_default(),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            let object_name = [
                entra_find_property(&targets, "Role.DisplayName"),
                role.map(|r| r.name.clone()).unwrap_or_default(),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::Group => {
            let group = of_type("group");
            let object_id = group
                .map(|g| g.id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "Group.ObjectID"));
            let object_name = group
                .map(|g| g.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "Group.DisplayName"));
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::App => {
            let sp = of_type("serviceprincipal");
            let object_id = sp
                .map(|s| s.id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "ServicePrincipal.ObjectID"));
            let object_name = sp
                .map(|s| s.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "ServicePrincipal.DisplayName"));
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    detail_id: entra_find_property(&targets, "AppRole.Id"),
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::MfaDevice => finalize_change(
            event,
            AccountChangeProvider::EntraId,
            kind,
            ChangeDraft {
                account,
                account_id,
                object_name: event_attr(event, "resultReason"),
                event_name: raw_activity,
                ..ChangeDraft::default()
            },
        ),
        AccountChangeKind::Key => {
            let owner = of_type("application").or_else(|| of_type("serviceprincipal"));
            let key_desc = entra_find_property(&targets, "KeyDescription");
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account: owner.map(|o| o.name.clone()).unwrap_or_default(),
                    account_id: owner.map(|o| o.id.clone()).unwrap_or_default(),
                    owner_type: if owner.is_some_and(|o| o.target_type == "application") {
                        "Application".to_string()
                    } else {
                        "ServicePrincipal".to_string()
                    },
                    object_id: read_entra_key_identifier(&key_desc),
                    object_name: read_entra_key_display_name(&key_desc),
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::Account => finalize_change(
            event,
            AccountChangeProvider::EntraId,
            kind,
            ChangeDraft {
                account,
                account_id,
                event_name: raw_activity,
                ..ChangeDraft::default()
            },
        ),
        _ => None,
    }
}

/// Reads a Google Workspace audit-log account change (`readGoogleWorkspaceAccountChange`).
pub fn read_google_workspace_account_change(event: &Value) -> Option<AccountChange> {
    let application = event_attr(event, "id.applicationName");
    let name = event_attr(event, "event.name");
    let actor = {
        let email = event_attr(event, "actor.email");
        if !email.is_empty() {
            email
        } else {
            event_field(event, "principalUser")
        }
    };
    let user_email = event_attr(event, "parameters.USER_EMAIL");

    if application == "admin" {
        return match name.as_str() {
            "GRANT_ADMIN_PRIVILEGE" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::AdminRole,
                ChangeDraft {
                    account: user_email,
                    object_id: "SUPER_ADMIN".to_string(),
                    object_name: "Super Admin".to_string(),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "ASSIGN_ROLE" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::AdminRole,
                ChangeDraft {
                    account: user_email,
                    object_name: event_attr(event, "parameters.ROLE_NAME"),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "ADD_GROUP_MEMBER" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::Group,
                ChangeDraft {
                    account: user_email,
                    object_name: event_attr(event, "parameters.GROUP_EMAIL"),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "CREATE_USER" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::Account,
                ChangeDraft {
                    account: user_email,
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            _ => None,
        };
    }

    if application == "token" && name == "authorize" {
        let client_id = event_attr(event, "parameters.client_id");
        let app_name = event_attr(event, "parameters.app_name");
        return finalize_change(
            event,
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::App,
            ChangeDraft {
                account: actor,
                object_id: client_id.clone(),
                object_name: if !app_name.is_empty() {
                    app_name
                } else {
                    client_id
                },
                event_name: name,
                ..ChangeDraft::default()
            },
        );
    }

    if application == "user_accounts" && name == "2sv_enroll" {
        let affected = event_attr(event, "parameters.affected_email_address");
        return finalize_change(
            event,
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::MfaDevice,
            ChangeDraft {
                account: if !affected.is_empty() {
                    affected
                } else {
                    actor
                },
                event_name: name,
                ..ChangeDraft::default()
            },
        );
    }

    None
}

fn aws_user_change_kind(event_name: &str) -> Option<AccountChangeKind> {
    Some(match event_name {
        "CreateAccessKey" => AccountChangeKind::Key,
        "CreateLoginProfile" => AccountChangeKind::Password,
        "AttachUserPolicy" | "PutUserPolicy" => AccountChangeKind::Policy,
        "AddUserToGroup" => AccountChangeKind::Group,
        "EnableMFADevice" => AccountChangeKind::MfaDevice,
        "CreateUser" => AccountChangeKind::Account,
        _ => return None,
    })
}

fn aws_role_change_kind(event_name: &str) -> Option<AccountChangeKind> {
    Some(match event_name {
        "CreateRole" => AccountChangeKind::Account,
        "UpdateAssumeRolePolicy" => AccountChangeKind::Trust,
        "AttachRolePolicy" | "PutRolePolicy" => AccountChangeKind::Policy,
        _ => return None,
    })
}

fn read_aws_account_id_from_event(event: &Value) -> String {
    for key in [
        "recipientAccountId",
        CLOUD_AUDIT_ACCOUNT_ATTRIBUTE,
        "userIdentity.accountId",
    ] {
        let val = event_attr(event, key);
        if is_aws_account_id(&val) {
            return val;
        }
    }
    String::new()
}

fn read_policy_event(event: &Value) -> AccountChangePolicyEvent {
    let uid = event_field(event, "eventUid");
    let event_id = {
        let direct = event_attr(event, "eventID");
        if !direct.is_empty() {
            direct
        } else {
            uid.strip_prefix(CLOUDTRAIL_EVENT_UID_PREFIX)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        }
    };
    AccountChangePolicyEvent {
        event_id,
        region: event_attr(event, "awsRegion"),
    }
}

fn read_policy_doc_and_event(event: &Value) -> (Vec<String>, Vec<AccountChangePolicyEvent>) {
    (
        vec![event_attr(event, "requestParameters.policyDocument")],
        vec![read_policy_event(event)],
    )
}

fn read_inline_policy_docs(
    event: &Value,
    event_name: &str,
) -> (Vec<String>, Vec<AccountChangePolicyEvent>) {
    if AWS_IAM_INLINE_POLICY_CALLS.contains(&event_name) {
        read_policy_doc_and_event(event)
    } else {
        (Vec::new(), Vec::new())
    }
}

/// Reads an AWS CloudTrail IAM account or role change (`readAwsAccountChange`).
pub fn read_aws_account_change(event: &Value) -> Option<AccountChange> {
    let event_name = event_attr(event, "eventName");
    let role_kind = aws_role_change_kind(&event_name);
    let user_kind = aws_user_change_kind(&event_name);
    let kind = user_kind.or(role_kind)?;

    if event_attr(event, "eventSource") != "iam.amazonaws.com"
        || !event_attr(event, "errorCode").is_empty()
    {
        return None;
    }

    let cloud_account_id = read_aws_account_id_from_event(event);
    let cloud_connection_id = event_attr(event, CLOUD_AUDIT_CONNECTION_ATTRIBUTE);

    if let Some(rk) = role_kind {
        let policy_arn = event_attr(event, "requestParameters.policyArn");
        let role_name = event_attr(event, "requestParameters.roleName");
        return match rk {
            AccountChangeKind::Account => finalize_change(
                event,
                AccountChangeProvider::Aws,
                rk,
                ChangeDraft {
                    subject: Some(AccountChangeSubject::Role),
                    account: role_name,
                    account_id: event_attr(event, "responseElements.role.roleId"),
                    cloud_account_id,
                    cloud_connection_id,
                    event_name,
                    ..ChangeDraft::default()
                },
            ),
            AccountChangeKind::Trust => {
                let (docs, doc_events) = read_policy_doc_and_event(event);
                finalize_change(
                    event,
                    AccountChangeProvider::Aws,
                    rk,
                    ChangeDraft {
                        subject: Some(AccountChangeSubject::Role),
                        account: role_name,
                        cloud_account_id,
                        cloud_connection_id,
                        policy_documents: docs,
                        policy_document_events: doc_events,
                        event_name,
                        ..ChangeDraft::default()
                    },
                )
            }
            AccountChangeKind::Policy => {
                let (object_id, object_name, docs, doc_events) = if !policy_arn.is_empty() {
                    (
                        policy_arn.clone(),
                        read_aws_policy_name(&policy_arn),
                        Vec::new(),
                        Vec::new(),
                    )
                } else {
                    let (d, de) = read_inline_policy_docs(event, &event_name);
                    (
                        String::new(),
                        event_attr(event, "requestParameters.policyName"),
                        d,
                        de,
                    )
                };
                finalize_change(
                    event,
                    AccountChangeProvider::Aws,
                    rk,
                    ChangeDraft {
                        subject: Some(AccountChangeSubject::Role),
                        account: role_name,
                        object_id,
                        object_name,
                        cloud_account_id,
                        cloud_connection_id,
                        policy_documents: docs,
                        policy_document_events: doc_events,
                        event_name,
                        ..ChangeDraft::default()
                    },
                )
            }
            _ => None,
        };
    }

    let user = {
        let u = event_attr(event, "requestParameters.userName");
        if !u.is_empty() {
            u
        } else {
            event_attr(event, "userIdentity.userName")
        }
    };
    let policy_arn = event_attr(event, "requestParameters.policyArn");
    let (object_id, object_name) = match kind {
        AccountChangeKind::Key => {
            let k = event_attr(event, "responseElements.accessKey.accessKeyId");
            (k.clone(), k)
        }
        AccountChangeKind::Policy => {
            if !policy_arn.is_empty() {
                (policy_arn.clone(), read_aws_policy_name(&policy_arn))
            } else {
                (
                    String::new(),
                    event_attr(event, "requestParameters.policyName"),
                )
            }
        }
        AccountChangeKind::Group => (
            String::new(),
            event_attr(event, "requestParameters.groupName"),
        ),
        AccountChangeKind::MfaDevice => {
            let s = event_attr(event, "requestParameters.serialNumber");
            (s.clone(), s)
        }
        _ => (String::new(), String::new()),
    };
    let (docs, doc_events) = if !policy_arn.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        read_inline_policy_docs(event, &event_name)
    };
    finalize_change(
        event,
        AccountChangeProvider::Aws,
        kind,
        ChangeDraft {
            account: user,
            object_id,
            object_name,
            cloud_account_id,
            cloud_connection_id,
            policy_documents: docs,
            policy_document_events: doc_events,
            event_name,
            ..ChangeDraft::default()
        },
    )
}

/// Reads an attack account change from any supported provider event (`readAccountChange`).
pub fn read_account_change(event: &Value) -> Option<AccountChange> {
    if is_event_product(event, OKTA_PRODUCT) || !event_attr(event, "eventType").is_empty() {
        if let Some(okta) = read_okta_account_change(event) {
            return Some(okta);
        }
    }
    if is_event_product(event, ENTRA_ID_PRODUCT) {
        return read_entra_id_account_change(event);
    }
    if is_event_product(event, GOOGLE_WORKSPACE_PRODUCT) {
        return read_google_workspace_account_change(event);
    }
    read_aws_account_change(event)
}

fn change_key(item: &AccountChange) -> String {
    let account_part = if !item.account_id.is_empty() {
        &item.account_id
    } else {
        &item.account
    };
    let object_part = if !item.object_id.is_empty() {
        &item.object_id
    } else {
        &item.object_name
    };
    format!(
        "{}|{}|{}|{}|{}|{}",
        item.provider.as_str(),
        item.kind.as_str(),
        item.cloud_account_id,
        item.subject.as_str(),
        account_part.to_lowercase(),
        object_part.to_lowercase(),
    )
}

fn parse_time_ms(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(text.trim())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

#[derive(Clone)]
struct PolicyWrite {
    time: String,
    policy: String,
    event: AccountChangePolicyEvent,
}

fn policy_write_key(write: &PolicyWrite) -> String {
    if read_aws_policy_document(Some(&write.policy)).is_some() {
        write.policy.clone()
    } else {
        format!("{}\n{}", write.event.event_id, write.policy)
    }
}

/// Extracts deduplicated attack account changes from matched detections and kept case events,
/// oldest first, capped at [`ACCOUNT_CHANGES_MAX`] (`getAttackAccountChanges`).
pub fn get_attack_account_changes(
    matches: Option<&SecurityCaseMatchesJson>,
    kept_events: &[Value],
) -> Vec<AccountChange> {
    let mut all_events: Vec<&Value> = Vec::new();
    if let Some(m) = matches {
        for detection in &m.detections {
            for event in &detection.events {
                all_events.push(event);
            }
        }
    }
    for event in kept_events {
        all_events.push(event);
    }

    let mut order: Vec<String> = Vec::new();
    let mut changes: HashMap<String, AccountChange> = HashMap::new();
    let mut policy_docs: HashMap<String, Vec<PolicyWrite>> = HashMap::new();

    for event in all_events {
        let Some(found) = read_account_change(event) else {
            continue;
        };
        let key = change_key(&found);
        for (idx, policy) in found.policy_documents.iter().enumerate() {
            let ev = found
                .policy_document_events
                .get(idx)
                .cloned()
                .unwrap_or_default();
            policy_docs
                .entry(key.clone())
                .or_default()
                .push(PolicyWrite {
                    time: found.time.clone(),
                    policy: policy.clone(),
                    event: ev,
                });
        }
        match changes.get(&key) {
            None => {
                order.push(key.clone());
                changes.insert(key, found);
            }
            Some(known) if parse_time_ms(&found.time) < parse_time_ms(&known.time) => {
                changes.insert(key, found);
            }
            _ => {}
        }
    }

    let mut result: Vec<AccountChange> = order
        .into_iter()
        .filter_map(|key| {
            let mut item = changes.remove(&key)?;
            if let Some(mut policies) = policy_docs.remove(&key) {
                policies.sort_by_key(|p| parse_time_ms(&p.time));
                let mut ordered: Vec<PolicyWrite> = Vec::new();
                for entry in policies {
                    let ek = policy_write_key(&entry);
                    if let Some(pos) = ordered.iter().position(|w| policy_write_key(w) == ek) {
                        ordered.remove(pos);
                    }
                    ordered.push(entry);
                }
                item.policy_documents = ordered.iter().map(|w| w.policy.clone()).collect();
                item.policy_document_events = ordered.into_iter().map(|w| w.event).collect();
            }
            Some(item)
        })
        .collect();

    result.sort_by_key(|item| parse_time_ms(&item.time));
    result.truncate(ACCOUNT_CHANGES_MAX);
    result
}
