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

use crate::caller::RequestHeaders;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_arrivals::iso;
use crate::security_automatic_response::policy::BlockDuration as PolicyDuration;
use crate::security_automatic_response::repeat_offenders::{
    read_asn_record, read_record as read_repeat_record, suggested_duration,
    summary_json as repeat_summary_json, OffenderRecord,
};
use crate::security_automatic_response::signed_in::{
    read_clickhouse_time, SignedInCheck, SignedInManyCheck, SignedInReader, SignedInSource,
    SignedInUser,
};
use crate::security_block_destinations::find_for_project as find_block_destinations;
use crate::security_campaign_containment::{
    check_addresses, find_campaign_of_case_address, read_campaign_values, CampaignAddressCheck,
    CampaignAddressStanding, CampaignAddressesCheck, CampaignCheckDeps, CampaignLookupError,
    CampaignSignedInUser, SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES,
};
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::{date_of, date_text, object, select, table, text_of};
use crate::security_data_hooks::network_address_block::{
    is_single_address, parse as parse_address_block, AddressFamily,
};
use crate::security_data_hooks::security_block::{
    find_covering_block_row, may_go_past_limits, ACKNOWLEDGES_UNCHECKED_NETWORK_KEY,
};
use crate::security_data_hooks::security_block_rules::{
    already_blocked_message, asn_unchecked_message, check_failed_message, checked_value,
    find_covering, is_for_destination, is_in_force, largest_prefix, read_asn, read_asn_number,
    read_indicator, read_value, unheld_message, Action, BlockDuration, Candidate, IndicatorType,
    IndicatorValue, Reach, NOT_AN_ADDRESS_MESSAGE, REASON_MAX_LENGTH, STATE_ACTIVE,
};
use crate::security_event_scope::{event_filter, push_event_filter};
use crate::security_protected_addresses::{describe_protection, AddressProtection};
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Envelope};
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::js;
use ou_security::log_parsers::scrubbed::USER_HIDDEN_BY_SCRUB_RULE;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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

const HTTP_ACTIVITY_CLASS_UID: i64 = 4002;
const WEB_ATTACK_KIND_ATTRIBUTE: &str = "web.attack.kind";
const USER_AGENT_ATTRIBUTE: &str = "user_agent.original";
const CLIENT_ADDRESS_HIDDEN_ATTRIBUTE: &str = "oneuptime.request.client_address_hidden";
const CLOUDFLARE_ASN_ATTRIBUTE: &str = "cloudflare.client.asn";
const CLOUDFLARE_ASN_NAME_ATTRIBUTE: &str = "cloudflare.client.asn_name";
const SIGNED_IN_LOOKBACK_DAYS: i64 = 30;
const BLOCKLIST_READ_LIMIT: u32 = 10_000;

const KINDS_KEPT: usize = 5;
const USER_AGENTS_KEPT: usize = 3;
const TARGETS_KEPT: usize = 3;

const OUTCOMES_IN_ORDER: [&str; 4] = ["Rejected", "Reached App", "Errored", "Reached Database"];

/// Refusal when caller cannot read security events (`READ_REFUSED_MESSAGE`).
pub const READ_REFUSED_MESSAGE: &str =
    "Reading security events takes a Security role, or Project Owner or Project Admin.";

/// Refusal when caller cannot create blocks (`BLOCK_REFUSED_MESSAGE`).
pub const BLOCK_REFUSED_MESSAGE: &str = "Blocking or challenging a campaign takes a role that can block addresses: Security Member, Security Admin, Project Admin or Project Owner.";

const INVALID_NETWORK_MESSAGE: &str =
    "Name the network to challenge: a range, such as 203.0.113.0/24, or an ASN, such as AS64500.";

static READER_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_REFUSED_MESSAGE),
];

static BLOCKER_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_REFUSED_MESSAGE),
    Check::CanCreate("SecurityBlock", BLOCK_REFUSED_MESSAGE),
];

static BLOCKLIST_READ_CHECK: [Check; 1] = [Check::CanRead("SecurityBlock", READ_REFUSED_MESSAGE)];

fn thrown_db_error(error: DbError) -> PlatformError {
    PlatformError::Thrown {
        code: error.exception_code(),
        message: error.to_string(),
    }
}

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

fn not_found(message: impl Into<String>) -> PlatformError {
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
    fn to_json(&self) -> Value {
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
    fn to_json(&self) -> Value {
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
    fn to_json(&self) -> Value {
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

fn outcome_from_rank(rank: u64) -> &'static str {
    rank.checked_sub(1)
        .and_then(|idx| OUTCOMES_IN_ORDER.get(idx as usize).copied())
        .unwrap_or("")
}

fn outcome_rank(outcome: &str) -> usize {
    OUTCOMES_IN_ORDER
        .iter()
        .position(|candidate| *candidate == outcome)
        .map_or(0, |idx| idx + 1)
}

fn parse_iso_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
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

fn read_campaign_asn(value: Option<&Value>) -> Option<String> {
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

fn network_of_campaign(campaign: &AttackCampaign) -> Option<(String, &'static str)> {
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

fn add_unique(into: &mut Vec<String>, values: &[String], max: usize) {
    for value in values {
        if into.len() >= max {
            return;
        }
        if !value.is_empty() && !into.iter().any(|existing| existing == value) {
            into.push(value.clone());
        }
    }
}

fn parse_ms(text: &str) -> Option<i64> {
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

fn block_row_to_campaign_block(row: &PgRow, fallback_value: &str) -> AttackCampaignBlock {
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

// ============================================================================
// ClickHouse & PostgreSQL queries
// ============================================================================

fn read_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn read_trimmed_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the project's web attack campaigns over `[start_time, end_time]`, worst first, up to
/// `limit + 1` rows (`SecurityEventService.findAttackCampaigns`).
///
/// # Errors
///
/// Returns `PlatformError` on ClickHouse read failure.
pub async fn find_attack_campaigns(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    limit: usize,
    max_limit: Option<usize>,
    service_filter: &TelemetryServiceFilter,
) -> Result<Vec<AttackCampaign>, PlatformError> {
    let cap = max_limit.unwrap_or(SECURITY_ATTACK_CAMPAIGNS_MAX).clamp(
        SECURITY_ATTACK_CAMPAIGNS_MAX,
        SECURITY_ATTACK_NETWORK_ADDRESSES_MAX,
    );
    let effective_limit = limit.clamp(1, cap);

    let mut stmt = Statement::from_sql(
        "SELECT principalIp AS sourceIp, count() AS requestCount, countIf(requestOutcome = ",
    );
    stmt.push_text_param("Rejected", ParamOptions::plain());
    stmt.push_sql(") AS rejectedCount, countIf(requestOutcome = ");
    stmt.push_text_param("Reached App", ParamOptions::plain());
    stmt.push_sql(") AS reachedAppCount, countIf(requestOutcome = ");
    stmt.push_text_param("Errored", ParamOptions::plain());
    stmt.push_sql(") AS erroredCount, countIf(requestOutcome = ");
    stmt.push_text_param("Reached Database", ParamOptions::plain());
    stmt.push_sql(") AS reachedDatabaseCount, max(multiIf(requestOutcome = ");
    stmt.push_text_param("Reached Database", ParamOptions::plain());
    stmt.push_sql(", 4, requestOutcome = ");
    stmt.push_text_param("Errored", ParamOptions::plain());
    stmt.push_sql(", 3, requestOutcome = ");
    stmt.push_text_param("Reached App", ParamOptions::plain());
    stmt.push_sql(", 2, requestOutcome = ");
    stmt.push_text_param("Rejected", ParamOptions::plain());
    stmt.push_sql(", 1, 0)) AS worstOutcomeRank, max(severityId) AS maxSeverityId, groupUniqArray(5)(attributes[");
    stmt.push_text_param(WEB_ATTACK_KIND_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("]) AS attackKinds, groupUniqArray(3)(attributes[");
    stmt.push_text_param(USER_AGENT_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("]) AS userAgents, uniq(targetResource) AS targetCount, groupUniqArray(3)(substring(targetResource, 1, 300)) AS sampleTargets, min(time) AS firstSeen, max(time) AS lastSeen, countIf(principalIp = '' AND attributes[");
    stmt.push_text_param(CLIENT_ADDRESS_HIDDEN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] = ");
    stmt.push_text_param(USER_HIDDEN_BY_SCRUB_RULE, ParamOptions::plain());
    stmt.push_sql(") AS hiddenAddressCount, anyIf(attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("], attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] != '') AS asn, anyIf(attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_NAME_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("], attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_NAME_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] != '') AS asnName FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(start_time),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(end_time),
    );
    stmt.push_sql(" AND classUid = ");
    stmt.push_param(ChParamType::Int64, HTTP_ACTIVITY_CLASS_UID.to_string());
    push_event_filter(&mut stmt, service_filter);
    stmt.push_sql(
        " GROUP BY sourceIp ORDER BY worstOutcomeRank DESC, requestCount DESC, sourceIp ASC LIMIT ",
    );
    stmt.push_param(ChParamType::Int64, (effective_limit + 1).to_string());

    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let rows = clickhouse
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| {
            if err.is_timeout() {
                PlatformError::Thrown {
                    code: ExceptionCode::QueryTimeoutException,
                    message: err.to_string(),
                }
            } else {
                PlatformError::Internal(err.to_string())
            }
        })?;

    Ok(rows
        .iter()
        .map(|row| {
            let asn = read_campaign_asn(row.get("asn"));
            let asn_name = asn.as_ref().and_then(|_| {
                row.get("asnName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
            let hidden = read_u64(row.get("hiddenAddressCount"));
            let worst_outcome = row
                .get("worstOutcome")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| outcome_from_rank(read_u64(row.get("worstOutcomeRank"))))
                .to_string();
            AttackCampaign {
                source_ip: row
                    .get("sourceIp")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                asn,
                asn_name,
                request_count: read_u64(row.get("requestCount")),
                rejected_count: read_u64(row.get("rejectedCount")),
                reached_app_count: read_u64(row.get("reachedAppCount")),
                errored_count: read_u64(row.get("erroredCount")),
                reached_database_count: read_u64(row.get("reachedDatabaseCount")),
                worst_outcome,
                max_severity_id: read_u64(row.get("maxSeverityId")),
                attack_kinds: read_trimmed_strings(row.get("attackKinds")),
                user_agents: read_trimmed_strings(row.get("userAgents")),
                target_count: read_u64(row.get("targetCount")),
                sample_targets: read_trimmed_strings(row.get("sampleTargets")),
                first_seen: read_clickhouse_time(row.get("firstSeen"))
                    .map(iso)
                    .unwrap_or_default(),
                last_seen: read_clickhouse_time(row.get("lastSeen"))
                    .map(iso)
                    .unwrap_or_default(),
                hidden_address_count: (hidden > 0).then_some(hidden),
                block: None,
            }
        })
        .collect())
}

async fn read_active_blocks_for_caller(
    state: &PlatformDomainState,
    service: &PgService,
    headers: &RequestHeaders,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Vec<ActiveBlockRow> {
    let no_params = HashMap::new();
    if first_refusal(
        &BLOCKLIST_READ_CHECK,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &Value::Null,
    )
    .await
    .is_some()
    {
        return Vec::new();
    }

    let Ok(block_table) = table("SecurityBlock") else {
        return Vec::new();
    };
    let root = InteractionProps::root();
    let found = service
        .find_by(
            block_table,
            object([
                ("projectId", json!(project_id)),
                ("state", json!(STATE_ACTIVE)),
            ]),
            Some(&select(&[
                "_id",
                "value",
                "action",
                "reach",
                "state",
                "expiresAt",
            ])),
            None,
            0,
            BLOCKLIST_READ_LIMIT,
            &root,
            false,
        )
        .await;

    let rows = match found {
        Ok(res) => res.rows,
        Err(error) => {
            tracing::warn!(
                project_id = %project_id,
                %error,
                "SecurityAttackCampaignAPI: could not read project's blocks for its campaigns"
            );
            return Vec::new();
        }
    };

    rows.into_iter()
        .filter_map(|row| {
            let expiry = row
                .get("expiresAt")
                .filter(|v| !js::is_falsy(Some(v)))
                .map(date_of);
            if !is_in_force(text_of(&row, "state"), expiry, now) {
                return None;
            }
            let value = text_of(&row, "value")
                .filter(|s| !s.is_empty())?
                .to_string();
            let action = text_of(&row, "action").unwrap_or("Block").to_string();
            let reach = text_of(&row, "reach").map(str::to_string);
            let expires_at = expiry.flatten().map(iso);
            Some(ActiveBlockRow {
                value,
                action,
                reach,
                expires_at,
            })
        })
        .collect()
}

fn to_campaign_signed_in_user(user: &SignedInUser) -> CampaignSignedInUser {
    CampaignSignedInUser {
        name: user.name.clone(),
        source: match user.source {
            SignedInSource::Requests => "Requests",
            SignedInSource::IdentityProvider => "IdentityProvider",
        },
        last_seen_at: user.last_seen_at.map(iso),
    }
}

// ============================================================================
// Block Addresses (POST .../block)
// ============================================================================

/// Blocks a list of campaign addresses in one go, skipping signed-in, protected, and already
/// blocked ones (`SecurityCampaignContainment.blockAddresses`).
///
/// # Errors
///
/// Returns `PlatformError` if the caller is not authorized to create blocks or a database write
/// fails unexpectedly.
#[allow(clippy::too_many_arguments)]
pub async fn block_addresses(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    values: &[String],
    action: Action,
    duration: BlockDuration,
    reason: Option<&str>,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<CampaignAddressesCheck, PlatformError> {
    let values = &values[..values.len().min(SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES)];
    let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
    let signed_in = match deps.clickhouse {
        Some(clickhouse) => {
            let reader = SignedInReader {
                pool: deps.pool,
                clickhouse,
                encryption_secret: deps.encryption_secret,
            };
            let pairs: Vec<(String, DateTime<Utc>)> =
                values.iter().map(|v| (v.clone(), since)).collect();
            reader.check_many(project_id, &pairs, now).await
        }
        None => SignedInManyCheck::CannotTell(
            "Security event storage is not reachable from this server.".to_string(),
        ),
    };

    let project_str = project_id.to_string();
    let may_past_limits = may_go_past_limits(props, &project_str);
    let block_table = table("SecurityBlock").map_err(thrown_db_error)?;
    let mut addresses = Vec::with_capacity(values.len());

    for typed in values {
        let raw_read = read_indicator(js::trim(typed));
        let Some(read) = raw_read
            .as_ref()
            .filter(|r| r.indicator_type == IndicatorType::IpAddress)
        else {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: raw_read.map(|r| r.value),
                standing: CampaignAddressStanding::Refused,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(NOT_AN_ADDRESS_MESSAGE.to_string()),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        };

        if let SignedInManyCheck::SignedIn(by_address) = &signed_in {
            if let Some(users) = by_address.get(&read.value).filter(|u| !u.is_empty()) {
                let first_name = &users[0].name;
                addresses.push(CampaignAddressCheck {
                    typed: typed.clone(),
                    value: Some(read.value.clone()),
                    standing: CampaignAddressStanding::SignedIn,
                    covered_by: None,
                    protection: None,
                    users: Some(users.iter().map(to_campaign_signed_in_user).collect()),
                    problem: Some(format!(
                        "{first_name} signed in from {} in the last 30 days, so OneUptime left it out.",
                        read.value
                    )),
                    request_count: None,
                    shared_target_count: None,
                });
                continue;
            }
        }

        if let Err(problem) = checked_value(Some(&read.value), may_past_limits) {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::Refused,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(problem),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        if let Some(row) =
            find_covering_block_row(deps.service, &project_str, read, Reach::Edge, now)
                .await
                .map_err(thrown_db_error)?
        {
            let by = text_of(&row, "value")
                .filter(|v| !v.is_empty())
                .unwrap_or(&read.value)
                .to_string();
            let message = already_blocked_message(&read.value, &by);
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::AlreadyBlocked,
                covered_by: Some(by),
                protection: None,
                users: None,
                problem: Some(message),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        let protection_check = match read.block.as_ref() {
            Some(block) => deps.protected.find_protection(project_id, block).await,
            None => {
                deps.protected
                    .find_indicator_protection(project_id, read)
                    .await
            }
        };
        if let Some(found) = protection_check.protection {
            let seen = found.as_seen_by(props);
            let problem = describe_protection(&read.value, &seen);
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::Protected,
                covered_by: None,
                protection: Some(seen),
                users: None,
                problem: Some(problem),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }
        if !protection_check.unread_sources.is_empty() {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::CannotTell,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(check_failed_message(&read.value)),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("value".to_string(), json!(read.value));
        data.insert("action".to_string(), json!(action.as_str()));
        data.insert("reach".to_string(), json!(Reach::Edge.as_str()));
        if let Some(expires_at) = duration.expiry_from(now) {
            data.insert("expiresAt".to_string(), json!(date_text(expires_at)));
        }
        if let Some(reason_text) = reason {
            data.insert("reason".to_string(), json!(reason_text));
        }

        let create_by = CreateBy::new(data, props.clone());
        match deps.service.create_with(block_table, create_by).await {
            Ok(created) => {
                let value = text_of(&created.record, "value")
                    .filter(|v| !v.is_empty())
                    .unwrap_or(&read.value)
                    .to_string();
                addresses.push(CampaignAddressCheck {
                    typed: typed.clone(),
                    value: Some(value),
                    standing: CampaignAddressStanding::Blocked,
                    covered_by: None,
                    protection: None,
                    users: None,
                    problem: None,
                    request_count: None,
                    shared_target_count: None,
                });
            }
            Err(error) => {
                // Concurrent block race: re-check covering block before treating as an error.
                if let Ok(Some(covering)) =
                    find_covering_block_row(deps.service, &project_str, read, Reach::Edge, now)
                        .await
                {
                    let by = text_of(&covering, "value")
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&read.value)
                        .to_string();
                    let message = already_blocked_message(&read.value, &by);
                    addresses.push(CampaignAddressCheck {
                        typed: typed.clone(),
                        value: Some(read.value.clone()),
                        standing: CampaignAddressStanding::AlreadyBlocked,
                        covered_by: Some(by),
                        protection: None,
                        users: None,
                        problem: Some(message),
                        request_count: None,
                        shared_target_count: None,
                    });
                    continue;
                }
                match error {
                    DbError::BadData(message) => {
                        let standing = if message == check_failed_message(&read.value) {
                            CampaignAddressStanding::CannotTell
                        } else {
                            CampaignAddressStanding::Refused
                        };
                        addresses.push(CampaignAddressCheck {
                            typed: typed.clone(),
                            value: Some(read.value.clone()),
                            standing,
                            covered_by: None,
                            protection: None,
                            users: None,
                            problem: Some(message),
                            request_count: None,
                            shared_target_count: None,
                        });
                    }
                    other => return Err(thrown_db_error(other)),
                }
            }
        }
    }

    let signed_in_unknown_reason = match signed_in {
        SignedInManyCheck::CannotTell(reason) => Some(reason),
        SignedInManyCheck::SignedIn(_) => None,
    };

    Ok(CampaignAddressesCheck {
        addresses,
        signed_in_unknown_reason,
    })
}

// ============================================================================
// Challenge This Network (POST .../network-check & .../network-challenge)
// ============================================================================

async fn find_network_holders(
    service: &PgService,
    project_id: Uuid,
    read: &IndicatorValue,
) -> Vec<String> {
    let found = find_block_destinations(service, project_id).await;
    let mut names: Vec<String> = Vec::new();
    for destination in &found.destinations {
        if !is_for_destination(
            destination.enforces_on_every_machine,
            Some(read.indicator_type.as_str()),
            Some(Reach::Edge.as_str()),
        ) || !destination.supports(read.indicator_type, Action::Challenge, &read.value)
        {
            continue;
        }
        let name = destination.name.trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
    names
}

async fn read_network_repeat(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    read: &IndicatorValue,
    now: DateTime<Utc>,
) -> Option<OffenderRecord> {
    let result = if read.indicator_type == IndicatorType::Asn {
        read_asn_record(pool, project_id, &read.value, now).await
    } else {
        read_repeat_record(pool, project_id, &read.value, now, &[]).await
    };
    result.ok()
}

async fn read_asn_addresses(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    asn: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
) -> Result<Vec<String>, PlatformError> {
    let Some(clickhouse) = clickhouse else {
        return Ok(Vec::new());
    };
    let campaigns = find_attack_campaigns(
        clickhouse,
        project_id,
        start_time,
        end_time,
        SECURITY_ATTACK_NETWORK_ADDRESSES_MAX,
        Some(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX),
        service_filter,
    )
    .await?;
    let mut addresses = Vec::new();
    for campaign in campaigns {
        if campaign.asn.as_deref() != Some(asn) {
            continue;
        }
        if let Some(addr) = read_value(&campaign.source_ip).map(|r| r.value) {
            if !addresses.iter().any(|existing| existing == &addr) {
                addresses.push(addr);
            }
        }
    }
    Ok(addresses)
}

fn is_wider_than_largest_range(family: AddressFamily, prefix_length: u32) -> bool {
    prefix_length < largest_prefix(family)
}

/// Checks whether a network (CIDR range or ASN) may be challenged
/// (`SecurityCampaignContainment.checkNetwork`).
///
/// # Errors
///
/// Returns `PlatformError` if reading covering blocks or ASN campaign addresses fails.
#[allow(clippy::too_many_arguments)]
pub async fn check_network(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    raw_value: &str,
    props: &InteractionProps,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Result<NetworkChallengeCheck, PlatformError> {
    let project_str = project_id.to_string();
    let is_admin = may_go_past_limits(props, &project_str);
    let read = read_indicator(js::trim(raw_value));
    let kind = if read
        .as_ref()
        .is_some_and(|r| r.indicator_type == IndicatorType::Asn)
    {
        "Asn"
    } else {
        "Range"
    };

    let fallback_value = read
        .as_ref()
        .map_or_else(|| js::trim(raw_value).to_string(), |r| r.value.clone());
    let base = |standing, problem| NetworkChallengeCheck {
        value: fallback_value.clone(),
        kind,
        standing,
        holders: Vec::new(),
        is_admin,
        covered_by: None,
        protection: None,
        users: None,
        unchecked_reason: None,
        unchecked_reason_text: None,
        seen_address_count: None,
        repeat: None,
        suggested_duration: PolicyDuration::OneDay.as_str(),
        problem,
    };

    let Some(read) = read.filter(|r| {
        matches!(
            r.indicator_type,
            IndicatorType::IpRange | IndicatorType::Asn
        )
    }) else {
        return Ok(base(
            NetworkChallengeStanding::Refused,
            Some(INVALID_NETWORK_MESSAGE.to_string()),
        ));
    };

    if let Err(too_wide) = checked_value(Some(&read.value), true) {
        return Ok(base(NetworkChallengeStanding::Refused, Some(too_wide)));
    }

    let (holders, repeat, covered_res) = tokio::join!(
        find_network_holders(deps.service, project_id, &read),
        read_network_repeat(deps.pool, project_id, &read, now),
        find_covering_block_row(deps.service, &project_str, &read, Reach::Edge, now),
    );
    let covered_by = covered_res.map_err(thrown_db_error)?;
    let suggested = repeat
        .as_ref()
        .map_or(PolicyDuration::OneDay, |r| {
            suggested_duration(r.offence_count)
        })
        .as_str();

    let mut check = NetworkChallengeCheck {
        value: read.value.clone(),
        kind,
        standing: NetworkChallengeStanding::Challengeable,
        holders,
        is_admin,
        covered_by: None,
        protection: None,
        users: None,
        unchecked_reason: None,
        unchecked_reason_text: None,
        seen_address_count: None,
        repeat,
        suggested_duration: suggested,
        problem: None,
    };

    if check.holders.is_empty() {
        check.standing = NetworkChallengeStanding::NotHeld;
        check.problem = Some(
            unheld_message(read.indicator_type, Action::Challenge, Reach::Edge)
                .unwrap_or(
                    "Nothing you have connected challenges a network. Turn on Block Addresses on your Cloudflare connection.",
                )
                .to_string(),
        );
        return Ok(check);
    }

    if let Some(row) = covered_by {
        let block = block_row_to_campaign_block(&row, &read.value);
        let msg = already_blocked_message(&read.value, &block.value);
        check.standing = NetworkChallengeStanding::AlreadyCovered;
        check.covered_by = Some(block);
        check.problem = Some(msg);
        return Ok(check);
    }

    if let Some(block) = read.block.as_ref() {
        let protection = deps.protected.find_protection(project_id, block).await;
        if let Some(found) = protection.protection {
            let seen = found.as_seen_by(props);
            let msg = describe_protection(&read.value, &seen);
            check.standing = NetworkChallengeStanding::Protected;
            check.protection = Some(seen);
            check.problem = Some(msg);
            return Ok(check);
        }
        if !protection.unread_sources.is_empty() {
            check.standing = NetworkChallengeStanding::Refused;
            check.problem = Some(check_failed_message(&read.value));
            return Ok(check);
        }

        let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
        let signed_in = match deps.clickhouse {
            Some(clickhouse) => {
                let reader = SignedInReader {
                    pool: deps.pool,
                    clickhouse,
                    encryption_secret: deps.encryption_secret,
                };
                reader.check(project_id, &read.value, now, since).await
            }
            None => SignedInCheck::CannotTell(
                "Security event storage is not reachable from this server.".to_string(),
            ),
        };

        if let SignedInCheck::SignedIn(users) = &signed_in {
            if let Some(first) = users.first() {
                check.standing = NetworkChallengeStanding::SignedIn;
                check.users = Some(users.iter().map(to_campaign_signed_in_user).collect());
                check.problem = Some(format!(
                    "{} signed in from {} in the last 30 days, so OneUptime will not challenge it.",
                    first.name, read.value
                ));
                return Ok(check);
            }
        }

        if !is_admin && is_wider_than_largest_range(block.family, block.prefix_length) {
            check.standing = NetworkChallengeStanding::NeedsSecurityAdmin;
            check.problem = checked_value(Some(&read.value), false).err();
            return Ok(check);
        }

        if let SignedInCheck::CannotTell(reason) = signed_in {
            check.standing = NetworkChallengeStanding::Unchecked;
            check.unchecked_reason = Some("SignedInCheck");
            check.unchecked_reason_text = Some(reason.clone());
            check.problem = Some(reason);
            return Ok(check);
        }

        check.standing = NetworkChallengeStanding::Challengeable;
        return Ok(check);
    }

    // ASN network.
    let seen = read_asn_addresses(
        deps.clickhouse,
        project_id,
        &read.value,
        start_time,
        end_time,
        service_filter,
    )
    .await?;
    check.seen_address_count = Some(seen.len());

    let signed_in = if seen.is_empty() {
        SignedInManyCheck::SignedIn(std::collections::BTreeMap::new())
    } else {
        match deps.clickhouse {
            Some(clickhouse) => {
                let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
                let reader = SignedInReader {
                    pool: deps.pool,
                    clickhouse,
                    encryption_secret: deps.encryption_secret,
                };
                let pairs: Vec<(String, DateTime<Utc>)> =
                    seen.iter().map(|v| (v.clone(), since)).collect();
                reader.check_many(project_id, &pairs, now).await
            }
            None => SignedInManyCheck::CannotTell(
                "Security event storage is not reachable from this server.".to_string(),
            ),
        }
    };

    if let SignedInManyCheck::SignedIn(by_address) = &signed_in {
        let users: Vec<&SignedInUser> = by_address.values().flatten().collect();
        if let Some(first) = users.first() {
            check.standing = NetworkChallengeStanding::SignedIn;
            check.users = Some(
                users
                    .iter()
                    .map(|u| to_campaign_signed_in_user(u))
                    .collect(),
            );
            check.problem = Some(format!(
                "{} signed in from {} in the last 30 days, so OneUptime will not challenge it.",
                first.name, read.value
            ));
            return Ok(check);
        }
    }

    if !is_admin {
        check.standing = NetworkChallengeStanding::NeedsSecurityAdmin;
        check.problem = checked_value(Some(&read.value), false).err();
        return Ok(check);
    }

    check.standing = NetworkChallengeStanding::Unchecked;
    check.unchecked_reason = Some("Asn");
    if let SignedInManyCheck::CannotTell(reason) = signed_in {
        check.unchecked_reason_text = Some(reason);
    }
    check.problem = Some(asn_unchecked_message(&read.value));
    Ok(check)
}

/// Challenges a network through the Blocklist after re-checking it
/// (`SecurityCampaignContainment.challengeNetwork`).
///
/// # Errors
///
/// Returns `BadDataException` when the network cannot be challenged or an unchecked network lacks
/// explicit acknowledgement, or maps underlying database errors.
#[allow(clippy::too_many_arguments)]
pub async fn challenge_network(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    raw_value: &str,
    duration: BlockDuration,
    reason: Option<&str>,
    acknowledges_unchecked: bool,
    props: &InteractionProps,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Result<(NetworkChallengeCheck, PgRow), PlatformError> {
    let check = check_network(
        deps,
        project_id,
        raw_value,
        props,
        start_time,
        end_time,
        service_filter,
        now,
    )
    .await?;

    if !check.may_be_challenged() {
        let message = if check.standing == NetworkChallengeStanding::Unchecked {
            format!(
                "{} Only a Security Admin, a Project Admin or a Project Owner can challenge it anyway.",
                check.problem.as_deref().unwrap_or("")
            )
            .trim()
            .to_string()
        } else {
            check
                .problem
                .clone()
                .unwrap_or_else(|| format!("{} cannot be challenged.", check.value))
        };
        return Err(bad_data(message));
    }

    if check.standing == NetworkChallengeStanding::Unchecked && !acknowledges_unchecked {
        let message = format!(
            "{} Confirm that you know this to challenge it anyway.",
            check.problem.as_deref().unwrap_or("")
        )
        .trim()
        .to_string();
        return Err(bad_data(message));
    }

    let block_table = table("SecurityBlock").map_err(thrown_db_error)?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id));
    data.insert("value".to_string(), json!(check.value));
    data.insert("action".to_string(), json!(Action::Challenge.as_str()));
    data.insert("reach".to_string(), json!(Reach::Edge.as_str()));
    if let Some(expires_at) = duration.expiry_from(now) {
        data.insert("expiresAt".to_string(), json!(date_text(expires_at)));
    }
    if let Some(reason_text) = reason {
        data.insert("reason".to_string(), json!(reason_text));
    }

    let mut create_by = CreateBy::new(data, props.clone());
    if check.standing == NetworkChallengeStanding::Unchecked && acknowledges_unchecked {
        create_by
            .misc_data_props
            .insert(ACKNOWLEDGES_UNCHECKED_NETWORK_KEY.to_string(), json!(true));
    }

    let project_str = project_id.to_string();
    match deps.service.create_with(block_table, create_by).await {
        Ok(created) => Ok((check, created.record)),
        Err(error) => {
            if let Some(read) = read_indicator(&check.value) {
                if let Ok(Some(covering)) =
                    find_covering_block_row(deps.service, &project_str, &read, Reach::Edge, now)
                        .await
                {
                    let by = text_of(&covering, "value")
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&check.value);
                    return Err(bad_data(already_blocked_message(&check.value, by)));
                }
            }
            Err(thrown_db_error(error))
        }
    }
}

// ============================================================================
// HTTP handlers
// ============================================================================

fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn read_values_required(body: &Value) -> Result<Vec<String>, PlatformError> {
    let values = read_campaign_values(body.get("values"), SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES);
    if values.is_empty() {
        return Err(bad_data("Choose the addresses to block."));
    }
    Ok(values)
}

fn read_network_required(body: &Value) -> Result<String, PlatformError> {
    let value = body
        .get("value")
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or("");
    if value.is_empty() || js::length(value) > 100 {
        return Err(bad_data(INVALID_NETWORK_MESSAGE));
    }
    Ok(value.to_string())
}

fn pg_service(pool: &sqlx::PgPool, state: &PlatformDomainState) -> Arc<PgService> {
    state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

fn caller_context<'a>(
    state: &'a PlatformDomainState,
    headers: &'a RequestHeaders,
) -> Result<(&'a sqlx::PgPool, &'a InteractionProps, Uuid), PlatformError> {
    let pool = state.store.pg_pool().ok_or_else(|| PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: "The project's database is not reachable.".to_string(),
    })?;
    let props = headers.props()?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| bad_data("Project ID is required"))?;
    Ok((pool, props, project_id))
}

fn addresses_check_to_json(check: &CampaignAddressesCheck) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "addresses".to_string(),
        Value::Array(
            check
                .addresses
                .iter()
                .map(CampaignAddressCheck::to_json)
                .collect(),
        ),
    );
    if let Some(reason) = &check.signed_in_unknown_reason {
        obj.insert("signedInUnknownReason".to_string(), json!(reason));
    }
    Value::Object(obj)
}

async fn run_with_checks<F>(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    checks: &'static [Check],
    body: &Bytes,
    handler: impl FnOnce(Value) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, PlatformError>>,
{
    let no_params = HashMap::new();
    let parsed = parse_body(body);
    if let Some(refused) = first_refusal(
        checks,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    match handler(parsed).await {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /security-event/attack-campaigns`.
pub(crate) async fn post_attack_campaigns(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &READER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let clickhouse = state_ref.store.clickhouse_client().ok_or_else(|| {
                PlatformError::Internal(
                    "The project's security events are not reachable.".to_string(),
                )
            })?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let is_by_network = body.get("groupBy").and_then(Value::as_str) == Some("network");
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let limit = if is_by_network {
                SECURITY_ATTACK_NETWORK_ADDRESSES_MAX
            } else {
                SECURITY_ATTACK_CAMPAIGNS_MAX
            };

            let campaigns = find_attack_campaigns(
                clickhouse,
                project_id,
                start_time,
                end_time,
                limit,
                is_by_network.then_some(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX),
                &filter,
            )
            .await?;
            let service = pg_service(pool, state_ref);
            let blocks =
                read_active_blocks_for_caller(state_ref, &service, headers_ref, project_id, now)
                    .await;

            if is_by_network {
                let truncated_addresses = campaigns.len() > SECURITY_ATTACK_NETWORK_ADDRESSES_MAX;
                let kept_campaigns =
                    &campaigns[..campaigns.len().min(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX)];
                let grouped = group_attack_campaigns_by_network(kept_campaigns);
                let is_truncated =
                    truncated_addresses || grouped.len() > SECURITY_ATTACK_NETWORKS_MAX;
                let networks: Vec<Value> = grouped
                    .into_iter()
                    .take(SECURITY_ATTACK_NETWORKS_MAX)
                    .map(|mut network| {
                        if !network.network.is_empty() {
                            network.block =
                                find_campaign_row_block(&network.network, None, &blocks);
                        }
                        network.to_json()
                    })
                    .collect();
                return Ok(json!({
                    "networks": networks,
                    "startTime": iso(start_time),
                    "endTime": iso(end_time),
                    "isTruncated": is_truncated,
                }));
            }

            let is_truncated = campaigns.len() > SECURITY_ATTACK_CAMPAIGNS_MAX;
            let listed: Vec<Value> = campaigns
                .into_iter()
                .take(SECURITY_ATTACK_CAMPAIGNS_MAX)
                .map(|mut campaign| {
                    if !campaign.source_ip.is_empty() {
                        campaign.block = find_campaign_row_block(
                            &campaign.source_ip,
                            campaign.asn.as_deref(),
                            &blocks,
                        );
                    }
                    campaign.to_json()
                })
                .collect();

            Ok(json!({
                "campaigns": listed,
                "startTime": iso(start_time),
                "endTime": iso(end_time),
                "isTruncated": is_truncated,
            }))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/block-check`.
pub(crate) async fn post_block_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let values = read_values_required(&body)?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let check = check_addresses(&deps, project_id, &values, props, Utc::now())
                .await
                .map_err(PlatformError::Internal)?;
            Ok(addresses_check_to_json(&check))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/block`.
pub(crate) async fn post_block(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let values = read_values_required(&body)?;
            let action = if body.get("action").and_then(Value::as_str) == Some("Challenge") {
                Action::Challenge
            } else {
                Action::Block
            };
            let duration = read_campaign_duration(body.get("duration"))?;
            let reason = read_campaign_reason(body.get("reason"))?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let outcome = block_addresses(
                &deps,
                project_id,
                &values,
                action,
                duration,
                reason.as_deref(),
                props,
                Utc::now(),
            )
            .await?;
            Ok(addresses_check_to_json(&outcome))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/network-check`.
pub(crate) async fn post_network_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let value = read_network_required(&body)?;
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let check = check_network(
                &deps, project_id, &value, props, start_time, end_time, &filter, now,
            )
            .await?;
            Ok(check.to_json())
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/network-challenge`.
pub(crate) async fn post_network_challenge(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let value = read_network_required(&body)?;
            let duration = read_campaign_duration(body.get("duration"))?;
            let reason = read_campaign_reason(body.get("reason"))?;
            let acknowledges_unchecked =
                body.get("acknowledgesUnchecked").and_then(Value::as_bool) == Some(true);
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let (check, block) = challenge_network(
                &deps,
                project_id,
                &value,
                duration,
                reason.as_deref(),
                acknowledges_unchecked,
                props,
                start_time,
                end_time,
                &filter,
                now,
            )
            .await?;
            let block_value = text_of(&block, "value")
                .filter(|v| !v.is_empty())
                .unwrap_or(&check.value);
            let block_id = block.get("_id").and_then(Value::as_str).unwrap_or("");
            let expires_at = block
                .get("expiresAt")
                .filter(|v| !js::is_falsy(Some(v)))
                .and_then(date_of)
                .map(iso);
            Ok(json!({
                "value": block_value,
                "blockId": block_id,
                "expiresAt": expires_at,
                "holders": check.holders,
            }))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/of-case-address`.
pub(crate) async fn post_of_case_address(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let case_id = body
                .get("securityCaseId")
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| bad_data("Name the case to read the campaign of."))?;
            let address = body
                .get("address")
                .and_then(Value::as_str)
                .map(|s| js::slice(s, 100))
                .unwrap_or("");
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let campaign = find_campaign_of_case_address(
                &deps,
                project_id,
                case_id,
                address,
                props,
                &filter,
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                CampaignLookupError::NotFound(msg) => not_found(msg),
                CampaignLookupError::BadData(msg) => bad_data(msg),
                CampaignLookupError::Internal(msg) => PlatformError::Internal(msg),
            })?;

            let mut obj = Map::new();
            obj.insert("address".to_string(), json!(campaign.address));
            obj.insert("userAgents".to_string(), json!(campaign.user_agents));
            obj.insert(
                "addresses".to_string(),
                Value::Array(
                    campaign
                        .addresses
                        .iter()
                        .map(CampaignAddressCheck::to_json)
                        .collect(),
                ),
            );
            obj.insert("isTruncated".to_string(), json!(campaign.is_truncated));
            if let Some(reason) = campaign.signed_in_unknown_reason {
                obj.insert("signedInUnknownReason".to_string(), json!(reason));
            }
            obj.insert("windowInDays".to_string(), json!(campaign.window_in_days));
            Ok(Value::Object(obj))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    #[test]
    fn campaign_window_defaults_clamps_and_rejects_inverted() {
        let now = dt("2026-10-20T12:00:00Z");
        let (start, end) = read_campaign_window(&json!({}), now).unwrap_or((now, now));
        assert_eq!(end, now);
        assert_eq!(start, now - Duration::days(7));

        // Start older than 31 days is clamped to 31 days before end.
        let (clamped_start, clamped_end) = read_campaign_window(
            &json!({
                "startTime": "2026-08-01T00:00:00Z",
                "endTime": "2026-10-20T00:00:00Z",
            }),
            now,
        )
        .unwrap_or((now, now));
        assert_eq!(clamped_end, dt("2026-10-20T00:00:00Z"));
        assert_eq!(clamped_start, clamped_end - Duration::days(31));

        // Inverted window is refused.
        assert!(read_campaign_window(
            &json!({
                "startTime": "2026-10-20T10:00:00Z",
                "endTime": "2026-10-19T10:00:00Z",
            }),
            now,
        )
        .is_err());
    }

    #[test]
    fn campaign_duration_allows_expiring_only() {
        assert_eq!(
            read_campaign_duration(None).ok(),
            Some(BlockDuration::OneDay)
        );
        assert_eq!(
            read_campaign_duration(Some(&json!("OneHour"))).ok(),
            Some(BlockDuration::OneHour)
        );
        assert_eq!(
            read_campaign_duration(Some(&json!("ThirtyDays"))).ok(),
            Some(BlockDuration::ThirtyDays)
        );
        assert!(read_campaign_duration(Some(&json!("UntilLifted"))).is_err());
    }

    #[test]
    fn group_by_network_merges_asns_and_ranges_and_orders_worst_first() {
        let campaigns = vec![
            AttackCampaign {
                source_ip: "203.0.113.10".to_string(),
                asn: Some("AS14061".to_string()),
                asn_name: Some("DIGITALOCEAN-ASN".to_string()),
                request_count: 10,
                rejected_count: 10,
                worst_outcome: "Rejected".to_string(),
                attack_kinds: vec!["sql-injection".to_string()],
                target_count: 3,
                first_seen: "2026-10-20T09:00:00.000Z".to_string(),
                last_seen: "2026-10-20T10:00:00.000Z".to_string(),
                ..AttackCampaign::default()
            },
            AttackCampaign {
                source_ip: "203.0.113.11".to_string(),
                asn: Some("AS14061".to_string()),
                asn_name: Some("DIGITALOCEAN-ASN".to_string()),
                request_count: 5,
                reached_database_count: 1,
                worst_outcome: "Reached Database".to_string(),
                attack_kinds: vec!["path-traversal".to_string()],
                target_count: 7,
                first_seen: "2026-10-20T08:00:00.000Z".to_string(),
                last_seen: "2026-10-20T11:00:00.000Z".to_string(),
                ..AttackCampaign::default()
            },
            AttackCampaign {
                source_ip: "198.51.100.5".to_string(),
                request_count: 50,
                rejected_count: 50,
                worst_outcome: "Rejected".to_string(),
                first_seen: "2026-10-20T10:00:00.000Z".to_string(),
                last_seen: "2026-10-20T10:30:00.000Z".to_string(),
                ..AttackCampaign::default()
            },
            AttackCampaign {
                source_ip: String::new(),
                request_count: 100,
                rejected_count: 100,
                worst_outcome: "Rejected".to_string(),
                hidden_address_count: Some(100),
                ..AttackCampaign::default()
            },
        ];

        let networks = group_attack_campaigns_by_network(&campaigns);
        assert_eq!(networks.len(), 3);
        // Reached Database ASN sorts first.
        assert_eq!(networks[0].network, "AS14061");
        assert_eq!(networks[0].kind, "Asn");
        assert_eq!(networks[0].asn_name.as_deref(), Some("DIGITALOCEAN-ASN"));
        assert_eq!(networks[0].address_count, 2);
        assert_eq!(networks[0].request_count, 15);
        assert_eq!(networks[0].target_count, 7);
        assert_eq!(networks[0].ranges.len(), 1);
        assert_eq!(networks[0].ranges[0].range, "203.0.113.0/24");
        assert_eq!(networks[0].first_seen, "2026-10-20T08:00:00.000Z");
        assert_eq!(networks[0].last_seen, "2026-10-20T11:00:00.000Z");

        // Hidden-address row has 100 requests vs 50 for 198.51.100.0/24 (both Rejected).
        assert_eq!(networks[1].network, "");
        assert_eq!(networks[1].hidden_address_count, Some(100));
        assert_eq!(networks[2].network, "198.51.100.0/24");
        assert_eq!(networks[2].kind, "Range");
    }

    #[test]
    fn find_campaign_row_block_matches_range_and_asn_fallback() {
        let blocks = vec![
            ActiveBlockRow {
                value: "203.0.113.0/24".to_string(),
                action: "Block".to_string(),
                reach: Some("Edge".to_string()),
                expires_at: None,
            },
            ActiveBlockRow {
                value: "AS14061".to_string(),
                action: "Challenge".to_string(),
                reach: Some("Edge".to_string()),
                expires_at: Some("2026-10-21T00:00:00.000Z".to_string()),
            },
        ];
        let by_range = find_campaign_row_block("203.0.113.42", Some("AS14061"), &blocks);
        assert_eq!(
            by_range.as_ref().map(|b| (b.value.as_str(), b.action)),
            Some(("203.0.113.0/24", "Block"))
        );
        let by_asn = find_campaign_row_block("198.51.100.9", Some("AS14061"), &blocks);
        assert_eq!(
            by_asn.as_ref().map(|b| (b.value.as_str(), b.action)),
            Some(("AS14061", "Challenge"))
        );
    }
}
