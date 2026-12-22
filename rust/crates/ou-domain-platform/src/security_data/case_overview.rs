//! Security Events > Overview aggregation (`POST /security-case/overview`, `#16398`).
//!
//! Computes overview metrics, timezone-aware calendar day buckets, caller-scoped
//! `PgService` counts (enforcing label/team RBAC across `SecurityCase`, `SecurityDetection`,
//! `SecurityPlaybookRun`, `SecurityCaseAiAction`, and `SecurityEntityRisk`), exact
//! `riskiestEntities`, and exact `aiMeasures` matching Node's `SecurityCaseAPI.getOverview`,
//! `SecurityRiskiestEntitiesReader`, and `SecurityAiOverviewMeasures`.

use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_case_ingest::SOURCE_DETECTION_RULE;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use chrono::{DateTime, Days, Duration, NaiveTime, TimeZone, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) const OVERVIEW_CASE_WINDOW_DAYS: i64 = 30;
pub(super) const OVERVIEW_DETECTION_WINDOW_DAYS: i64 = 14;
const OVERVIEW_ROW_LIMIT: u32 = 5_000;
const RISKIEST_ENTITY_LIMIT: u32 = 8;
const DEFAULT_RISK_CASE_THRESHOLD: i64 = 100;
const MIN_RISK_CASE_THRESHOLD: i64 = 10;
const MAX_RISK_CASE_THRESHOLD: i64 = 10_000;

const VALID_SECURITY_ENTITY_TYPES: [&str; 10] = [
    "User",
    "Host",
    "IP Address",
    "Domain",
    "URL",
    "File Hash",
    "Process",
    "Data Store",
    "Container",
    "Other",
];

/// Normalizes stored `SecurityDetection.source` for overview charts (`SecurityCaseAPI.ts`).
pub(super) fn normalize_overview_detection_source(source: Option<String>) -> String {
    match source.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => SOURCE_DETECTION_RULE.to_string(),
    }
}

/// Resolves an optional IANA timezone name from the request body, falling back to UTC.
pub(super) fn resolve_overview_timezone(body: Option<&Value>) -> Tz {
    let raw = body
        .and_then(|b| b.get("timezone"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return ou_tz::UTC;
    }
    raw.parse::<Tz>().unwrap_or(ou_tz::UTC)
}

/// Builds the last `days` calendar day keys (`YYYY-MM-DD`) in `tz` (oldest first, today last)
/// and the exact UTC instant of midnight at the start of the first calendar day.
pub(super) fn build_calendar_window(
    now: DateTime<Utc>,
    days: i64,
    tz: Tz,
) -> (Vec<String>, DateTime<Utc>) {
    let count = usize::try_from(days.max(1)).unwrap_or(1);
    let today_local = now.with_timezone(&tz).date_naive();
    let mut keys = Vec::with_capacity(count);
    let mut first_date = today_local;
    for offset in 0..count {
        let back = u64::try_from(count - 1 - offset).unwrap_or(0);
        let date = today_local
            .checked_sub_days(Days::new(back))
            .unwrap_or(today_local);
        if offset == 0 {
            first_date = date;
        }
        keys.push(date.format("%Y-%m-%d").to_string());
    }
    let midnight = first_date.and_time(NaiveTime::MIN);
    let start_utc = tz
        .from_local_datetime(&midnight)
        .earliest()
        .or_else(|| {
            // Spring-forward gap at 00:00 (e.g. America/Sao_Paulo): step forward 1 hour.
            midnight
                .checked_add_signed(Duration::hours(1))
                .and_then(|dt| tz.from_local_datetime(&dt).earliest())
        })
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| now - Duration::days(days - 1));
    (keys, start_utc)
}

fn day_in_timezone(ts: DateTime<Utc>, tz: Tz) -> String {
    ts.with_timezone(&tz).format("%Y-%m-%d").to_string()
}

fn read_risk_case_threshold(raw: Option<f64>) -> i64 {
    match raw {
        Some(n) if n.is_finite() => {
            #[allow(clippy::cast_possible_truncation)]
            let rounded = n.round() as i64;
            rounded.clamp(MIN_RISK_CASE_THRESHOLD, MAX_RISK_CASE_THRESHOLD)
        }
        _ => DEFAULT_RISK_CASE_THRESHOLD,
    }
}

fn row_str<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => obj.get("value").and_then(Value::as_str),
        _ => None,
    }
}

fn row_datetime(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    let text = row_str(row, key)?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn row_f64(row: &PgRow, key: &str) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn select_map(cols: &[&str]) -> Map<String, Value> {
    cols.iter()
        .map(|c| ((*c).to_string(), Value::Bool(true)))
        .collect()
}

struct OverviewTaxonomy {
    open_status_ids: HashSet<String>,
    critical_priority_ids: HashSet<String>,
    high_priority_ids: HashSet<String>,
    open_by_status: BTreeMap<String, u64>,
    open_by_priority: BTreeMap<String, u64>,
    statuses_json: Vec<Value>,
    priorities_json: Vec<Value>,
}

async fn load_overview_taxonomy(
    pool: &PgPool,
    project_uuid: Uuid,
) -> Result<OverviewTaxonomy, PlatformError> {
    let status_rows = sqlx::query(
        r#"SELECT "_id", "name", "slug", "color", "order",
                  "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
           FROM "SecurityCaseStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let priority_rows = sqlx::query(
        r#"SELECT "_id", "name", "slug", "color", "order",
                  "isCriticalPriority", "isHighPriority", "isMediumPriority",
                  "isLowPriority", "isInformationalPriority"
           FROM "SecurityCasePriority"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut open_status_ids = HashSet::new();
    let mut critical_priority_ids = HashSet::new();
    let mut high_priority_ids = HashSet::new();
    let mut open_by_status: BTreeMap<String, u64> = BTreeMap::new();
    let mut open_by_priority: BTreeMap<String, u64> = BTreeMap::new();
    let mut statuses_json = Vec::with_capacity(status_rows.len());
    let mut priorities_json = Vec::with_capacity(priority_rows.len());

    for r in &status_rows {
        let sid: Uuid = r
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let sid_str = sid.to_string();
        let is_closed: bool = r.try_get("isClosedStatus").unwrap_or(false);
        if !is_closed {
            open_status_ids.insert(sid_str.clone());
            open_by_status.insert(sid_str.clone(), 0);
        }
        statuses_json.push(json!({
            "_id": sid_str,
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#3b82f6".to_string()),
            "order": r.try_get::<i16, _>("order").unwrap_or(0),
            "isNewStatus": r.try_get::<bool, _>("isNewStatus").unwrap_or(false),
            "isAcknowledgedStatus": r.try_get::<bool, _>("isAcknowledgedStatus").unwrap_or(false),
            "isContainedStatus": r.try_get::<bool, _>("isContainedStatus").unwrap_or(false),
            "isClosedStatus": is_closed,
        }));
    }

    for r in &priority_rows {
        let pid: Uuid = r
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let pid_str = pid.to_string();
        let is_crit: bool = r.try_get("isCriticalPriority").unwrap_or(false);
        let is_high: bool = r.try_get("isHighPriority").unwrap_or(false);
        if is_crit {
            critical_priority_ids.insert(pid_str.clone());
        }
        if is_high {
            high_priority_ids.insert(pid_str.clone());
        }
        open_by_priority.insert(pid_str.clone(), 0);
        priorities_json.push(json!({
            "_id": pid_str,
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#f59e0b".to_string()),
            "order": r.try_get::<i16, _>("order").unwrap_or(0),
            "isCriticalPriority": is_crit,
            "isHighPriority": is_high,
            "isMediumPriority": r.try_get::<bool, _>("isMediumPriority").unwrap_or(false),
            "isLowPriority": r.try_get::<bool, _>("isLowPriority").unwrap_or(false),
            "isInformationalPriority": r.try_get::<bool, _>("isInformationalPriority").unwrap_or(false),
        }));
    }

    Ok(OverviewTaxonomy {
        open_status_ids,
        critical_priority_ids,
        high_priority_ids,
        open_by_status,
        open_by_priority,
        statuses_json,
        priorities_json,
    })
}

fn mean_rounded_minutes(spans_ms: &[f64]) -> Option<i64> {
    if spans_ms.is_empty() {
        return None;
    }
    let avg_min = (spans_ms.iter().sum::<f64>() / spans_ms.len() as f64) / 60_000.0;
    #[allow(clippy::cast_possible_truncation)]
    Some(avg_min.round() as i64)
}

fn median_rounded_minutes(spans_ms: &[f64]) -> Option<i64> {
    if spans_ms.is_empty() {
        return None;
    }
    let mut sorted = spans_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    let median_ms = if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    };
    #[allow(clippy::cast_possible_truncation)]
    Some((median_ms / 60_000.0).round() as i64)
}

fn positive_span_ms(from: DateTime<Utc>, to: Option<DateTime<Utc>>) -> Option<f64> {
    let end = to?;
    let ms = (end - from).num_milliseconds();
    (ms >= 0).then_some(ms as f64)
}

fn compute_ai_measures(cases_in_window: &[PgRow], actions: &[PgRow], now: DateTime<Utc>) -> Value {
    let mut contain_with = Vec::new();
    let mut contain_without = Vec::new();
    let mut close_with = Vec::new();
    let mut close_without = Vec::new();
    let mut cases_worked_by_ai: u64 = 0;
    let mut cases_resolved_by_ai: u64 = 0;

    for row in cases_in_window {
        let created_at = row_datetime(row, "createdAt").unwrap_or(now);
        let contained_at = row_datetime(row, "containedAt");
        let closed_at = row_datetime(row, "closedAt");
        let ai_took = row_datetime(row, "aiTookCaseAt");
        let ai_closed = row_datetime(row, "aiClosedAt");
        let is_with_ai = ai_took.is_some();

        if is_with_ai {
            cases_worked_by_ai += 1;
        }
        if ai_closed.is_some() && closed_at.is_some() {
            cases_resolved_by_ai += 1;
        }
        if let Some(span) = positive_span_ms(created_at, contained_at) {
            if is_with_ai {
                contain_with.push(span);
            } else {
                contain_without.push(span);
            }
        }
        if let Some(span) = positive_span_ms(created_at, closed_at) {
            if is_with_ai {
                close_with.push(span);
            } else {
                close_without.push(span);
            }
        }
    }

    let mut answers_ms = Vec::new();
    let mut approvals_asked: u64 = 0;
    let mut steps_undone: u64 = 0;

    for action in actions {
        let status = row_str(action, "status").unwrap_or("");
        let asked_at = row_datetime(action, "askedAt");
        let decided_at = row_datetime(action, "decidedAt");
        let undone_at = row_datetime(action, "undoneAt");
        if let Some(asked) = asked_at {
            approvals_asked += 1;
            if let Some(span) = positive_span_ms(asked, decided_at) {
                answers_ms.push(span);
            }
        }
        if status == "Undone" || undone_at.is_some() {
            steps_undone += 1;
        }
    }

    let has_activity = cases_worked_by_ai > 0 || !actions.is_empty();
    json!({
        "casesWorkedByAi": cases_worked_by_ai,
        "casesResolvedByAi": cases_resolved_by_ai,
        "meanTimeToContainWithAiInMinutes": mean_rounded_minutes(&contain_with),
        "meanTimeToContainWithoutAiInMinutes": mean_rounded_minutes(&contain_without),
        "meanTimeToCloseWithAiInMinutes": mean_rounded_minutes(&close_with),
        "meanTimeToCloseWithoutAiInMinutes": mean_rounded_minutes(&close_without),
        "approvalsAsked": approvals_asked,
        "approvalsAnswered": answers_ms.len(),
        "medianTimeToAnswerInMinutes": median_rounded_minutes(&answers_ms),
        "stepsUndone": steps_undone,
        "hasActivity": has_activity,
    })
}

async fn read_riskiest_entities_pg(
    service: &PgService,
    pool: &PgPool,
    project_id: &str,
    project_uuid: Uuid,
    props: &InteractionProps,
) -> Value {
    let Some(risk_table) = find_table("SecurityEntityRisk") else {
        return Value::Null;
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert(
        "riskScore".to_string(),
        json!({ "_type": "GreaterThan", "value": 0 }),
    );
    let select = select_map(&["_id", "entityValue", "entityType", "riskScore"]);
    let sort = Map::from_iter([("riskScore".to_string(), json!("DESC"))]);

    let rows = match service
        .find_by(
            risk_table,
            query.clone(),
            Some(&select),
            Some(&sort),
            0,
            RISKIEST_ENTITY_LIMIT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            tracing::warn!(%project_uuid, %error, "SecurityRiskiestEntities: could not read entities");
            return Value::Null;
        }
    };

    let total = match service
        .count_by(risk_table, query, None, props, false)
        .await
    {
        Ok(counted) => counted.count,
        Err(error) => {
            tracing::warn!(%project_uuid, %error, "SecurityRiskiestEntities: could not count entities");
            return Value::Null;
        }
    };

    let raw_threshold: Option<f64> = sqlx::query_scalar(
        r#"SELECT "securityRiskCaseThreshold"::float8
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let threshold = read_risk_case_threshold(raw_threshold);

    let entities: Vec<Value> = rows
        .iter()
        .filter_map(|row| {
            let value = row_str(row, "entityValue").unwrap_or("").trim().to_string();
            if value.is_empty() {
                return None;
            }
            let raw_type = row_str(row, "entityType").unwrap_or("");
            let entity_type = VALID_SECURITY_ENTITY_TYPES
                .contains(&raw_type)
                .then_some(raw_type);
            let score = row_f64(row, "riskScore")
                .map(|n| {
                    #[allow(clippy::cast_possible_truncation)]
                    let rounded = n.round() as i64;
                    rounded.max(0)
                })
                .unwrap_or(0);
            Some(json!({
                "value": value,
                "type": entity_type,
                "score": score,
            }))
        })
        .collect();

    json!({
        "threshold": threshold,
        "total": total.max(entities.len() as u64),
        "entities": entities,
    })
}

/// Context for loading the Security > Overview payload from PostgreSQL.
pub(super) struct PgOverviewRequest<'a> {
    pub(super) state: &'a PlatformDomainState,
    pub(super) pool: &'a PgPool,
    pub(super) headers: &'a RequestHeaders,
    pub(super) project_id: &'a str,
    pub(super) project_uuid: Uuid,
    pub(super) caller_user_id: Option<&'a str>,
    pub(super) now: DateTime<Utc>,
    pub(super) tz: Tz,
}

struct OverviewMetricsContext<'a> {
    caller_user_id: Option<&'a str>,
    now: DateTime<Utc>,
    tz: Tz,
    case_day_keys: &'a [String],
    detection_day_keys: &'a [String],
}

/// Loads caller-scoped Security > Overview payload from PostgreSQL.
pub(super) async fn load_pg_security_case_overview(
    req: &PgOverviewRequest<'_>,
) -> Result<Value, PlatformError> {
    let state = req.state;
    let pool = req.pool;
    let headers = req.headers;
    let project_id = req.project_id;
    let project_uuid = req.project_uuid;
    let caller_user_id = req.caller_user_id;
    let now = req.now;
    let tz = req.tz;
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let props = headers.props()?;
    let (case_day_keys, case_window_start) =
        build_calendar_window(now, OVERVIEW_CASE_WINDOW_DAYS, tz);
    let (detection_day_keys, detection_window_start) =
        build_calendar_window(now, OVERVIEW_DETECTION_WINDOW_DAYS, tz);

    let mut taxonomy = load_overview_taxonomy(pool, project_uuid).await?;
    let case_table = find_table("SecurityCase").ok_or_else(|| {
        PlatformError::Internal("SecurityCase table descriptor unavailable.".into())
    })?;
    let case_select = select_map(&[
        "_id",
        "createdAt",
        "securityCasePriorityId",
        "securityCaseStatusId",
        "verdict",
        "assignedToUserId",
        "assignedToTeamId",
        "acknowledgedAt",
        "containedAt",
        "closedAt",
        "mitreTactics",
        "aiTookCaseAt",
        "aiClosedAt",
    ]);

    let open_cases: Vec<PgRow> = if taxonomy.open_status_ids.is_empty() {
        let mut q = Map::new();
        q.insert("projectId".to_string(), json!(project_id));
        service
            .find_by(
                case_table,
                q,
                Some(&case_select),
                None,
                0,
                OVERVIEW_ROW_LIMIT,
                props,
                false,
            )
            .await
            .map_err(map_db_error)?
            .rows
            .into_iter()
            .filter(|r| row_datetime(r, "closedAt").is_none())
            .collect()
    } else {
        let mut q = Map::new();
        q.insert("projectId".to_string(), json!(project_id));
        let open_ids: Vec<String> = taxonomy.open_status_ids.iter().cloned().collect();
        q.insert(
            "securityCaseStatusId".to_string(),
            json!({ "_type": "Includes", "value": open_ids }),
        );
        service
            .find_by(
                case_table,
                q,
                Some(&case_select),
                None,
                0,
                OVERVIEW_ROW_LIMIT,
                props,
                false,
            )
            .await
            .map_err(map_db_error)?
            .rows
    };

    let mut window_case_query = Map::new();
    window_case_query.insert("projectId".to_string(), json!(project_id));
    window_case_query.insert(
        "createdAt".to_string(),
        json!({ "_type": "GreaterThanOrEqual", "value": case_window_start.to_rfc3339() }),
    );
    let cases_in_window = service
        .find_by(
            case_table,
            window_case_query,
            Some(&case_select),
            None,
            0,
            OVERVIEW_ROW_LIMIT,
            props,
            false,
        )
        .await
        .map_err(map_db_error)?
        .rows;

    let detections = match find_table("SecurityDetection") {
        Some(det_table) => {
            let mut q = Map::new();
            q.insert("projectId".to_string(), json!(project_id));
            q.insert(
                "firstSeenAt".to_string(),
                json!({ "_type": "GreaterThanOrEqual", "value": detection_window_start.to_rfc3339() }),
            );
            let sel = select_map(&[
                "_id",
                "firstSeenAt",
                "createdAt",
                "source",
                "ruleName",
                "detectionRuleId",
            ]);
            service
                .find_by(
                    det_table,
                    q,
                    Some(&sel),
                    None,
                    0,
                    OVERVIEW_ROW_LIMIT,
                    props,
                    false,
                )
                .await
                .map(|found| found.rows)
                .unwrap_or_default()
        }
        None => Vec::new(),
    };

    let waiting_runs: u64 = match find_table("SecurityPlaybookRun") {
        Some(run_table) => {
            let mut q = Map::new();
            q.insert("projectId".to_string(), json!(project_id));
            q.insert("status".to_string(), json!("Waiting for Approval"));
            service
                .count_by(run_table, q, None, props, false)
                .await
                .map(|c| c.count)
                .unwrap_or(0)
        }
        None => 0,
    };

    let ai_actions: Vec<PgRow> = match find_table("SecurityCaseAiAction") {
        Some(action_table) => {
            let mut q = Map::new();
            q.insert("projectId".to_string(), json!(project_id));
            q.insert(
                "createdAt".to_string(),
                json!({ "_type": "GreaterThanOrEqual", "value": case_window_start.to_rfc3339() }),
            );
            let sel = select_map(&["_id", "status", "askedAt", "decidedAt", "undoneAt"]);
            service
                .find_by(
                    action_table,
                    q,
                    Some(&sel),
                    None,
                    0,
                    OVERVIEW_ROW_LIMIT,
                    props,
                    false,
                )
                .await
                .map(|found| found.rows)
                .unwrap_or_default()
        }
        None => Vec::new(),
    };

    let riskiest_entities =
        read_riskiest_entities_pg(&service, pool, project_id, project_uuid, props).await;

    let metrics_ctx = OverviewMetricsContext {
        caller_user_id,
        now,
        tz,
        case_day_keys: &case_day_keys,
        detection_day_keys: &detection_day_keys,
    };
    let (metrics, my_open_cases) = compute_overview_metrics(
        &open_cases,
        &cases_in_window,
        &detections,
        &metrics_ctx,
        &mut taxonomy,
    );
    let ai_measures = compute_ai_measures(&cases_in_window, &ai_actions, now);
    let is_truncated = open_cases.len() >= OVERVIEW_ROW_LIMIT as usize
        || cases_in_window.len() >= OVERVIEW_ROW_LIMIT as usize
        || detections.len() >= OVERVIEW_ROW_LIMIT as usize;

    Ok(json!({
        "projectId": project_id,
        "generatedAt": now.to_rfc3339(),
        "caseWindowInDays": OVERVIEW_CASE_WINDOW_DAYS,
        "detectionWindowInDays": OVERVIEW_DETECTION_WINDOW_DAYS,
        "myOpenCases": my_open_cases,
        "runsWaitingForApproval": waiting_runs,
        "isTruncated": is_truncated,
        "totalCases": cases_in_window.len().max(open_cases.len()),
        "metrics": metrics,
        "aiMeasures": ai_measures,
        "riskiestEntities": riskiest_entities,
        "priorities": taxonomy.priorities_json,
        "statuses": taxonomy.statuses_json,
    }))
}

fn compute_overview_metrics(
    open_cases: &[PgRow],
    cases_in_window: &[PgRow],
    detections: &[PgRow],
    ctx: &OverviewMetricsContext<'_>,
    taxonomy: &mut OverviewTaxonomy,
) -> (Value, u64) {
    let caller_user_id = ctx.caller_user_id;
    let now = ctx.now;
    let tz = ctx.tz;
    let case_day_keys = ctx.case_day_keys;
    let detection_day_keys = ctx.detection_day_keys;
    let mut open_cases_count: u64 = 0;
    let mut unassigned_open: u64 = 0;
    let mut my_open: u64 = 0;
    let mut critical_open: u64 = 0;
    let mut high_open: u64 = 0;

    for row in open_cases {
        open_cases_count += 1;
        let st_id = row_str(row, "securityCaseStatusId")
            .unwrap_or("")
            .to_string();
        let pr_id = row_str(row, "securityCasePriorityId")
            .unwrap_or("")
            .to_string();
        let assigned_user = row_str(row, "assignedToUserId");
        let assigned_team = row_str(row, "assignedToTeamId");
        if assigned_user.is_none() && assigned_team.is_none() {
            unassigned_open += 1;
        }
        if let (Some(caller), Some(assigned)) = (caller_user_id, assigned_user) {
            if caller.eq_ignore_ascii_case(assigned) {
                my_open += 1;
            }
        }
        *taxonomy.open_by_status.entry(st_id).or_insert(0) += 1;
        *taxonomy.open_by_priority.entry(pr_id.clone()).or_insert(0) += 1;
        if taxonomy.critical_priority_ids.contains(&pr_id) {
            critical_open += 1;
        } else if taxonomy.high_priority_ids.contains(&pr_id) {
            high_open += 1;
        }
    }

    let mut cases_opened_in_window: u64 = 0;
    let mut cases_closed_in_window: u64 = 0;
    let mut verdicts_in_window: BTreeMap<String, u64> = BTreeMap::new();
    let mut ack_mins: Vec<f64> = Vec::new();
    let mut contain_mins: Vec<f64> = Vec::new();
    let mut close_mins: Vec<f64> = Vec::new();
    let mut tactic_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut cases_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)> = case_day_keys
        .iter()
        .map(|d| (d.clone(), (0u64, BTreeMap::new())))
        .collect();

    for row in cases_in_window {
        let created_at = row_datetime(row, "createdAt").unwrap_or(now);
        let pr_id = row_str(row, "securityCasePriorityId")
            .unwrap_or("")
            .to_string();
        let ack_at = row_datetime(row, "acknowledgedAt");
        let contain_at = row_datetime(row, "containedAt");
        let closed_at = row_datetime(row, "closedAt");
        let verdict = row_str(row, "verdict")
            .map(str::trim)
            .filter(|s| !s.is_empty());

        cases_opened_in_window += 1;
        if closed_at.is_some() {
            cases_closed_in_window += 1;
        }
        if let Some(v) = verdict {
            *verdicts_in_window.entry(v.to_string()).or_insert(0) += 1;
        }
        if let Some(ms) = positive_span_ms(created_at, ack_at) {
            ack_mins.push(ms / 60_000.0);
        }
        if let Some(ms) = positive_span_ms(created_at, contain_at) {
            contain_mins.push(ms / 60_000.0);
        }
        if let Some(ms) = positive_span_ms(created_at, closed_at) {
            close_mins.push(ms / 60_000.0);
        }
        let day = day_in_timezone(created_at, tz);
        if let Some(entry) = cases_per_day.get_mut(&day) {
            entry.0 += 1;
            *entry.1.entry(pr_id).or_insert(0) += 1;
        }
        if let Some(Value::Array(tactics)) = row.get("mitreTactics") {
            for tactic in tactics.iter().filter_map(Value::as_str) {
                *tactic_counts.entry(tactic.to_string()).or_insert(0) += 1;
            }
        }
    }

    let mut det_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)> = detection_day_keys
        .iter()
        .map(|d| (d.clone(), (0u64, BTreeMap::new())))
        .collect();
    let mut rule_counts: BTreeMap<String, (String, Option<String>, u64)> = BTreeMap::new();
    for det in detections {
        let ts = row_datetime(det, "firstSeenAt")
            .or_else(|| row_datetime(det, "createdAt"))
            .unwrap_or(now);
        let src = normalize_overview_detection_source(row_str(det, "source").map(String::from));
        let day = day_in_timezone(ts, tz);
        if let Some(bucket) = det_per_day.get_mut(&day) {
            bucket.0 += 1;
            *bucket.1.entry(src).or_insert(0) += 1;
        }
        if let Some(rname) = row_str(det, "ruleName")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let rid = row_str(det, "detectionRuleId").map(String::from);
            let key = rid.clone().unwrap_or_else(|| format!("name:{rname}"));
            let entry = rule_counts
                .entry(key)
                .or_insert_with(|| (rname.to_string(), rid, 0));
            entry.2 += 1;
        }
    }

    let mean = |vals: &[f64]| -> Option<f64> {
        (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
    };

    let mut top_rules: Vec<Value> = rule_counts
        .into_values()
        .map(|(rule_name, rid, count)| {
            json!({ "ruleName": rule_name, "detectionRuleId": rid, "count": count })
        })
        .collect();
    top_rules.sort_by(|a, b| {
        let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
        let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
        cb.cmp(&ca)
    });
    top_rules.truncate(10);

    let mut top_tactics: Vec<Value> = tactic_counts
        .into_iter()
        .map(|(tactic_id, count)| json!({ "tacticId": tactic_id, "count": count }))
        .collect();
    top_tactics.sort_by(|a, b| {
        let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
        let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
        cb.cmp(&ca)
    });
    top_tactics.truncate(10);

    let cases_opened_per_day: Vec<Value> = case_day_keys
        .iter()
        .map(|d| {
            let (total, by_key) = cases_per_day.get(d).cloned().unwrap_or_default();
            json!({ "day": d, "total": total, "byKey": by_key })
        })
        .collect();
    let detections_per_day: Vec<Value> = detection_day_keys
        .iter()
        .map(|d| {
            let (total, by_key) = det_per_day.get(d).cloned().unwrap_or_default();
            json!({ "day": d, "total": total, "byKey": by_key })
        })
        .collect();

    let metrics = json!({
        "openCases": open_cases_count,
        "unassignedOpenCases": unassigned_open,
        "openByPriority": taxonomy.open_by_priority,
        "openByStatus": taxonomy.open_by_status,
        "criticalOpenCases": critical_open,
        "highOpenCases": high_open,
        "casesOpenedInWindow": cases_opened_in_window,
        "casesClosedInWindow": cases_closed_in_window,
        "verdictsInWindow": verdicts_in_window,
        "meanTimeToAcknowledgeInMinutes": mean(&ack_mins),
        "meanTimeToContainInMinutes": mean(&contain_mins),
        "meanTimeToCloseInMinutes": mean(&close_mins),
        "casesOpenedPerDay": cases_opened_per_day,
        "detectionsPerDay": detections_per_day,
        "detectionsInWindow": detections.len(),
        "topRules": top_rules,
        "topTactics": top_tactics,
    });
    (metrics, my_open)
}

/// Empty `aiMeasures` payload matching `parseSecurityAiOverviewMeasures` (used by in-memory fallback).
pub(super) fn empty_ai_measures_json() -> Value {
    json!({
        "casesWorkedByAi": 0,
        "casesResolvedByAi": 0,
        "meanTimeToContainWithAiInMinutes": null,
        "meanTimeToContainWithoutAiInMinutes": null,
        "meanTimeToCloseWithAiInMinutes": null,
        "meanTimeToCloseWithoutAiInMinutes": null,
        "approvalsAsked": 0,
        "approvalsAnswered": 0,
        "medianTimeToAnswerInMinutes": null,
        "stepsUndone": 0,
        "hasActivity": false,
    })
}

/// Empty `riskiestEntities` payload matching `parseRiskiestEntities` (used by in-memory fallback).
pub(super) fn empty_riskiest_entities_json() -> Value {
    json!({
        "threshold": DEFAULT_RISK_CASE_THRESHOLD,
        "total": 0,
        "entities": [],
    })
}
