//! What a security case's detections matched (Node's
//! `Server/Utils/SecurityCase/Context/SecurityCaseMatches.ts`,
//! `Utils/SecurityCase/CaseClaimedClientAddress.ts`, and
//! `Utils/SecurityCase/ResponsePlan/BlockableAddresses.ts`):
//!
//! - Reads the opening detection and the latest detections of a case (up to 5), using their kept
//!   `matchedEvents` first and falling back to ClickHouse `SecurityEventItemV1` for detections
//!   that kept none.
//! - Computes which addresses the case's requests only claimed (never named as `principalIp`),
//!   which addresses came through a proxy the project does not vouch for, and which public
//!   addresses the case may be blocked from (`BlockableAddresses`).

use crate::security_data_hooks::network_address_block::{
    parse as parse_address_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_signals::entities::{
    infer_security_entity_type, read_security_entities, security_entity_type_for_field,
    SecurityEntity, ENTITY_IP_ADDRESS,
};
use crate::security_signals::matched_events::{read_matched_events, SNAPSHOT_COLUMNS};
use crate::security_signals::SECURITY_DETECTION_TEXT_LIMIT;
use crate::sigma_clickhouse::{compile as compile_sigma, field_expression};
use crate::sigma_correlations::Correlation;
use crate::threat_intel::range_sql::{
    address_family_sql, range_network_sql, RANGE_OBSERVABLE_PARAMETER,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, read_claimed_client_address,
    read_unvouched_forwarding, SecurityAddressScope, TrustedProxies, UnvouchedForwarding,
};
use ou_security::sigma::DetectionRuleDefinition;
use ou_security_rules::reader::RuleReader;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// Time limit for a case-match ClickHouse read (`SECURITY_CONNECTION_READ_TIME_LIMIT`).
const MATCH_READ_TIMEOUT_SECONDS: u32 = 15;

/// Maximum observable search spellings passed to ClickHouse (`SECURITY_CONNECTION_MAX_ENTITIES`).
const MAX_OBSERVABLE_SEARCH_VALUES: usize = 100;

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

/// Every address a case's events name as a client that came through a proxy the project does not
/// vouch for, keyed by canonical address (`getCaseUnvouchedAddresses`).
pub fn get_case_unvouched_addresses(
    matches: Option<&CaseMatches>,
    proxies: Option<&TrustedProxies>,
) -> BTreeMap<String, UnvouchedForwarding> {
    let mut unvouched: BTreeMap<String, UnvouchedForwarding> = BTreeMap::new();

    for detection in matches.into_iter().flat_map(|m| m.detections.iter()) {
        for event in &detection.events {
            let Some(principal) = canonical_address(&event.principal_ip) else {
                continue;
            };
            if unvouched.contains_key(&principal) {
                continue;
            }
            if let Some(forwarding) = read_unvouched_forwarding(&event.attributes, proxies) {
                unvouched.insert(principal, forwarding);
            }
        }
    }

    unvouched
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

fn observable_search_values(values: &[String]) -> Vec<String> {
    let mut spellings = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        for spelling in [
            trimmed.to_string(),
            trimmed.to_lowercase(),
            trimmed.to_uppercase(),
        ] {
            if seen.insert(spelling.clone()) && spellings.len() < MAX_OBSERVABLE_SEARCH_VALUES {
                spellings.push(spelling);
            }
        }
    }
    spellings
}

fn observables_condition(values: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("hasAny(observables, ");
    stmt.push_text_array_param(
        &observable_search_values(values),
        ParamOptions::keep_out_of_plan(),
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

struct DetectionRow {
    id: Uuid,
    source: String,
    group_value: String,
    entities: Vec<SecurityEntity>,
    event_uid: String,
    detection_rule_id: Option<Uuid>,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    matched_events: Option<Value>,
}

struct RuleRow {
    id: Uuid,
    sigma_rule_yaml: String,
    group_by_field: String,
    evaluation_interval_in_minutes: i64,
}

struct MatchLookup {
    condition: Statement,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    exclude_findings: bool,
}

fn build_fallback_lookup(detection: &DetectionRow, now: DateTime<Utc>) -> Option<MatchLookup> {
    let group_value = detection.group_value.trim();

    if detection.source == "Threat Intel" && !group_value.is_empty() {
        let (start, end) = get_detection_match_window(
            detection.first_seen_at,
            detection.last_seen_at,
            Some(THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES),
            now,
        )?;
        return Some(MatchLookup {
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
        condition: observables_condition(&values),
        start,
        end,
        exclude_findings: true,
    })
}

async fn build_rule_lookup(
    pool: &PgPool,
    project_id: Uuid,
    detection: &DetectionRow,
    rule: &RuleRow,
    now: DateTime<Utc>,
) -> Option<MatchLookup> {
    let mut reader = RuleReader::new(pool, project_id);
    let parsed = reader
        .parse(Some(rule.id), &rule.sigma_rule_yaml)
        .await
        .ok()?;
    let definition = reader.bind(parsed).await.ok()?;
    let group_value = detection.group_value.trim();
    let cut_short = cut_short_detection_text_start(group_value);
    let interval = rule.evaluation_interval_in_minutes.max(1);

    let append_starts_with = |cond: &mut Statement, expr: &Statement, prefix: &str| {
        cond.push_sql(" AND startsWith(");
        cond.append(expr);
        cond.push_sql(", ");
        cond.push_text_param(prefix, ParamOptions::plain());
        cond.push_sql(")");
    };

    match &definition {
        DetectionRuleDefinition::Single { rule: sigma, .. } => {
            let compiled = compile_sigma(sigma).ok()?;
            let mut condition = Statement::from_sql("(");
            condition.append(&compiled);
            condition.push_sql(")");
            let group_by = rule.group_by_field.trim();
            if !group_by.is_empty() {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut condition, &field_expression(group_by), prefix);
                } else if !group_value.is_empty() {
                    condition.push_sql(" AND ");
                    condition.append(&field_expression(group_by));
                    condition.push_sql(" = ");
                    condition.push_text_param(group_value, ParamOptions::plain());
                }
            }
            let (start, end) = get_detection_match_window(
                detection.first_seen_at,
                detection.last_seen_at,
                Some(interval),
                now,
            )?;
            Some(MatchLookup {
                condition,
                start,
                end,
                exclude_findings: false,
            })
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => {
            if steps.is_empty() {
                return None;
            }
            let corr = Correlation { correlation, steps };
            let (base_cond, group_expr) = corr.events_read().ok()?;
            let mut condition = Statement::from_sql("(");
            condition.append(&base_cond);
            condition.push_sql(")");
            if let Some(expr) = group_expr {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut condition, &expr, prefix);
                } else if !group_value.is_empty() {
                    condition.push_sql(" AND has(");
                    condition
                        .push_text_array_param(&[group_value.to_string()], ParamOptions::plain());
                    condition.push_sql(", ");
                    condition.append(&expr);
                    condition.push_sql(")");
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
            Some(MatchLookup {
                condition,
                start,
                end: end.max(start),
                exclude_findings: false,
            })
        }
    }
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

async fn read_events_from_clickhouse(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    lookup: &MatchLookup,
) -> Result<Vec<MatchedEvent>, String> {
    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_sql(&SNAPSHOT_COLUMNS.join(", "));
    stmt.push_sql(" FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(lookup.start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(lookup.end),
    );
    stmt.push_sql(" AND (");
    stmt.append(&lookup.condition);
    stmt.push_sql(")");
    if lookup.exclude_findings {
        let excluded: Vec<String> = SECURITY_FINDING_CLASS_UIDS
            .iter()
            .map(i64::to_string)
            .collect();
        stmt.push_sql(&format!(" AND classUid NOT IN ({})", excluded.join(", ")));
    }
    stmt.push_sql(" ORDER BY time ASC LIMIT ");
    stmt.push_param(
        ChParamType::Int64,
        SECURITY_CASE_MATCHES_MAX_EVENTS.to_string(),
    );

    let settings = QuerySettings {
        max_execution_time_secs: Some(MATCH_READ_TIMEOUT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let rows = clickhouse
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|error| format!("Security case matches: ClickHouse read failed: {error}"))?;

    Ok(rows
        .iter()
        .filter_map(Value::as_object)
        .take(SECURITY_CASE_MATCHES_MAX_EVENTS)
        .map(event_from_json_map)
        .filter(|event| !event.event_uid.is_empty() || !event.time.is_empty())
        .collect())
}

fn parse_detection_row(row: &sqlx::postgres::PgRow) -> Result<DetectionRow, String> {
    let entities_val: Option<Value> = row.try_get("entities").map_err(|e| e.to_string())?;
    Ok(DetectionRow {
        id: row.try_get("_id").map_err(|e| e.to_string())?,
        source: row
            .try_get::<Option<String>, _>("source")
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        group_value: row
            .try_get::<Option<String>, _>("groupValue")
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        entities: read_security_entities(entities_val.as_ref()),
        event_uid: row
            .try_get::<Option<String>, _>("eventUid")
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        detection_rule_id: row.try_get("detectionRuleId").map_err(|e| e.to_string())?,
        first_seen_at: row.try_get("firstSeenAt").map_err(|e| e.to_string())?,
        last_seen_at: row.try_get("lastSeenAt").map_err(|e| e.to_string())?,
        matched_events: row.try_get("matchedEvents").map_err(|e| e.to_string())?,
    })
}

/// Reads a case's opening and latest detections and their matched events as OneUptime
/// (`SecurityCaseMatches.build` with `{ isRoot: true }`).
///
/// Returns `Ok(None)` when the case does not exist in `project_id`.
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
    let case_row = sqlx::query(
        r#"SELECT "_id", COALESCE("detectionCount", 0)::bigint AS "detectionCount"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("Security case could not be read: {error}"))?;

    let Some(case_row) = case_row else {
        return Ok(None);
    };
    let stored_detection_count: i64 = case_row
        .try_get("detectionCount")
        .map_err(|error| error.to_string())?;

    let opening_rows = sqlx::query(
        r#"SELECT "_id", "source", "groupValue", "entities", "eventUid", "detectionRuleId",
                  "firstSeenAt", "lastSeenAt", "matchedEvents"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           ORDER BY "firstSeenAt" ASC NULLS LAST
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Security case detections could not be read: {error}"))?;

    let latest_rows = sqlx::query(
        r#"SELECT "_id", "source", "groupValue", "entities", "eventUid", "detectionRuleId",
                  "firstSeenAt", "lastSeenAt", "matchedEvents"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           ORDER BY "lastSeenAt" DESC NULLS LAST
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(case_id)
    .bind(i64::try_from(SECURITY_CASE_MATCHES_MAX_DETECTIONS).unwrap_or(5))
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Security case detections could not be read: {error}"))?;

    let mut picked: Vec<DetectionRow> = Vec::new();
    let mut seen_ids: HashSet<Uuid> = HashSet::new();
    for row in opening_rows.iter().chain(latest_rows.iter()) {
        let parsed = parse_detection_row(row)?;
        if seen_ids.insert(parsed.id) && picked.len() < SECURITY_CASE_MATCHES_MAX_DETECTIONS {
            picked.push(parsed);
        }
    }

    let detection_count = stored_detection_count.max(i64::try_from(picked.len()).unwrap_or(0));
    if picked.is_empty() {
        return Ok(Some(CaseMatches {
            detections: Vec::new(),
            detection_count,
        }));
    }

    let rule_ids: Vec<Uuid> = picked
        .iter()
        .filter_map(|d| d.detection_rule_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut rules_by_id: HashMap<Uuid, RuleRow> = HashMap::new();
    if !rule_ids.is_empty() {
        let rule_rows = sqlx::query(
            r#"SELECT "_id", "sigmaRuleYaml", "groupByField",
                      COALESCE("evaluationIntervalInMinutes", 1)::bigint AS "evaluationIntervalInMinutes"
               FROM "DetectionRule"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&rule_ids)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("Detection rules could not be read: {error}"))?;

        for row in rule_rows {
            let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
            rules_by_id.insert(
                id,
                RuleRow {
                    id,
                    sigma_rule_yaml: row
                        .try_get::<Option<String>, _>("sigmaRuleYaml")
                        .map_err(|e| e.to_string())?
                        .unwrap_or_default(),
                    group_by_field: row
                        .try_get::<Option<String>, _>("groupByField")
                        .map_err(|e| e.to_string())?
                        .unwrap_or_default(),
                    evaluation_interval_in_minutes: row
                        .try_get("evaluationIntervalInMinutes")
                        .map_err(|e| e.to_string())?,
                },
            );
        }
    }

    let opening_id = picked.first().map(|d| d.id);
    let mut detections: Vec<MatchedDetection> = Vec::with_capacity(picked.len());

    for detection in &picked {
        let rule = detection
            .detection_rule_id
            .and_then(|id| rules_by_id.get(&id));
        let rule_group_by_field = rule
            .map(|r| r.group_by_field.trim().to_string())
            .filter(|f| !f.is_empty());

        let events = if let Some(kept) =
            read_matched_events(detection.matched_events.as_ref()).filter(|k| !k.events.is_empty())
        {
            kept.events.iter().map(event_from_json_map).collect()
        } else {
            let lookup = match rule {
                Some(rule) => match build_rule_lookup(pool, project_id, detection, rule, now).await
                {
                    Some(lookup) => Some(lookup),
                    None => build_fallback_lookup(detection, now),
                },
                None => build_fallback_lookup(detection, now),
            };
            match lookup {
                Some(lookup) => {
                    let ch = clickhouse.ok_or_else(|| {
                        "Security event storage is not reachable from this server.".to_string()
                    })?;
                    read_events_from_clickhouse(ch, project_id, &lookup).await?
                }
                None => Vec::new(),
            }
        };

        detections.push(MatchedDetection {
            id: detection.id.to_string(),
            is_opening: Some(detection.id) == opening_id,
            group_value: detection.group_value.trim().to_string(),
            rule_group_by_field,
            events,
        });
    }

    Ok(Some(CaseMatches {
        detections,
        detection_count,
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
}
