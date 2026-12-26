//! Containing a campaign from a case (Node's
//! `Server/Utils/SecurityEvent/SecurityCampaignContainment.ts` and
//! `SecurityEventService.findCampaignOfAddress`, #10354):
//!
//! - Finds the other addresses whose web attacks (`classUid = 4002`) in the last 7 days carried
//!   one of the case address's user agents to one of its targets.
//! - Folds spellings of one address together, keeps public addresses only, excludes the case's
//!   own address, sorts by `requestCount DESC, address ASC`, and checks each against active
//!   blocks, protected/own addresses (masked to the caller's permissions), and signed-in users in
//!   the last 30 days.

use crate::security_automatic_response::signed_in::{
    address_spellings, read_clickhouse_time, SignedInCheck, SignedInManyCheck, SignedInReader,
    SignedInSource, SignedInUser,
};
use crate::security_data_hooks::network_address_block::parse as parse_address_block;
use crate::security_data_hooks::security_block::{find_covering_block_row, may_go_past_limits};
use crate::security_data_hooks::security_block_rules::{
    check_failed_message, checked_value, read_indicator, read_value, IndicatorType, Reach,
    NOT_AN_ADDRESS_MESSAGE,
};
use crate::security_event_scope::push_event_filter;
use crate::security_protected_addresses::{
    describe_protection, AddressProtection, ProtectedAddresses,
};
use crate::security_signals::entities::{read_security_entities, ENTITY_IP_ADDRESS};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_model_hooks::js;
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The most addresses one Block Addresses takes (`SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES`).
pub const SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES: usize = 100;

/// The most addresses Block the Whole Campaign takes from a case
/// (`SECURITY_CAMPAIGN_OF_ADDRESS_MAX`).
pub const SECURITY_CAMPAIGN_OF_ADDRESS_MAX: usize = 50;

/// How far back a case address's campaign is read, in days (`SECURITY_CAMPAIGN_OF_ADDRESS_DAYS`).
pub const SECURITY_CAMPAIGN_OF_ADDRESS_DAYS: i64 = 7;

/// The most user agents matched (`SECURITY_CAMPAIGN_OF_ADDRESS_USER_AGENTS`).
const SECURITY_CAMPAIGN_OF_ADDRESS_USER_AGENTS: i64 = 20;

/// The most targets matched (`SECURITY_CAMPAIGN_OF_ADDRESS_TARGETS`).
const SECURITY_CAMPAIGN_OF_ADDRESS_TARGETS: i64 = 200;

/// OCSF HTTP Activity (`HTTP_ACTIVITY_CLASS_UID`).
const HTTP_ACTIVITY_CLASS_UID: i64 = 4002;

/// Event attribute carrying the HTTP user agent (`SECURITY_REQUEST_ATTRIBUTES.userAgent`).
const USER_AGENT_ATTRIBUTE: &str = "user_agent.original";

/// Signed-in user lookback window in days (`SECURITY_REPEAT_OFFENDER_WINDOW_IN_MS`).
const SIGNED_IN_LOOKBACK_DAYS: i64 = 30;

/// Where one address stands for Block Addresses / Block the Whole Campaign
/// (`SecurityCampaignAddressStanding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CampaignAddressStanding {
    /// Nothing in its way: it will be blocked.
    Blockable,
    /// Blocked by this action.
    Blocked,
    /// A block already covers it: the address itself, or a range around it.
    AlreadyBlocked,
    /// One of the project's own, or on its protected list.
    Protected,
    /// A signed-in user used it in the last 30 days.
    SignedIn,
    /// OneUptime could not tell whether it is protected: never blocked unchecked.
    CannotTell,
    /// Not a value a block takes, or refused for another reason.
    Refused,
}

impl CampaignAddressStanding {
    /// Wire string matching Node's `SecurityCampaignAddressStanding`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blockable => "Blockable",
            Self::Blocked => "Blocked",
            Self::AlreadyBlocked => "AlreadyBlocked",
            Self::Protected => "Protected",
            Self::SignedIn => "SignedIn",
            Self::CannotTell => "CannotTell",
            Self::Refused => "Refused",
        }
    }
}

/// A signed-in user on a campaign check (`SecurityCampaignSignedInUser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignSignedInUser {
    /// User name or id.
    pub name: String,
    /// `"Requests"` or `"IdentityProvider"`.
    pub source: &'static str,
    /// ISO timestamp, when known.
    pub last_seen_at: Option<String>,
}

impl CampaignSignedInUser {
    fn from_signed_in(user: &SignedInUser) -> Self {
        Self {
            name: user.name.clone(),
            source: match user.source {
                SignedInSource::Requests => "Requests",
                SignedInSource::IdentityProvider => "IdentityProvider",
            },
            last_seen_at: user
                .last_seen_at
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        }
    }

    /// Serializes to Node's wire shape.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "source": self.source,
            "lastSeenAt": self.last_seen_at,
        })
    }
}

/// What a block of one campaign address would meet (`SecurityCampaignAddressCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignAddressCheck {
    /// As asked.
    pub typed: String,
    /// As blocks write it, when it is one.
    pub value: Option<String>,
    /// Standing.
    pub standing: CampaignAddressStanding,
    /// The block that covers it (`AlreadyBlocked`).
    pub covered_by: Option<String>,
    /// What protects it, masked for the caller (`Protected`).
    pub protection: Option<AddressProtection>,
    /// Who used it lately (`SignedIn`).
    pub users: Option<Vec<CampaignSignedInUser>>,
    /// Why, in English (`Refused`, `CannotTell`, `Protected`, `SignedIn`).
    pub problem: Option<String>,
    /// For campaign siblings: request count.
    pub request_count: Option<u64>,
    /// For campaign siblings: shared target count.
    pub shared_target_count: Option<u64>,
}

impl CampaignAddressCheck {
    /// Serializes to Node's wire shape (omitting absent optional fields, matching Node).
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("typed".to_string(), json!(self.typed));
        obj.insert("value".to_string(), json!(self.value));
        obj.insert("standing".to_string(), json!(self.standing.as_str()));
        if let Some(covered_by) = &self.covered_by {
            obj.insert("coveredBy".to_string(), json!(covered_by));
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
        if let Some(problem) = &self.problem {
            obj.insert("problem".to_string(), json!(problem));
        }
        if let Some(count) = self.request_count {
            obj.insert("requestCount".to_string(), json!(count));
        }
        if let Some(shared) = self.shared_target_count {
            obj.insert("sharedTargetCount".to_string(), json!(shared));
        }
        Value::Object(obj)
    }
}

/// Checked batch of campaign addresses (`SecurityCampaignAddressesCheck`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CampaignAddressesCheck {
    /// Checked addresses, in order.
    pub addresses: Vec<CampaignAddressCheck>,
    /// Why signed-in users could not be checked, if unknown.
    pub signed_in_unknown_reason: Option<String>,
}

/// One other address of an address's campaign (`SecurityCampaignOfAddressRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignOfAddressRow {
    /// As events hold it.
    pub address: String,
    /// Matching request count.
    pub request_count: u64,
    /// Shared distinct target count.
    pub shared_target_count: u64,
    /// ISO last seen timestamp.
    pub last_seen: String,
}

/// Campaign read from ClickHouse (`SecurityCampaignOfAddressRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CampaignOfAddressRead {
    /// User agents sent by the case's address.
    pub user_agents: Vec<String>,
    /// Target count sent by the case's address.
    pub target_count: usize,
    /// Other addresses matching those user agents & targets.
    pub addresses: Vec<CampaignOfAddressRow>,
}

/// Campaign of a case's address (`SecurityCampaignOfCaseAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignOfCaseAddress {
    /// Case address as blocks write it.
    pub address: String,
    /// Shared user agents.
    pub user_agents: Vec<String>,
    /// Other addresses checked, most requests first.
    pub addresses: Vec<CampaignAddressCheck>,
    /// More addresses matched than the limit.
    pub is_truncated: bool,
    /// Why signed-in users could not be checked, if unknown.
    pub signed_in_unknown_reason: Option<String>,
    /// Lookback window in days.
    pub window_in_days: i64,
}

/// The values asked for, each once by how blocks write it, in the order asked, at most `max`
/// (`readCampaignValues`).
pub fn read_campaign_values(values: Option<&Value>, max: usize) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<String> = Vec::new();
    for value in values
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let raw = value.as_str().map(js::trim).unwrap_or("");
        let text = js::slice(raw, 100);
        if text.is_empty() {
            continue;
        }
        let key = read_value(text).map_or_else(|| text.to_string(), |read| read.value);
        if !seen.insert(key) {
            continue;
        }
        kept.push(text.to_string());
        if kept.len() >= max {
            break;
        }
    }
    kept
}

/// Folds raw ClickHouse campaign rows: canonicalizes via `read_value`, keeps public addresses
/// other than `address`, adds request counts across spellings, keeps max shared targets & latest
/// `last_seen`, and sorts by `request_count DESC, address ASC` (`foldCampaignRows`).
pub fn fold_campaign_rows(
    address: &str,
    rows: &[CampaignOfAddressRow],
) -> Vec<CampaignOfAddressRow> {
    let mut by_address: BTreeMap<String, CampaignOfAddressRow> = BTreeMap::new();
    for row in rows {
        let Some(value) = read_value(&row.address).map(|read| read.value) else {
            continue;
        };
        if value == address
            || parse_address_block(&value).is_none()
            || get_security_address_scope(&value) != Some(SecurityAddressScope::Public)
        {
            continue;
        }
        match by_address.get_mut(&value) {
            Some(known) => {
                known.request_count = known.request_count.saturating_add(row.request_count);
                known.shared_target_count = known.shared_target_count.max(row.shared_target_count);
                if row.last_seen > known.last_seen {
                    known.last_seen = row.last_seen.clone();
                }
            }
            None => {
                by_address.insert(
                    value.clone(),
                    CampaignOfAddressRow {
                        address: value,
                        request_count: row.request_count,
                        shared_target_count: row.shared_target_count,
                        last_seen: row.last_seen.clone(),
                    },
                );
            }
        }
    }
    let mut folded: Vec<CampaignOfAddressRow> = by_address.into_values().collect();
    folded.sort_by(|a, b| {
        b.request_count
            .cmp(&a.request_count)
            .then_with(|| a.address.cmp(&b.address))
    });
    folded
}

fn read_string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn read_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn push_campaign_window(
    stmt: &mut Statement,
    project_id: Uuid,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
) {
    stmt.push_sql(" WHERE projectId = ");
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
}

fn push_user_agent_expr(stmt: &mut Statement) {
    stmt.push_sql("attributes[");
    stmt.push_text_param(USER_AGENT_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("]");
}

/// Finds the other addresses whose web attacks share `spellings`'s user agents and targets
/// (`SecurityEventService.findCampaignOfAddress`).
///
/// # Errors
///
/// ClickHouse query error.
pub async fn find_campaign_of_address(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    spellings: &[String],
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    limit: usize,
    service_filter: &TelemetryServiceFilter,
) -> Result<CampaignOfAddressRead, String> {
    let mut unique_spellings: Vec<String> = Vec::new();
    for s in spellings {
        let trimmed = s.trim();
        if !trimmed.is_empty() && !unique_spellings.iter().any(|existing| existing == trimmed) {
            unique_spellings.push(trimmed.to_string());
        }
    }
    if unique_spellings.is_empty() {
        return Ok(CampaignOfAddressRead::default());
    }

    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let mut own = Statement::from_sql("SELECT groupUniqArrayIf(");
    own.push_param(
        ChParamType::Int64,
        SECURITY_CAMPAIGN_OF_ADDRESS_USER_AGENTS.to_string(),
    );
    own.push_sql(")(");
    push_user_agent_expr(&mut own);
    own.push_sql(", ");
    push_user_agent_expr(&mut own);
    own.push_sql(" != '') AS userAgents, groupUniqArrayIf(");
    own.push_param(
        ChParamType::Int64,
        SECURITY_CAMPAIGN_OF_ADDRESS_TARGETS.to_string(),
    );
    own.push_sql(")(substring(targetResource, 1, 300), targetResource != '') AS targets FROM ");
    own.push_identifier(clickhouse.database());
    own.push_sql(".SecurityEventItemV1");
    push_campaign_window(&mut own, project_id, start_time, end_time);
    own.push_sql(" AND principalIp IN ");
    own.push_text_in_list(&unique_spellings, true);
    push_event_filter(&mut own, service_filter);

    let own_rows = clickhouse
        .query_readonly_statement_json_values(&own, &settings)
        .await
        .map_err(|error| format!("Campaign lookup failed: {error}"))?;
    let user_agents = read_string_array(own_rows.first().and_then(|row| row.get("userAgents")));
    let targets = read_string_array(own_rows.first().and_then(|row| row.get("targets")));

    if user_agents.is_empty() || targets.is_empty() {
        return Ok(CampaignOfAddressRead {
            user_agents,
            target_count: targets.len(),
            addresses: Vec::new(),
        });
    }

    let mut others = Statement::from_sql(
        "SELECT principalIp AS sourceIp, count() AS requestCount, uniq(targetResource) AS sharedTargetCount, max(time) AS lastSeen FROM ",
    );
    others.push_identifier(clickhouse.database());
    others.push_sql(".SecurityEventItemV1");
    push_campaign_window(&mut others, project_id, start_time, end_time);
    others.push_sql(" AND principalIp != '' AND principalIp NOT IN ");
    others.push_text_in_list(&unique_spellings, true);
    others.push_sql(" AND ");
    push_user_agent_expr(&mut others);
    others.push_sql(" IN ");
    others.push_text_in_list(&user_agents, true);
    others.push_sql(" AND substring(targetResource, 1, 300) IN ");
    others.push_text_in_list(&targets, true);
    push_event_filter(&mut others, service_filter);
    others.push_sql(" GROUP BY sourceIp ORDER BY requestCount DESC, sourceIp ASC LIMIT ");
    others.push_param(ChParamType::Int64, (limit.max(1) + 1).to_string());

    let other_rows = clickhouse
        .query_readonly_statement_json_values(&others, &settings)
        .await
        .map_err(|error| format!("Campaign lookup failed: {error}"))?;

    let addresses = other_rows
        .iter()
        .map(|row| CampaignOfAddressRow {
            address: row
                .get("sourceIp")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            request_count: read_u64(row.get("requestCount")),
            shared_target_count: read_u64(row.get("sharedTargetCount")),
            last_seen: read_clickhouse_time(row.get("lastSeen"))
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default(),
        })
        .collect();

    Ok(CampaignOfAddressRead {
        user_agents,
        target_count: targets.len(),
        addresses,
    })
}

/// Dependencies for checking campaign addresses against PG, ClickHouse, and protected sources.
pub struct CampaignCheckDeps<'a> {
    /// PostgreSQL pool (scrub rules).
    pub pool: &'a PgPool,
    /// Hooked PG service (`SecurityBlock` & `SecurityCase` reads).
    pub service: &'a PgService,
    /// ClickHouse client (campaign events & signed-in checks).
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Protected-address lookup.
    pub protected: &'a ProtectedAddresses,
    /// Encryption secret for hashed-address scrub checks.
    pub encryption_secret: &'a str,
}

impl std::fmt::Debug for CampaignCheckDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CampaignCheckDeps")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

const NO_EVENT_STORAGE_MESSAGE: &str = "Security event storage is not reachable from this server.";

impl CampaignCheckDeps<'_> {
    /// Which of the addresses a signed-in user used in the last 30 days, as far as OneUptime can
    /// tell.
    pub(crate) async fn signed_in_users(
        &self,
        project_id: Uuid,
        addresses: &[String],
        now: DateTime<Utc>,
    ) -> SignedInManyCheck {
        let Some(clickhouse) = self.clickhouse else {
            return SignedInManyCheck::unknown(NO_EVENT_STORAGE_MESSAGE.to_string());
        };
        let proxies = self.protected.trusted_proxies(project_id).await;
        let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
        let addresses: Vec<(String, DateTime<Utc>)> = addresses
            .iter()
            .map(|address| (address.clone(), since))
            .collect();
        let reader = SignedInReader {
            pool: self.pool,
            clickhouse,
            encryption_secret: self.encryption_secret,
            proxies: &proxies,
        };
        reader.check_many(project_id, &addresses, now).await
    }

    /// Whether a signed-in user used an address of the network in the last 30 days.
    pub(crate) async fn signed_in_users_of_network(
        &self,
        project_id: Uuid,
        network: &str,
        now: DateTime<Utc>,
    ) -> SignedInCheck {
        let Some(clickhouse) = self.clickhouse else {
            return SignedInCheck::CannotTell(NO_EVENT_STORAGE_MESSAGE.to_string());
        };
        let proxies = self.protected.trusted_proxies(project_id).await;
        let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
        let reader = SignedInReader {
            pool: self.pool,
            clickhouse,
            encryption_secret: self.encryption_secret,
            proxies: &proxies,
        };
        reader.check(project_id, network, now, since).await
    }
}

/// Checks each address against active blocks, protected/own addresses, and 30-day signed-in
/// users (`SecurityCampaignContainment.checkAddresses`).
///
/// # Errors
///
/// Database error reading covering blocks.
pub async fn check_addresses(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    values: &[String],
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<CampaignAddressesCheck, String> {
    let values = &values[..values.len().min(SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES)];
    let signed_in = deps.signed_in_users(project_id, values, now).await;

    let project_str = project_id.to_string();
    let may_past_limits = may_go_past_limits(props, &project_str);
    let mut addresses = Vec::with_capacity(values.len());

    for typed in values {
        let check = check_one_address(
            deps,
            project_id,
            &project_str,
            typed,
            may_past_limits,
            &signed_in,
            props,
            now,
        )
        .await?;
        addresses.push(check);
    }

    Ok(CampaignAddressesCheck {
        addresses,
        signed_in_unknown_reason: signed_in.unknown_reason,
    })
}

#[allow(clippy::too_many_arguments)]
async fn check_one_address(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    project_str: &str,
    typed: &str,
    may_past_limits: bool,
    signed_in: &SignedInManyCheck,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<CampaignAddressCheck, String> {
    let read = read_indicator(js::trim(typed));
    let Some(read) = read.filter(|r| r.indicator_type == IndicatorType::IpAddress) else {
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: read_indicator(js::trim(typed)).map(|r| r.value),
            standing: CampaignAddressStanding::Refused,
            covered_by: None,
            protection: None,
            users: None,
            problem: Some(NOT_AN_ADDRESS_MESSAGE.to_string()),
            request_count: None,
            shared_target_count: None,
        });
    };

    if let Err(problem) = checked_value(Some(&read.value), may_past_limits) {
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::Refused,
            covered_by: None,
            protection: None,
            users: None,
            problem: Some(problem),
            request_count: None,
            shared_target_count: None,
        });
    }

    let covered = find_covering_block_row(deps.service, project_str, &read, Reach::Edge, now)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(row) = covered {
        let by = row
            .get("value")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(&read.value)
            .to_string();
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::AlreadyBlocked,
            covered_by: Some(by),
            protection: None,
            users: None,
            problem: None,
            request_count: None,
            shared_target_count: None,
        });
    }

    let protection_check = match read.block.as_ref() {
        Some(block) => deps.protected.find_protection(project_id, block).await,
        None => {
            deps.protected
                .find_indicator_protection(project_id, &read)
                .await
        }
    };

    if let Some(found) = protection_check.protection {
        let seen = found.as_seen_by(deps.service, props).await;
        let problem = describe_protection(&read.value, &seen);
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::Protected,
            covered_by: None,
            protection: Some(seen),
            users: None,
            problem: Some(problem),
            request_count: None,
            shared_target_count: None,
        });
    }

    if !protection_check.unread_sources.is_empty() {
        let problem = check_failed_message(&read.value);
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::CannotTell,
            covered_by: None,
            protection: None,
            users: None,
            problem: Some(problem),
            request_count: None,
            shared_target_count: None,
        });
    }

    if let Some(users) = signed_in.users.get(&read.value).filter(|u| !u.is_empty()) {
        let first_name = &users[0].name;
        let problem = format!(
            "{first_name} signed in from {} in the last 30 days, so OneUptime left it out.",
            read.value
        );
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::SignedIn,
            covered_by: None,
            protection: None,
            users: Some(
                users
                    .iter()
                    .map(CampaignSignedInUser::from_signed_in)
                    .collect(),
            ),
            problem: Some(problem),
            request_count: None,
            shared_target_count: None,
        });
    }

    if let Some(reason) = signed_in.unsure.get(&read.value) {
        return Ok(CampaignAddressCheck {
            typed: typed.to_string(),
            value: Some(read.value),
            standing: CampaignAddressStanding::CannotTell,
            covered_by: None,
            protection: None,
            users: None,
            problem: Some(reason.clone()),
            request_count: None,
            shared_target_count: None,
        });
    }

    Ok(CampaignAddressCheck {
        typed: typed.to_string(),
        value: Some(read.value),
        standing: CampaignAddressStanding::Blockable,
        covered_by: None,
        protection: None,
        users: None,
        problem: None,
        request_count: None,
        shared_target_count: None,
    })
}

/// Errors returned by [`find_campaign_of_case_address`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CampaignLookupError {
    /// Case not found or unreadable by caller (`NotFoundException`).
    NotFound(String),
    /// Invalid request (`BadDataException`).
    BadData(String),
    /// Underlying database / ClickHouse error.
    Internal(String),
}

/// Finds the campaign of one of a case's public addresses
/// (`SecurityCampaignContainment.findCampaignOfCaseAddress`).
///
/// # Errors
///
/// Returns `NotFound` when the case is missing/unreadable, `BadData` when `address` is not one of
/// the case's public IP addresses, or `Internal` on database/ClickHouse errors.
pub async fn find_campaign_of_case_address(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    security_case_id: Uuid,
    address: &str,
    props: &InteractionProps,
    service_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Result<CampaignOfCaseAddress, CampaignLookupError> {
    let case_table = find_table("SecurityCase")
        .ok_or_else(|| CampaignLookupError::Internal("Unknown table: SecurityCase".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(security_case_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("entities".to_string(), Value::Bool(true));

    let found_case = deps
        .service
        .find_by(case_table, query, Some(&select), None, 0, 1, props, false)
        .await
        .map_err(|error| CampaignLookupError::Internal(error.to_string()))?;
    let Some(case_row) = found_case.rows.into_iter().next() else {
        return Err(CampaignLookupError::NotFound(
            "Security case not found.".to_string(),
        ));
    };

    let canonical = canonical_address(address);
    let entities = read_security_entities(case_row.get("entities"));
    let is_the_cases = canonical.as_deref().is_some_and(|addr| {
        entities.iter().any(|entity| {
            entity.entity_type == ENTITY_IP_ADDRESS
                && canonical_address(&entity.value).as_deref() == Some(addr)
        })
    });
    let Some(canonical) = canonical.filter(|addr| {
        is_the_cases && get_security_address_scope(addr) == Some(SecurityAddressScope::Public)
    }) else {
        return Err(CampaignLookupError::BadData(
            "Name one of the case's public addresses to read its campaign.".to_string(),
        ));
    };
    let case_address = read_value(&canonical).map_or(canonical, |read| read.value);

    let clickhouse = deps.clickhouse.ok_or_else(|| {
        CampaignLookupError::Internal(
            "Security event storage is not reachable from this server.".to_string(),
        )
    })?;
    let start_time = now - Duration::days(SECURITY_CAMPAIGN_OF_ADDRESS_DAYS);
    let read = find_campaign_of_address(
        clickhouse,
        project_id,
        &address_spellings(&case_address),
        start_time,
        now,
        SECURITY_CAMPAIGN_OF_ADDRESS_MAX,
        service_filter,
    )
    .await
    .map_err(CampaignLookupError::Internal)?;

    let rows = fold_campaign_rows(&case_address, &read.addresses);
    let is_truncated = rows.len() > SECURITY_CAMPAIGN_OF_ADDRESS_MAX;
    let kept = &rows[..rows.len().min(SECURITY_CAMPAIGN_OF_ADDRESS_MAX)];
    let kept_values: Vec<String> = kept.iter().map(|r| r.address.clone()).collect();
    let checked = check_addresses(deps, project_id, &kept_values, props, now)
        .await
        .map_err(CampaignLookupError::Internal)?;

    let addresses = kept
        .iter()
        .zip(checked.addresses)
        .map(|(row, mut check)| {
            check.request_count = Some(row.request_count);
            check.shared_target_count = Some(row.shared_target_count);
            check
        })
        .collect();

    Ok(CampaignOfCaseAddress {
        address: case_address,
        user_agents: read.user_agents,
        addresses,
        is_truncated,
        signed_in_unknown_reason: checked.signed_in_unknown_reason,
        window_in_days: SECURITY_CAMPAIGN_OF_ADDRESS_DAYS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_campaign_values_dedupes_by_canonical_block_value_and_caps_at_max() {
        let values = json!([
            " 35.205.11.140 ",
            "::ffff:35.205.11.140",
            "198.51.100.23",
            "",
            42,
            "2001:0DB8::1",
            "2001:db8::1",
        ]);
        assert_eq!(
            read_campaign_values(Some(&values), 50),
            vec!["35.205.11.140", "198.51.100.23", "2001:0DB8::1"]
        );
        assert_eq!(read_campaign_values(Some(&values), 2).len(), 2);
    }

    #[test]
    fn fold_campaign_rows_combines_spellings_excludes_case_and_private_and_sorts() {
        let rows = vec![
            CampaignOfAddressRow {
                address: "35.205.11.131".into(), // case's own -> dropped
                request_count: 100,
                shared_target_count: 5,
                last_seen: "2026-10-01T10:00:00.000Z".into(),
            },
            CampaignOfAddressRow {
                address: "10.0.0.1".into(), // private -> dropped
                request_count: 50,
                shared_target_count: 3,
                last_seen: "2026-10-01T10:00:00.000Z".into(),
            },
            CampaignOfAddressRow {
                address: "::ffff:35.205.11.140".into(),
                request_count: 10,
                shared_target_count: 2,
                last_seen: "2026-10-01T10:00:00.000Z".into(),
            },
            CampaignOfAddressRow {
                address: "35.205.11.140".into(),
                request_count: 15,
                shared_target_count: 4,
                last_seen: "2026-10-01T11:00:00.000Z".into(),
            },
            CampaignOfAddressRow {
                address: "198.51.100.23".into(),
                request_count: 25,
                shared_target_count: 3,
                last_seen: "2026-10-01T09:00:00.000Z".into(),
            },
        ];
        let folded = fold_campaign_rows("35.205.11.131", &rows);
        assert_eq!(
            folded,
            vec![
                CampaignOfAddressRow {
                    address: "198.51.100.23".into(),
                    request_count: 25,
                    shared_target_count: 3,
                    last_seen: "2026-10-01T09:00:00.000Z".into(),
                },
                CampaignOfAddressRow {
                    address: "35.205.11.140".into(),
                    request_count: 25,
                    shared_target_count: 4,
                    last_seen: "2026-10-01T11:00:00.000Z".into(),
                },
            ]
        );
    }
}
