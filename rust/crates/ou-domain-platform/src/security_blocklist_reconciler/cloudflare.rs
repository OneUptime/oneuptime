//! Cloudflare blocking client, setup/drift checker, destination adapter, and teardown settler
//! (`CloudflareBlocking.ts`, `CloudflareBlockDestination.ts`, `Types/SecurityBlocklist/CloudflareBlocking.ts`).

use super::defender::decrypt_secrets_json;
use super::types::{
    format_en_us_number, provider_name, BlockEntry, DestinationAdapter, DestinationCapacity,
    DestinationError, HeldItem, SupportVerdict, WriteResult, SECURITY_BLOCKLIST_LOCK_TIMEOUT,
};
use crate::security_cloud_waf::service::blocklist_mutex_key;
use crate::security_data_hooks::network_address_block::{
    parse as parse_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_data_hooks::security_block_rules::{
    read_asn, read_value, Action, IndicatorType,
};
use crate::security_protected_addresses::overlaps;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use http::Method;
use ou_cache::AtomicCacheBackend;
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

const DEFAULT_API_BASE: &str = "https://api.cloudflare.com/client/v4";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CUSTOM_RULES_PHASE: &str = "http_request_firewall_custom";
const LIST_DESCRIPTION_START: &str = "Managed by OneUptime project ";
const RULE_DESCRIPTION: &str =
    "Managed by OneUptime: addresses blocked from security cases. Change them in OneUptime.";

/// How often a Cloudflare blocking setup is re-checked for drift: 3 minutes.
pub const CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS: i64 = 3 * 60 * 1000;
/// Retry delay after a setup/check/removal failure: 5 minutes.
pub const CLOUDFLARE_BLOCKING_RETRY_IN_MS: i64 = 5 * 60 * 1000;
/// Time budget per pass when removing IP Access Rules during teardown: 60 seconds.
pub const CLOUDFLARE_REMOVAL_BUDGET_IN_MS: i64 = 60 * 1000;

const CLOUDFLARE_ITEMS_PER_OPERATION: usize = 1_000;
const CLOUDFLARE_MAX_ITEMS_READ: usize = 500_000;
const CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT: usize = 50_000;
const CLOUDFLARE_OPERATION_WAIT_MS: u64 = 30_000;
const CLOUDFLARE_BUSY_WAIT_MS: u64 = 30_000;
const MAX_ZONE_PAGES: u64 = 4;

const LIST_EDIT_PERMISSION: &str = "Account > Account Filter Lists > Edit";
const WAF_EDIT_PERMISSION: &str = "Zone > Zone WAF > Edit";
const ACCESS_RULES_EDIT_PERMISSION: &str = "Account > Account Firewall Access Rules > Edit";

const ADDRESS_ACTIONS: [Action; 2] = [Action::Block, Action::Challenge];

/// Cloudflare list name for an action.
pub fn block_list_name(action: Action) -> &'static str {
    match action {
        Action::Challenge => "oneuptime_challenge",
        Action::Block | Action::BlockAndQuarantine => "oneuptime_block",
    }
}

/// Cloudflare custom rule stable ref for an action.
pub fn block_rule_ref(action: Action) -> &'static str {
    match action {
        Action::Challenge => "oneuptime_blocklist_challenge",
        Action::Block | Action::BlockAndQuarantine => "oneuptime_blocklist_block",
    }
}

fn block_rule_action(action: Action) -> &'static str {
    match action {
        Action::Challenge => "managed_challenge",
        Action::Block | Action::BlockAndQuarantine => "block",
    }
}

fn access_rule_mode(action: Action) -> &'static str {
    block_rule_action(action)
}

fn block_rule_expression(action: Action) -> String {
    format!("(ip.src in ${})", block_list_name(action))
}

fn list_description(project_id: Uuid) -> String {
    format!(
        "{LIST_DESCRIPTION_START}{project_id}: addresses blocked from security cases. Change them in OneUptime."
    )
}

/// Extracts the owning project UUID from a Cloudflare list description.
pub fn read_list_project_id(description: &str) -> Option<String> {
    let trimmed = description.trim();
    let rest = trimmed.strip_prefix(LIST_DESCRIPTION_START)?;
    let candidate = rest.split(':').next()?.trim().to_lowercase();
    (candidate.len() == 36 && Uuid::parse_str(&candidate).is_ok()).then_some(candidate)
}

/// Whether a list item comment or access rule note belongs to OneUptime.
pub fn is_oneuptime_comment(comment: &str) -> bool {
    let trimmed = comment.trim();
    for prefix in ["OneUptime case", "OneUptime blocklist"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty()
                || !rest
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return true;
            }
        }
    }
    false
}

/// Cloudflare account lock key (`getCloudflareLockKey`).
pub fn cloudflare_lock_key(account_id: &str) -> String {
    format!("Cloudflare:account:{account_id}")
}

/// Cloudflare plan tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudflarePlan {
    /// Free plan.
    Free,
    /// Pro plan.
    Pro,
    /// Business plan.
    Business,
    /// Enterprise plan.
    Enterprise,
}

impl CloudflarePlan {
    fn from_legacy_id(id: &str) -> Self {
        match id.trim().to_lowercase().as_str() {
            "pro" => Self::Pro,
            "business" => Self::Business,
            "enterprise" => Self::Enterprise,
            _ => Self::Free,
        }
    }

    const fn lists_limit(self) -> usize {
        match self {
            Self::Free => 1,
            Self::Pro | Self::Business => 10,
            Self::Enterprise => 1_000,
        }
    }

    const fn list_items_limit(self) -> usize {
        match self {
            Self::Free | Self::Pro | Self::Business => 10_000,
            Self::Enterprise => 500_000,
        }
    }

    const fn custom_rules_per_zone(self) -> usize {
        match self {
            Self::Free => 5,
            Self::Pro => 20,
            Self::Business => 100,
            Self::Enterprise => 1_000,
        }
    }
}

/// Blocking mechanism chosen for an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudflareMechanism {
    /// Account IP list + zone custom rule.
    List,
    /// Account-level IP Access Rules.
    AccessRules,
}

/// Reason why an action uses IP Access Rules instead of lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessRulesReason {
    /// Account has no custom list slot left.
    NoListLeft,
    /// A zone has no custom rule slot left.
    NoRuleLeft,
}

/// Mechanism selection details stored in `blockingStatus.actions[].choice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MechanismChoice {
    /// Chosen mechanism.
    pub mechanism: CloudflareMechanism,
    /// Fallback reason when `AccessRules`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AccessRulesReason>,
    /// Plan tier (for `NoListLeft`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<CloudflarePlan>,
    /// Plan list limit (for `NoListLeft`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lists: Option<usize>,
    /// Full zone name (for `NoRuleLeft`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_name: Option<String>,
    /// Rules used in the full zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules_used: Option<usize>,
    /// Rules limit of the full zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules_limit: Option<usize>,
}

/// State of one OneUptime custom rule in a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudflareRuleState {
    /// In place, enabled, and matching expected expression & action.
    Enforcing,
    /// Disabled by hand in Cloudflare.
    TurnedOff,
    /// Deleted by hand in Cloudflare.
    Deleted,
    /// Expression or action modified by hand in Cloudflare.
    Changed,
    /// Not set up yet.
    NotSetUp,
}

/// Status of one OneUptime rule inside a zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneRuleStatus {
    /// Action (`Block` or `Challenge`).
    pub action: String,
    /// Current state.
    pub state: CloudflareRuleState,
    /// Cloudflare rule ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
}

/// Status of one zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneStatus {
    /// Zone ID.
    pub id: String,
    /// Zone domain name.
    pub name: String,
    /// Zone plan.
    pub plan: CloudflarePlan,
    /// Total custom rules used in the zone.
    pub rules_used: usize,
    /// Zone custom rule limit.
    pub rules_limit: usize,
    /// OneUptime rules in this zone.
    pub rules: Vec<ZoneRuleStatus>,
    /// Unprotected addresses referenced in customer skip rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_addresses: Option<Vec<String>>,
}

/// Status of one action (`Block` / `Challenge`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionStatus {
    /// Action (`Block` or `Challenge`).
    pub action: String,
    /// Selected mechanism.
    pub choice: MechanismChoice,
    /// Cloudflare list ID when using lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_id: Option<String>,
    /// Whether the list or access rules mechanism is present.
    pub is_in_place: bool,
}

/// Usage counters stored in `blockingStatus.usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatus {
    /// Items currently held by OneUptime.
    pub items: usize,
    /// Capacity limit (or `None` when mixed mechanisms).
    pub limit: Option<usize>,
}

/// Persisted `SecurityEventConnection.blockingStatus` JSON shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockingStatus {
    /// ISO timestamp of last read/check.
    pub checked_at: String,
    /// Cloudflare account ID.
    pub account_id: String,
    /// Highest Cloudflare plan across account zones.
    pub plan: CloudflarePlan,
    /// Per-action status.
    pub actions: Vec<ActionStatus>,
    /// Per-zone status.
    pub zones: Vec<ZoneStatus>,
    /// Capacity usage.
    pub usage: UsageStatus,
    /// Fulfilled `setupRequestedAt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_done_for: Option<String>,
    /// Fulfilled `removalRequestedAt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal_done_for: Option<String>,
    /// Remaining items during teardown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal_left: Option<usize>,
    /// Last error message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// ISO timestamp of last error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_at: Option<String>,
}

/// Parsed `SecurityEventConnection.blockingSettings`.
#[derive(Debug, Clone, Default)]
pub struct BlockingSettings {
    /// Whether blocking is enabled.
    pub is_enabled: bool,
    /// Chosen zone IDs (empty = all read zones).
    pub zone_ids: Vec<String>,
    /// Setup requested timestamp.
    pub setup_requested_at: Option<String>,
    /// Subset of zones for Put It Back.
    pub setup_zone_ids: Option<Vec<String>>,
    /// Teardown requested timestamp.
    pub removal_requested_at: Option<String>,
}

fn read_blocking_settings(val: Option<&Value>) -> BlockingSettings {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BlockingSettings::default();
    };
    let read_list = |k: &str| -> Vec<String> {
        let mut out = Vec::new();
        if let Some(arr) = obj.get(k).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let lower = s.to_lowercase();
                    if !out.contains(&lower) {
                        out.push(lower);
                    }
                }
            }
        }
        out
    };
    let read_opt_str = |k: &str| -> Option<String> {
        obj.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let is_enabled = obj.get("isEnabled").and_then(Value::as_bool) == Some(true);
    BlockingSettings {
        is_enabled,
        zone_ids: read_list("zoneIds"),
        setup_requested_at: read_opt_str("setupRequestedAt"),
        setup_zone_ids: obj
            .get("setupZoneIds")
            .and_then(Value::as_array)
            .map(|_| read_list("setupZoneIds")),
        removal_requested_at: read_opt_str("removalRequestedAt"),
    }
}

fn read_blocking_status(val: Option<&Value>) -> Option<BlockingStatus> {
    let obj = val?.as_object()?;
    let checked_at = obj.get("checkedAt").and_then(Value::as_str)?.trim();
    if checked_at.is_empty() || !obj.get("actions").is_some_and(Value::is_array) {
        return None;
    }
    serde_json::from_value::<BlockingStatus>(val?.clone()).ok()
}

fn read_failure_at(val: Option<&Value>) -> Option<String> {
    let obj = val?.as_object()?;
    let err = obj.get("error").and_then(Value::as_str)?.trim();
    if err.is_empty() {
        return None;
    }
    obj.get("errorAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_iso_ms(text: Option<&str>) -> i64 {
    text.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn is_later(request: Option<&str>, fulfilled: Option<&str>) -> bool {
    let Some(req) = request.filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(done) = fulfilled.filter(|s| !s.is_empty()) else {
        return true;
    };
    parse_iso_ms(Some(req)) > parse_iso_ms(Some(done))
}

fn is_setup_pending(settings: &BlockingSettings, status: Option<&BlockingStatus>) -> bool {
    settings.is_enabled
        && is_later(
            settings.setup_requested_at.as_deref(),
            status.and_then(|s| s.setup_done_for.as_deref()),
        )
}

fn is_removal_pending(settings: &BlockingSettings, status: Option<&BlockingStatus>) -> bool {
    !settings.is_enabled
        && is_later(
            settings.removal_requested_at.as_deref(),
            status.and_then(|s| s.removal_done_for.as_deref()),
        )
}

fn action_status(status: Option<&BlockingStatus>, action: Action) -> Option<&ActionStatus> {
    status?.actions.iter().find(|a| a.action == action.as_str())
}

fn list_value_problem(value: &str) -> Option<&'static str> {
    let read = read_value(value)?;
    let block = read.block?;
    if block.family == AddressFamily::V4 && block.prefix_length < 8 {
        return Some("Cloudflare's lists take IPv4 ranges of /8 or narrower");
    }
    if block.family == AddressFamily::V6 && block.prefix_length < 12 {
        return Some("Cloudflare's lists take IPv6 ranges of /12 or narrower");
    }
    None
}

fn access_rule_value_problem(value: &str) -> Option<&'static str> {
    let Some(read) = read_value(value) else {
        return Some("Cloudflare's IP Access Rules take IP addresses and ranges only");
    };
    let Some(block) = read.block else {
        return Some("Cloudflare's IP Access Rules take IP addresses and ranges only");
    };
    match block.family {
        AddressFamily::V4 if ![16, 24, 32].contains(&block.prefix_length) => {
            Some("Cloudflare's IP Access Rules take IPv4 ranges of /16 or /24 only")
        }
        AddressFamily::V6 if ![32, 48, 64, 128].contains(&block.prefix_length) => {
            Some("Cloudflare's IP Access Rules take IPv6 ranges of /32, /48 or /64 only")
        }
        _ => None,
    }
}

fn to_access_rule_config(value: &str) -> Option<(&'static str, String)> {
    if let Some(asn) = read_asn(value) {
        return Some(("asn", asn));
    }
    if access_rule_value_problem(value).is_some() {
        return None;
    }
    let read = read_value(value)?;
    let block = read.block?;
    let is_single = block.prefix_length
        == if block.family == AddressFamily::V4 {
            32
        } else {
            128
        };
    let target = if is_single {
        if block.family == AddressFamily::V4 {
            "ip"
        } else {
            "ip6"
        }
    } else {
        "ip_range"
    };
    Some((target, read.value))
}

fn as_block_value(value: &str) -> String {
    if let Some(read) = read_value(value) {
        return read.value;
    }
    if let Some(asn) = read_asn(value) {
        return asn;
    }
    value.trim().to_lowercase()
}

fn describe_rule_problems(status: &BlockingStatus, action: Action) -> Option<String> {
    let mut problems: Vec<(&str, CloudflareRuleState)> = Vec::new();
    for zone in &status.zones {
        for rule in &zone.rules {
            if rule.action == action.as_str() && rule.state != CloudflareRuleState::Enforcing {
                problems.push((zone.name.as_str(), rule.state));
            }
        }
    }
    if problems.is_empty() {
        return None;
    }
    let verb = |state: CloudflareRuleState| match state {
        CloudflareRuleState::Enforcing => "is in place",
        CloudflareRuleState::TurnedOff => "was turned off",
        CloudflareRuleState::Deleted => "was deleted",
        CloudflareRuleState::Changed => "was changed",
        CloudflareRuleState::NotSetUp => "is not set up yet",
    };
    if problems.len() == 1 {
        let (zone, state) = problems[0];
        return Some(format!(
            "Your rule in {zone} {}: blocks there are not enforced",
            verb(state)
        ));
    }
    let first_state = problems[0].1;
    let same_state = problems.iter().all(|(_, s)| *s == first_state);
    let names: Vec<&str> = problems.iter().map(|(n, _)| *n).collect();
    let shown = if names.len() > 3 {
        format!("{} and {} more", names[..3].join(", "), names.len() - 3)
    } else {
        format!(
            "{} and {}",
            names[..names.len() - 1].join(", "),
            names[names.len() - 1]
        )
    };
    if same_state {
        let plural_verb = verb(first_state)
            .replacen("is ", "are ", 1)
            .replacen("was ", "were ", 1);
        Some(format!(
            "Your rules in {shown} {plural_verb}: blocks there are not enforced"
        ))
    } else {
        Some(format!(
            "Your rules in {shown} are not in place: blocks there are not enforced"
        ))
    }
}

/// Extracts unprotected IP/CIDR addresses from Cloudflare skip-rule expressions.
pub fn read_skip_rule_addresses(expression: &str) -> Vec<String> {
    let text: String = expression.chars().take(8_192).collect();
    let lower = text.to_lowercase();
    let mut found = Vec::new();
    let mut push_addr = |raw: &str| {
        if let Some(read) = read_value(raw) {
            if !found.contains(&read.value) {
                found.push(read.value);
            }
        }
    };
    let is_negated = |pos: usize| -> bool {
        let start = pos.saturating_sub(6);
        let prefix = lower.get(start..pos).unwrap_or("").trim_end();
        let prefix = prefix.trim_end_matches('(').trim_end();
        prefix.ends_with('!') || prefix.ends_with("not")
    };

    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("ip.src") {
        let pos = search_from + rel;
        search_from = pos + "ip.src".len();
        if is_negated(pos) {
            continue;
        }
        let after = text[search_from..].trim_start();
        let after_lower = after.to_lowercase();
        if let Some(rest_in) = after_lower.strip_prefix("in") {
            let offset = after.len() - rest_in.len();
            let rest_orig = after[offset..].trim_start();
            if let Some(inside) = rest_orig.strip_prefix('{') {
                if let Some(close) = inside.find('}') {
                    for token in inside[..close].split_whitespace() {
                        push_addr(token);
                    }
                }
            }
        } else if after_lower.starts_with("==") || after_lower.starts_with("eq") {
            let skip_op = 2;
            let op_rest = after[skip_op..].trim_start();
            let token: String = op_rest
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == ':' || *c == '.' || *c == '/')
                .collect();
            if !token.is_empty() {
                push_addr(&token);
            }
        }
    }
    found
}

// ============================================================================
// Cloudflare REST Client for Blocking
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfErrorKind {
    MissingPermission,
    NotFound,
    LimitReached,
    Busy,
    RateLimited,
    BadRequest,
    Other,
}

#[derive(Debug, Clone)]
struct CfApiError {
    kind: CfErrorKind,
    message: String,
}

#[derive(Debug, Clone)]
struct CfZone {
    id: String,
    name: String,
    status: String,
    plan_legacy_id: String,
}

#[derive(Debug, Clone)]
struct CfList {
    id: String,
    name: String,
    description: String,
    num_items: usize,
}

#[derive(Debug, Clone)]
struct CfListItem {
    id: String,
    ip: String,
    comment: String,
}

#[derive(Debug, Clone)]
struct CfRule {
    id: String,
    r#ref: String,
    action: String,
    expression: String,
    enabled: bool,
}

#[derive(Debug, Clone)]
struct CfRuleset {
    id: String,
    rules: Vec<CfRule>,
}

#[derive(Debug, Clone)]
struct CfAccessRule {
    id: String,
    mode: String,
    target: String,
    value: String,
    notes: String,
}

#[derive(Debug, Clone)]
struct CfBulkOperation {
    status: String,
    error: String,
}

struct CloudflareBlockingClient {
    base_url: String,
    api_token: String,
    transport: Arc<dyn ConnectorTransport>,
}

impl std::fmt::Debug for CloudflareBlockingClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareBlockingClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl CloudflareBlockingClient {
    fn new(
        base_url: Option<&str>,
        api_token: String,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Self {
        let base = base_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_API_BASE)
            .trim_end_matches('/')
            .to_string();
        Self {
            base_url: base,
            api_token,
            transport,
        }
    }

    fn account_url(&self, account_id: &str, path: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(account_id.as_bytes()).collect();
        format!("{}/accounts/{enc}{path}", self.base_url)
    }

    fn zone_url(&self, zone_id: &str, path: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(zone_id.as_bytes()).collect();
        format!("{}/zones/{enc}{path}", self.base_url)
    }

    async fn rest(
        &self,
        method: Method,
        url: String,
        step: &str,
        body: Option<Value>,
    ) -> Result<Value, CfApiError> {
        let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Authorization", format!("Bearer {}", self.api_token))
            .header("Accept", "application/json");
        if let Some(b) = body {
            req = req.json(b.to_string());
        }
        let resp = self.transport.send(req).await.map_err(|e| CfApiError {
            kind: CfErrorKind::Other,
            message: format!("{step} did not complete: {e}"),
        })?;
        let parsed: Option<Value> = serde_json::from_str(&resp.body_text).ok();
        if resp.is_success() {
            let Some(json_val) = parsed.filter(Value::is_object) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: format!("{step} returned an unrecognized response."),
                });
            };
            if json_val.get("success") == Some(&Value::Bool(false)) {
                return Err(classify_cf_error(step, &resp, Some(&json_val)));
            }
            return Ok(json_val);
        }
        Err(classify_cf_error(step, &resp, parsed.as_ref()))
    }

    async fn list_zones(&self, account_id: &str) -> Result<Vec<CfZone>, CfApiError> {
        let mut zones = Vec::new();
        let mut page = 1_u64;
        let mut total_pages = 1_u64;
        while page <= total_pages && page <= MAX_ZONE_PAGES {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("page", &page.to_string())
                .append_pair("per_page", "50")
                .append_pair("order", "name")
                .append_pair("direction", "asc")
                .append_pair("account.id", account_id)
                .finish();
            let body = self
                .rest(
                    Method::GET,
                    format!("{}/zones?{query}", self.base_url),
                    "Cloudflare zones request",
                    None,
                )
                .await?;
            let Some(arr) = body.get("result").and_then(Value::as_array) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: "Cloudflare zones request returned an unrecognized response."
                        .to_string(),
                });
            };
            for z in arr {
                let id = z.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let name = z.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                zones.push(CfZone {
                    id: id.to_string(),
                    name: name.to_string(),
                    status: z
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase(),
                    plan_legacy_id: z
                        .get("plan")
                        .and_then(|p| p.get("legacy_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase(),
                });
            }
            total_pages = body
                .get("result_info")
                .and_then(|i| i.get("total_pages"))
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1);
            page += 1;
        }
        Ok(zones)
    }

    async fn list_lists(&self, account_id: &str) -> Result<Vec<CfList>, CfApiError> {
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, "/rules/lists"),
                "Cloudflare lists request",
                None,
            )
            .await?;
        let Some(arr) = body.get("result").and_then(Value::as_array) else {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare lists request returned an unrecognized response.".to_string(),
            });
        };
        Ok(arr.iter().filter_map(parse_list).collect())
    }

    async fn create_list(
        &self,
        account_id: &str,
        name: &str,
        description: &str,
    ) -> Result<CfList, CfApiError> {
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, "/rules/lists"),
                "Cloudflare lists request",
                Some(json!({ "name": name, "kind": "ip", "description": description })),
            )
            .await?;
        body.get("result")
            .and_then(parse_list)
            .ok_or_else(|| CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare lists request returned an unrecognized response.".to_string(),
            })
    }

    async fn delete_list(&self, account_id: &str, list_id: &str) -> Result<(), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/rules/lists/{enc}")),
                "Cloudflare lists request",
                None,
            )
            .await?;
        Ok(())
    }

    async fn list_list_items(
        &self,
        account_id: &str,
        list_id: &str,
    ) -> Result<(Vec<CfListItem>, bool), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let mut items = Vec::new();
        let mut cursor = String::new();
        loop {
            let query = {
                let mut params = url::form_urlencoded::Serializer::new(String::new());
                params.append_pair("per_page", "500");
                if !cursor.is_empty() {
                    params.append_pair("cursor", &cursor);
                }
                params.finish()
            };
            let body = self
                .rest(
                    Method::GET,
                    self.account_url(account_id, &format!("/rules/lists/{enc}/items?{query}")),
                    "Cloudflare list items request",
                    None,
                )
                .await?;
            let Some(arr) = body.get("result").and_then(Value::as_array) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: "Cloudflare list items request returned an unrecognized response."
                        .to_string(),
                });
            };
            for val in arr {
                let id = val.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let ip = val.get("ip").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() || ip.is_empty() {
                    continue;
                }
                items.push(CfListItem {
                    id: id.to_string(),
                    ip: ip.to_string(),
                    comment: val
                        .get("comment")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
            if items.len() >= CLOUDFLARE_MAX_ITEMS_READ {
                items.truncate(CLOUDFLARE_MAX_ITEMS_READ);
                return Ok((items, true));
            }
            let after = body
                .get("result_info")
                .and_then(|i| i.get("cursors"))
                .and_then(|c| c.get("after"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if after.is_empty() || after == cursor || arr.is_empty() {
                return Ok((items, false));
            }
            cursor = after;
        }
    }

    async fn add_list_items(
        &self,
        account_id: &str,
        list_id: &str,
        items: &[(String, String)],
    ) -> Result<String, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let payload: Vec<Value> = items
            .iter()
            .map(|(ip, comment)| json!({ "ip": ip, "comment": comment }))
            .collect();
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, &format!("/rules/lists/{enc}/items")),
                "Cloudflare list items request",
                Some(Value::Array(payload)),
            )
            .await?;
        read_operation_id(&body)
    }

    async fn delete_list_items(
        &self,
        account_id: &str,
        list_id: &str,
        item_ids: &[String],
    ) -> Result<String, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let payload: Vec<Value> = item_ids.iter().map(|id| json!({ "id": id })).collect();
        let body = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/rules/lists/{enc}/items")),
                "Cloudflare list items request",
                Some(json!({ "items": payload })),
            )
            .await?;
        read_operation_id(&body)
    }

    async fn get_bulk_operation(
        &self,
        account_id: &str,
        op_id: &str,
    ) -> Result<CfBulkOperation, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(op_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, &format!("/rules/lists/bulk_operations/{enc}")),
                "Cloudflare list items request",
                None,
            )
            .await?;
        let res = body.get("result").and_then(Value::as_object);
        let status = res
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !matches!(
            status.as_str(),
            "pending" | "running" | "completed" | "failed"
        ) {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare list items request returned an unrecognized response."
                    .to_string(),
            });
        }
        Ok(CfBulkOperation {
            status,
            error: res
                .and_then(|r| r.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        })
    }

    async fn get_custom_rules_entrypoint(
        &self,
        zone_id: &str,
    ) -> Result<Option<CfRuleset>, CfApiError> {
        match self
            .rest(
                Method::GET,
                self.zone_url(
                    zone_id,
                    &format!("/rulesets/phases/{CUSTOM_RULES_PHASE}/entrypoint"),
                ),
                "Cloudflare custom rules request",
                None,
            )
            .await
        {
            Ok(body) => Ok(Some(parse_ruleset(&body)?)),
            Err(err) if err.kind == CfErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn create_custom_rules_entrypoint(
        &self,
        zone_id: &str,
        actions: &[Action],
    ) -> Result<CfRuleset, CfApiError> {
        let rules: Vec<Value> = actions.iter().map(|a| rule_input_json(*a, false)).collect();
        let body = self
            .rest(
                Method::POST,
                self.zone_url(zone_id, "/rulesets"),
                "Cloudflare custom rules request",
                Some(json!({
                    "name": "default",
                    "kind": "zone",
                    "phase": CUSTOM_RULES_PHASE,
                    "rules": rules,
                })),
            )
            .await?;
        parse_ruleset(&body)
    }

    async fn add_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        action: Action,
    ) -> Result<CfRuleset, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::POST,
                self.zone_url(zone_id, &format!("/rulesets/{enc}/rules")),
                "Cloudflare custom rules request",
                Some(rule_input_json(action, true)),
            )
            .await?;
        parse_ruleset(&body)
    }

    async fn update_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        rule_id: &str,
        action: Action,
    ) -> Result<CfRuleset, CfApiError> {
        let enc_rs: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let enc_r: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::PATCH,
                self.zone_url(zone_id, &format!("/rulesets/{enc_rs}/rules/{enc_r}")),
                "Cloudflare custom rules request",
                Some(rule_input_json(action, false)),
            )
            .await?;
        parse_ruleset(&body)
    }

    async fn delete_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        rule_id: &str,
    ) -> Result<(), CfApiError> {
        let enc_rs: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let enc_r: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.zone_url(zone_id, &format!("/rulesets/{enc_rs}/rules/{enc_r}")),
                "Cloudflare custom rules request",
                None,
            )
            .await?;
        Ok(())
    }

    async fn list_access_rules(
        &self,
        account_id: &str,
        page: u64,
        mode: &str,
    ) -> Result<(Vec<CfAccessRule>, u64), CfApiError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("page", &page.max(1).to_string())
            .append_pair("per_page", "500")
            .append_pair("notes", "OneUptime")
            .append_pair("mode", mode)
            .finish();
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, &format!("/firewall/access_rules/rules?{query}")),
                "Cloudflare IP Access Rules request",
                None,
            )
            .await?;
        let Some(arr) = body.get("result").and_then(Value::as_array) else {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare IP Access Rules request returned an unrecognized response."
                    .to_string(),
            });
        };
        let rules: Vec<CfAccessRule> = arr.iter().filter_map(parse_access_rule).collect();
        let total_pages = body
            .get("result_info")
            .and_then(|i| i.get("total_pages"))
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        Ok((rules, total_pages))
    }

    async fn create_access_rule(
        &self,
        account_id: &str,
        mode: &str,
        target: &str,
        value: &str,
        notes: &str,
    ) -> Result<CfAccessRule, CfApiError> {
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, "/firewall/access_rules/rules"),
                "Cloudflare IP Access Rules request",
                Some(json!({
                    "mode": mode,
                    "configuration": { "target": target, "value": value },
                    "notes": notes,
                })),
            )
            .await?;
        body.get("result")
            .and_then(parse_access_rule)
            .ok_or_else(|| CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare IP Access Rules request returned an unrecognized response."
                    .to_string(),
            })
    }

    async fn delete_access_rule(&self, account_id: &str, rule_id: &str) -> Result<(), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/firewall/access_rules/rules/{enc}")),
                "Cloudflare IP Access Rules request",
                None,
            )
            .await?;
        Ok(())
    }
}

fn rule_input_json(action: Action, with_position: bool) -> Value {
    let mut obj = json!({
        "ref": block_rule_ref(action),
        "action": block_rule_action(action),
        "expression": block_rule_expression(action),
        "description": RULE_DESCRIPTION,
        "enabled": true,
    });
    if with_position {
        if let Some(m) = obj.as_object_mut() {
            m.insert("position".to_string(), json!({ "index": 1 }));
        }
    }
    obj
}

fn parse_list(val: &Value) -> Option<CfList> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?.trim().to_string();
    let name = obj.get("name")?.as_str()?.trim().to_string();
    if id.is_empty() || name.is_empty() {
        return None;
    }
    Some(CfList {
        id,
        name,
        description: obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        num_items: obj.get("num_items").and_then(Value::as_u64).unwrap_or(0) as usize,
    })
}

fn parse_ruleset(body: &Value) -> Result<CfRuleset, CfApiError> {
    let res = body.get("result").and_then(Value::as_object);
    let id = res
        .and_then(|r| r.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Err(CfApiError {
            kind: CfErrorKind::Other,
            message: "Cloudflare custom rules request returned an unrecognized response."
                .to_string(),
        });
    }
    let rules = res
        .and_then(|r| r.get("rules"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let o = v.as_object()?;
                    Some(CfRule {
                        id: o
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        r#ref: o
                            .get("ref")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        action: o
                            .get("action")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        expression: o
                            .get("expression")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        enabled: o.get("enabled") != Some(&Value::Bool(false)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CfRuleset { id, rules })
}

fn parse_access_rule(val: &Value) -> Option<CfAccessRule> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?.trim().to_string();
    let cfg = obj.get("configuration")?.as_object()?;
    let value = cfg.get("value")?.as_str()?.trim().to_string();
    if id.is_empty() || value.is_empty() {
        return None;
    }
    Some(CfAccessRule {
        id,
        mode: obj
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase(),
        target: cfg
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase(),
        value,
        notes: obj
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

fn read_operation_id(body: &Value) -> Result<String, CfApiError> {
    let op = body
        .get("result")
        .and_then(|r| r.get("operation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    op.ok_or_else(|| CfApiError {
        kind: CfErrorKind::Other,
        message: "Cloudflare list items request returned an unrecognized response.".to_string(),
    })
}

fn classify_cf_error(step: &str, resp: &HttpResponse, parsed: Option<&Value>) -> CfApiError {
    let errors: Vec<(String, Option<i64>)> = parsed
        .and_then(|v| v.get("errors"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| {
                    let msg = e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let code = e.get("code").and_then(Value::as_i64);
                    (msg, code)
                })
                .collect()
        })
        .unwrap_or_default();

    let joined = if errors.is_empty() {
        resp.body_text.chars().take(300).collect::<String>()
    } else {
        errors
            .iter()
            .filter(|(m, _)| !m.is_empty())
            .map(|(m, c)| match c {
                Some(code) => format!("{m} ({code})"),
                None => m.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    };

    let lower = joined.to_lowercase();
    let is_busy = (lower.contains("pending")
        || lower.contains("outstanding")
        || lower.contains("in progress"))
        && (lower.contains("operation") || lower.contains("bulk"));
    let is_limit = !lower.contains("rate limit")
        && (lower.contains("exceed")
            || lower.contains("maximum number")
            || lower.contains("quota")
            || lower.contains("limit reached")
            || lower.contains("too many lists")
            || lower.contains("too many items")
            || lower.contains("too many rules"));

    let kind = if resp.status == 429 {
        CfErrorKind::RateLimited
    } else if resp.status == 404 {
        CfErrorKind::NotFound
    } else if resp.status == 403 {
        CfErrorKind::MissingPermission
    } else if is_busy {
        CfErrorKind::Busy
    } else if is_limit {
        CfErrorKind::LimitReached
    } else if resp.status == 400 {
        CfErrorKind::BadRequest
    } else {
        CfErrorKind::Other
    };

    CfApiError {
        kind,
        message: format!("{step} failed (HTTP {}): {joined}.", resp.status),
    }
}

// ============================================================================
// CloudflareBlocking Logic
// ============================================================================

struct ZoneReading {
    zone: CfZone,
    plan: CloudflarePlan,
    ruleset: Option<CfRuleset>,
    oneuptime_rules: HashMap<String, CfRule>,
    skip_addresses: Vec<String>,
}

struct AccountReading {
    plan: CloudflarePlan,
    zones: Vec<ZoneReading>,
    lists: HashMap<String, CfList>,
    foreign_list_names: Vec<String>,
    customer_list_count: usize,
    customer_list_items: usize,
}

fn rule_state(action: Action, rule: Option<&CfRule>, was_set_up: bool) -> CloudflareRuleState {
    let Some(rule) = rule else {
        return if was_set_up {
            CloudflareRuleState::Deleted
        } else {
            CloudflareRuleState::NotSetUp
        };
    };
    if !rule.enabled {
        return CloudflareRuleState::TurnedOff;
    }
    let normalized_expr = rule
        .expression
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if normalized_expr != block_rule_expression(action) || rule.action != block_rule_action(action)
    {
        return CloudflareRuleState::Changed;
    }
    CloudflareRuleState::Enforcing
}

fn choose_mechanisms(
    reading: &AccountReading,
    previous: Option<&BlockingStatus>,
    account_id: &str,
) -> HashMap<String, MechanismChoice> {
    let list_limit = reading.plan.lists_limit();
    let mut lists_left =
        list_limit.saturating_sub(reading.customer_list_count + reading.lists.len());
    let mut rules_left: HashMap<String, usize> = reading
        .zones
        .iter()
        .map(|z| {
            let used = z.ruleset.as_ref().map_or(0, |r| r.rules.len());
            (
                z.zone.id.clone(),
                z.plan.custom_rules_per_zone().saturating_sub(used),
            )
        })
        .collect();

    let mut choices: HashMap<String, MechanismChoice> = HashMap::new();
    for action in ADDRESS_ACTIONS {
        let act_key = action.as_str().to_string();
        let has_list = reading.lists.contains_key(&act_key);
        if !has_list && lists_left == 0 {
            choices.insert(
                act_key,
                MechanismChoice {
                    mechanism: CloudflareMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoListLeft),
                    plan: Some(reading.plan),
                    lists: Some(list_limit),
                    zone_name: None,
                    rules_used: None,
                    rules_limit: None,
                },
            );
            continue;
        }
        let full_zone = reading.zones.iter().find(|z| {
            !z.oneuptime_rules.contains_key(&act_key)
                && rules_left.get(&z.zone.id).copied().unwrap_or(0) == 0
        });
        if let Some(fz) = full_zone {
            choices.insert(
                act_key,
                MechanismChoice {
                    mechanism: CloudflareMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoRuleLeft),
                    plan: None,
                    lists: None,
                    zone_name: Some(fz.zone.name.clone()),
                    rules_used: Some(fz.ruleset.as_ref().map_or(0, |r| r.rules.len())),
                    rules_limit: Some(fz.plan.custom_rules_per_zone()),
                },
            );
            continue;
        }
        if !has_list {
            lists_left = lists_left.saturating_sub(1);
        }
        for z in &reading.zones {
            if !z.oneuptime_rules.contains_key(&act_key) {
                if let Some(rem) = rules_left.get_mut(&z.zone.id) {
                    *rem = rem.saturating_sub(1);
                }
            }
        }
        choices.insert(
            act_key,
            MechanismChoice {
                mechanism: CloudflareMechanism::List,
                reason: None,
                plan: None,
                lists: None,
                zone_name: None,
                rules_used: None,
                rules_limit: None,
            },
        );
    }

    if let Some(prev) = previous.filter(|p| p.account_id == account_id) {
        for action in ADDRESS_ACTIONS {
            if let Some(kept) = action_status(Some(prev), action) {
                choices.insert(action.as_str().to_string(), kept.choice.clone());
            }
        }
    }
    choices
}

struct CloudflareBlocking {
    client: CloudflareBlockingClient,
    project_id: Uuid,
    account_id: String,
    read_zone_ids: Vec<String>,
    block_zone_ids: Vec<String>,
    now: DateTime<Utc>,
    fast_polling: bool,
}

impl std::fmt::Debug for CloudflareBlocking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareBlocking")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl CloudflareBlocking {
    fn read_zone(&self, zone: CfZone, ruleset: Option<CfRuleset>) -> ZoneReading {
        let mut oneuptime_rules = HashMap::new();
        let mut skip_addresses = Vec::new();
        for rule in ruleset.iter().flat_map(|rs| rs.rules.iter()) {
            if let Some(action) = ADDRESS_ACTIONS
                .iter()
                .copied()
                .find(|a| block_rule_ref(*a) == rule.r#ref)
            {
                oneuptime_rules.insert(action.as_str().to_string(), rule.clone());
                continue;
            }
            if rule.action == "skip" && rule.enabled {
                for addr in read_skip_rule_addresses(&rule.expression) {
                    if !skip_addresses.contains(&addr) {
                        skip_addresses.push(addr);
                    }
                }
            }
        }
        let plan = CloudflarePlan::from_legacy_id(&zone.plan_legacy_id);
        ZoneReading {
            zone,
            plan,
            ruleset,
            oneuptime_rules,
            skip_addresses,
        }
    }

    async fn read_account(&self) -> Result<AccountReading, DestinationError> {
        let all_zones = self
            .client
            .list_zones(&self.account_id)
            .await
            .map_err(|e| DestinationError::plain(e.message))?;
        let active: Vec<CfZone> = all_zones
            .iter()
            .filter(|z| z.status.is_empty() || z.status == "active")
            .cloned()
            .collect();
        let read: Vec<CfZone> = if self.read_zone_ids.is_empty() {
            active
        } else {
            active
                .into_iter()
                .filter(|z| self.read_zone_ids.contains(&z.id.to_lowercase()))
                .collect()
        };
        let chosen: Vec<CfZone> = if self.block_zone_ids.is_empty() {
            read
        } else {
            read.into_iter()
                .filter(|z| self.block_zone_ids.contains(&z.id.to_lowercase()))
                .collect()
        };

        let raw_lists = self.client.list_lists(&self.account_id).await.map_err(|e| {
            if e.kind == CfErrorKind::MissingPermission {
                DestinationError::plain(format!(
                    "The API token cannot read the account's lists: give it {LIST_EDIT_PERMISSION}. {}",
                    e.message
                ))
            } else {
                DestinationError::plain(e.message)
            }
        })?;

        let mut lists = HashMap::new();
        let mut foreign_list_names = Vec::new();
        let mut customer_list_count = 0usize;
        let mut customer_list_items = 0usize;
        let project_lower = self.project_id.to_string().to_lowercase();

        for list in raw_lists {
            let matched = ADDRESS_ACTIONS
                .iter()
                .copied()
                .find(|a| block_list_name(*a) == list.name);
            let Some(action) = matched else {
                customer_list_count += 1;
                customer_list_items += list.num_items;
                continue;
            };
            if read_list_project_id(&list.description).as_deref() != Some(project_lower.as_str()) {
                foreign_list_names.push(list.name);
                customer_list_count += 1;
                customer_list_items += list.num_items;
                continue;
            }
            lists.insert(action.as_str().to_string(), list);
        }

        let mut zones = Vec::with_capacity(chosen.len());
        for z in chosen {
            let ruleset = self
                .client
                .get_custom_rules_entrypoint(&z.id)
                .await
                .map_err(|e| {
                    if e.kind == CfErrorKind::MissingPermission {
                        DestinationError::plain(format!(
                            "The API token cannot read the custom rules of {}: give it {WAF_EDIT_PERMISSION} on that zone. {}",
                            z.name, e.message
                        ))
                    } else {
                        DestinationError::plain(e.message)
                    }
                })?;
            zones.push(self.read_zone(z, ruleset));
        }

        let plan = all_zones
            .iter()
            .map(|z| CloudflarePlan::from_legacy_id(&z.plan_legacy_id))
            .max()
            .unwrap_or(CloudflarePlan::Free);

        Ok(AccountReading {
            plan,
            zones,
            lists,
            foreign_list_names,
            customer_list_count,
            customer_list_items,
        })
    }

    async fn set_up_zone(
        &self,
        zr: &mut ZoneReading,
        mechanisms: &HashMap<String, MechanismChoice>,
    ) -> Result<(), DestinationError> {
        let actions: Vec<Action> = ADDRESS_ACTIONS
            .iter()
            .copied()
            .filter(|a| {
                mechanisms
                    .get(a.as_str())
                    .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
            })
            .collect();
        if actions.is_empty() {
            return Ok(());
        }

        let map_err = |e: CfApiError, zone_name: &str| -> DestinationError {
            match e.kind {
                CfErrorKind::LimitReached => DestinationError::plain(format!(
                    "{zone_name} has no custom rule left for OneUptime's rule. Delete a custom rule you no longer use in Cloudflare, then select Put It Back. {}",
                    e.message
                )),
                CfErrorKind::MissingPermission => DestinationError::plain(format!(
                    "The API token cannot change the custom rules of {zone_name}: give it {WAF_EDIT_PERMISSION} on that zone. {}",
                    e.message
                )),
                _ => DestinationError::plain(e.message),
            }
        };

        if zr.ruleset.is_none() {
            let created = self
                .client
                .create_custom_rules_entrypoint(&zr.zone.id, &actions)
                .await
                .map_err(|e| map_err(e, &zr.zone.name))?;
            *zr = self.read_zone(zr.zone.clone(), Some(created));
            return Ok(());
        }

        for action in actions {
            let existing = zr.oneuptime_rules.get(action.as_str()).cloned();
            if rule_state(action, existing.as_ref(), false) == CloudflareRuleState::Enforcing {
                continue;
            }
            let ruleset_id = zr
                .ruleset
                .as_ref()
                .map(|rs| rs.id.clone())
                .unwrap_or_default();
            let updated = match existing {
                Some(r) => self
                    .client
                    .update_custom_rule(&zr.zone.id, &ruleset_id, &r.id, action)
                    .await
                    .map_err(|e| map_err(e, &zr.zone.name))?,
                None => self
                    .client
                    .add_custom_rule(&zr.zone.id, &ruleset_id, action)
                    .await
                    .map_err(|e| map_err(e, &zr.zone.name))?,
            };
            *zr = self.read_zone(zr.zone.clone(), Some(updated));
        }
        Ok(())
    }

    async fn take_rules_out_of_zone(&self, zone_id: &str) -> Result<(), DestinationError> {
        let ruleset = self
            .client
            .get_custom_rules_entrypoint(zone_id)
            .await
            .map_err(|e| DestinationError::plain(e.message))?;
        let Some(rs) = ruleset else {
            return Ok(());
        };
        for rule in &rs.rules {
            let is_ours = ADDRESS_ACTIONS
                .iter()
                .any(|a| block_rule_ref(*a) == rule.r#ref);
            if is_ours {
                if let Err(err) = self
                    .client
                    .delete_custom_rule(zone_id, &rs.id, &rule.id)
                    .await
                {
                    if err.kind != CfErrorKind::NotFound {
                        return Err(DestinationError::plain(err.message));
                    }
                }
            }
        }
        Ok(())
    }

    fn describe(
        &self,
        reading: &AccountReading,
        mechanisms: &HashMap<String, MechanismChoice>,
        previous: Option<&BlockingStatus>,
        setup_done_for: Option<String>,
    ) -> BlockingStatus {
        let zones: Vec<ZoneStatus> = reading
            .zones
            .iter()
            .map(|zr| {
                let before = previous.and_then(|p| p.zones.iter().find(|z| z.id == zr.zone.id));
                let mut rules = Vec::new();
                for action in ADDRESS_ACTIONS {
                    if !mechanisms
                        .get(action.as_str())
                        .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
                    {
                        continue;
                    }
                    let rule = zr.oneuptime_rules.get(action.as_str());
                    let prev_rule_id = before.and_then(|b| {
                        b.rules
                            .iter()
                            .find(|r| r.action == action.as_str())
                            .and_then(|r| r.rule_id.clone())
                    });
                    let was_set_up = prev_rule_id.is_some();
                    rules.push(ZoneRuleStatus {
                        action: action.as_str().to_string(),
                        state: rule_state(action, rule, was_set_up),
                        rule_id: rule.map(|r| r.id.clone()).or(prev_rule_id),
                    });
                }
                ZoneStatus {
                    id: zr.zone.id.clone(),
                    name: zr.zone.name.clone(),
                    plan: zr.plan,
                    rules_used: zr.ruleset.as_ref().map_or(0, |r| r.rules.len()),
                    rules_limit: zr.plan.custom_rules_per_zone(),
                    rules,
                    skip_addresses: (!zr.skip_addresses.is_empty())
                        .then(|| zr.skip_addresses.clone()),
                }
            })
            .collect();

        let actions: Vec<ActionStatus> = ADDRESS_ACTIONS
            .iter()
            .map(|action| {
                let choice = mechanisms
                    .get(action.as_str())
                    .cloned()
                    .unwrap_or(MechanismChoice {
                        mechanism: CloudflareMechanism::List,
                        reason: None,
                        plan: None,
                        lists: None,
                        zone_name: None,
                        rules_used: None,
                        rules_limit: None,
                    });
                let list = reading.lists.get(action.as_str());
                let is_in_place =
                    choice.mechanism == CloudflareMechanism::AccessRules || list.is_some();
                ActionStatus {
                    action: action.as_str().to_string(),
                    choice,
                    list_id: list.map(|l| l.id.clone()),
                    is_in_place,
                }
            })
            .collect();

        let uses_lists = actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::List);
        let uses_access = actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::AccessRules);
        let limit = if uses_lists && !uses_access {
            Some(
                reading
                    .plan
                    .list_items_limit()
                    .saturating_sub(reading.customer_list_items),
            )
        } else if uses_access && !uses_lists {
            Some(CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT)
        } else {
            None
        };
        let list_items: usize = ADDRESS_ACTIONS
            .iter()
            .map(|a| reading.lists.get(a.as_str()).map_or(0, |l| l.num_items))
            .sum();

        BlockingStatus {
            checked_at: self
                .now
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            account_id: self.account_id.clone(),
            plan: reading.plan,
            actions,
            zones,
            usage: UsageStatus {
                items: if uses_access {
                    previous.map_or(list_items, |p| p.usage.items)
                } else {
                    list_items
                },
                limit,
            },
            setup_done_for: setup_done_for
                .or_else(|| previous.and_then(|p| p.setup_done_for.clone())),
            removal_done_for: previous.and_then(|p| p.removal_done_for.clone()),
            removal_left: None,
            error: None,
            error_at: None,
        }
    }

    async fn set_up(
        &self,
        previous: Option<&BlockingStatus>,
        zone_ids: Option<&[String]>,
        requested_at: Option<&str>,
    ) -> Result<BlockingStatus, DestinationError> {
        let mut reading = self.read_account().await?;
        if !reading.foreign_list_names.is_empty() {
            return Err(DestinationError::plain(format!(
                "{} already exists in this Cloudflare account, and another OneUptime project or a person made it. OneUptime never changes a list it did not make for this project: rename or delete that list in Cloudflare, or turn blocking off in the project that made it.",
                reading.foreign_list_names.join(" and ")
            )));
        }

        let mechanisms = choose_mechanisms(&reading, previous, &self.account_id);
        for action in ADDRESS_ACTIONS {
            let key = action.as_str();
            if mechanisms
                .get(key)
                .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
                && !reading.lists.contains_key(key)
            {
                let created = self
                    .client
                    .create_list(
                        &self.account_id,
                        block_list_name(action),
                        &list_description(self.project_id),
                    )
                    .await
                    .map_err(|e| {
                        if e.kind == CfErrorKind::LimitReached {
                            DestinationError::plain(format!(
                                "Your Cloudflare plan has no list left for {}. Delete a list you no longer use in Cloudflare, then select Put It Back. {}",
                                block_list_name(action),
                                e.message
                            ))
                        } else {
                            DestinationError::plain(e.message)
                        }
                    })?;
                reading.lists.insert(key.to_string(), created);
            }
        }

        for zr in &mut reading.zones {
            if let Some(filter) = zone_ids.filter(|f| !f.is_empty()) {
                if !filter.contains(&zr.zone.id.to_lowercase()) {
                    continue;
                }
            }
            self.set_up_zone(zr, &mechanisms).await?;
        }

        // Take OneUptime rules out of zones no longer chosen.
        let chosen: HashSet<&str> = reading.zones.iter().map(|z| z.zone.id.as_str()).collect();
        if let Some(prev) = previous {
            for z in &prev.zones {
                if !chosen.contains(z.id.as_str()) {
                    self.take_rules_out_of_zone(&z.id).await?;
                }
            }
        }

        Ok(self.describe(
            &reading,
            &mechanisms,
            previous,
            requested_at.map(str::to_string),
        ))
    }

    async fn check(
        &self,
        previous: Option<&BlockingStatus>,
    ) -> Result<BlockingStatus, DestinationError> {
        let mut reading = self.read_account().await?;
        let mechanisms = choose_mechanisms(&reading, previous, &self.account_id);
        let known: HashSet<String> = previous
            .map(|p| p.zones.iter().map(|z| z.id.clone()).collect())
            .unwrap_or_default();
        let mut failures = Vec::new();
        for zr in &mut reading.zones {
            if previous.is_none() || known.contains(&zr.zone.id) {
                continue;
            }
            if let Err(err) = self.set_up_zone(zr, &mechanisms).await {
                failures.push(err.message);
            }
        }
        let mut status = self.describe(&reading, &mechanisms, previous, None);
        if !failures.is_empty() {
            status.error = Some(failures.join(" "));
            status.error_at = Some(status.checked_at.clone());
        }
        Ok(status)
    }

    async fn read_oneuptime_access_rules(
        &self,
        action: Action,
    ) -> Result<Vec<CfAccessRule>, CfApiError> {
        let mode = access_rule_mode(action);
        let mut out = Vec::new();
        let mut page = 1_u64;
        loop {
            let (rules, total_pages) = self
                .client
                .list_access_rules(&self.account_id, page, mode)
                .await?;
            let count = rules.len();
            for r in rules {
                if r.mode == mode && is_oneuptime_comment(&r.notes) {
                    out.push(r);
                }
            }
            if page >= total_pages || count == 0 {
                return Ok(out);
            }
            page += 1;
        }
    }

    async fn read_oneuptime_asn_access_rules(
        &self,
        action: Action,
    ) -> Result<Vec<CfAccessRule>, DestinationError> {
        match self.read_oneuptime_access_rules(action).await {
            Ok(rules) => Ok(rules.into_iter().filter(|r| r.target == "asn").collect()),
            Err(err) if err.kind == CfErrorKind::MissingPermission => Ok(Vec::new()),
            Err(err) => Err(DestinationError::plain(err.message)),
        }
    }

    async fn read_held(&self, status: &BlockingStatus) -> Result<Vec<HeldItem>, DestinationError> {
        let mut held = Vec::new();
        for action in ADDRESS_ACTIONS {
            let Some(entry) = action_status(Some(status), action) else {
                continue;
            };
            if entry.choice.mechanism == CloudflareMechanism::List {
                for rule in self.read_oneuptime_asn_access_rules(action).await? {
                    held.push(HeldItem {
                        value: as_block_value(&rule.value),
                        action: action.as_str().to_string(),
                        provider_ref: Some(rule.id),
                        confirmed_at: None,
                        is_propagating: false,
                        expires_at: None,
                        not_in_force_reason: None,
                        not_in_force_sentence: None,
                    });
                }
            }
            if !entry.is_in_place {
                continue;
            }
            if entry.choice.mechanism == CloudflareMechanism::List {
                let Some(list_id) = entry.list_id.as_deref() else {
                    continue;
                };
                let not_in_force = describe_rule_problems(status, action);
                let (items, _) = self
                    .client
                    .list_list_items(&self.account_id, list_id)
                    .await
                    .map_err(|e| DestinationError::plain(e.message))?;
                for item in items {
                    if !is_oneuptime_comment(&item.comment) {
                        continue;
                    }
                    held.push(HeldItem {
                        value: as_block_value(&item.ip),
                        action: action.as_str().to_string(),
                        provider_ref: Some(item.id),
                        confirmed_at: None,
                        is_propagating: false,
                        expires_at: None,
                        not_in_force_reason: not_in_force.clone(),
                        not_in_force_sentence: None,
                    });
                }
                continue;
            }
            let rules = self
                .read_oneuptime_access_rules(action)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            for rule in rules {
                held.push(HeldItem {
                    value: as_block_value(&rule.value),
                    action: action.as_str().to_string(),
                    provider_ref: Some(rule.id),
                    confirmed_at: None,
                    is_propagating: false,
                    expires_at: None,
                    not_in_force_reason: None,
                    not_in_force_sentence: None,
                });
            }
        }
        Ok(held)
    }

    async fn run_bulk_op<F, Fut>(&self, mut send_op: F) -> Result<CfBulkOperation, DestinationError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<String, CfApiError>>,
    {
        let mut waited_busy = 0_u64;
        let busy_step = if self.fast_polling { 10 } else { 5_000 };
        let busy_max = if self.fast_polling {
            100
        } else {
            CLOUDFLARE_BUSY_WAIT_MS
        };

        let op_id = loop {
            match send_op().await {
                Ok(id) => break id,
                Err(err) if err.kind == CfErrorKind::Busy && waited_busy < busy_max => {
                    waited_busy += busy_step;
                    tokio::time::sleep(Duration::from_millis(busy_step)).await;
                }
                Err(err) if err.kind == CfErrorKind::MissingPermission => {
                    return Err(DestinationError::plain(format!(
                        "The API token cannot change the lists: give it {LIST_EDIT_PERMISSION}. {}",
                        err.message
                    )));
                }
                Err(err) if err.kind == CfErrorKind::Busy => {
                    return Err(DestinationError::plain(format!(
                        "Another change to this Cloudflare account's lists was still running after {} seconds: Cloudflare runs one at a time. OneUptime tries again shortly. {}",
                        CLOUDFLARE_BUSY_WAIT_MS / 1000,
                        err.message
                    )));
                }
                Err(err) => return Err(DestinationError::plain(err.message)),
            }
        };

        let mut waited = 0_u64;
        let mut step = if self.fast_polling { 10_u64 } else { 500_u64 };
        let max_wait = if self.fast_polling {
            500_u64
        } else {
            CLOUDFLARE_OPERATION_WAIT_MS
        };
        loop {
            let op = self
                .client
                .get_bulk_operation(&self.account_id, &op_id)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            if op.status == "completed" || op.status == "failed" || waited >= max_wait {
                return Ok(op);
            }
            tokio::time::sleep(Duration::from_millis(step)).await;
            waited += step;
            step = (step * 2).min(if self.fast_polling { 50 } else { 4_000 });
        }
    }

    async fn add_to_list(
        &self,
        list_id: &str,
        action: Action,
        entries: &[&BlockEntry],
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::with_capacity(entries.len());
        for batch in entries.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
            let items: Vec<(String, String)> = batch
                .iter()
                .map(|e| (e.value.clone(), e.comment.clone()))
                .collect();
            let op = self
                .run_bulk_op(|| {
                    self.client
                        .add_list_items(&self.account_id, list_id, &items)
                })
                .await?;
            let failure = (op.status == "failed").then(|| {
                let lower = op.error.to_lowercase();
                if lower.contains("exceed")
                    || lower.contains("maximum")
                    || lower.contains("limit")
                    || lower.contains("full")
                {
                    format!(
                        "{} is full: your Cloudflare plan holds no more list items. {}",
                        block_list_name(action),
                        op.error
                    )
                } else {
                    format!(
                        "Cloudflare did not add it to {}: {}",
                        block_list_name(action),
                        if op.error.is_empty() {
                            "the operation failed"
                        } else {
                            op.error.as_str()
                        }
                    )
                }
            });
            for e in batch {
                results.push(WriteResult {
                    value: e.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: failure.is_none(),
                    provider_ref: None,
                    error: failure.clone(),
                    error_sentence: None,
                });
            }
        }
        Ok(results)
    }

    async fn add_access_rules(
        &self,
        action: Action,
        entries: &[&BlockEntry],
        permission_is_per_item: bool,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some((target, value)) = to_access_rule_config(&entry.value) else {
                results.push(WriteResult {
                    value: entry.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: false,
                    provider_ref: None,
                    error: Some("Cloudflare's IP Access Rules cannot hold it".to_string()),
                    error_sentence: None,
                });
                continue;
            };
            match self
                .client
                .create_access_rule(
                    &self.account_id,
                    access_rule_mode(action),
                    target,
                    &value,
                    &entry.comment,
                )
                .await
            {
                Ok(rule) => results.push(WriteResult {
                    value: entry.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: true,
                    provider_ref: Some(rule.id),
                    error: None,
                    error_sentence: None,
                }),
                Err(err)
                    if matches!(
                        err.kind,
                        CfErrorKind::LimitReached | CfErrorKind::BadRequest
                    ) =>
                {
                    let msg = if err.kind == CfErrorKind::LimitReached {
                        format!(
                            "Cloudflare's IP Access Rules are full ({}). {}",
                            format_en_us_number(CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT),
                            err.message
                        )
                    } else {
                        err.message
                    };
                    results.push(WriteResult {
                        value: entry.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some(msg),
                        error_sentence: None,
                    });
                }
                Err(err) if err.kind == CfErrorKind::MissingPermission => {
                    let msg = format!(
                        "The API token cannot add IP Access Rules: give it {ACCESS_RULES_EDIT_PERMISSION}. {}",
                        err.message
                    );
                    if permission_is_per_item {
                        results.push(WriteResult {
                            value: entry.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: false,
                            provider_ref: None,
                            error: Some(msg),
                            error_sentence: None,
                        });
                    } else {
                        return Err(DestinationError::plain(msg));
                    }
                }
                Err(err) => return Err(DestinationError::plain(err.message)),
            }
        }
        Ok(results)
    }

    async fn add(
        &self,
        entries: &[BlockEntry],
        status: &BlockingStatus,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::new();
        for action in ADDRESS_ACTIONS {
            let of_action_all: Vec<&BlockEntry> =
                entries.iter().filter(|e| e.action == action).collect();
            let networks: Vec<&BlockEntry> = of_action_all
                .iter()
                .copied()
                .filter(|e| read_asn(&e.value).is_some())
                .collect();
            let addresses: Vec<&BlockEntry> = of_action_all
                .iter()
                .copied()
                .filter(|e| read_asn(&e.value).is_none())
                .collect();
            let act_status = action_status(Some(status), action);

            if !networks.is_empty() {
                if act_status.is_some() {
                    results.extend(self.add_access_rules(action, &networks, true).await?);
                } else {
                    for e in networks {
                        results.push(WriteResult {
                            value: e.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: false,
                            provider_ref: None,
                            error: Some("blocking at Cloudflare is not set up yet".to_string()),
                            error_sentence: None,
                        });
                    }
                }
            }
            if addresses.is_empty() {
                continue;
            }
            let Some(entry) = act_status.filter(|e| e.is_in_place) else {
                for e in addresses {
                    results.push(WriteResult {
                        value: e.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some(format!(
                            "{} is not set up in Cloudflare",
                            block_list_name(action)
                        )),
                        error_sentence: None,
                    });
                }
                continue;
            };
            if entry.choice.mechanism == CloudflareMechanism::List {
                if let Some(list_id) = entry.list_id.as_deref() {
                    results.extend(self.add_to_list(list_id, action, &addresses).await?);
                    continue;
                }
            }
            results.extend(self.add_access_rules(action, &addresses, false).await?);
        }
        Ok(results)
    }

    async fn remove_access_rule(
        &self,
        item: &HeldItem,
        action: Action,
    ) -> Result<WriteResult, DestinationError> {
        let Some(ref_id) = item.provider_ref.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(WriteResult {
                value: item.value.clone(),
                action: action.as_str().to_string(),
                is_done: false,
                provider_ref: None,
                error: Some("Cloudflare's reference to it was not read".to_string()),
                error_sentence: None,
            });
        };
        if let Err(err) = self
            .client
            .delete_access_rule(&self.account_id, ref_id)
            .await
        {
            if err.kind != CfErrorKind::NotFound {
                return Err(DestinationError::plain(err.message));
            }
        }
        Ok(WriteResult {
            value: item.value.clone(),
            action: action.as_str().to_string(),
            is_done: true,
            provider_ref: None,
            error: None,
            error_sentence: None,
        })
    }

    async fn remove(
        &self,
        items: &[HeldItem],
        status: &BlockingStatus,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::new();
        for action in ADDRESS_ACTIONS {
            let of_action: Vec<&HeldItem> = items
                .iter()
                .filter(|i| i.action == action.as_str())
                .collect();
            for item in of_action
                .iter()
                .copied()
                .filter(|i| read_asn(&i.value).is_some())
            {
                results.push(self.remove_access_rule(item, action).await?);
            }
            let addresses: Vec<&HeldItem> = of_action
                .into_iter()
                .filter(|i| read_asn(&i.value).is_none())
                .collect();
            if addresses.is_empty() {
                continue;
            }
            let mut with_ref = Vec::new();
            for item in addresses {
                if item.provider_ref.as_deref().is_some_and(|s| !s.is_empty()) {
                    with_ref.push(item);
                } else {
                    results.push(WriteResult {
                        value: item.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some("Cloudflare's reference to it was not read".to_string()),
                        error_sentence: None,
                    });
                }
            }
            let entry = action_status(Some(status), action);
            if let Some(list_id) = entry
                .filter(|e| e.choice.mechanism == CloudflareMechanism::List)
                .and_then(|e| e.list_id.as_deref())
            {
                for batch in with_ref.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
                    let ids: Vec<String> = batch
                        .iter()
                        .filter_map(|i| i.provider_ref.clone())
                        .collect();
                    let op = self
                        .run_bulk_op(|| {
                            self.client
                                .delete_list_items(&self.account_id, list_id, &ids)
                        })
                        .await?;
                    let failed_msg = (op.status == "failed").then(|| {
                        format!(
                            "Cloudflare did not remove it from {}: {}",
                            block_list_name(action),
                            if op.error.is_empty() {
                                "the operation failed"
                            } else {
                                op.error.as_str()
                            }
                        )
                    });
                    for item in batch {
                        results.push(WriteResult {
                            value: item.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: failed_msg.is_none(),
                            provider_ref: None,
                            error: failed_msg.clone(),
                            error_sentence: None,
                        });
                    }
                }
                continue;
            }
            for item in with_ref {
                results.push(self.remove_access_rule(item, action).await?);
            }
        }
        Ok(results)
    }

    async fn tear_down(
        &self,
        previous: Option<&BlockingStatus>,
        budget_ms: i64,
    ) -> Result<(bool, usize, Vec<String>), DestinationError> {
        let started = std::time::Instant::now();
        let reading = self.read_account().await?;

        let mut zone_ids: HashSet<String> =
            reading.zones.iter().map(|z| z.zone.id.clone()).collect();
        if let Some(prev) = previous {
            for z in &prev.zones {
                zone_ids.insert(z.id.clone());
            }
        }
        for zid in zone_ids {
            self.take_rules_out_of_zone(&zid).await?;
        }

        let mut kept_lists = Vec::new();
        for action in ADDRESS_ACTIONS {
            let Some(list) = reading.lists.get(action.as_str()) else {
                continue;
            };
            let (items, truncated) = self
                .client
                .list_list_items(&self.account_id, &list.id)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            let ours: Vec<&CfListItem> = items
                .iter()
                .filter(|i| is_oneuptime_comment(&i.comment))
                .collect();
            for batch in ours.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
                let ids: Vec<String> = batch.iter().map(|i| i.id.clone()).collect();
                let op = self
                    .run_bulk_op(|| {
                        self.client
                            .delete_list_items(&self.account_id, &list.id, &ids)
                    })
                    .await?;
                if op.status == "failed" {
                    return Err(DestinationError::plain(format!(
                        "Cloudflare did not remove OneUptime's addresses from {}: {}",
                        list.name,
                        if op.error.is_empty() {
                            "the operation failed"
                        } else {
                            op.error.as_str()
                        }
                    )));
                }
                if op.status != "completed" {
                    return Ok((false, ours.len(), kept_lists));
                }
            }
            if items.len() > ours.len() || truncated {
                kept_lists.push(list.name.clone());
                continue;
            }
            if let Err(err) = self.client.delete_list(&self.account_id, &list.id).await {
                if err.kind != CfErrorKind::NotFound {
                    return Err(DestinationError::plain(err.message));
                }
            }
        }

        let mut left = 0usize;
        for action in ADDRESS_ACTIONS {
            let rules = match self.read_oneuptime_access_rules(action).await {
                Ok(r) => r,
                Err(err) if err.kind == CfErrorKind::MissingPermission => continue,
                Err(err) => return Err(DestinationError::plain(err.message)),
            };
            for rule in rules {
                if started.elapsed().as_millis() as i64 >= budget_ms {
                    left += 1;
                    continue;
                }
                match self
                    .client
                    .delete_access_rule(&self.account_id, &rule.id)
                    .await
                {
                    Ok(()) => {}
                    Err(err) if err.kind == CfErrorKind::NotFound => {}
                    Err(err) if err.kind == CfErrorKind::RateLimited => left += 1,
                    Err(err) => return Err(DestinationError::plain(err.message)),
                }
            }
        }
        Ok((left == 0, left, kept_lists))
    }
}

// ============================================================================
// Cloudflare Destination Adapter
// ============================================================================

/// Reconciler destination for one Cloudflare connection with blocking enabled
/// (`CloudflareBlockDestination`).
pub struct CloudflareDestination {
    pool: PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    key: String,
    lock_key: String,
    name: String,
    settings: BlockingSettings,
    status: parking_lot::Mutex<Option<BlockingStatus>>,
    written: Mutex<String>,
    blocking: Option<CloudflareBlocking>,
    broken: Option<String>,
    failed_at: Option<String>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for CloudflareDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareDestination")
            .field("key", &self.key)
            .field("lock_key", &self.lock_key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CloudflareDestination {
    #[allow(clippy::too_many_arguments)]
    fn build(
        pool: PgPool,
        project_id: Uuid,
        connection_id: Uuid,
        name: String,
        settings: BlockingSettings,
        status: Option<BlockingStatus>,
        failed_at: Option<String>,
        config: &Value,
        secrets: &Value,
        transport: Arc<dyn ConnectorTransport>,
        now: DateTime<Utc>,
        fast_polling: bool,
    ) -> Self {
        let written = serde_json::to_string(&status).unwrap_or_else(|_| "null".to_string());
        let read_str = |obj: &Value, key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let api_token = read_str(secrets, "apiToken").or_else(|| read_str(config, "apiToken"));
        let account_id = read_str(config, "accountId");
        let base_url = read_str(config, "apiBaseUrl");
        let mut read_zone_ids = Vec::new();
        if let Some(arr) = config.get("zoneIds").and_then(Value::as_array) {
            for z in arr {
                if let Some(s) = z.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    read_zone_ids.push(s.to_lowercase());
                }
            }
        } else if let Some(raw) = config.get("zoneIds").and_then(Value::as_str) {
            for part in raw
                .split([',', '\n', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                read_zone_ids.push(part.to_lowercase());
            }
        } else if let Some(single) = read_str(config, "zoneId") {
            read_zone_ids.push(single.to_lowercase());
        }

        let (blocking, broken, lock_key) = match (api_token, account_id) {
            (Some(tok), Some(acc)) => {
                let lock = cloudflare_lock_key(&acc);
                let client = CloudflareBlockingClient::new(base_url.as_deref(), tok, transport);
                let blk = CloudflareBlocking {
                    client,
                    project_id,
                    account_id: acc,
                    read_zone_ids,
                    block_zone_ids: settings.zone_ids.clone(),
                    now,
                    fast_polling,
                };
                (Some(blk), None, lock)
            }
            (None, _) => (
                None,
                Some(
                    "The connection's settings cannot be used: Cloudflare API token is required."
                        .to_string(),
                ),
                format!("Cloudflare:{connection_id}"),
            ),
            (_, None) => (
                None,
                Some(
                    "The connection's settings cannot be used: Cloudflare Account ID is required."
                        .to_string(),
                ),
                format!("Cloudflare:{connection_id}"),
            ),
        };

        Self {
            pool,
            project_id,
            connection_id,
            key: format!("Cloudflare:{connection_id}"),
            lock_key,
            name,
            settings,
            status: parking_lot::Mutex::new(status),
            written: Mutex::new(written),
            blocking,
            broken,
            failed_at,
            now,
        }
    }

    async fn persist_status(&self) -> Result<(), DestinationError> {
        let current = self.status.lock().clone();
        let text = serde_json::to_string(&current).unwrap_or_else(|_| "null".to_string());
        let mut prev = self.written.lock().await;
        if *prev == text {
            return Ok(());
        }
        let json_val = match &current {
            Some(s) => serde_json::to_value(s).ok(),
            None => None,
        };
        write_blocking_status(&self.pool, self.connection_id, json_val.as_ref())
            .await
            .map_err(DestinationError::plain)?;
        *prev = text;
        Ok(())
    }

    async fn filter_protected_skip_addresses(&self) {
        let has_skips = self.status.lock().as_ref().is_some_and(|s| {
            s.zones
                .iter()
                .any(|z| z.skip_addresses.as_ref().is_some_and(|a| !a.is_empty()))
        });
        if !has_skips {
            return;
        }
        let rows = match sqlx::query(
            r#"SELECT "value" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'IP Address' AND "deletedAt" IS NULL
               LIMIT 10000"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await
        {
            Ok(r) => r,
            Err(_) => return,
        };
        let protections: Vec<NetworkAddressBlock> = rows
            .into_iter()
            .filter_map(|r| {
                let val: String = r.try_get::<Option<String>, _>("value").ok().flatten()?;
                parse_block(&val)
            })
            .collect();

        let mut guard = self.status.lock();
        if let Some(status) = guard.as_mut() {
            for z in &mut status.zones {
                if let Some(skips) = z.skip_addresses.take() {
                    let kept: Vec<String> = skips
                        .into_iter()
                        .filter(|v| {
                            let Some(b) = parse_block(v) else {
                                return true;
                            };
                            protections.iter().all(|p| !overlaps(&b, p))
                        })
                        .collect();
                    if !kept.is_empty() {
                        z.skip_addresses = Some(kept);
                    }
                }
            }
        }
    }
}

#[async_trait]
impl DestinationAdapter for CloudflareDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    fn provider(&self) -> &'static str {
        provider_name::CLOUDFLARE
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.connection_id)
    }

    fn can_challenge(&self) -> bool {
        true
    }

    fn has_work_of_its_own(&self, now: DateTime<Utc>) -> bool {
        let guard = self.status.lock();
        let status = guard.as_ref();
        if is_setup_pending(&self.settings, status) {
            let failed_at = parse_iso_ms(
                status
                    .and_then(|s| s.error_at.as_deref())
                    .or(self.failed_at.as_deref()),
            );
            return failed_at == 0
                || parse_iso_ms(self.settings.setup_requested_at.as_deref()) > failed_at
                || now.timestamp_millis() - failed_at >= CLOUDFLARE_BLOCKING_RETRY_IN_MS;
        }
        let Some(status) = status else {
            return true;
        };
        now.timestamp_millis() - parse_iso_ms(Some(&status.checked_at))
            >= CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS
    }

    async fn prepare(&self) -> Result<(), DestinationError> {
        let Some(blocking) = self.blocking.as_ref() else {
            return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                || "The connection's settings cannot be used.".to_string(),
            )));
        };
        let prev = self.status.lock().clone();
        let set_up = prev.is_none() || is_setup_pending(&self.settings, prev.as_ref());
        let is_due = set_up
            || prev.as_ref().is_none_or(|s| {
                self.now.timestamp_millis() - parse_iso_ms(Some(&s.checked_at))
                    >= CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS
            });
        if !is_due {
            return Ok(());
        }

        let res = if set_up {
            blocking
                .set_up(
                    prev.as_ref(),
                    self.settings.setup_zone_ids.as_deref(),
                    self.settings.setup_requested_at.as_deref(),
                )
                .await
        } else {
            blocking.check(prev.as_ref()).await
        };

        match res {
            Ok(next) => {
                *self.status.lock() = Some(next);
                self.filter_protected_skip_addresses().await;
                self.persist_status().await?;
                Ok(())
            }
            Err(err) => {
                let err_at = self
                    .now
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let had_prev = {
                    let mut guard = self.status.lock();
                    if let Some(st) = guard.as_mut() {
                        st.error = Some(err.message.clone());
                        st.error_at = Some(err_at.clone());
                        true
                    } else {
                        false
                    }
                };
                if had_prev {
                    let _ = self.persist_status().await;
                } else {
                    let fail_json = json!({ "error": err.message, "errorAt": err_at });
                    let _ = write_blocking_status(&self.pool, self.connection_id, Some(&fail_json))
                        .await;
                }
                Err(err)
            }
        }
    }

    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        if !matches!(
            indicator_type,
            IndicatorType::IpAddress | IndicatorType::IpRange | IndicatorType::Asn
        ) {
            return SupportVerdict::Unsupported {
                reason: "Cloudflare blocks IP addresses, ranges and networks by their ASN only"
                    .to_string(),
                reason_sentence: None,
            };
        }
        let guard = self.status.lock();
        let Some(act) = action_status(guard.as_ref(), action) else {
            return SupportVerdict::Unsupported {
                reason: "blocking at Cloudflare is not set up yet".to_string(),
                reason_sentence: None,
            };
        };
        if indicator_type == IndicatorType::Asn {
            return SupportVerdict::Supported;
        }
        if !act.is_in_place {
            return SupportVerdict::Unsupported {
                reason: format!(
                    "{} was deleted in Cloudflare: select Put It Back on the Cloudflare connection",
                    block_list_name(action)
                ),
                reason_sentence: None,
            };
        }
        let problem = if act.choice.mechanism == CloudflareMechanism::AccessRules {
            access_rule_value_problem(value)
        } else {
            list_value_problem(value)
        };
        match problem {
            Some(reason) => SupportVerdict::Unsupported {
                reason: reason.to_string(),
                reason_sentence: None,
            },
            None => SupportVerdict::Supported,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let guard = self.status.lock();
        let Some(status) = guard.as_ref() else {
            return Ok(DestinationCapacity::default());
        };
        let Some(limit) = status.usage.limit else {
            return Ok(DestinationCapacity::default());
        };
        let uses_access = status
            .actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::AccessRules);
        let plan_items = status.plan.list_items_limit();
        let full_reason = if uses_access {
            format!(
                "Cloudflare's IP Access Rules are full ({})",
                format_en_us_number(limit)
            )
        } else {
            format!(
                "Cloudflare's lists are full: your plan holds {} list items, and your own lists use {}",
                format_en_us_number(plan_items),
                format_en_us_number(plan_items.saturating_sub(limit))
            )
        };
        Ok(DestinationCapacity {
            limit: Some(limit),
            full_reason: Some(full_reason),
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        let held = blocking.read_held(&status).await?;
        let count_changed = {
            let mut guard = self.status.lock();
            if let Some(st) = guard.as_mut() {
                if st.usage.items != held.len() {
                    st.usage.items = held.len();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if count_changed {
            let _ = self.persist_status().await;
        }
        Ok(held)
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        blocking.add(entries, &status).await
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        blocking.remove(items, &status).await
    }
}

async fn write_blocking_status(
    pool: &PgPool,
    connection_id: Uuid,
    status: Option<&Value>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "SecurityEventConnection"
           SET "blockingStatus" = $1, "updatedAt" = NOW()
           WHERE "_id" = $2"#,
    )
    .bind(status)
    .bind(connection_id)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to update Cloudflare blockingStatus: {e}"))?;
    Ok(())
}

/// Lists all Cloudflare connections with `blockingSettings.isEnabled == true` for `project_id`.
#[allow(clippy::too_many_arguments)]
pub async fn find_cloudflare_destinations(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
    now: DateTime<Utc>,
    fast_polling: bool,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets", "blockingSettings", "blockingStatus"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND LOWER("provider") = 'cloudflare'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load Cloudflare connections: {e}"))?;

    let enabled: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            let bs: Option<Value> = r.try_get("blockingSettings").ok().flatten();
            read_blocking_settings(bs.as_ref()).is_enabled
        })
        .collect();

    let count = enabled.len();
    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::with_capacity(count);
    for row in enabled {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let conn_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let bs_val: Option<Value> = row.try_get("blockingSettings").ok().flatten();
        let status_val: Option<Value> = row.try_get("blockingStatus").ok().flatten();
        let settings = read_blocking_settings(bs_val.as_ref());
        let status = read_blocking_status(status_val.as_ref());
        let failed_at = read_failure_at(status_val.as_ref());
        let display = if count == 1 {
            "Cloudflare".to_string()
        } else {
            format!(
                "Cloudflare ({})",
                conn_name.chars().take(60).collect::<String>()
            )
        };
        out.push(Box::new(CloudflareDestination::build(
            pool.clone(),
            project_id,
            conn_id,
            display,
            settings,
            status,
            failed_at,
            &config,
            &secrets,
            Arc::clone(transport),
            now,
            fast_polling,
        )));
    }
    Ok(out)
}

/// Lists project IDs whose Cloudflare connections have blocking work due (setup, drift check, or
/// pending removal) — exact SQL from `CloudflareBlockDestinations.findProjectIdsWithWork`.
pub async fn find_cloudflare_project_ids_with_work(
    pool: &PgPool,
    after: Option<Uuid>,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, String> {
    let check_before = (now
        - chrono::Duration::milliseconds(CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS))
    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let rows: Vec<Uuid> = match after {
        Some(after_id) => sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "SecurityEventConnection"
               WHERE LOWER("provider") = 'cloudflare' AND "deletedAt" IS NULL
                 AND "projectId" > $3
                 AND (
                   (
                     "blockingSettings"->>'isEnabled' = 'true'
                     AND (
                       "blockingStatus"->>'checkedAt' IS NULL
                       OR "blockingStatus"->>'checkedAt' <= $1
                       OR (
                         "blockingSettings"->>'setupRequestedAt' IS NOT NULL
                         AND (
                           "blockingStatus"->>'setupDoneFor' IS NULL
                           OR "blockingStatus"->>'setupDoneFor' < "blockingSettings"->>'setupRequestedAt'
                         )
                       )
                     )
                   )
                   OR (
                     "blockingSettings"->>'removalRequestedAt' IS NOT NULL
                     AND (
                       "blockingStatus"->>'removalDoneFor' IS NULL
                       OR "blockingStatus"->>'removalDoneFor' < "blockingSettings"->>'removalRequestedAt'
                     )
                   )
                 )
               ORDER BY "projectId"
               LIMIT $2"#,
        )
        .bind(&check_before)
        .bind(limit)
        .bind(after_id)
        .fetch_all(pool)
        .await,
        None => sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "SecurityEventConnection"
               WHERE LOWER("provider") = 'cloudflare' AND "deletedAt" IS NULL
                 AND (
                   (
                     "blockingSettings"->>'isEnabled' = 'true'
                     AND (
                       "blockingStatus"->>'checkedAt' IS NULL
                       OR "blockingStatus"->>'checkedAt' <= $1
                       OR (
                         "blockingSettings"->>'setupRequestedAt' IS NOT NULL
                         AND (
                           "blockingStatus"->>'setupDoneFor' IS NULL
                           OR "blockingStatus"->>'setupDoneFor' < "blockingSettings"->>'setupRequestedAt'
                         )
                       )
                     )
                   )
                   OR (
                     "blockingSettings"->>'removalRequestedAt' IS NOT NULL
                     AND (
                       "blockingStatus"->>'removalDoneFor' IS NULL
                       OR "blockingStatus"->>'removalDoneFor' < "blockingSettings"->>'removalRequestedAt'
                     )
                   )
                 )
               ORDER BY "projectId"
               LIMIT $2"#,
        )
        .bind(&check_before)
        .bind(limit)
        .fetch_all(pool)
        .await,
    }
    .map_err(|e| format!("Failed to query Cloudflare projects with work: {e}"))?;
    Ok(rows)
}

/// Tears down OneUptime's rules/lists/access rules for any Cloudflare connection of `project_id`
/// with a pending `removalRequestedAt` (`CloudflareBlockDestinations.settle`).
#[allow(clippy::too_many_arguments)]
pub async fn settle_cloudflare(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
    lock_cache: Option<&dyn AtomicCacheBackend>,
    now: DateTime<Utc>,
    fast_polling: bool,
) -> Result<(), String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets", "blockingSettings", "blockingStatus"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND LOWER("provider") = 'cloudflare'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load Cloudflare connections for settle: {e}"))?;

    for row in rows {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let bs_val: Option<Value> = row.try_get("blockingSettings").ok().flatten();
        let status_val: Option<Value> = row.try_get("blockingStatus").ok().flatten();
        let settings = read_blocking_settings(bs_val.as_ref());
        let status = read_blocking_status(status_val.as_ref());

        if !is_removal_pending(&settings, status.as_ref()) {
            continue;
        }
        let failed_at = parse_iso_ms(status.as_ref().and_then(|s| s.error_at.as_deref()));
        let req_at = parse_iso_ms(settings.removal_requested_at.as_deref());
        if failed_at > req_at
            && now.timestamp_millis() - failed_at < CLOUDFLARE_BLOCKING_RETRY_IN_MS
        {
            continue;
        }

        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let dest = CloudflareDestination::build(
            pool.clone(),
            project_id,
            conn_id,
            "Cloudflare".to_string(),
            settings.clone(),
            status.clone(),
            read_failure_at(status_val.as_ref()),
            &config,
            &secrets,
            Arc::clone(transport),
            now,
            fast_polling,
        );

        let full_key = blocklist_mutex_key(dest.lock_key());
        let token = Uuid::new_v4().to_string();
        if let Some(cache) = lock_cache {
            match cache
                .set_if_absent(&full_key, token.clone(), SECURITY_BLOCKLIST_LOCK_TIMEOUT)
                .await
            {
                Ok(true) => {}
                Ok(false) | Err(_) => continue,
            }
        }

        let outcome = match dest.blocking.as_ref() {
            Some(blk) => {
                blk.tear_down(status.as_ref(), CLOUDFLARE_REMOVAL_BUDGET_IN_MS)
                    .await
            }
            None => Err(DestinationError::plain(dest.broken.clone().unwrap_or_else(
                || "The connection's settings cannot be used.".to_string(),
            ))),
        };

        let now_iso = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut next = status_val
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        match outcome {
            Ok((is_done, left, kept_lists)) => {
                if is_done {
                    next.insert(
                        "removalDoneFor".to_string(),
                        settings
                            .removal_requested_at
                            .as_deref()
                            .map(|s| json!(s))
                            .unwrap_or(Value::Null),
                    );
                    next.insert("actions".to_string(), json!([]));
                    next.insert("zones".to_string(), json!([]));
                    next.insert("usage".to_string(), json!({ "items": 0, "limit": null }));
                    next.insert("checkedAt".to_string(), json!(now_iso));
                }
                next.insert("removalLeft".to_string(), json!(left));
                if !kept_lists.is_empty() {
                    next.insert(
                        "error".to_string(),
                        json!(format!(
                            "OneUptime left {} in Cloudflare: someone added addresses to it there, which OneUptime did not add. Delete it in Cloudflare when you no longer need them.",
                            kept_lists.join(" and ")
                        )),
                    );
                    next.insert("errorAt".to_string(), json!(now_iso));
                } else {
                    next.insert("error".to_string(), Value::Null);
                    next.insert("errorAt".to_string(), Value::Null);
                }
            }
            Err(err) => {
                tracing::warn!(
                    connection_id = %conn_id,
                    error = %err.message,
                    "CloudflareBlockDestinations: teardown failed"
                );
                next.insert("error".to_string(), json!(err.message));
                next.insert("errorAt".to_string(), json!(now_iso));
            }
        }
        let _ = write_blocking_status(pool, conn_id, Some(&Value::Object(next))).await;

        if let Some(cache) = lock_cache {
            let _ = cache.delete_if_value(&full_key, &token).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_skip_rules_and_oneuptime_comments() {
        let expr = "(ip.src in { 203.0.113.7 198.51.100.0/24 }) or ip.src eq 203.0.113.9 and not ip.src eq 203.0.113.10";
        assert_eq!(
            read_skip_rule_addresses(expr),
            vec!["203.0.113.7", "198.51.100.0/24", "203.0.113.9"]
        );
        assert!(is_oneuptime_comment("OneUptime case CASE-12 until lifted"));
        assert!(is_oneuptime_comment(
            "OneUptime blocklist until 2026-11-21 10:00 UTC"
        ));
        assert!(!is_oneuptime_comment("Added manually by ops"));
        let pid = Uuid::new_v4();
        assert_eq!(
            read_list_project_id(&list_description(pid)),
            Some(pid.to_string().to_lowercase())
        );
    }
}
