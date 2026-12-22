//! Cloudflare blocking client, setup/drift checker, destination adapter, and teardown settler
//! (`CloudflareBlocking.ts`, `CloudflareBlockDestination.ts`, `Types/SecurityBlocklist/CloudflareBlocking.ts`).

mod blocking;
mod client;
mod destination;
#[cfg(test)]
mod tests;

pub use destination::*;

use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{read_asn, read_value, Action};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

pub(super) const DEFAULT_API_BASE: &str = "https://api.cloudflare.com/client/v4";
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const CUSTOM_RULES_PHASE: &str = "http_request_firewall_custom";
pub(super) const LIST_DESCRIPTION_START: &str = "Managed by OneUptime project ";
pub(super) const RULE_DESCRIPTION: &str =
    "Managed by OneUptime: addresses blocked from security cases. Change them in OneUptime.";

/// How often a Cloudflare blocking setup is re-checked for drift: 3 minutes.
pub const CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS: i64 = 3 * 60 * 1000;
/// Retry delay after a setup/check/removal failure: 5 minutes.
pub const CLOUDFLARE_BLOCKING_RETRY_IN_MS: i64 = 5 * 60 * 1000;
/// Time budget per pass when removing IP Access Rules during teardown: 60 seconds.
pub const CLOUDFLARE_REMOVAL_BUDGET_IN_MS: i64 = 60 * 1000;

pub(super) const CLOUDFLARE_ITEMS_PER_OPERATION: usize = 1_000;
pub(super) const CLOUDFLARE_MAX_ITEMS_READ: usize = 500_000;
pub(super) const CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT: usize = 50_000;
pub(super) const CLOUDFLARE_OPERATION_WAIT_MS: u64 = 30_000;
pub(super) const CLOUDFLARE_BUSY_WAIT_MS: u64 = 30_000;
pub(super) const MAX_ZONE_PAGES: u64 = 4;

pub(super) const LIST_EDIT_PERMISSION: &str = "Account > Account Filter Lists > Edit";
pub(super) const WAF_EDIT_PERMISSION: &str = "Zone > Zone WAF > Edit";
pub(super) const ACCESS_RULES_EDIT_PERMISSION: &str =
    "Account > Account Firewall Access Rules > Edit";

pub(super) const ADDRESS_ACTIONS: [Action; 2] = [Action::Block, Action::Challenge];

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

pub(super) fn block_rule_action(action: Action) -> &'static str {
    match action {
        Action::Challenge => "managed_challenge",
        Action::Block | Action::BlockAndQuarantine => "block",
    }
}

pub(super) fn access_rule_mode(action: Action) -> &'static str {
    block_rule_action(action)
}

pub(super) fn block_rule_expression(action: Action) -> String {
    format!("(ip.src in ${})", block_list_name(action))
}

pub(super) fn list_description(project_id: Uuid) -> String {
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
    pub(super) fn from_legacy_id(id: &str) -> Self {
        match id.trim().to_lowercase().as_str() {
            "pro" => Self::Pro,
            "business" => Self::Business,
            "enterprise" => Self::Enterprise,
            _ => Self::Free,
        }
    }

    pub(super) const fn lists_limit(self) -> usize {
        match self {
            Self::Free => 1,
            Self::Pro | Self::Business => 10,
            Self::Enterprise => 1_000,
        }
    }

    pub(super) const fn list_items_limit(self) -> usize {
        match self {
            Self::Free | Self::Pro | Self::Business => 10_000,
            Self::Enterprise => 500_000,
        }
    }

    pub(super) const fn custom_rules_per_zone(self) -> usize {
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

pub(super) fn read_blocking_settings(val: Option<&Value>) -> BlockingSettings {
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

pub(super) fn read_blocking_status(val: Option<&Value>) -> Option<BlockingStatus> {
    let obj = val?.as_object()?;
    let checked_at = obj.get("checkedAt").and_then(Value::as_str)?.trim();
    if checked_at.is_empty() || !obj.get("actions").is_some_and(Value::is_array) {
        return None;
    }
    serde_json::from_value::<BlockingStatus>(val?.clone()).ok()
}

pub(super) fn read_failure_at(val: Option<&Value>) -> Option<String> {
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

pub(super) fn parse_iso_ms(text: Option<&str>) -> i64 {
    text.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

pub(super) fn is_later(request: Option<&str>, fulfilled: Option<&str>) -> bool {
    let Some(req) = request.filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(done) = fulfilled.filter(|s| !s.is_empty()) else {
        return true;
    };
    parse_iso_ms(Some(req)) > parse_iso_ms(Some(done))
}

pub(super) fn is_setup_pending(
    settings: &BlockingSettings,
    status: Option<&BlockingStatus>,
) -> bool {
    settings.is_enabled
        && is_later(
            settings.setup_requested_at.as_deref(),
            status.and_then(|s| s.setup_done_for.as_deref()),
        )
}

pub(super) fn is_removal_pending(
    settings: &BlockingSettings,
    status: Option<&BlockingStatus>,
) -> bool {
    !settings.is_enabled
        && is_later(
            settings.removal_requested_at.as_deref(),
            status.and_then(|s| s.removal_done_for.as_deref()),
        )
}

pub(super) fn action_status(
    status: Option<&BlockingStatus>,
    action: Action,
) -> Option<&ActionStatus> {
    status?.actions.iter().find(|a| a.action == action.as_str())
}

pub(super) fn list_value_problem(value: &str) -> Option<&'static str> {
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

pub(super) fn access_rule_value_problem(value: &str) -> Option<&'static str> {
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

pub(super) fn to_access_rule_config(value: &str) -> Option<(&'static str, String)> {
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

pub(super) fn as_block_value(value: &str) -> String {
    if let Some(read) = read_value(value) {
        return read.value;
    }
    if let Some(asn) = read_asn(value) {
        return asn;
    }
    value.trim().to_lowercase()
}

pub(super) fn describe_rule_problems(status: &BlockingStatus, action: Action) -> Option<String> {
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
