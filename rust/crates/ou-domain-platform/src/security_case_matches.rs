//! What a security case's detections matched (Node's
//! `Server/Utils/SecurityCase/Context/SecurityCaseMatches.ts`,
//! `Utils/SecurityCase/CaseClaimedClientAddress.ts`, and
//! `Utils/SecurityCase/ResponsePlan/BlockableAddresses.ts`):
//!
//! - Shared ClickHouse lookup planning and query execution for both root callers
//!   ([`build_case_matches_for_root`]) and caller-scoped API views
//!   ([`crate::security_case_context::matches::build_case_matches`]).
//! - Reads the opening detection and the latest detections of a case (up to 5), using their kept
//!   `matchedEvents` first and falling back to ClickHouse `SecurityEventItemV1` for detections
//!   that kept none.
//! - Computes which addresses the case's requests only claimed (never named as `principalIp`),
//!   which addresses came through a proxy the project does not vouch for, and which public
//!   addresses the case may be blocked from (`BlockableAddresses`).

use crate::security_case_connections::match_rules::{
    get_observable_search_values, SECURITY_CONNECTION_MAX_ENTITIES,
};
use crate::security_case_connections::parse_clickhouse_u64;
use crate::security_case_context::matches::build_case_matches;
use crate::security_data_hooks::network_address_block::{
    parse as parse_address_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_event_scope::push_event_filter;
use crate::security_signals::entities::{
    infer_security_entity_type, security_entity_type_for_field, SecurityEntity, ENTITY_IP_ADDRESS,
};
use crate::security_signals::matched_events::SNAPSHOT_COLUMNS;
use crate::security_signals::SECURITY_DETECTION_TEXT_LIMIT;
use crate::sigma_clickhouse::{compile as compile_sigma, field_expression};
use crate::sigma_correlations::Correlation;
use crate::threat_intel::range_sql::{
    address_family_sql, range_network_sql, RANGE_OBSERVABLE_PARAMETER,
};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, read_claimed_client_address,
    read_unvouched_forwarding, SecurityAddressScope, TrustedProxies, UnvouchedForwarding,
};
use ou_security::sigma::DetectionRuleDefinition;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most detections explained for one case (`SECURITY_CASE_MATCHES_MAX_DETECTIONS`).
pub const SECURITY_CASE_MATCHES_MAX_DETECTIONS: usize = 5;

/// The most events listed for one detection (`SECURITY_CASE_MATCHES_MAX_EVENTS`).
pub const SECURITY_CASE_MATCHES_MAX_EVENTS: usize = 25;

/// Padding either side of a detection's firings when it has no window
/// (`SECURITY_CASE_MATCHES_PADDING_IN_MINUTES`).
pub const SECURITY_CASE_MATCHES_PADDING_IN_MINUTES: i64 = 5;

/// The longest stretch of time one detection's events are read over
/// (`SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS`).
pub const SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS: i64 = 24;

/// First-ever match window for a threat intel feed (`THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES`).
const THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES: i64 = 15;

/// OCSF Detection/Compliance Finding classes excluded from non-finding event lookups
/// (`SECURITY_FINDING_CLASS_UIDS`).
const SECURITY_FINDING_CLASS_UIDS: [i64; 2] = [2004, 2005];

/// Maximum ClickHouse statement size for detection reads (`DETECTION_READ_MAX_BYTES`, 1 MB).
const DETECTION_READ_MAX_BYTES: usize = 1024 * 1024;

/// How a detection's events were found (`SecurityCaseMatchBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityCaseMatchBasis {
    /// The rule's own condition for the detection's group.
    RuleCondition,
    /// A correlation's steps for the detection's group.
    CorrelationSteps,
    /// Events carrying a threat-intel indicator.
    Indicator,
    /// The recorded event of a connected product's alert.
    RecordedEvent,
    /// Events naming what the detection is about.
    NamedEntities,
}

/// One event a case's detection matched, with the fields blockability and proxy trust inspect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchedEvent {
    /// Verified client address on the event, if any.
    pub principal_ip: String,
    /// Event attributes (client address trust, claimed address, forwarded_by, etc.).
    pub attributes: Map<String, Value>,
    /// Event source id (`primaryEntityId`).
    pub source_id: String,
    /// Event uid.
    pub event_uid: String,
    /// Event timestamp as ISO text.
    pub time: String,
}

/// One detection explained on a case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchedDetection {
    /// Detection id.
    pub id: String,
    /// Whether this detection opened the case (earliest `firstSeenAt`).
    pub is_opening: bool,
    /// Value the detection grouped on.
    pub group_value: String,
    /// Its rule's `groupByField`, when backed by a rule.
    pub rule_group_by_field: Option<String>,
    /// Matched events, oldest first.
    pub events: Vec<MatchedEvent>,
}

/// The detections and matched events of a security case (`SecurityCaseMatchesJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaseMatches {
    /// Detections explained (opening first, then latest).
    pub detections: Vec<MatchedDetection>,
    /// Total detection count on the case.
    pub detection_count: i64,
}

/// The detection that opened the case, or the first explained (`getOpeningMatchedDetection`).
pub fn get_opening_matched_detection(matches: &CaseMatches) -> Option<&MatchedDetection> {
    matches
        .detections
        .iter()
        .find(|detection| detection.is_opening)
        .or_else(|| matches.detections.first())
}

/// The entity a detection is about, typed by its rule's `groupByField` or by its shape
/// (`getDetectionEntity`). `None` for a detection grouped on nothing or on several values (`" / "`).
pub fn get_detection_entity(detection: &MatchedDetection) -> Option<SecurityEntity> {
    let value = detection.group_value.trim();
    if value.is_empty() || value.contains(" / ") {
        return None;
    }
    let entity_type = security_entity_type_for_field(detection.rule_group_by_field.as_deref())
        .unwrap_or_else(|| infer_security_entity_type(value));
    Some(SecurityEntity::new(entity_type, value))
}

/// Every address a case's events only claimed — claimed by an event and named as `principalIp` by
/// none — in canonical form (`getCaseClaimedOnlyAddresses`).
pub fn get_case_claimed_only_addresses(matches: Option<&CaseMatches>) -> HashSet<String> {
    let mut claimed: HashSet<String> = HashSet::new();
    let mut named: HashSet<String> = HashSet::new();

    for detection in matches.into_iter().flat_map(|m| m.detections.iter()) {
        for event in &detection.events {
            if let Some(principal) = canonical_address(&event.principal_ip) {
                named.insert(principal);
            }
            if let Some(claim) = read_claimed_client_address(&event.principal_ip, &event.attributes)
            {
                if let Some(address) = canonical_address(&claim.address) {
                    claimed.insert(address);
                }
            }
        }
    }

    for address in named {
        claimed.remove(&address);
    }

    claimed
}

/// Collects the first unvouched forwarding seen for each distinct canonical `principalIp` across
/// `events`, optionally stopping after `limit` entries.
pub(crate) fn collect_unvouched_addresses<'a>(
    events: impl Iterator<Item = (&'a str, &'a Map<String, Value>)>,
    proxies: Option<&TrustedProxies>,
    limit: Option<usize>,
) -> Vec<(String, UnvouchedForwarding)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<(String, UnvouchedForwarding)> = Vec::new();

    for (principal_ip, attributes) in events {
        if limit.is_some_and(|max| out.len() >= max) {
            break;
        }
        let Some(principal) = canonical_address(principal_ip) else {
            continue;
        };
        if seen.contains(&principal) {
            continue;
        }
        if let Some(forwarding) = read_unvouched_forwarding(attributes, proxies) {
            seen.insert(principal.clone());
            out.push((principal, forwarding));
        }
    }

    out
}

/// Every address a case's events name as a client that came through a proxy the project does not
/// vouch for, keyed by canonical address (`getCaseUnvouchedAddresses`).
pub fn get_case_unvouched_addresses(
    matches: Option<&CaseMatches>,
    proxies: Option<&TrustedProxies>,
) -> BTreeMap<String, UnvouchedForwarding> {
    let events = matches
        .into_iter()
        .flat_map(|m| m.detections.iter())
        .flat_map(|d| d.events.iter())
        .map(|event| (event.principal_ip.as_str(), &event.attributes));
    collect_unvouched_addresses(events, proxies, None)
        .into_iter()
        .collect()
}

/// The public addresses a case may be blocked from (`getCaseBlockableAddresses`): the opening
/// detection's entity first, then the case's entities, public only, never one the case's requests
/// only claimed, each canonical and once.
pub fn get_case_blockable_addresses(
    entities: &[SecurityEntity],
    matches: Option<&CaseMatches>,
) -> Vec<String> {
    let claimed_only = get_case_claimed_only_addresses(matches);
    let first = matches
        .and_then(get_opening_matched_detection)
        .and_then(get_detection_entity);
    let mut addresses: Vec<String> = Vec::new();

    for entity in first.iter().chain(entities.iter()) {
        if entity.entity_type != ENTITY_IP_ADDRESS {
            continue;
        }
        let Some(address) = canonical_address(&entity.value) else {
            continue;
        };
        if addresses.contains(&address)
            || claimed_only.contains(&address)
            || get_security_address_scope(&address) != Some(SecurityAddressScope::Public)
        {
            continue;
        }
        addresses.push(address);
    }

    addresses
}

/// Whether `value` is one of the addresses the case may be blocked from
/// (`isCaseBlockableAddress`).
pub fn is_case_blockable_address(
    value: &str,
    entities: &[SecurityEntity],
    matches: Option<&CaseMatches>,
) -> bool {
    let Some(address) = canonical_address(value) else {
        return false;
    };
    get_case_blockable_addresses(entities, matches).contains(&address)
}

/// The time window over which a detection's events are read (`getDetectionMatchWindow`).
pub fn get_detection_match_window(
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    look_back_in_minutes: Option<i64>,
    now: DateTime<Utc>,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let first = first_seen_at?;
    let last = last_seen_at.unwrap_or(first);
    let minute = Duration::minutes(1);
    let padding = Duration::minutes(SECURITY_CASE_MATCHES_PADDING_IN_MINUTES);
    let counts_in_windows = look_back_in_minutes.is_some_and(|m| m > 0);
    let look_back = if counts_in_windows {
        Duration::minutes(look_back_in_minutes.unwrap_or(1)) + minute
    } else {
        padding
    };
    let look_ahead = if counts_in_windows { minute } else { padding };

    let start = first.min(last) - look_back;
    let max_end = start + Duration::hours(SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS);
    let end = (first.max(last) + look_ahead).min(max_end).min(now);
    Some((start, end.max(start)))
}

/// Minimal detection metadata needed to plan a ClickHouse fallback lookup.
pub(crate) struct DetectionLookupInput<'a> {
    pub source: &'a str,
    pub group_value: &'a str,
    pub entities: &'a [SecurityEntity],
    pub event_uid: &'a str,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// Minimal detection-rule metadata needed to plan a ClickHouse rule lookup.
pub(crate) struct RuleLookupInput<'a> {
    pub group_by_field: &'a str,
    pub evaluation_interval_in_minutes: i64,
}

/// Planned ClickHouse query condition and time window for one detection (`MatchLookup`).
pub(crate) struct MatchLookup {
    pub basis: SecurityCaseMatchBasis,
    pub condition: Statement,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub exclude_findings: bool,
}

/// Prefix of a detection group value that was cut short when recorded
/// (`getCutShortDetectionTextStart`).
fn cut_short_detection_text_start(value: &str) -> Option<&str> {
    if value.encode_utf16().count() == SECURITY_DETECTION_TEXT_LIMIT && value.ends_with('…') {
        value.strip_suffix('…')
    } else {
        None
    }
}

fn split_group_values(group_value: &str) -> Vec<String> {
    group_value
        .split(" / ")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect()
}

fn observables_condition(values: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("hasAny(observables, ");
    stmt.push_text_array_param(
        &get_observable_search_values(values, SECURITY_CONNECTION_MAX_ENTITIES),
        ParamOptions::read_by_index(),
    );
    stmt.push_sql(")");
    stmt
}

fn array_holds_address_in_range_sql(column: &str, block: &NetworkAddressBlock) -> Statement {
    let network = block
        .text
        .split_once('/')
        .map_or(block.text.as_str(), |(addr, _)| addr);
    let family = match block.family {
        AddressFamily::V4 => 4,
        AddressFamily::V6 => 6,
    };
    let mut stmt = Statement::from_sql(format!(
        "arrayExists({RANGE_OBSERVABLE_PARAMETER} -> {} = {family} AND {} = ",
        address_family_sql(RANGE_OBSERVABLE_PARAMETER),
        range_network_sql(
            RANGE_OBSERVABLE_PARAMETER,
            &family.to_string(),
            &block.prefix_length.to_string(),
        )
    ));
    stmt.push_sql("IPv6CIDRToRange(toIPv6OrDefault(");
    stmt.push_text_param(network, ParamOptions::keep_out_of_plan());
    stmt.push_sql(&format!(
        "), toUInt8({})).1, {column})",
        if family == 4 {
            96 + block.prefix_length
        } else {
            block.prefix_length
        }
    ));
    stmt
}

fn indicator_condition(group_value: &str) -> Statement {
    let parsed = parse_address_block(group_value);
    let is_range = parsed.as_ref().is_some_and(|block| {
        let max = match block.family {
            AddressFamily::V4 => 32,
            AddressFamily::V6 => 128,
        };
        block.prefix_length < max
    });
    let Some(block) = parsed.filter(|_| is_range) else {
        return observables_condition(&[group_value.to_string()]);
    };
    let mut stmt = Statement::from_sql("(");
    stmt.append(&observables_condition(&[group_value.to_string()]));
    stmt.push_sql(" OR ");
    stmt.append(&array_holds_address_in_range_sql("observables", &block));
    stmt.push_sql(")");
    stmt
}

fn statement_fits_detection_budget(stmt: &Statement) -> bool {
    let param_bytes: usize = stmt.params.values().map(String::len).sum();
    stmt.sql.len().saturating_add(param_bytes) <= DETECTION_READ_MAX_BYTES
}

/// Plans the ClickHouse lookup for a detection backed by a parsed/bound Sigma rule or correlation.
pub(crate) fn try_build_rule_lookup(
    rule: &RuleLookupInput<'_>,
    definition: &DetectionRuleDefinition,
    detection: &DetectionLookupInput<'_>,
    now: DateTime<Utc>,
) -> Option<MatchLookup> {
    let group_value = detection.group_value.trim();
    let cut_short = cut_short_detection_text_start(group_value);
    let interval = rule.evaluation_interval_in_minutes.max(1);

    // The value is a user, a host or an address: no record ClickHouse keeps of the query may hold
    // it.
    let append_starts_with = |cond: &mut Statement, expr: &Statement, prefix: &str| {
        cond.push_sql(" AND startsWith(");
        cond.append(expr);
        cond.push_sql(", ");
        cond.push_text_param(prefix, ParamOptions::keep_out_of_plan());
        cond.push_sql(")");
    };

    let (basis, condition, start, end) = match definition {
        DetectionRuleDefinition::Single { rule: sigma, .. } => {
            let compiled = compile_sigma(sigma).ok()?;
            let mut cond = Statement::from_sql("(");
            cond.append(&compiled);
            cond.push_sql(")");
            let group_by = rule.group_by_field.trim();
            if !group_by.is_empty() {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut cond, &field_expression(group_by), prefix);
                } else if !group_value.is_empty() {
                    cond.push_sql(" AND ");
                    cond.append(&field_expression(group_by));
                    cond.push_sql(" IN ");
                    cond.push_hex_set_param(&[group_value.to_string()]);
                }
            }
            let (start, end) = get_detection_match_window(
                detection.first_seen_at,
                detection.last_seen_at,
                Some(interval),
                now,
            )?;
            (SecurityCaseMatchBasis::RuleCondition, cond, start, end)
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => {
            if steps.is_empty() {
                return None;
            }
            let corr = Correlation { correlation, steps };
            let (base_cond, group_expr) = corr.events_read().ok()?;
            let mut cond = Statement::from_sql("(");
            cond.append(&base_cond);
            cond.push_sql(")");
            if let Some(expr) = group_expr {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut cond, &expr, prefix);
                } else if !group_value.is_empty() {
                    cond.push_sql(" AND has(");
                    cond.push_text_array_param(
                        &[group_value.to_string()],
                        ParamOptions::keep_out_of_plan(),
                    );
                    cond.push_sql(", ");
                    cond.append(&expr);
                    cond.push_sql(")");
                }
            }
            let first = detection.first_seen_at?;
            let last = detection.last_seen_at.unwrap_or(first);
            let minute = Duration::minutes(1);
            let first_firing = first.min(last);
            let last_firing = first.max(last);
            let run_start = first_firing - Duration::minutes(interval);
            let start = corr.reads_from(run_start) - minute;
            let max_end = (start + Duration::hours(SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS))
                .max(first_firing + minute);
            let end = (last_firing + minute).min(max_end).min(now);
            (
                SecurityCaseMatchBasis::CorrelationSteps,
                cond,
                start,
                end.max(start),
            )
        }
    };

    if !statement_fits_detection_budget(&condition) {
        return None;
    }

    Some(MatchLookup {
        basis,
        condition,
        start,
        end,
        exclude_findings: false,
    })
}

/// Plans the ClickHouse fallback lookup for Threat Intel, Connected Product, or named entities.
pub(crate) fn build_fallback_lookup(
    detection: &DetectionLookupInput<'_>,
    now: DateTime<Utc>,
) -> Option<MatchLookup> {
    let group_value = detection.group_value.trim();

    if detection.source == "Threat Intel" && !group_value.is_empty() {
        let (start, end) = get_detection_match_window(
            detection.first_seen_at,
            detection.last_seen_at,
            Some(THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES),
            now,
        )?;
        return Some(MatchLookup {
            basis: SecurityCaseMatchBasis::Indicator,
            condition: indicator_condition(group_value),
            start,
            end,
            exclude_findings: true,
        });
    }

    let event_uid = detection.event_uid.trim();
    if detection.source == "Connected Product" && !event_uid.is_empty() {
        let (start, end) = get_detection_match_window(
            detection.first_seen_at,
            detection.last_seen_at,
            Some(24 * 60 - 1),
            now,
        )?;
        let mut condition = Statement::from_sql("eventUid = ");
        condition.push_text_param(event_uid, ParamOptions::plain());
        return Some(MatchLookup {
            basis: SecurityCaseMatchBasis::RecordedEvent,
            condition,
            start,
            end,
            exclude_findings: false,
        });
    }

    let values: Vec<String> = if !group_value.is_empty() {
        split_group_values(group_value)
    } else {
        detection
            .entities
            .iter()
            .map(|entity| entity.value.clone())
            .collect()
    };
    if values.is_empty() {
        return None;
    }
    let (start, end) =
        get_detection_match_window(detection.first_seen_at, detection.last_seen_at, None, now)?;
    Some(MatchLookup {
        basis: SecurityCaseMatchBasis::NamedEntities,
        condition: observables_condition(&values),
        start,
        end,
        exclude_findings: true,
    })
}

/// Builds the ClickHouse `WHERE` predicate for a planned [`MatchLookup`]. Its own condition comes
/// last: a rule's may take long to work out on an event.
pub(crate) fn build_match_where(
    project_id: Uuid,
    lookup: &MatchLookup,
    filter: Option<&TelemetryServiceFilter>,
) -> Statement {
    let mut stmt = Statement::from_sql("projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(lookup.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(lookup.end),
        );
    if let Some(filter) = filter {
        push_event_filter(&mut stmt, filter);
    }
    if lookup.exclude_findings {
        let excluded: Vec<String> = SECURITY_FINDING_CLASS_UIDS
            .iter()
            .map(i64::to_string)
            .collect();
        stmt.push_sql(&format!(" AND classUid NOT IN ({})", excluded.join(", ")));
    }
    stmt.push_sql(" AND (")
        .append(&lookup.condition)
        .push_sql(")");
    stmt
}

/// Reads up to [`SECURITY_CASE_MATCHES_MAX_EVENTS`] raw snapshot rows for `lookup` from ClickHouse.
pub(crate) async fn query_matched_event_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    lookup: &MatchLookup,
    filter: Option<&TelemetryServiceFilter>,
    timeout_secs: u32,
) -> Result<Vec<Value>, String> {
    let where_clause = build_match_where(project_id, lookup, filter);
    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_sql(&SNAPSHOT_COLUMNS.join(", "))
        .push_sql(" FROM ")
        .push_identifier(clickhouse.database())
        .push_sql(".SecurityEventItemV1 WHERE ")
        .append(&where_clause)
        .push_sql(" ORDER BY time ASC LIMIT ")
        .push_param(
            ChParamType::Int64,
            SECURITY_CASE_MATCHES_MAX_EVENTS.to_string(),
        );

    let settings = QuerySettings {
        max_execution_time_secs: Some(timeout_secs),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    clickhouse
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|error| format!("ClickHouse read failed: {error}"))
}

/// Reads total matched count and per-`requestOutcome` counts for `lookup` from ClickHouse.
pub(crate) async fn query_matched_event_outcomes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    lookup: &MatchLookup,
    filter: Option<&TelemetryServiceFilter>,
    timeout_secs: u32,
) -> Result<(u64, BTreeMap<String, u64>), String> {
    let where_clause = build_match_where(project_id, lookup, filter);
    let mut stmt = Statement::from_sql("SELECT requestOutcome, count() AS matched FROM ");
    stmt.push_identifier(clickhouse.database())
        .push_sql(".SecurityEventItemV1 WHERE ")
        .append(&where_clause)
        .push_sql(" GROUP BY requestOutcome");

    let settings = QuerySettings {
        max_execution_time_secs: Some(timeout_secs),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let outcome_rows = clickhouse
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|error| format!("ClickHouse read failed: {error}"))?;

    let mut outcomes: BTreeMap<String, u64> = BTreeMap::new();
    let mut matched_event_count: u64 = 0;
    for row in &outcome_rows {
        let count = parse_clickhouse_u64(row.get("matched"));
        let outcome = row
            .get("requestOutcome")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if count > 0 {
            *outcomes.entry(outcome).or_insert(0) += count;
            matched_event_count = matched_event_count.saturating_add(count);
        }
    }
    Ok((matched_event_count, outcomes))
}

fn event_from_json_map(row: &Map<String, Value>) -> MatchedEvent {
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let attributes = row
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let source_id = row
        .get("sourceId")
        .or_else(|| row.get("primaryEntityId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    MatchedEvent {
        principal_ip: text("principalIp"),
        attributes,
        source_id,
        event_uid: text("eventUid"),
        time: text("time"),
    }
}

/// Reads a case's opening and latest detections and their matched events as OneUptime
/// (`SecurityCaseMatches.build` with `{ isRoot: true }`).
///
/// Delegates to the single canonical [`build_case_matches`] loader and fails closed if any
/// source (detections, rules, or required ClickHouse events) fails to read. Returns `Ok(None)`
/// when the case does not exist in `project_id`.
///
/// # Errors
///
/// Fails closed if the case, its detections, or required ClickHouse events cannot be read.
pub async fn build_case_matches_for_root(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    case_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<CaseMatches>, String> {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let props = InteractionProps::root();
    let Some(matches) =
        build_case_matches(pool, &service, clickhouse, project_id, case_id, &props, now)
            .await
            .map_err(|error| format!("Security case matches could not be read: {error}"))?
    else {
        return Ok(None);
    };
    if !matches.failed_sources.is_empty() {
        let failed: Vec<&str> = matches
            .failed_sources
            .iter()
            .map(|source| source.as_str())
            .collect();
        return Err(format!(
            "Security case matches could not be read (failed sources: {}).",
            failed.join(", ")
        ));
    }

    let detections = matches
        .detections
        .into_iter()
        .map(|detection| {
            let rule_group_by_field = detection
                .rule
                .as_ref()
                .map(|r| r.group_by_field.trim().to_string())
                .filter(|f| !f.is_empty());
            let events = detection
                .events
                .iter()
                .filter_map(Value::as_object)
                .map(event_from_json_map)
                .collect();
            MatchedDetection {
                id: detection.id,
                is_opening: detection.is_opening,
                group_value: detection.group_value,
                rule_group_by_field,
                events,
            }
        })
        .collect();

    Ok(Some(CaseMatches {
        detections,
        detection_count: matches.detection_count,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::log_parsers::client_address_trust::{
        to_trusted_proxies, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE, CLIENT_ADDRESS_TRUST_ATTRIBUTE,
        FORWARDED_BY_ATTRIBUTE,
    };
    use serde_json::json;

    fn event_with(principal_ip: &str, attrs: &[(&str, &str)]) -> MatchedEvent {
        let mut attributes = Map::new();
        for (k, v) in attrs {
            attributes.insert((*k).to_string(), json!(*v));
        }
        MatchedEvent {
            principal_ip: principal_ip.to_string(),
            attributes,
            ..MatchedEvent::default()
        }
    }

    #[test]
    fn blockable_addresses_put_opening_first_and_drop_claimed_only_and_private() {
        let matches = CaseMatches {
            detections: vec![MatchedDetection {
                id: "d1".to_string(),
                is_opening: true,
                group_value: "35.205.11.131".to_string(),
                rule_group_by_field: Some("principalIp".to_string()),
                events: vec![event_with(
                    "35.205.11.131",
                    &[(CLAIMED_CLIENT_ADDRESS_ATTRIBUTE, "198.51.100.23")],
                )],
            }],
            detection_count: 1,
        };
        let entities = vec![
            SecurityEntity::new(ENTITY_IP_ADDRESS, "10.0.4.12"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.23"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.7"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "35.205.11.131"),
        ];
        assert_eq!(
            get_case_blockable_addresses(&entities, Some(&matches)),
            vec!["35.205.11.131".to_string(), "203.0.113.7".to_string()]
        );
        assert!(is_case_blockable_address(
            "35.205.11.131",
            &entities,
            Some(&matches)
        ));
        assert!(!is_case_blockable_address(
            "198.51.100.23",
            &entities,
            Some(&matches)
        ));
        assert!(!is_case_blockable_address(
            "10.0.4.12",
            &entities,
            Some(&matches)
        ));
    }

    /// What a case looks for may take long to find in an event: what leaves most of them out, and
    /// those of the services that its reader may not read, is asked before it.
    #[test]
    fn a_case_is_looked_for_in_the_events_that_one_may_read() -> Result<(), &'static str> {
        let lookup = MatchLookup {
            basis: SecurityCaseMatchBasis::NamedEntities,
            condition: observables_condition(&["203.0.113.7".to_string()]),
            start: Utc::now() - Duration::hours(1),
            end: Utc::now(),
            exclude_findings: true,
        };
        let filter = TelemetryServiceFilter {
            service_ids: Some(vec!["s1".to_string()]),
            ..TelemetryServiceFilter::default()
        };
        let read = build_match_where(Uuid::nil(), &lookup, Some(&filter)).sql;
        let (_, asked) = read.split_once(" AND time <= ").ok_or("no time")?;
        let (before, _) = asked.split_once("observables").ok_or("no condition")?;
        for first in [" AND primaryEntityId IN ", " AND classUid NOT IN "] {
            assert!(before.contains(first), "{asked}");
        }
        Ok(())
    }

    #[test]
    fn address_both_claimed_and_verified_is_not_claimed_only() {
        let matches = CaseMatches {
            detections: vec![MatchedDetection {
                id: "d1".to_string(),
                is_opening: true,
                group_value: "198.51.100.23".to_string(),
                rule_group_by_field: None,
                events: vec![
                    event_with("", &[(CLAIMED_CLIENT_ADDRESS_ATTRIBUTE, "198.51.100.23")]),
                    event_with("198.51.100.23", &[]),
                ],
            }],
            detection_count: 1,
        };
        assert!(get_case_claimed_only_addresses(Some(&matches)).is_empty());
    }

    #[test]
    fn unvouched_addresses_track_first_unvouched_hop_and_clear_once_listed() {
        let matches = CaseMatches {
            detections: vec![MatchedDetection {
                id: "d1".to_string(),
                is_opening: true,
                group_value: "203.0.113.70".to_string(),
                rule_group_by_field: None,
                events: vec![
                    event_with(
                        "203.0.113.70",
                        &[
                            (CLIENT_ADDRESS_TRUST_ATTRIBUTE, "trusted-proxy"),
                            (FORWARDED_BY_ATTRIBUTE, "10.0.1.57"),
                        ],
                    ),
                    event_with("198.51.100.20", &[(CLIENT_ADDRESS_TRUST_ATTRIBUTE, "peer")]),
                ],
            }],
            detection_count: 1,
        };
        let unvouched = get_case_unvouched_addresses(Some(&matches), None);
        assert_eq!(unvouched.len(), 1);
        assert_eq!(
            unvouched.get("203.0.113.70"),
            Some(&UnvouchedForwarding {
                hop: "10.0.1.57".to_string()
            })
        );

        let listed = to_trusted_proxies("10.0.1.57");
        assert!(get_case_unvouched_addresses(Some(&matches), Some(&listed)).is_empty());
    }

    #[test]
    fn fallback_lookup_builds_indicator_cidr_recorded_event_and_named_entities() {
        let now = Utc::now();
        let first = Some(now - Duration::minutes(10));
        let last = Some(now - Duration::minutes(2));

        // Threat Intel with IPv4 CIDR and IPv6 CIDR includes arrayExists range check.
        let v4_lookup = build_fallback_lookup(
            &DetectionLookupInput {
                source: "Threat Intel",
                group_value: "198.51.100.0/24",
                entities: &[],
                event_uid: "",
                first_seen_at: first,
                last_seen_at: last,
            },
            now,
        );
        assert_eq!(
            v4_lookup.as_ref().map(|l| (l.basis, l.exclude_findings)),
            Some((SecurityCaseMatchBasis::Indicator, true))
        );
        let v4_sql = v4_lookup.map(|l| l.condition.sql).unwrap_or_default();
        assert!(
            v4_sql.contains("arrayExists") && v4_sql.contains("toUInt8(120)"),
            "{v4_sql}"
        );

        let v6_cond = indicator_condition("2001:db8::/48");
        assert!(
            v6_cond.sql.contains("arrayExists") && v6_cond.sql.contains("toUInt8(48)"),
            "{}",
            v6_cond.sql
        );
        let single_cond = indicator_condition("203.0.113.5");
        assert!(
            !single_cond.sql.contains("arrayExists"),
            "{}",
            single_cond.sql
        );

        // Connected Product matches by eventUid without excluding findings.
        let prod_lookup = build_fallback_lookup(
            &DetectionLookupInput {
                source: "Connected Product",
                group_value: "",
                entities: &[],
                event_uid: "evt-123",
                first_seen_at: first,
                last_seen_at: last,
            },
            now,
        );
        assert_eq!(
            prod_lookup.as_ref().map(|l| (l.basis, l.exclude_findings)),
            Some((SecurityCaseMatchBasis::RecordedEvent, false))
        );
        assert!(prod_lookup
            .map(|l| l.condition.sql)
            .unwrap_or_default()
            .contains("eventUid = "));

        // Named entities falls back to detection entities when group_value is empty.
        let entities = vec![SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.8")];
        let named_lookup = build_fallback_lookup(
            &DetectionLookupInput {
                source: "Rule",
                group_value: "",
                entities: &entities,
                event_uid: "",
                first_seen_at: first,
                last_seen_at: last,
            },
            now,
        );
        assert_eq!(
            named_lookup.as_ref().map(|l| l.basis),
            Some(SecurityCaseMatchBasis::NamedEntities)
        );
        assert!(build_fallback_lookup(
            &DetectionLookupInput {
                source: "Rule",
                group_value: "   ",
                entities: &[],
                event_uid: "",
                first_seen_at: first,
                last_seen_at: last,
            },
            now,
        )
        .is_none());
    }
}
