//! Case facts, monitors down, route attacks, and fix changes evidence readers
//! (`AddressFacts.ts`, `MonitorsDown.ts`, `RouteAttacks.ts`, `FixChanges.ts`).

use crate::security_automatic_response::signed_in::read_clickhouse_time;
use crate::security_case_connections::connections::connections_for_entities;
use crate::security_case_connections::match_rules::SECURITY_LOG_RESOURCE_ID_ATTRIBUTE;
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::checks::short_commit_sha;
use crate::security_case_step_checks::evidence::address_requests::{
    get_address_request_spellings, ADDRESS_REQUESTS_READ_TIMEOUT_SECS,
};
use crate::security_case_step_checks::helpers::{
    event_attributes, read_security_log_resource, RouteAttackScope, RouteMatchKind,
};
use crate::security_case_step_checks::types::{
    AddressFactsReading, EvidenceReadError, FixChangesReading, FixPullRequest, MonitorOutage,
    MonitorSummary, MonitorsDownReading, RouteAttackCounts, RouteAttacksReading, ServiceDeploy,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS};
use crate::security_threat_intel_lookup::find_active_indicators_by_values;
use chrono::{DateTime, Duration, Utc};
use ou_ai::recent_changes::ChangeFields;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{InteractionProps, PgService};
use ou_security::edge_action::{EdgeAction, EDGE_ACTION_ATTRIBUTE};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security::log_parsers::web_attack::{request_attributes, WEB_ATTACK_KIND_ATTRIBUTE};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

// ============================================================================
// 1. AddressFacts (`AddressFacts.ts`)
// ============================================================================

const AUTHENTICATION_CLASS_UID: i64 = 3002;
const SUCCESS_STATUS_NAME: &str = "Success";
const SIGN_IN_WINDOW_DAYS: i64 = 30;

/// Lowercased address spellings for ThreatIntelIndicator lookups (`getThreatIntelAddressValues`).
pub fn get_threat_intel_address_values(address: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for s in get_address_request_spellings(address) {
        let low = s.trim().to_lowercase();
        if !low.is_empty() && seen.insert(low.clone()) {
            out.push(low);
        }
    }
    out
}

/// Reads project records, active threat intel feeds, and 30-day successful sign-ins for `address`
/// (`AddressFacts.read`).
pub async fn read_address_facts(
    pool: &PgPool,
    service: &PgService,
    ch: &ClickHouseClient,
    project_id: Uuid,
    address: &str,
    now: DateTime<Utc>,
) -> Result<AddressFactsReading, EvidenceReadError> {
    let start = now - Duration::days(SIGN_IN_WINDOW_DAYS);
    let wanted = address.trim().to_lowercase();
    let ti_values = get_threat_intel_address_values(address);
    let spellings = get_address_request_spellings(address);

    let mut root_props = InteractionProps::root();
    root_props.tenant_id = Some(project_id.to_string());
    let entities = vec![SecurityEntity::new(ENTITY_IP_ADDRESS, address)];

    // 1. Connected project records
    let conn_fut = async {
        Ok::<_, EvidenceReadError>(
            connections_for_entities(
                pool,
                service,
                Some(ch),
                project_id,
                &entities,
                None,
                Vec::new(),
                Vec::new(),
                false,
                &root_props,
                now,
            )
            .await,
        )
    };

    // 2. Active threat intel indicators in ClickHouse `ThreatIntelIndicatorItemV1`
    let ti_fut = async {
        if ti_values.is_empty() {
            return Ok(0_i64);
        }
        let indicators =
            find_active_indicators_by_values(ch, &project_id.to_string(), &ti_values, now)
                .await
                .map_err(EvidenceReadError::Failed)?;
        let distinct_feeds: HashSet<&str> = indicators
            .iter()
            .map(|indicator| indicator.feed_id.as_str())
            .collect();
        Ok(distinct_feeds.len() as i64)
    };

    // 3. Successful sign-ins in ClickHouse SecurityEventItemV1
    let sign_in_fut = async {
        let db = ch.database();
        let mut stmt = Statement::new();
        stmt.push_sql(&format!(
            "SELECT uniq(principalUser) AS users, any(principalUser) AS user FROM {db}.SecurityEventItemV1 WHERE projectId = "
        ));
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        stmt.push_sql(" AND classUid = ");
        stmt.push_param(ChParamType::Int64, AUTHENTICATION_CLASS_UID.to_string());
        stmt.push_sql(" AND statusName = ");
        stmt.push_param(ChParamType::String, SUCCESS_STATUS_NAME);
        stmt.push_sql(" AND principalIp IN ");
        stmt.push_hex_set_param(&spellings);
        stmt.push_sql(" AND principalUser != ''");

        let settings = QuerySettings {
            max_execution_time_secs: Some(ADDRESS_REQUESTS_READ_TIMEOUT_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..QuerySettings::default()
        };
        let rows = ch
            .query_statement_rows::<Map<String, Value>>(&stmt, &settings)
            .await
            .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;
        Ok(rows.into_iter().next().unwrap_or_default())
    };

    let (connections, threat_intel_feeds, sign_in_row) =
        tokio::try_join!(conn_fut, ti_fut, sign_in_fut)?;

    let record_name = connections
        .resources
        .iter()
        .find(|res| {
            res.matches.iter().any(|m| {
                m.entity_value.trim().to_lowercase() == wanted
                    && m.matched_value.trim().to_lowercase() == wanted
            })
        })
        .map(|res| res.name.clone())
        .unwrap_or_default();

    let signed_in_users = match sign_in_row.get("users") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0).max(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0).max(0),
        _ => 0,
    };
    let signed_in_user = sign_in_row
        .get("user")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(AddressFactsReading {
        record_name,
        threat_intel_feeds,
        signed_in_users,
        signed_in_user,
    })
}

// ============================================================================
// 2. MonitorsDown (`MonitorsDown.ts`)
// ============================================================================

const MONITORS_DOWN_MAX_SERVICES: usize = 20;
const MONITORS_DOWN_MAX_MONITORS: i64 = 50;

/// Extracts OpenTelemetry service IDs from a case's matched detections (`getRequestServiceIds`).
pub fn get_request_service_ids(matches: Option<&SecurityCaseMatchesJson>) -> Vec<String> {
    let Some(matches) = matches else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    for detection in &matches.detections {
        for event in &detection.events {
            if let Some(attrs) = event_attributes(event) {
                if let Some((res_type, res_id)) = read_security_log_resource(attrs) {
                    if res_type == "OpenTelemetry" && !ids.contains(&res_id) {
                        ids.push(res_id);
                        if ids.len() >= MONITORS_DOWN_MAX_SERVICES {
                            return ids;
                        }
                    }
                }
            }
        }
    }
    ids
}

/// Reads monitors attached to `service_ids` and any that were non-operational while the case was
/// open (`MonitorsDown.read`).
pub async fn read_monitors_down(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[String],
    opened_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<MonitorsDownReading, EvidenceReadError> {
    let svc_uuids: Vec<Uuid> = service_ids
        .iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    if svc_uuids.is_empty() {
        return Ok(MonitorsDownReading::default());
    }

    let monitor_rows = sqlx::query(
        r#"SELECT DISTINCT m."_id", m."name"
           FROM "Monitor" AS m
           INNER JOIN "MonitorService" AS ms ON ms."monitorId" = m."_id"
           WHERE m."projectId" = $1
             AND m."deletedAt" IS NULL
             AND ms."serviceId" = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&svc_uuids)
    .bind(MONITORS_DOWN_MAX_MONITORS)
    .fetch_all(pool)
    .await
    .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    let monitors: Vec<MonitorSummary> = monitor_rows
        .into_iter()
        .map(|r| MonitorSummary {
            id: r.try_get::<Uuid, _>("_id").unwrap_or_default().to_string(),
            name: r
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
        })
        .collect();
    if monitors.is_empty() {
        return Ok(MonitorsDownReading {
            monitors,
            down: Vec::new(),
        });
    }

    let monitor_uuids: Vec<Uuid> = monitors
        .iter()
        .filter_map(|m| Uuid::try_parse(&m.id).ok())
        .collect();

    let timeline_rows = sqlx::query(
        r#"SELECT t."monitorId", t."startsAt", t."endsAt", s."isOperationalState"
           FROM "MonitorStatusTimeline" AS t
           LEFT JOIN "MonitorStatus" AS s ON s."_id" = t."monitorStatusId"
           WHERE t."projectId" = $1
             AND t."deletedAt" IS NULL
             AND t."monitorId" = ANY($2)
             AND t."startsAt" <= $3
           ORDER BY t."startsAt" DESC
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(&monitor_uuids)
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    struct TimelineEntry {
        monitor_id: String,
        is_operational: bool,
        starts_at: Option<DateTime<Utc>>,
        ends_at: Option<DateTime<Utc>>,
    }

    let entries: Vec<TimelineEntry> = timeline_rows
        .into_iter()
        .map(|r| TimelineEntry {
            monitor_id: r
                .try_get::<Uuid, _>("monitorId")
                .unwrap_or_default()
                .to_string(),
            is_operational: r
                .try_get::<Option<bool>, _>("isOperationalState")
                .ok()
                .flatten()
                == Some(true),
            starts_at: r.try_get("startsAt").ok().flatten(),
            ends_at: r.try_get("endsAt").ok().flatten(),
        })
        .collect();

    let mut down = Vec::new();
    for monitor in &monitors {
        let outage = entries.iter().find(|entry| {
            entry.monitor_id == monitor.id
                && !entry.is_operational
                && entry.starts_at.is_none_or(|s| s <= now)
                && entry.ends_at.is_none_or(|e| e >= opened_at)
        });
        if let Some(out) = outage {
            down.push(MonitorOutage {
                id: monitor.id.clone(),
                name: monitor.name.clone(),
                since: out.starts_at,
            });
        }
    }

    Ok(MonitorsDownReading { monitors, down })
}

// ============================================================================
// 3. RouteAttacks (`RouteAttacks.ts`)
// ============================================================================

const HTTP_ACTIVITY_CLASS_UID: i64 = 4002;
const ROUTE_ATTACKS_MAX_TRACES: usize = 20;

fn path_of_expr(column: &str) -> String {
    format!("extract({column}, '^(?:[a-zA-Z][a-zA-Z0-9+.-]*://[^/?#]*)?([^?#]*)')")
}

fn read_ch_i64(row: &Map<String, Value>, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64().map(|f| f.trunc() as i64).unwrap_or(0).max(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0).max(0),
        _ => 0,
    }
}

fn read_ch_dt(row: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    let dt = read_clickhouse_time(row.get(key))?;
    (dt.timestamp_millis() > 0).then_some(dt)
}

fn read_route_counts(row: &Map<String, Value>, prefix: &str) -> RouteAttackCounts {
    let requests = read_ch_i64(row, &format!("{prefix}Requests"));
    if requests == 0 {
        return RouteAttackCounts::default();
    }
    RouteAttackCounts {
        requests,
        rejected: read_ch_i64(row, &format!("{prefix}Rejected")),
        reached_app: read_ch_i64(row, &format!("{prefix}ReachedApp")),
        errored: read_ch_i64(row, &format!("{prefix}Errored")),
        reached_database: read_ch_i64(row, &format!("{prefix}ReachedDatabase")),
        unknown: read_ch_i64(row, &format!("{prefix}Unknown")),
        first_at: read_ch_dt(row, &format!("{prefix}First")),
        last_at: read_ch_dt(row, &format!("{prefix}Last")),
    }
}

/// Reads attack requests to `scope` before and after a change (`RouteAttacks.read`).
pub async fn read_route_attacks(
    ch: &ClickHouseClient,
    project_id: Uuid,
    scope: &RouteAttackScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    split_at: Option<DateTime<Utc>>,
    settled_at: Option<DateTime<Utc>>,
) -> Result<RouteAttacksReading, EvidenceReadError> {
    let split = split_at.unwrap_or(end);
    let settled = settled_at.unwrap_or(end);
    let split_str = format_clickhouse_datetime64(split);
    let settled_str = format_clickhouse_datetime64(settled);
    let db = ch.database();

    let mut stmt = Statement::new();
    stmt.push_sql("SELECT ");

    let append_side = |stmt: &mut Statement, side_idx: usize| match side_idx {
        0 => {
            stmt.push_sql("isEdge = 0 AND requestAt < ");
            stmt.push_param(ChParamType::DateTime64, split_str.clone());
        }
        1 => {
            stmt.push_sql("isEdge = 0 AND requestAt >= ");
            stmt.push_param(ChParamType::DateTime64, settled_str.clone());
        }
        _ => {
            stmt.push_sql("isEdge = 0");
        }
    };

    let sides = [(0usize, "before"), (1usize, "after"), (2usize, "all")];
    let outcomes = [
        ("Unknown", 0),
        ("Rejected", 1),
        ("ReachedApp", 2),
        ("Errored", 3),
        ("ReachedDatabase", 4),
    ];

    for &(side_idx, prefix) in &sides {
        stmt.push_sql("countIf(");
        append_side(&mut stmt, side_idx);
        stmt.push_sql(&format!(") AS {prefix}Requests, "));
        for &(name, rank) in &outcomes {
            stmt.push_sql("countIf(");
            append_side(&mut stmt, side_idx);
            stmt.push_sql(&format!(" AND outcomeRank = {rank}) AS {prefix}{name}, "));
        }
        stmt.push_sql("minIf(requestAt, ");
        append_side(&mut stmt, side_idx);
        stmt.push_sql(&format!(") AS {prefix}First, maxIf(requestAt, "));
        append_side(&mut stmt, side_idx);
        stmt.push_sql(&format!(") AS {prefix}Last, "));
    }

    stmt.push_sql("maxIf(requestAt, isEdge = 0 AND outcomeRank >= 2) AS lastThrough, maxIf(requestAt, isEdge = 0 AND outcomeRank >= 3) AS lastHarm, minIf(requestAt, ");
    append_side(&mut stmt, 1);
    stmt.push_sql(" AND outcomeRank >= 2) AS firstThroughAfter, minIf(requestAt, ");
    append_side(&mut stmt, 1);
    stmt.push_sql(&format!(
        " AND outcomeRank >= 3) AS firstHarmAfter, groupUniqArrayIf({ROUTE_ATTACKS_MAX_TRACES})(requestTraceId, "
    ));
    append_side(&mut stmt, 1);
    stmt.push_sql(" AND outcomeRank >= 2 AND requestTraceId != '') AS throughAfterTraceIds, countIf(isEdge = 1 AND requestAt >= ");
    stmt.push_param(ChParamType::DateTime64, split_str);
    stmt.push_sql(") AS edgeStoppedAfter FROM (SELECT if(traceId != '', traceId, eventUid) AS requestKey, min(time) AS requestAt, max(multiIf(requestOutcome = ");
    stmt.push_param(
        ChParamType::String,
        SecurityEventRequestOutcome::ReachedDatabase.as_str(),
    );
    stmt.push_sql(", 4, requestOutcome = ");
    stmt.push_param(
        ChParamType::String,
        SecurityEventRequestOutcome::Errored.as_str(),
    );
    stmt.push_sql(", 3, requestOutcome = ");
    stmt.push_param(
        ChParamType::String,
        SecurityEventRequestOutcome::ReachedApp.as_str(),
    );
    stmt.push_sql(", 2, requestOutcome = ");
    stmt.push_param(
        ChParamType::String,
        SecurityEventRequestOutcome::Rejected.as_str(),
    );
    stmt.push_sql(", 1, 0)) AS outcomeRank, max(attributes[");
    stmt.push_param(ChParamType::String, EDGE_ACTION_ATTRIBUTE);
    stmt.push_sql(&format!(
        "] != '') AS isEdge, any(traceId) AS requestTraceId FROM {db}.SecurityEventItemV1 WHERE projectId = "
    ));
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND classUid = ");
    stmt.push_param(ChParamType::Int64, HTTP_ACTIVITY_CLASS_UID.to_string());

    if !scope.kinds.is_empty() {
        stmt.push_sql(" AND has(");
        stmt.push_text_array_param(&scope.kinds, ParamOptions::plain());
        stmt.push_sql(", lower(attributes[");
        stmt.push_param(ChParamType::String, WEB_ATTACK_KIND_ATTRIBUTE);
        stmt.push_sql("]))");
    }

    let path_exprs = [
        format!("attributes['{}']", request_attributes::ROUTE),
        path_of_expr(&format!("attributes['{}']", request_attributes::URL)),
        path_of_expr("targetResource"),
    ];
    stmt.push_sql(" AND (");
    for (idx, expr) in path_exprs.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        match scope.rule.kind {
            RouteMatchKind::Prefix => {
                stmt.push_sql(&format!("startsWith({expr}, "));
                stmt.push_param(ChParamType::String, scope.rule.path.clone());
                stmt.push_sql(")");
            }
            RouteMatchKind::Exact => {
                stmt.push_sql("has(");
                let exact = vec![scope.rule.path.clone(), format!("{}/", scope.rule.path)];
                stmt.push_text_array_param(&exact, ParamOptions::plain());
                stmt.push_sql(&format!(", {expr})"));
            }
        }
    }
    stmt.push_sql(") AND (attributes[");
    stmt.push_param(ChParamType::String, EDGE_ACTION_ATTRIBUTE);
    stmt.push_sql("] IN (");
    let edge_actions = vec![
        EdgeAction::Blocked.as_str().to_string(),
        EdgeAction::Challenged.as_str().to_string(),
    ];
    stmt.push_text_in_list(&edge_actions, false);
    stmt.push_sql(") OR (attributes[");
    stmt.push_param(ChParamType::String, EDGE_ACTION_ATTRIBUTE);
    stmt.push_sql("] = ''");
    if !scope.service_ids.is_empty() {
        stmt.push_sql(" AND has(");
        stmt.push_text_array_param(&scope.service_ids, ParamOptions::plain());
        stmt.push_sql(", attributes[");
        stmt.push_param(ChParamType::String, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE);
        stmt.push_sql("])");
    }
    stmt.push_sql(")) GROUP BY requestKey)");

    let settings = QuerySettings {
        max_execution_time_secs: Some(ADDRESS_REQUESTS_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_rows::<Map<String, Value>>(&stmt, &settings)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;
    let row = rows.first().cloned().unwrap_or_default();

    let trace_ids = row
        .get("throughAfterTraceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .take(ROUTE_ATTACKS_MAX_TRACES)
                .collect()
        })
        .unwrap_or_default();

    Ok(RouteAttacksReading {
        scope: scope.clone(),
        window_start: start,
        window_end: end,
        split_at,
        settled_at,
        before: read_route_counts(&row, "before"),
        after: read_route_counts(&row, "after"),
        all: read_route_counts(&row, "all"),
        last_through_at: read_ch_dt(&row, "lastThrough"),
        last_harm_at: read_ch_dt(&row, "lastHarm"),
        first_through_after_at: read_ch_dt(&row, "firstThroughAfter"),
        first_harm_after_at: read_ch_dt(&row, "firstHarmAfter"),
        through_after_trace_ids: trace_ids,
        edge_stopped_after: read_ch_i64(&row, "edgeStoppedAfter"),
    })
}

// ============================================================================
// 4. FixChanges (`FixChanges.ts`)
// ============================================================================

const FIX_CHANGES_MAX_PULL_REQUESTS: i64 = 20;
const FIX_CHANGES_MAX_DEPLOYS: i64 = 50;
const FIX_CHANGES_DEPLOY_DATA_LOOKBACK_DAYS: i64 = 90;

fn code_host_name(hosted_at: Option<&str>) -> String {
    match hosted_at.map(str::trim) {
        Some("GitLab") => "GitLab",
        Some("Forgejo") => "Forgejo",
        Some("Bitbucket") => "Bitbucket",
        Some("AzureDevOps") => "Azure DevOps",
        Some("Git") => "Git",
        _ => "GitHub",
    }
    .to_string()
}

fn read_pr_row(r: &sqlx::postgres::PgRow, is_linked: bool) -> FixPullRequest {
    let raw_url: String = r
        .try_get::<Option<String>, _>("pullRequestUrl")
        .ok()
        .flatten()
        .unwrap_or_default();
    let url = if raw_url.len() >= 8 && raw_url[..8].eq_ignore_ascii_case("https://") {
        raw_url
    } else {
        String::new()
    };
    let state: String = r
        .try_get::<Option<String>, _>("pullRequestState")
        .ok()
        .flatten()
        .unwrap_or_default();
    let deployed_at = if state == PullRequestState::Merged.as_str() {
        r.try_get("deployedAt").ok().flatten()
    } else {
        None
    };
    let hosted_at: Option<String> = r.try_get("repositoryHostedAt").ok().flatten();
    FixPullRequest {
        id: r.try_get::<Uuid, _>("_id").unwrap_or_default().to_string(),
        is_linked,
        number: r
            .try_get::<Option<i32>, _>("pullRequestNumber")
            .ok()
            .flatten()
            .map(i64::from),
        url,
        host: code_host_name(hosted_at.as_deref()),
        state,
        merged_at: r.try_get("mergedAt").ok().flatten(),
        deployed_at,
        deployed_version: r
            .try_get::<Option<String>, _>("deployedVersion")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        deployed_commit_sha: r
            .try_get::<Option<String>, _>("deployedCommitSha")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
    }
}

fn read_service_deploy_row(row: &Map<String, Value>) -> Option<ServiceDeploy> {
    let time = read_ch_dt(row, "time")?;
    let service_id = row
        .get("primaryEntityId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let attrs_val = row.get("attributes");
    let attrs_map: Map<String, Value> = match attrs_val {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Map<String, Value>>(s).unwrap_or_default(),
        _ => Map::new(),
    };
    let fields = ChangeFields::read(&attrs_map);
    if matches!(fields.source.as_deref(), Some("oneuptime-ai" | "runbook")) {
        return None;
    }
    if matches!(
        fields.status.as_deref().map(str::to_lowercase).as_deref(),
        Some("failed" | "cancelled")
    ) {
        return None;
    }
    let label = fields
        .version
        .or(fields.app_platform_revision)
        .or(fields.kubernetes_replica_set)
        .or_else(|| fields.commit_sha.as_deref().map(short_commit_sha))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let id = row
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(ServiceDeploy {
        id,
        time,
        service_id,
        label,
    })
}

async fn read_ch_deploys(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<Map<String, Value>>, EvidenceReadError> {
    let db = ch.database();
    let mut stmt = Statement::new();
    stmt.push_sql(&format!(
        "SELECT _id, time, primaryEntityId, attributes FROM {db}.ChangeEventV1 WHERE projectId = "
    ));
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND has(");
    stmt.push_text_array_param(service_ids, ParamOptions::plain());
    stmt.push_sql(", primaryEntityId) AND has(");
    let event_types = vec!["deployment".to_string(), "rollback".to_string()];
    stmt.push_text_array_param(&event_types, ParamOptions::plain());
    stmt.push_sql(", eventType) AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {limit}"));

    let settings = QuerySettings {
        max_execution_time_secs: Some(ADDRESS_REQUESTS_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    ch.query_statement_rows::<Map<String, Value>>(&stmt, &settings)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))
}

/// Reads AI pull requests, human-linked pull requests, service deploys, and service names
/// (`FixChanges.read`).
pub async fn read_fix_changes(
    pool: &PgPool,
    ch: &ClickHouseClient,
    project_id: Uuid,
    security_case_id: Uuid,
    service_ids: &[String],
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<FixChangesReading, EvidenceReadError> {
    let valid_service_uuids: Vec<Uuid> = service_ids
        .iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    let valid_service_strs: Vec<String> = valid_service_uuids.iter().map(Uuid::to_string).collect();

    let ai_prs_fut = async {
        sqlx::query(
            r#"SELECT pr."_id", pr."pullRequestNumber", pr."pullRequestUrl", pr."pullRequestState",
                      pr."mergedAt", pr."deployedAt", pr."deployedVersion", pr."deployedCommitSha",
                      cr."repositoryHostedAt"
               FROM "AIAgentTaskPullRequest" AS pr
               LEFT JOIN "CodeRepository" AS cr ON cr."_id" = pr."codeRepositoryId"
               WHERE pr."projectId" = $1
                 AND pr."securityCaseId" = $2
                 AND pr."deletedAt" IS NULL
               ORDER BY pr."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(security_case_id)
        .bind(FIX_CHANGES_MAX_PULL_REQUESTS)
        .fetch_all(pool)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))
    };

    let linked_prs_fut = async {
        sqlx::query(
            r#"SELECT pr."_id", pr."pullRequestNumber", pr."pullRequestUrl", pr."pullRequestState",
                      pr."mergedAt", pr."deployedAt", pr."deployedVersion", pr."deployedCommitSha",
                      cr."repositoryHostedAt"
               FROM "SecurityCasePullRequest" AS pr
               LEFT JOIN "CodeRepository" AS cr ON cr."_id" = pr."codeRepositoryId"
               WHERE pr."projectId" = $1
                 AND pr."securityCaseId" = $2
                 AND pr."deletedAt" IS NULL
               ORDER BY pr."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(security_case_id)
        .bind(FIX_CHANGES_MAX_PULL_REQUESTS)
        .fetch_all(pool)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))
    };

    let deploys_fut = async {
        if valid_service_strs.is_empty() {
            Ok(Vec::new())
        } else {
            read_ch_deploys(
                ch,
                project_id,
                &valid_service_strs,
                since,
                now,
                FIX_CHANGES_MAX_DEPLOYS,
            )
            .await
        }
    };

    let services_fut = async {
        if valid_service_uuids.is_empty() {
            Ok(Vec::new())
        } else {
            sqlx::query(
                r#"SELECT "_id", "name"
                   FROM "Service"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "_id" = ANY($2)"#,
            )
            .bind(project_id)
            .bind(&valid_service_uuids)
            .fetch_all(pool)
            .await
            .map_err(|e| EvidenceReadError::Failed(e.to_string()))
        }
    };

    let (ai_rows, linked_rows, deploy_rows, service_rows) =
        tokio::try_join!(ai_prs_fut, linked_prs_fut, deploys_fut, services_fut)?;

    let mut pull_requests: Vec<FixPullRequest> =
        ai_rows.iter().map(|r| read_pr_row(r, false)).collect();
    pull_requests.extend(linked_rows.iter().map(|r| read_pr_row(r, true)));

    let mut deploys: Vec<ServiceDeploy> = deploy_rows
        .iter()
        .filter_map(read_service_deploy_row)
        .collect();
    deploys.sort_by_key(|d| d.time);

    let mut has_deploy_data = !deploys.is_empty();
    if !has_deploy_data && !valid_service_strs.is_empty() {
        let lookback_start = since - Duration::days(FIX_CHANGES_DEPLOY_DATA_LOOKBACK_DAYS);
        let before = read_ch_deploys(
            ch,
            project_id,
            &valid_service_strs,
            lookback_start,
            since,
            5,
        )
        .await?;
        has_deploy_data = before
            .iter()
            .any(|row| read_service_deploy_row(row).is_some());
    }

    let mut service_names = BTreeMap::new();
    for r in service_rows {
        let id = r.try_get::<Uuid, _>("_id").unwrap_or_default().to_string();
        if let Some(name) = r
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .filter(|n| !n.is_empty())
        {
            service_names.insert(id, name);
        }
    }

    Ok(FixChangesReading {
        pull_requests,
        deploys,
        has_deploy_data,
        service_names,
    })
}
