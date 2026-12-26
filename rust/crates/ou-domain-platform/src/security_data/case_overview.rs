//! Security Events > Overview (`POST /security-case/overview`, `#16398`), as Node's
//! `SecurityCaseAPI.getOverview` answers it: the figures of the cases and detections the person
//! asking may read, in their days (`computeSecurityOverviewMetrics`), how OneUptime AI works the
//! cases (`computeSecurityAiOverviewMeasures`), and the riskiest entities
//! (`SecurityRiskiestEntitiesReader`).

use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_case_ingest::SOURCE_DETECTION_RULE;
use crate::security_case_values::{
    sorted, CaseValues, StateRow, CRITICAL_PRIORITY, HIGH_PRIORITY, PRIORITY_FLAGS, STATUS_FLAGS,
};
use crate::security_data_hooks::security_case::VERDICTS;
use crate::security_entity_risk::score::DETECTION_SOURCES;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use chrono::{DateTime, Days, Duration, NaiveTime, SecondsFormat, TimeZone, Utc};
use ou_database_agent::js::{js_trim, locale_compare};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_domain_core::cloud_shared::js_number;
use ou_tz::Tz;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) const OVERVIEW_CASE_WINDOW_DAYS: i64 = 30;
pub(super) const OVERVIEW_DETECTION_WINDOW_DAYS: i64 = 14;
const OVERVIEW_ROW_LIMIT: u32 = 5_000;
/// How many rules and tactics stand at the top of their lists.
const TOP_LIMIT: usize = 8;
/// The verdict of a case that was closed without one (`SecurityCaseVerdict.Undetermined`).
const UNDETERMINED: &str = "Undetermined";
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

/// What raised a detection. Every detection says it; one that says nothing is drawn with those
/// of the rules, so that the bars of a day add up to its number, where Node left it out of them.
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

    let raw_threshold: Option<Option<f64>> = match sqlx::query_scalar(
        r#"SELECT "securityRiskCaseThreshold"::float8
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(%project_uuid, %error, "SecurityRiskiestEntities: could not read the threshold");
            return Value::Null;
        }
    };
    let threshold = read_risk_case_threshold(raw_threshold.flatten());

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

/// The newest rows of `table_name` that `query` finds, as the person asking may read them.
async fn rows_as_caller(
    service: &PgService,
    table_name: &str,
    query: Value,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Vec<PgRow>, PlatformError> {
    let table = find_table(table_name)
        .ok_or_else(|| PlatformError::Internal(format!("There is no table {table_name}.")))?;
    let query = query.as_object().cloned().unwrap_or_default();
    let found = service
        .find_by(
            table,
            query,
            Some(&select_map(columns)),
            None,
            0,
            OVERVIEW_ROW_LIMIT,
            props,
            false,
        )
        .await
        .map_err(map_db_error)?;
    Ok(found.rows)
}

/// Loads caller-scoped Security > Overview payload from PostgreSQL. A read that fails, or that
/// the person asking may not make, fails the whole: a figure of 0 would say that there is none.
pub(super) async fn load_pg_security_case_overview(
    req: &PgOverviewRequest<'_>,
) -> Result<Value, PlatformError> {
    let project_id = req.project_id;
    let now = req.now;
    let service = req
        .state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(req.pool, req.state)));
    let props = req.headers.props()?;
    let (case_days, case_window_start) =
        build_calendar_window(now, OVERVIEW_CASE_WINDOW_DAYS, req.tz);
    let (detection_days, detection_window_start) =
        build_calendar_window(now, OVERVIEW_DETECTION_WINDOW_DAYS, req.tz);
    let since = |start: DateTime<Utc>| json!({ "_type": "GreaterThanOrEqual", "value": start.to_rfc3339() });

    let values = CaseValues::read(req.pool, req.project_uuid)
        .await
        .map_err(PlatformError::Internal)?;
    let case_columns = [
        "_id",
        "createdAt",
        "securityCasePriorityId",
        "securityCaseStatusId",
        "verdict",
        "assignedToUserId",
        "acknowledgedAt",
        "containedAt",
        "closedAt",
        "mitreTactics",
        "aiTookCaseAt",
        "aiClosedAt",
    ];
    let open_statuses = values.open_status_ids();
    let open_cases = if open_statuses.is_empty() {
        Vec::new()
    } else {
        let query = json!({
            "projectId": project_id,
            "securityCaseStatusId": { "_type": "Includes", "value": open_statuses },
        });
        rows_as_caller(&service, "SecurityCase", query, &case_columns, props).await?
    };
    let cases_in_window = rows_as_caller(
        &service,
        "SecurityCase",
        json!({ "projectId": project_id, "createdAt": since(case_window_start) }),
        &case_columns,
        props,
    )
    .await?;
    let detections = rows_as_caller(
        &service,
        "SecurityDetection",
        json!({ "projectId": project_id, "firstSeenAt": since(detection_window_start) }),
        &[
            "_id",
            "firstSeenAt",
            "createdAt",
            "source",
            "ruleName",
            "detectionRuleId",
        ],
        props,
    )
    .await?;
    let run_table = find_table("SecurityPlaybookRun")
        .ok_or_else(|| PlatformError::Internal("There is no table SecurityPlaybookRun.".into()))?;
    let waiting_runs = service
        .count_by(
            run_table,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id)),
                ("status".to_string(), json!("Waiting for Approval")),
            ]),
            None,
            props,
            false,
        )
        .await
        .map_err(map_db_error)?
        .count;
    // Without them the bar of OneUptime AI has less to say, and the page stands.
    let ai_actions = rows_as_caller(
        &service,
        "SecurityCaseAiAction",
        json!({ "projectId": project_id, "createdAt": since(case_window_start) }),
        &["_id", "status", "askedAt", "decidedAt", "undoneAt"],
        props,
    )
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(project_id, %error, "Security overview: OneUptime AI's actions could not be read");
        Vec::new()
    });
    let riskiest_entities =
        read_riskiest_entities_pg(&service, req.pool, project_id, req.project_uuid, props).await;

    let metrics = overview_metrics(&OverviewRows {
        values: &values,
        open_cases: &open_cases,
        cases_in_window: &cases_in_window,
        detections: &detections,
        case_days: &case_days,
        detection_days: &detection_days,
        tz: req.tz,
    });
    let my_open_cases = req.caller_user_id.map_or(0, |caller| {
        open_cases
            .iter()
            .filter_map(|row| row_str(row, "assignedToUserId"))
            .filter(|assigned| assigned.eq_ignore_ascii_case(caller))
            .count()
    });
    let is_truncated = [&open_cases, &cases_in_window, &detections]
        .iter()
        .any(|rows| rows.len() >= OVERVIEW_ROW_LIMIT as usize);

    Ok(json!({
        "generatedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
        "caseWindowInDays": OVERVIEW_CASE_WINDOW_DAYS,
        "detectionWindowInDays": OVERVIEW_DETECTION_WINDOW_DAYS,
        "myOpenCases": my_open_cases,
        "runsWaitingForApproval": waiting_runs,
        "isTruncated": is_truncated,
        "metrics": metrics,
        "aiMeasures": compute_ai_measures(&cases_in_window, &ai_actions, now),
        "riskiestEntities": riskiest_entities,
        "priorities": listed_values(&values.priorities, &PRIORITY_FLAGS),
        "statuses": listed_values(&values.statuses, &STATUS_FLAGS),
    }))
}

/// The project's priorities or statuses as the page reads them (`toSecurityCaseValueJson`), top
/// first: each with its built-in flags, and whether it is archived. The page draws an archived
/// one only while a case still has it.
fn listed_values(rows: &[StateRow], flags: &[&'static str]) -> Vec<Value> {
    sorted(rows)
        .iter()
        .map(|row| {
            let mut value = Map::from_iter([
                ("_id".to_string(), json!(row.id.to_string())),
                ("name".to_string(), json!(row.name)),
                (
                    "color".to_string(),
                    json!(row.color.as_deref().unwrap_or_default()),
                ),
                (
                    "order".to_string(),
                    row.order.map_or(Value::Null, js_number),
                ),
                ("isArchived".to_string(), json!(row.is_archived)),
            ]);
            for flag in flags {
                value.insert((*flag).to_string(), json!(row.flags.contains(flag)));
            }
            Value::Object(value)
        })
        .collect()
}

/// What the figures are worked out of: the project's priorities and statuses, and the rows the
/// person asking may read.
struct OverviewRows<'a> {
    values: &'a CaseValues,
    /// Every open case, whenever it opened.
    open_cases: &'a [PgRow],
    /// Every case opened in the window.
    cases_in_window: &'a [PgRow],
    /// Every detection first seen in the detections' window.
    detections: &'a [PgRow],
    case_days: &'a [String],
    detection_days: &'a [String],
    tz: Tz,
}

/// Each of `keys` with nothing counted yet.
fn nothing_yet(keys: impl IntoIterator<Item = impl ToString>) -> BTreeMap<String, u64> {
    keys.into_iter().map(|key| (key.to_string(), 0)).collect()
}

/// One more of `key`, where it is one of those counted.
fn add_one(counts: &mut BTreeMap<String, u64>, key: Option<&str>) {
    if let Some(count) = key.and_then(|key| counts.get_mut(key)) {
        *count += 1;
    }
}

/// The ids as the rows hold them.
fn texts(ids: Vec<Uuid>) -> HashSet<String> {
    ids.into_iter().map(|id| id.to_string()).collect()
}

/// A day of a chart: how much came on it, and how much of each kind.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DayCount<'a> {
    day: &'a str,
    total: u64,
    by_key: BTreeMap<String, u64>,
}

/// `days` with nothing on them yet, of the kinds `kinds`.
fn empty_days<'a>(days: &'a [String], kinds: &BTreeMap<String, u64>) -> Vec<DayCount<'a>> {
    days.iter()
        .map(|day| DayCount {
            day,
            total: 0,
            by_key: kinds.clone(),
        })
        .collect()
}

/// One more on the day `at` falls on, where it is one of `days`. A kind the chart does not draw
/// is in the day's number alone.
fn add_to_day(days: &mut [DayCount<'_>], at: Option<DateTime<Utc>>, tz: Tz, kind: Option<&str>) {
    let Some(day) = at.map(|at| day_in_timezone(at, tz)) else {
        return;
    };
    if let Some(counted) = days.iter_mut().find(|counted| counted.day == day) {
        counted.total += 1;
        add_one(&mut counted.by_key, kind);
    }
}

/// The mean minutes from the opening of the cases to what `column` says, over those that got
/// there; none where no case did.
fn mean_minutes_to(cases: &[PgRow], column: &str) -> Option<i64> {
    let spans: Vec<f64> = cases
        .iter()
        .filter_map(|row| {
            positive_span_ms(row_datetime(row, "createdAt")?, row_datetime(row, column))
        })
        .collect();
    mean_rounded_minutes(&spans)
}

/// The figures of the page, worked out of rows (`computeSecurityOverviewMetrics`). A case counts
/// by where its priority and its status sit in the project's lists, never by their names, and
/// whether or not the project still offers them: a case keeps one that was archived.
fn overview_metrics(rows: &OverviewRows<'_>) -> Value {
    let values = rows.values;
    let priorities = nothing_yet(values.priorities.iter().map(|row| row.id));
    let critical = texts(values.priorities_from_the_top(CRITICAL_PRIORITY));
    let urgent = texts(values.priorities_from_the_top(HIGH_PRIORITY));

    let mut open_by_priority = priorities.clone();
    let mut open_by_status = nothing_yet(values.open_status_ids());
    let mut unassigned_open_cases = 0_u64;
    let mut critical_open_cases = 0_u64;
    let mut high_open_cases = 0_u64;
    for row in rows.open_cases {
        let priority = row_str(row, "securityCasePriorityId");
        add_one(&mut open_by_priority, priority);
        add_one(&mut open_by_status, row_str(row, "securityCaseStatusId"));
        if priority.is_some_and(|id| critical.contains(id)) {
            critical_open_cases += 1;
        } else if priority.is_some_and(|id| urgent.contains(id)) {
            high_open_cases += 1;
        }
        // A case a team has is still nobody's until a person takes it, as in the list
        // Unassigned, which this figure opens.
        if row_str(row, "assignedToUserId").is_none() {
            unassigned_open_cases += 1;
        }
    }

    let closed = texts(values.closed_status_ids());
    let mut verdicts_in_window = nothing_yet(VERDICTS);
    let mut cases_closed_in_window = 0_u64;
    let mut cases_opened_per_day = empty_days(rows.case_days, &priorities);
    let mut tactics: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows.cases_in_window {
        if row_str(row, "securityCaseStatusId").is_some_and(|id| closed.contains(id)) {
            cases_closed_in_window += 1;
            let verdict = row_str(row, "verdict").filter(|verdict| !verdict.is_empty());
            add_one(&mut verdicts_in_window, verdict.or(Some(UNDETERMINED)));
        }
        add_to_day(
            &mut cases_opened_per_day,
            row_datetime(row, "createdAt"),
            rows.tz,
            row_str(row, "securityCasePriorityId"),
        );
        let named = row.get("mitreTactics").and_then(Value::as_array);
        for tactic in named.into_iter().flatten().filter_map(Value::as_str) {
            *tactics.entry(tactic.to_string()).or_insert(0) += 1;
        }
    }

    let mut detections_per_day = empty_days(rows.detection_days, &nothing_yet(DETECTION_SOURCES));
    for row in rows.detections {
        let source =
            normalize_overview_detection_source(row_str(row, "source").map(str::to_string));
        add_to_day(
            &mut detections_per_day,
            row_datetime(row, "firstSeenAt").or_else(|| row_datetime(row, "createdAt")),
            rows.tz,
            Some(&source),
        );
    }

    json!({
        "openCases": rows.open_cases.len(),
        "unassignedOpenCases": unassigned_open_cases,
        "openByPriority": open_by_priority,
        "openByStatus": open_by_status,
        "criticalOpenCases": critical_open_cases,
        "highOpenCases": high_open_cases,
        "casesOpenedInWindow": rows.cases_in_window.len(),
        "casesClosedInWindow": cases_closed_in_window,
        "verdictsInWindow": verdicts_in_window,
        "meanTimeToAcknowledgeInMinutes": mean_minutes_to(rows.cases_in_window, "acknowledgedAt"),
        "meanTimeToContainInMinutes": mean_minutes_to(rows.cases_in_window, "containedAt"),
        "meanTimeToCloseInMinutes": mean_minutes_to(rows.cases_in_window, "closedAt"),
        "casesOpenedPerDay": cases_opened_per_day,
        "detectionsPerDay": detections_per_day,
        "detectionsInWindow": rows.detections.len(),
        "topRules": top_rules(rows.detections),
        "topTactics": top_tactics(tactics),
    })
}

/// A rule at the top, with how many detections it raised.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RuleCount {
    rule_name: String,
    detection_rule_id: Option<String>,
    count: u64,
}

/// The rules and sources that raised the most detections, by name where they raised as many. A
/// rule is counted by its id, under the name its newest detection gives it; what has no rule, by
/// its name.
fn top_rules(detections: &[PgRow]) -> Vec<RuleCount> {
    let mut rules: Vec<RuleCount> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    for row in detections {
        let name = js_trim(row_str(row, "ruleName").unwrap_or_default());
        if name.is_empty() {
            continue;
        }
        let rule_id = row_str(row, "detectionRuleId").filter(|id| !id.is_empty());
        let key = rule_id.map_or_else(|| format!("name:{name}"), str::to_string);
        let place = *places.entry(key).or_insert_with(|| {
            rules.push(RuleCount {
                rule_name: name.to_string(),
                detection_rule_id: rule_id.map(str::to_string),
                count: 0,
            });
            rules.len() - 1
        });
        if let Some(rule) = rules.get_mut(place) {
            rule.count += 1;
        }
    }
    rules.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| locale_compare(&a.rule_name, &b.rule_name))
    });
    rules.truncate(TOP_LIMIT);
    rules
}

/// The attackers' goals most cases are mapped to, by id where as many are.
fn top_tactics(counts: BTreeMap<String, u64>) -> Vec<Value> {
    let mut tactics: Vec<(String, u64)> = counts.into_iter().collect();
    tactics.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_compare(&a.0, &b.0)));
    tactics
        .into_iter()
        .take(TOP_LIMIT)
        .map(|(tactic_id, count)| json!({ "tacticId": tactic_id, "count": count }))
        .collect()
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

#[cfg(test)]
#[path = "case_overview_tests.rs"]
mod tests;
