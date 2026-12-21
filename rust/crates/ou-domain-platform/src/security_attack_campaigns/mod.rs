//! The Campaigns page's routes (`SecurityAttackCampaignAPI.ts`, `SecurityAttackCampaign.ts`,
//! `SecurityAttackNetwork.ts`, `SecurityCampaignContainment.ts`,
//! `SecurityEventService.findAttackCampaigns`, `#10354`):
//!
//! - `POST /security-event/attack-campaigns`
//! - `POST /security-event/attack-campaigns/block-check`
//! - `POST /security-event/attack-campaigns/block`
//! - `POST /security-event/attack-campaigns/network-check`
//! - `POST /security-event/attack-campaigns/network-challenge`
//! - `POST /security-event/attack-campaigns/of-case-address`

mod actions;
mod routes;
#[cfg(test)]
mod tests;

pub use actions::*;
pub(crate) use routes::*;

use crate::caller_guard::Check;
use crate::security_arrivals::iso;
use crate::security_automatic_response::repeat_offenders::{
    summary_json as repeat_summary_json, OffenderRecord,
};
use crate::security_campaign_containment::CampaignSignedInUser;
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::{date_of, text_of};
use crate::security_data_hooks::network_address_block::{
    is_single_address, parse as parse_address_block,
};
use crate::security_data_hooks::security_block_rules::{
    find_covering, largest_prefix, read_asn, read_asn_number, read_indicator, read_value, Action,
    BlockDuration, Candidate, IndicatorType, IndicatorValue, Reach, REASON_MAX_LENGTH,
};
use crate::security_protected_addresses::AddressProtection;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::routing::post;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, PgRow};
use ou_model_hooks::js;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Default window for `POST /security-event/attack-campaigns` (`DEFAULT_CAMPAIGN_WINDOW_IN_DAYS`).
pub const DEFAULT_CAMPAIGN_WINDOW_IN_DAYS: i64 = 7;
/// Maximum campaigns returned per address read (`SECURITY_ATTACK_CAMPAIGNS_MAX`).
pub const SECURITY_ATTACK_CAMPAIGNS_MAX: usize = 100;
/// Maximum window span in days (`SECURITY_ATTACK_CAMPAIGNS_MAX_DAYS`).
pub const SECURITY_ATTACK_CAMPAIGNS_MAX_DAYS: i64 = 31;
/// Maximum addresses read for network grouping (`SECURITY_ATTACK_NETWORK_ADDRESSES_MAX`).
pub const SECURITY_ATTACK_NETWORK_ADDRESSES_MAX: usize = 2000;
/// Maximum network rows returned (`SECURITY_ATTACK_NETWORKS_MAX`).
pub const SECURITY_ATTACK_NETWORKS_MAX: usize = 100;
/// Maximum addresses kept per network row (`SECURITY_ATTACK_NETWORK_ADDRESSES_KEPT`).
pub const SECURITY_ATTACK_NETWORK_ADDRESSES_KEPT: usize = 20;

pub(super) const HTTP_ACTIVITY_CLASS_UID: i64 = 4002;
pub(super) const WEB_ATTACK_KIND_ATTRIBUTE: &str = "web.attack.kind";
pub(super) const USER_AGENT_ATTRIBUTE: &str = "user_agent.original";
pub(super) const CLIENT_ADDRESS_HIDDEN_ATTRIBUTE: &str = "oneuptime.request.client_address_hidden";
pub(super) const CLOUDFLARE_ASN_ATTRIBUTE: &str = "cloudflare.client.asn";
pub(super) const CLOUDFLARE_ASN_NAME_ATTRIBUTE: &str = "cloudflare.client.asn_name";
pub(super) const SIGNED_IN_LOOKBACK_DAYS: i64 = 30;
pub(super) const BLOCKLIST_READ_LIMIT: u32 = 10_000;

pub(super) const KINDS_KEPT: usize = 5;
pub(super) const USER_AGENTS_KEPT: usize = 3;
pub(super) const TARGETS_KEPT: usize = 3;

pub(super) const OUTCOMES_IN_ORDER: [&str; 4] =
    ["Rejected", "Reached App", "Errored", "Reached Database"];

/// Refusal when caller cannot read security events (`READ_REFUSED_MESSAGE`).
pub const READ_REFUSED_MESSAGE: &str =
    "Reading security events takes a Security role, or Project Owner or Project Admin.";

/// Refusal when caller cannot create blocks (`BLOCK_REFUSED_MESSAGE`).
pub const BLOCK_REFUSED_MESSAGE: &str = "Blocking or challenging a campaign takes a role that can block addresses: Security Member, Security Admin, Project Admin or Project Owner.";

pub(super) const INVALID_NETWORK_MESSAGE: &str =
    "Name the network to challenge: a range, such as 203.0.113.0/24, or an ASN, such as AS64500.";

pub(super) static READER_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_REFUSED_MESSAGE),
];

pub(super) static BLOCKER_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_REFUSED_MESSAGE),
    Check::CanCreate("SecurityBlock", BLOCK_REFUSED_MESSAGE),
];

pub(super) static BLOCKLIST_READ_CHECK: [Check; 1] =
    [Check::CanRead("SecurityBlock", READ_REFUSED_MESSAGE)];

pub(super) fn thrown_db_error(error: DbError) -> PlatformError {
    PlatformError::Thrown {
        code: error.exception_code(),
        message: error.to_string(),
    }
}

pub(super) fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

pub(super) fn not_found(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::NotFoundException,
        message: message.into(),
    }
}

/// Mounts all 6 Attack Campaigns routes under `/security-event/attack-campaigns`.
pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/security-event/attack-campaigns",
            post(post_attack_campaigns),
        )
        .route(
            "/security-event/attack-campaigns/block-check",
            post(post_block_check),
        )
        .route("/security-event/attack-campaigns/block", post(post_block))
        .route(
            "/security-event/attack-campaigns/network-check",
            post(post_network_check),
        )
        .route(
            "/security-event/attack-campaigns/network-challenge",
            post(post_network_challenge),
        )
        .route(
            "/security-event/attack-campaigns/of-case-address",
            post(post_of_case_address),
        )
}

// ============================================================================
// Pure types, parsing & network grouping
// ============================================================================

/// Active block attached to a campaign or network row (`SecurityAttackCampaignBlock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackCampaignBlock {
    /// Blocked value (`35.205.11.131`, `35.205.11.0/24`, `AS14061`).
    pub value: String,
    /// `Block` or `Challenge`.
    pub action: &'static str,
    /// ISO expiry timestamp, or `None` when kept until lifted.
    pub expires_at: Option<String>,
}

impl AttackCampaignBlock {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "value": self.value,
            "action": self.action,
            "expiresAt": self.expires_at,
        })
    }
}

/// One row of web attacks by source address (`SecurityAttackCampaign`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttackCampaign {
    /// Source address, or empty string when unknown/hidden.
    pub source_ip: String,
    /// Optional ASN (`AS14061`).
    pub asn: Option<String>,
    /// Optional ASN name (`DIGITALOCEAN-ASN`).
    pub asn_name: Option<String>,
    /// Total attack requests.
    pub request_count: u64,
    /// Rejected requests.
    pub rejected_count: u64,
    /// Requests reaching the app.
    pub reached_app_count: u64,
    /// Errored requests.
    pub errored_count: u64,
    /// Requests reaching the database.
    pub reached_database_count: u64,
    /// Worst outcome string (`""` if none).
    pub worst_outcome: String,
    /// Maximum OCSF severity id.
    pub max_severity_id: u64,
    /// Sample attack kinds (up to 5).
    pub attack_kinds: Vec<String>,
    /// Sample user agents (up to 3).
    pub user_agents: Vec<String>,
    /// Distinct target count.
    pub target_count: u64,
    /// Sample targets (up to 3).
    pub sample_targets: Vec<String>,
    /// Earliest event ISO timestamp.
    pub first_seen: String,
    /// Latest event ISO timestamp.
    pub last_seen: String,
    /// Requests whose address was hidden by a scrub rule (omitted when 0).
    pub hidden_address_count: Option<u64>,
    /// Covering active block (when reader may read Blocklist).
    pub block: Option<AttackCampaignBlock>,
}

impl AttackCampaign {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(hidden) = self.hidden_address_count.filter(|c| *c > 0) {
            obj.insert("hiddenAddressCount".to_string(), json!(hidden));
        }
        if let Some(block) = &self.block {
            obj.insert("block".to_string(), block.to_json());
        }
        obj.insert("requestCount".to_string(), json!(self.request_count));
        obj.insert("rejectedCount".to_string(), json!(self.rejected_count));
        obj.insert("reachedAppCount".to_string(), json!(self.reached_app_count));
        obj.insert("erroredCount".to_string(), json!(self.errored_count));
        obj.insert(
            "reachedDatabaseCount".to_string(),
            json!(self.reached_database_count),
        );
        obj.insert("worstOutcome".to_string(), json!(self.worst_outcome));
        obj.insert("maxSeverityId".to_string(), json!(self.max_severity_id));
        obj.insert("attackKinds".to_string(), json!(self.attack_kinds));
        obj.insert("userAgents".to_string(), json!(self.user_agents));
        obj.insert("targetCount".to_string(), json!(self.target_count));
        obj.insert("sampleTargets".to_string(), json!(self.sample_targets));
        obj.insert("firstSeen".to_string(), json!(self.first_seen));
        obj.insert("lastSeen".to_string(), json!(self.last_seen));
        obj.insert("sourceIp".to_string(), json!(self.source_ip));
        if let Some(asn) = &self.asn {
            obj.insert("asn".to_string(), json!(asn));
        }
        if let Some(asn_name) = &self.asn_name {
            obj.insert("asnName".to_string(), json!(asn_name));
        }
        Value::Object(obj)
    }
}

/// One range within a network row (`SecurityAttackNetworkRange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackNetworkRange {
    /// CIDR range (`203.0.113.0/24`).
    pub range: String,
    /// Distinct attacking addresses in this range.
    pub address_count: u64,
    /// Total attack requests from this range.
    pub request_count: u64,
}

/// One row of web attacks grouped by network (`SecurityAttackNetwork`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttackNetwork {
    /// Network identifier (`203.0.113.0/24`, `2001:db8:1::/48`, `AS14061`, or `""`).
    pub network: String,
    /// `"Range"`, `"Asn"`, or `""`.
    pub kind: String,
    /// Optional ASN name.
    pub asn_name: Option<String>,
    /// Distinct attacking addresses in the network.
    pub address_count: u64,
    /// Top attacking addresses (capped at 20).
    pub addresses: Vec<String>,
    /// Ranges within this network, most addresses first.
    pub ranges: Vec<AttackNetworkRange>,
    /// Total attack requests.
    pub request_count: u64,
    /// Rejected requests.
    pub rejected_count: u64,
    /// Requests reaching the app.
    pub reached_app_count: u64,
    /// Errored requests.
    pub errored_count: u64,
    /// Requests reaching the database.
    pub reached_database_count: u64,
    /// Worst outcome string.
    pub worst_outcome: String,
    /// Maximum OCSF severity id.
    pub max_severity_id: u64,
    /// Sample attack kinds.
    pub attack_kinds: Vec<String>,
    /// Sample user agents.
    pub user_agents: Vec<String>,
    /// Max target count seen on any address in the network.
    pub target_count: u64,
    /// Sample targets.
    pub sample_targets: Vec<String>,
    /// Earliest event ISO timestamp.
    pub first_seen: String,
    /// Latest event ISO timestamp.
    pub last_seen: String,
    /// Requests with hidden addresses.
    pub hidden_address_count: Option<u64>,
    /// Covering active block.
    pub block: Option<AttackCampaignBlock>,
}

impl AttackNetwork {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("network".to_string(), json!(self.network));
        obj.insert("kind".to_string(), json!(self.kind));
        if let Some(asn_name) = &self.asn_name {
            obj.insert("asnName".to_string(), json!(asn_name));
        }
        obj.insert("addressCount".to_string(), json!(self.address_count));
        obj.insert("addresses".to_string(), json!(self.addresses));
        obj.insert(
            "ranges".to_string(),
            Value::Array(
                self.ranges
                    .iter()
                    .map(|r| {
                        json!({
                            "range": r.range,
                            "addressCount": r.address_count,
                            "requestCount": r.request_count,
                        })
                    })
                    .collect(),
            ),
        );
        if let Some(hidden) = self.hidden_address_count.filter(|c| *c > 0) {
            obj.insert("hiddenAddressCount".to_string(), json!(hidden));
        }
        if let Some(block) = &self.block {
            obj.insert("block".to_string(), block.to_json());
        }
        obj.insert("requestCount".to_string(), json!(self.request_count));
        obj.insert("rejectedCount".to_string(), json!(self.rejected_count));
        obj.insert("reachedAppCount".to_string(), json!(self.reached_app_count));
        obj.insert("erroredCount".to_string(), json!(self.errored_count));
        obj.insert(
            "reachedDatabaseCount".to_string(),
            json!(self.reached_database_count),
        );
        obj.insert("worstOutcome".to_string(), json!(self.worst_outcome));
        obj.insert("maxSeverityId".to_string(), json!(self.max_severity_id));
        obj.insert("attackKinds".to_string(), json!(self.attack_kinds));
        obj.insert("userAgents".to_string(), json!(self.user_agents));
        obj.insert("targetCount".to_string(), json!(self.target_count));
        obj.insert("sampleTargets".to_string(), json!(self.sample_targets));
        obj.insert("firstSeen".to_string(), json!(self.first_seen));
        obj.insert("lastSeen".to_string(), json!(self.last_seen));
        Value::Object(obj)
    }
}

/// Standing for `POST /security-event/attack-campaigns/network-check`
/// (`SecurityNetworkChallengeStanding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkChallengeStanding {
    /// Ready to challenge.
    Challengeable,
    /// Unchecked (ASN or signed-in check unavailable): Security Admin may challenge knowingly.
    Unchecked,
    /// Wider than largest range or ASN, and caller is not an admin.
    NeedsSecurityAdmin,
    /// A signed-in user used an address in this network lately.
    SignedIn,
    /// Overlaps a protected or project-own address.
    Protected,
    /// Already covered by an active block or challenge.
    AlreadyCovered,
    /// No connected edge destination can challenge it.
    NotHeld,
    /// Invalid network, wider than widest allowed, or protection check failed.
    Refused,
}

impl NetworkChallengeStanding {
    /// Exact wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Challengeable => "Challengeable",
            Self::Unchecked => "Unchecked",
            Self::NeedsSecurityAdmin => "NeedsSecurityAdmin",
            Self::SignedIn => "SignedIn",
            Self::Protected => "Protected",
            Self::AlreadyCovered => "AlreadyCovered",
            Self::NotHeld => "NotHeld",
            Self::Refused => "Refused",
        }
    }
}

/// Result of checking a network (`SecurityNetworkChallengeCheck`).
#[derive(Debug, Clone)]
pub struct NetworkChallengeCheck {
    /// Canonical network value (or trimmed input when invalid).
    pub value: String,
    /// `"Range"` or `"Asn"`.
    pub kind: &'static str,
    /// Standing.
    pub standing: NetworkChallengeStanding,
    /// Edge holders that can enforce this challenge.
    pub holders: Vec<String>,
    /// Whether the caller may go past block limits.
    pub is_admin: bool,
    /// Covering block (`AlreadyCovered`).
    pub covered_by: Option<AttackCampaignBlock>,
    /// Masked protection (`Protected`).
    pub protection: Option<AddressProtection>,
    /// Signed-in users (`SignedIn`).
    pub users: Option<Vec<CampaignSignedInUser>>,
    /// `"Asn"` or `"SignedInCheck"` (`Unchecked`).
    pub unchecked_reason: Option<&'static str>,
    /// Signed-in check explanation text.
    pub unchecked_reason_text: Option<String>,
    /// For an ASN: count of attacking addresses seen in window.
    pub seen_address_count: Option<usize>,
    /// Repeat-offender record over the last 30 days.
    pub repeat: Option<OffenderRecord>,
    /// Suggested challenge duration (`OneDay` by default, or repeat-offender duration).
    pub suggested_duration: &'static str,
    /// Human-readable problem text.
    pub problem: Option<String>,
}

impl NetworkChallengeCheck {
    /// Whether this network may be challenged (`maySecurityNetworkBeChallenged`).
    pub fn may_be_challenged(&self) -> bool {
        self.standing == NetworkChallengeStanding::Challengeable
            || (self.standing == NetworkChallengeStanding::Unchecked && self.is_admin)
    }

    /// Serializes to exact Node wire JSON (`writeNetworkCheck`).
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("value".to_string(), json!(self.value));
        obj.insert("kind".to_string(), json!(self.kind));
        obj.insert("standing".to_string(), json!(self.standing.as_str()));
        obj.insert("holders".to_string(), json!(self.holders));
        obj.insert("isAdmin".to_string(), json!(self.is_admin));
        if let Some(covered) = &self.covered_by {
            obj.insert("coveredBy".to_string(), covered.to_json());
        }
        if let Some(protection) = &self.protection {
            let mut p = Map::new();
            p.insert("source".to_string(), json!(protection.source.as_str()));
            p.insert(
                "protectedValue".to_string(),
                json!(protection.protected_value),
            );
            if !protection.name.is_empty() {
                p.insert("name".to_string(), json!(protection.name));
            }
            if let Some(kind) = &protection.kind {
                p.insert("kind".to_string(), json!(kind));
            }
            if let Some(location) = &protection.location {
                p.insert("where".to_string(), json!(location));
            }
            obj.insert("protection".to_string(), Value::Object(p));
        }
        if let Some(users) = &self.users {
            obj.insert(
                "users".to_string(),
                Value::Array(users.iter().map(CampaignSignedInUser::to_json).collect()),
            );
        }
        if let Some(reason) = self.unchecked_reason {
            obj.insert("uncheckedReason".to_string(), json!(reason));
        }
        if let Some(text) = &self.unchecked_reason_text {
            obj.insert("uncheckedReasonText".to_string(), json!(text));
        }
        if let Some(count) = self.seen_address_count {
            obj.insert("seenAddressCount".to_string(), json!(count));
        }
        obj.insert(
            "repeat".to_string(),
            self.repeat
                .as_ref()
                .map_or(Value::Null, repeat_summary_json),
        );
        obj.insert(
            "suggestedDuration".to_string(),
            json!(self.suggested_duration),
        );
        if let Some(problem) = &self.problem {
            obj.insert("problem".to_string(), json!(problem));
        }
        Value::Object(obj)
    }
}

pub(super) fn outcome_from_rank(rank: u64) -> &'static str {
    rank.checked_sub(1)
        .and_then(|idx| OUTCOMES_IN_ORDER.get(idx as usize).copied())
        .unwrap_or("")
}

pub(super) fn outcome_rank(outcome: &str) -> usize {
    OUTCOMES_IN_ORDER
        .iter()
        .position(|candidate| *candidate == outcome)
        .map_or(0, |idx| idx + 1)
}

pub(super) fn parse_iso_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Parses and clamps the campaign read window (`readCampaignWindow`).
///
/// # Errors
///
/// Returns `BadDataException` when `startTime >= endTime`.
pub fn read_campaign_window(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), PlatformError> {
    let requested_end = parse_iso_date(body.get("endTime"));
    let end_time = requested_end.filter(|end| *end < now).unwrap_or(now);
    let earliest = end_time - Duration::days(SECURITY_ATTACK_CAMPAIGNS_MAX_DAYS);
    let mut start_time = parse_iso_date(body.get("startTime"))
        .unwrap_or_else(|| end_time - Duration::days(DEFAULT_CAMPAIGN_WINDOW_IN_DAYS));
    if start_time >= end_time {
        return Err(bad_data("The window's start must be before its end."));
    }
    if start_time < earliest {
        start_time = earliest;
    }
    Ok((start_time, end_time))
}

/// Parses a campaign block/challenge duration (`readCampaignDuration`): expiring durations only,
/// defaulting to 24 hours.
///
/// # Errors
///
/// Returns `BadDataException` for `UntilLifted` or any unknown duration.
pub fn read_campaign_duration(value: Option<&Value>) -> Result<BlockDuration, PlatformError> {
    match value {
        None | Some(Value::Null) => Ok(BlockDuration::DEFAULT),
        Some(Value::String(s)) if s.is_empty() => Ok(BlockDuration::DEFAULT),
        Some(Value::String(s)) => match s.as_str() {
            "OneHour" => Ok(BlockDuration::OneHour),
            "OneDay" => Ok(BlockDuration::OneDay),
            "SevenDays" => Ok(BlockDuration::SevenDays),
            "ThirtyDays" => Ok(BlockDuration::ThirtyDays),
            _ => Err(bad_data(
                "Choose how long it lasts: 1 hour, 24 hours, 7 days or 30 days.",
            )),
        },
        _ => Err(bad_data(
            "Choose how long it lasts: 1 hour, 24 hours, 7 days or 30 days.",
        )),
    }
}

/// Parses an optional reason string (`readCampaignReason`).
///
/// # Errors
///
/// Returns `BadDataException` when longer than 500 characters.
pub fn read_campaign_reason(value: Option<&Value>) -> Result<Option<String>, PlatformError> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        return Ok(None);
    }
    if js::length(trimmed) > REASON_MAX_LENGTH {
        return Err(bad_data(format!(
            "A reason is at most {REASON_MAX_LENGTH} characters."
        )));
    }
    Ok(Some(trimmed.to_string()))
}

pub(super) fn read_campaign_asn(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Number(num)) => read_asn_number(&num.to_string()),
        Some(Value::String(text)) => read_asn(text).or_else(|| read_asn_number(text)),
        _ => None,
    }
}

/// The `/24` (IPv4) or `/48` (IPv6) range of a single address (`getSecurityAttackRangeOfAddress`).
pub fn attack_range_of_address(address: &str) -> Option<String> {
    let read = read_value(address)?;
    let block = read.block.as_ref().filter(|b| is_single_address(b))?;
    let prefix = largest_prefix(block.family);
    parse_address_block(&format!("{}/{prefix}", read.value)).map(|r| r.text)
}

pub(super) fn network_of_campaign(campaign: &AttackCampaign) -> Option<(String, &'static str)> {
    if campaign.source_ip.is_empty() {
        return None;
    }
    let range = attack_range_of_address(&campaign.source_ip)?;
    if let Some(asn) = campaign.asn.as_deref().and_then(read_asn) {
        Some((asn, "Asn"))
    } else {
        Some((range, "Range"))
    }
}

pub(super) fn add_unique(into: &mut Vec<String>, values: &[String], max: usize) {
    for value in values {
        if into.len() >= max {
            return;
        }
        if !value.is_empty() && !into.iter().any(|existing| existing == value) {
            into.push(value.clone());
        }
    }
}

pub(super) fn parse_ms(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// Groups address campaigns by ASN or `/24`/`/48` range (`groupSecurityAttackCampaignsByNetwork`).
pub fn group_attack_campaigns_by_network(campaigns: &[AttackCampaign]) -> Vec<AttackNetwork> {
    struct Builder {
        network: AttackNetwork,
        ranges: HashMap<String, AttackNetworkRange>,
        seen_addresses: HashSet<String>,
        first_seen_ms: Option<i64>,
        last_seen_ms: Option<i64>,
    }

    let mut builders: HashMap<String, Builder> = HashMap::new();

    for campaign in campaigns {
        let of = network_of_campaign(campaign);
        let key = match &of {
            Some((net, kind)) => format!("{kind}:{net}"),
            None => String::new(),
        };
        let builder = builders.entry(key).or_insert_with(|| {
            let (net, kind) = match &of {
                Some((n, k)) => (n.clone(), (*k).to_string()),
                None => (String::new(), String::new()),
            };
            Builder {
                network: AttackNetwork {
                    network: net,
                    kind,
                    ..AttackNetwork::default()
                },
                ranges: HashMap::new(),
                seen_addresses: HashSet::new(),
                first_seen_ms: None,
                last_seen_ms: None,
            }
        });

        let net = &mut builder.network;
        net.request_count = net.request_count.saturating_add(campaign.request_count);
        net.rejected_count = net.rejected_count.saturating_add(campaign.rejected_count);
        net.reached_app_count = net
            .reached_app_count
            .saturating_add(campaign.reached_app_count);
        net.errored_count = net.errored_count.saturating_add(campaign.errored_count);
        net.reached_database_count = net
            .reached_database_count
            .saturating_add(campaign.reached_database_count);
        net.max_severity_id = net.max_severity_id.max(campaign.max_severity_id);
        net.target_count = net.target_count.max(campaign.target_count);

        if outcome_rank(&campaign.worst_outcome) > outcome_rank(&net.worst_outcome) {
            net.worst_outcome = campaign.worst_outcome.clone();
        }
        if let Some(hidden) = campaign.hidden_address_count.filter(|c| *c > 0) {
            net.hidden_address_count =
                Some(net.hidden_address_count.unwrap_or(0).saturating_add(hidden));
        }

        add_unique(&mut net.attack_kinds, &campaign.attack_kinds, KINDS_KEPT);
        add_unique(
            &mut net.user_agents,
            &campaign.user_agents,
            USER_AGENTS_KEPT,
        );
        add_unique(
            &mut net.sample_targets,
            &campaign.sample_targets,
            TARGETS_KEPT,
        );

        if let Some(first_ms) = parse_ms(&campaign.first_seen) {
            if builder.first_seen_ms.is_none_or(|cur| first_ms < cur) {
                builder.first_seen_ms = Some(first_ms);
                net.first_seen = campaign.first_seen.clone();
            }
        }
        if let Some(last_ms) = parse_ms(&campaign.last_seen) {
            if builder.last_seen_ms.is_none_or(|cur| last_ms > cur) {
                builder.last_seen_ms = Some(last_ms);
                net.last_seen = campaign.last_seen.clone();
            }
        }

        let Some((net_value, kind)) = of else {
            continue;
        };

        if kind == "Asn" && net.asn_name.is_none() {
            if let Some(name) = campaign
                .asn_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                net.asn_name = Some(name.to_string());
            }
        }

        let address =
            read_value(&campaign.source_ip).map_or_else(|| campaign.source_ip.clone(), |r| r.value);
        if !builder.seen_addresses.insert(address.clone()) {
            continue;
        }
        net.address_count = net.address_count.saturating_add(1);
        if net.addresses.len() < SECURITY_ATTACK_NETWORK_ADDRESSES_KEPT {
            net.addresses.push(address);
        }

        let range = attack_range_of_address(&campaign.source_ip).unwrap_or(net_value);
        let entry = builder
            .ranges
            .entry(range.clone())
            .or_insert(AttackNetworkRange {
                range,
                address_count: 0,
                request_count: 0,
            });
        entry.address_count = entry.address_count.saturating_add(1);
        entry.request_count = entry.request_count.saturating_add(campaign.request_count);
    }

    let mut grouped: Vec<AttackNetwork> = builders
        .into_values()
        .map(|mut builder| {
            let mut ranges: Vec<AttackNetworkRange> = builder.ranges.into_values().collect();
            ranges.sort_by(|a, b| {
                b.address_count
                    .cmp(&a.address_count)
                    .then_with(|| b.request_count.cmp(&a.request_count))
                    .then_with(|| a.range.cmp(&b.range))
            });
            builder.network.ranges = ranges;
            builder.network
        })
        .collect();

    grouped.sort_by(|a, b| {
        outcome_rank(&b.worst_outcome)
            .cmp(&outcome_rank(&a.worst_outcome))
            .then_with(|| b.request_count.cmp(&a.request_count))
            .then_with(|| b.address_count.cmp(&a.address_count))
            .then_with(|| a.network.is_empty().cmp(&b.network.is_empty()))
            .then_with(|| a.network.cmp(&b.network))
    });

    grouped
}

/// Active block as read from PostgreSQL for attaching to campaign rows.
#[derive(Debug, Clone)]
pub struct ActiveBlockRow {
    /// Block value.
    pub value: String,
    /// Action (`Block` or `Challenge`).
    pub action: String,
    /// Reach (`Edge` or `Everywhere`).
    pub reach: Option<String>,
    /// ISO expiry, or `None`.
    pub expires_at: Option<String>,
}

/// Finds the covering Edge block for a campaign row (`findCampaignRowBlock`).
pub fn find_campaign_row_block(
    value: &str,
    asn: Option<&str>,
    blocks: &[ActiveBlockRow],
) -> Option<AttackCampaignBlock> {
    let candidates: Vec<Candidate> = blocks
        .iter()
        .filter(|b| !b.value.is_empty())
        .map(|b| Candidate {
            value: b.value.clone(),
            reach: b.reach.clone(),
        })
        .collect();
    let non_empty: Vec<&ActiveBlockRow> = blocks.iter().filter(|b| !b.value.is_empty()).collect();

    let found_idx = read_indicator(value)
        .and_then(|ind| find_covering(&ind, &candidates, Reach::Edge))
        .or_else(|| {
            asn.and_then(read_asn).and_then(|asn_val| {
                let ind = IndicatorValue {
                    indicator_type: IndicatorType::Asn,
                    value: asn_val,
                    block: None,
                    domain: None,
                    address: None,
                };
                find_covering(&ind, &candidates, Reach::Edge)
            })
        })?;

    let found = non_empty.get(found_idx)?;
    Some(AttackCampaignBlock {
        value: found.value.clone(),
        action: if found.action == Action::Challenge.as_str() {
            "Challenge"
        } else {
            "Block"
        },
        expires_at: found.expires_at.clone(),
    })
}

pub(super) fn block_row_to_campaign_block(
    row: &PgRow,
    fallback_value: &str,
) -> AttackCampaignBlock {
    let value = text_of(row, "value")
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_value)
        .to_string();
    let action = if text_of(row, "action") == Some(Action::Challenge.as_str()) {
        "Challenge"
    } else {
        "Block"
    };
    let expires_at = row
        .get("expiresAt")
        .filter(|v| !js::is_falsy(Some(v)))
        .and_then(date_of)
        .map(iso);
    AttackCampaignBlock {
        value,
        action,
        expires_at,
    }
}
