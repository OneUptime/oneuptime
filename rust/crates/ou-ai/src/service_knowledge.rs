//! What OneUptime AI learned about a service, as the service's page shows it (Node's
//! `ServiceKnowledge.readSummaryForPerson` and `ServiceKnowledgeAPI`, #7672):
//! `GET /service-knowledge/:serviceId`.
//!
//! OneUptime AI learns a service's recurring failures from its resolved incidents and alerts -
//! linked to the service, or raised by a monitor of it - whose cause is known: the root cause the
//! team recorded, the one its postmortem names, or OneUptime AI's analysis a person confirmed.
//! Each comes with the fix that worked (OneUptime AI's verified fix), the postmortems' prevention
//! takeaways and the code fixes whose production outcome is known ([`crate::ai_memory`],
//! [`crate::postmortem_memory`]). They are grouped by meaning into the failures that keep
//! happening ([`crate::meaning`]), the most frequent first.
//!
//! Everything is read with the person's own permissions: an incident, an alert, a fix or an
//! analysis they may not read is never named or counted, a private incident or alert never, and
//! a kind their role may not read at all is left out. Nothing is stored: what is known is read
//! from the records each time. It only reads.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_base_api::AuthResolver;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::ai_memory::{
    read_code_fix_outcomes, read_confirmed_analyses, read_verified_fix_details,
    select_code_fix_outcomes, CodeFixOutcome, MemorySubjectKind, VerifiedFix,
    MAX_CODE_FIX_OUTCOMES_PER_RECORD,
};
use crate::code_task::present::{utf16_len, utf16_prefix};
use crate::code_task::{assert_authenticated_project_member, next_err, resolve};
use crate::daily_limits::to_iso_string;
use crate::meaning::{rank, Score, Terms};
use crate::postmortem_memory::{
    extract, merge_unique_items, to_searchable_text, PostmortemTakeaway,
    MAX_POSTMORTEM_PREVENTION_ITEMS,
};
use crate::prompt_text;

/// The route, under `/api` (`SERVICE_KNOWLEDGE_API_PATH`).
pub const SERVICE_KNOWLEDGE_PATH: &str = "/service-knowledge/{serviceId}";
/// The most records a failure names on the page, the newest first
/// (`MAX_SERVICE_KNOWLEDGE_RECORDS`).
pub const MAX_SERVICE_KNOWLEDGE_RECORDS: usize = 3;
/// The most of a cause the page shows (`MAX_SERVICE_KNOWLEDGE_CAUSE_LENGTH`).
pub const MAX_SERVICE_KNOWLEDGE_CAUSE_LENGTH: usize = 600;
/// The most failures named for a service (`MAX_FAILURE_MODES`).
pub const MAX_FAILURE_MODES: usize = 3;
/// The most resolved incidents (or alerts) read per query (`MAX_RECORDS_READ`).
const MAX_RECORDS_READ: u32 = 100;
/// The most monitors of the service read (`MAX_MONITORS_READ`).
const MAX_MONITORS_READ: u32 = 100;
/// How alike two causes must read to be one failure: closer than a recurrence match needs, as
/// two different failures of one service share its words (`FAILURE_MODE_SIMILARITY`).
pub const FAILURE_MODE_SIMILARITY: f64 = 0.3;

/// A service the person may not read, or that is not there.
pub const SERVICE_NOT_FOUND_MESSAGE: &str =
    "This service was not found, or you may not see it. Open it again from Services.";
/// A path whose service id is no id (`readServiceIdParam`).
pub const SERVICE_ID_REFUSED_MESSAGE: &str =
    "The service's ID is missing or is not an ID. Open the service's page again and retry.";

/// What the route reads with.
#[derive(Clone)]
pub struct ServiceKnowledgeState {
    resolver: Arc<dyn AuthResolver>,
    db: Arc<PgService>,
    pool: PgPool,
}

impl ServiceKnowledgeState {
    /// Callers told apart by `resolver`; the records read with their permissions through `db`,
    /// and the project's states read as OneUptime on `pool`.
    pub fn new(resolver: Arc<dyn AuthResolver>, db: Arc<PgService>, pool: PgPool) -> Self {
        Self { resolver, db, pool }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl std::fmt::Debug for ServiceKnowledgeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceKnowledgeState")
            .finish_non_exhaustive()
    }
}

/// The route on `state`, to nest under `/api`.
pub fn build_service_knowledge_router(state: Arc<ServiceKnowledgeState>) -> Router {
    Router::new()
        .route(SERVICE_KNOWLEDGE_PATH, get(service_knowledge))
        .with_state(state)
}

/// One resolved incident or alert whose cause, postmortem takeaway, fix or code fix is known
/// (`LearnedCase`).
#[derive(Debug, Clone)]
struct LearnedCase {
    kind: MemorySubjectKind,
    id: Uuid,
    number: Option<i64>,
    title: String,
    cause: Option<String>,
    is_confirmed_analysis: bool,
    fix: Option<VerifiedFix>,
    postmortem: Option<PostmortemTakeaway>,
    code_fix_outcomes: Vec<CodeFixOutcome>,
    happened_at: DateTime<Utc>,
}

/// The cases that read as one failure, the newest first (`FailureMode`).
#[derive(Debug, Clone, Default)]
struct FailureMode {
    cases: Vec<LearnedCase>,
}

/// A resolved incident or alert of the service, as read (`RecordFacts`).
#[derive(Debug, Clone)]
struct RecordFacts {
    kind: MemorySubjectKind,
    id: Uuid,
    number: Option<i64>,
    title: String,
    root_cause: Option<String>,
    postmortem: Option<PostmortemTakeaway>,
    happened_at: DateTime<Utc>,
}

/// `GET /service-knowledge/:serviceId`: a signed-in member of the project who may read the
/// service.
async fn service_knowledge(
    State(state): State<Arc<ServiceKnowledgeState>>,
    Path(service_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = match serde_json::from_slice(&raw) {
        Ok(Value::Object(body)) => body,
        _ => Map::new(),
    };
    let params = HashMap::from([("serviceId".to_string(), service_id.clone())]);
    let props = match resolve(state.resolver.as_ref(), headers, params, &body).await {
        Ok(props) => props,
        Err(refusal) => return refusal,
    };
    let result = async {
        let project_id = assert_authenticated_project_member(&props)?;
        let service_id = read_service_id(&service_id)?;
        read_summary_for_person(&state, &props, project_id, service_id).await
    }
    .await;
    match result {
        Ok(summary) => {
            let mut response = Json(summary).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            );
            headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
            headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
            response
        }
        Err(error) => next_err(&error, &props),
    }
}

/// The service's id from the path (`readServiceIdParam`).
fn read_service_id(raw: &str) -> Result<Uuid, DbError> {
    let raw = raw.trim();
    (raw.len() == 36)
        .then(|| Uuid::parse_str(raw).ok())
        .flatten()
        .ok_or_else(|| DbError::BadData(SERVICE_ID_REFUSED_MESSAGE.to_string()))
}

/// What the page shows of the service (`readSummaryForPerson`): the service is read first, as
/// the person may read it - one they may not read is not found.
async fn read_summary_for_person(
    state: &ServiceKnowledgeState,
    props: &InteractionProps,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<Value, DbError> {
    let found = state
        .db
        .find_by(
            table("Service")?,
            query([
                ("_id", json!(service_id.to_string())),
                ("projectId", json!(project_id.to_string())),
            ]),
            Some(&select(&["_id", "name"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::NotFound(SERVICE_NOT_FOUND_MESSAGE.to_string()));
    }
    let failure_modes = read(state, props, project_id, service_id).await?;
    Ok(summarize(service_id, &failure_modes))
}

/// The page's summary of the failures (`summarize`).
fn summarize(service_id: Uuid, failure_modes: &[FailureMode]) -> Value {
    let failures: Vec<Value> = failure_modes
        .iter()
        .filter_map(|mode| {
            let newest = mode.cases.first()?;
            let cause = mode.cases.iter().find(|case| case.cause.is_some());
            let fix = mode.cases.iter().find_map(|case| case.fix.as_ref());
            let prevention = merge_unique_items(
                mode.cases.iter().map(|case| {
                    case.postmortem
                        .as_ref()
                        .map_or(&[][..], |takeaway| takeaway.prevention_takeaways.as_slice())
                }),
                MAX_POSTMORTEM_PREVENTION_ITEMS,
            );
            let outcomes: Vec<CodeFixOutcome> = mode
                .cases
                .iter()
                .flat_map(|case| case.code_fix_outcomes.iter().cloned())
                .collect();
            let code_fixes: Vec<Value> =
                select_code_fix_outcomes(&outcomes, MAX_CODE_FIX_OUTCOMES_PER_RECORD)
                    .into_iter()
                    .map(|outcome| {
                        json!({
                            "pullRequestNumber": outcome.pull_request_number,
                            "title": outcome.title,
                            "repository": outcome.repository,
                            "status": outcome.status.as_str(),
                            "productionSummary": outcome.production_summary,
                        })
                    })
                    .collect();
            let records: Vec<Value> = mode
                .cases
                .iter()
                .take(MAX_SERVICE_KNOWLEDGE_RECORDS)
                .map(|case| {
                    json!({
                        "kind": case.kind.as_str(),
                        "id": case.id.to_string(),
                        "number": case.number,
                        "title": case.title,
                        "happenedAt": to_iso_string(case.happened_at),
                    })
                })
                .collect();
            let mut failure = Map::new();
            failure.insert("count".to_string(), json!(mode.cases.len()));
            failure.insert(
                "lastSeenAt".to_string(),
                json!(to_iso_string(newest.happened_at)),
            );
            failure.insert("records".to_string(), Value::Array(records));
            failure.insert(
                "cause".to_string(),
                cause
                    .and_then(|case| case.cause.as_deref())
                    .map_or(Value::Null, |text| {
                        json!(short_text(text, MAX_SERVICE_KNOWLEDGE_CAUSE_LENGTH))
                    }),
            );
            failure.insert(
                "isConfirmedAnalysis".to_string(),
                json!(cause.is_some_and(|case| case.is_confirmed_analysis)),
            );
            failure.insert(
                "fix".to_string(),
                fix.map_or(
                    Value::Null,
                    |fix| json!({ "runbookName": fix.runbook_name, "commands": fix.commands }),
                ),
            );
            if !prevention.is_empty() {
                failure.insert("preventionTakeaways".to_string(), json!(prevention));
            }
            if !code_fixes.is_empty() {
                failure.insert("codeFixOutcomes".to_string(), Value::Array(code_fixes));
            }
            Some(Value::Object(failure))
        })
        .collect();
    json!({ "serviceId": service_id.to_string(), "failures": failures })
}

/// A text as a page shows it: embedded files left out, held to a length with "…"
/// (`shortText`).
fn short_text(text: &str, length: usize) -> String {
    let without = prompt_text::omit_embedded_data(text);
    let plain = without.text.trim();
    if utf16_len(plain) > length {
        format!("{}…", utf16_prefix(plain, length).trim_end())
    } else {
        plain.to_string()
    }
}

/// What is known about the service, as the person may read it (`ServiceKnowledge.read`, for one
/// service): its failures, at most [`MAX_FAILURE_MODES`].
async fn read(
    state: &ServiceKnowledgeState,
    props: &InteractionProps,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<Vec<FailureMode>, DbError> {
    // The monitors of the service: their incidents and alerts are the service's too.
    let monitors = read_or_nothing(
        state,
        "Monitor",
        query([
            ("projectId", json!(project_id.to_string())),
            ("services", any_of(&[service_id])),
        ]),
        relation_select(&["_id"], &["services"]),
        None,
        MAX_MONITORS_READ,
        props,
    )
    .await?;
    let monitor_ids: Vec<Uuid> = monitors
        .iter()
        .filter(|monitor| listed_ids(monitor, "services").contains(&service_id))
        .filter_map(|monitor| id_at(monitor, "_id"))
        .collect();

    let incidents = read_incidents(state, props, project_id, service_id, &monitor_ids).await?;
    let alerts = read_alerts(state, props, project_id, service_id, &monitor_ids).await?;

    let mut cases = Vec::new();
    for (kind, records) in [
        (MemorySubjectKind::Incident, incidents),
        (MemorySubjectKind::Alert, alerts),
    ] {
        let without_cause: Vec<Uuid> = records
            .iter()
            .filter(|record| {
                record
                    .root_cause
                    .as_deref()
                    .is_none_or(|cause| cause.trim().is_empty())
                    && record
                        .postmortem
                        .as_ref()
                        .and_then(|takeaway| takeaway.root_cause.as_ref())
                        .is_none()
            })
            .map(|record| record.id)
            .collect();
        let ids: Vec<Uuid> = records.iter().map(|record| record.id).collect();
        let analyses =
            read_confirmed_analyses(&state.db, props, project_id, kind, &without_cause).await;
        let fixes = read_verified_fix_details(&state.db, props, project_id, kind, &ids).await;
        let code_fixes = read_code_fix_outcomes(&state.db, props, project_id, kind, &ids).await;
        cases.extend(learn(records, &analyses, &fixes, &code_fixes));
    }
    // The newest first.
    cases.sort_by_key(|case| std::cmp::Reverse(case.happened_at));
    let mut modes = group_into_failure_modes(cases);
    modes.truncate(MAX_FAILURE_MODES);
    Ok(modes)
}

/// The records whose cause, postmortem takeaway, fix or code fix is known, as cases (`learn`):
/// the cause recorded first, then the postmortem's, then a confirmed analysis.
fn learn(
    records: Vec<RecordFacts>,
    analyses: &HashMap<Uuid, String>,
    fixes: &HashMap<Uuid, VerifiedFix>,
    code_fixes: &HashMap<Uuid, Vec<CodeFixOutcome>>,
) -> Vec<LearnedCase> {
    records
        .into_iter()
        .filter_map(|record| {
            let recorded = record
                .root_cause
                .as_deref()
                .map(str::trim)
                .filter(|cause| !cause.is_empty())
                .map(str::to_string);
            let postmortem_cause = record
                .postmortem
                .as_ref()
                .and_then(|takeaway| takeaway.root_cause.clone())
                .filter(|_| recorded.is_none());
            let analysis = analyses
                .get(&record.id)
                .cloned()
                .filter(|_| recorded.is_none() && postmortem_cause.is_none());
            let fix = fixes.get(&record.id).cloned();
            let outcomes = code_fixes.get(&record.id).cloned().unwrap_or_default();
            if recorded.is_none()
                && postmortem_cause.is_none()
                && analysis.is_none()
                && fix.is_none()
                && record.postmortem.is_none()
                && outcomes.is_empty()
            {
                return None;
            }
            Some(LearnedCase {
                kind: record.kind,
                id: record.id,
                number: record.number,
                title: record.title,
                is_confirmed_analysis: analysis.is_some(),
                cause: recorded.or(postmortem_cause).or(analysis),
                fix,
                postmortem: record.postmortem,
                code_fix_outcomes: outcomes,
                happened_at: record.happened_at,
            })
        })
        .collect()
}

/// `cases`, the newest first, grouped into the failures they read as
/// (`groupIntoFailureModes`): each case joins the failure whose newest case its cause reads most
/// like, when it reads alike enough, else starts one. The failures seen most often first, then
/// the most recently seen.
fn group_into_failure_modes(cases: Vec<LearnedCase>) -> Vec<FailureMode> {
    let mut modes: Vec<(FailureMode, Terms)> = Vec::new();
    for case in cases {
        let terms = Terms::read(
            case.cause
                .as_deref()
                .filter(|cause| !cause.is_empty())
                .map_or_else(|| fallback_text(&case), str::to_string)
                .as_str(),
        );
        let mut best: Option<(usize, Score)> = None;
        if !modes.is_empty() && !terms.is_empty() {
            let documents: Vec<Terms> = modes.iter().map(|(_, terms)| terms.clone()).collect();
            for (index, score) in rank(&terms, &documents).into_iter().enumerate() {
                if best
                    .as_ref()
                    .is_none_or(|(_, best)| score.similarity > best.similarity)
                {
                    best = Some((index, score));
                }
            }
        }
        match best {
            Some((index, score))
                if score.similarity >= FAILURE_MODE_SIMILARITY && score.is_match() =>
            {
                modes[index].0.cases.push(case);
            }
            _ => modes.push((FailureMode { cases: vec![case] }, terms)),
        }
    }
    let mut modes: Vec<FailureMode> = modes.into_iter().map(|(mode, _)| mode).collect();
    modes.sort_by(|a, b| {
        b.cases.len().cmp(&a.cases.len()).then_with(|| {
            let newest = |mode: &FailureMode| mode.cases.first().map(|case| case.happened_at);
            newest(b).cmp(&newest(a))
        })
    });
    modes
}

/// What a case reads as when no cause is known: its title, its fix, its postmortem's takeaways
/// and its code fixes' titles.
fn fallback_text(case: &LearnedCase) -> String {
    let fix = case
        .fix
        .as_ref()
        .map(|fix| fix.text.clone())
        .unwrap_or_default();
    std::iter::once(case.title.clone())
        .chain(std::iter::once(fix))
        .chain(std::iter::once(to_searchable_text(
            case.postmortem.as_ref(),
        )))
        .chain(
            case.code_fix_outcomes
                .iter()
                .map(|outcome| outcome.title.clone()),
        )
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The service's resolved incidents - linked to it, or raised by a monitor of it - as the
/// person may read them, never a private one (`readIncidents`).
async fn read_incidents(
    state: &ServiceKnowledgeState,
    props: &InteractionProps,
    project_id: Uuid,
    service_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<Vec<RecordFacts>, DbError> {
    let resolved = resolved_state_ids(&state.pool, "IncidentState", project_id).await?;
    if resolved.is_empty() {
        return Ok(Vec::new());
    }
    let read = |relation: (&'static str, Value)| {
        read_or_nothing(
            state,
            "Incident",
            query([
                ("projectId", json!(project_id.to_string())),
                ("currentIncidentStateId", any_of(&resolved)),
                relation,
            ]),
            relation_select(
                &[
                    "_id",
                    "incidentNumber",
                    "title",
                    "rootCause",
                    "postmortemNote",
                    "createdAt",
                    "isPrivate",
                ],
                &["services", "monitors"],
            ),
            Some("createdAt"),
            MAX_RECORDS_READ,
            props,
        )
    };
    let linked = read(("services", any_of(&[service_id]))).await?;
    let by_monitor = if monitor_ids.is_empty() {
        Vec::new()
    } else {
        read(("monitors", any_of(monitor_ids))).await?
    };
    let mut seen = HashSet::new();
    let mut facts = Vec::new();
    for incident in linked.iter().chain(&by_monitor) {
        let Some(id) = id_at(incident, "_id") else {
            continue;
        };
        if incident.get("isPrivate") == Some(&Value::Bool(true)) || !seen.insert(id) {
            continue;
        }
        let of_service = listed_ids(incident, "services").contains(&service_id)
            || listed_ids(incident, "monitors")
                .iter()
                .any(|monitor| monitor_ids.contains(monitor));
        if !of_service {
            continue;
        }
        facts.push(RecordFacts {
            kind: MemorySubjectKind::Incident,
            id,
            number: number_at(incident, "incidentNumber"),
            title: text_at(incident, "title")
                .filter(|title| !title.is_empty())
                .unwrap_or("Untitled")
                .to_string(),
            root_cause: text_at(incident, "rootCause").map(str::to_string),
            postmortem: extract(text_at(incident, "postmortemNote")),
            happened_at: time_at(incident, "createdAt"),
        });
    }
    Ok(facts)
}

/// The service's resolved alerts - linked to it, or raised by a monitor of it - as the person
/// may read them, never a private one (`readAlerts`).
async fn read_alerts(
    state: &ServiceKnowledgeState,
    props: &InteractionProps,
    project_id: Uuid,
    service_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<Vec<RecordFacts>, DbError> {
    let resolved = resolved_state_ids(&state.pool, "AlertState", project_id).await?;
    if resolved.is_empty() {
        return Ok(Vec::new());
    }
    let read = |relation: (&'static str, Value)| {
        read_or_nothing(
            state,
            "Alert",
            query([
                ("projectId", json!(project_id.to_string())),
                ("currentAlertStateId", any_of(&resolved)),
                relation,
            ]),
            relation_select(
                &[
                    "_id",
                    "alertNumber",
                    "title",
                    "rootCause",
                    "createdAt",
                    "isPrivate",
                    "monitorId",
                ],
                &["services"],
            ),
            Some("createdAt"),
            MAX_RECORDS_READ,
            props,
        )
    };
    let linked = read(("services", any_of(&[service_id]))).await?;
    let by_monitor = if monitor_ids.is_empty() {
        Vec::new()
    } else {
        read(("monitorId", any_of(monitor_ids))).await?
    };
    let mut seen = HashSet::new();
    let mut facts = Vec::new();
    for alert in linked.iter().chain(&by_monitor) {
        let Some(id) = id_at(alert, "_id") else {
            continue;
        };
        if alert.get("isPrivate") == Some(&Value::Bool(true)) || !seen.insert(id) {
            continue;
        }
        let of_service = listed_ids(alert, "services").contains(&service_id)
            || id_at(alert, "monitorId").is_some_and(|monitor| monitor_ids.contains(&monitor));
        if !of_service {
            continue;
        }
        facts.push(RecordFacts {
            kind: MemorySubjectKind::Alert,
            id,
            number: number_at(alert, "alertNumber"),
            title: text_at(alert, "title")
                .filter(|title| !title.is_empty())
                .unwrap_or("Untitled")
                .to_string(),
            root_cause: text_at(alert, "rootCause").map(str::to_string),
            postmortem: None,
            happened_at: time_at(alert, "createdAt"),
        });
    }
    Ok(facts)
}

/// The project's resolved incident states (`IncidentStateService.getResolvedIncidentStateIds`),
/// read as OneUptime: what the production review of a pull request tells an open incident by.
pub(crate) async fn resolved_incident_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
    resolved_state_ids(pool, "IncidentState", project_id).await
}

/// The project's resolved states of `table` (`getResolvedIncidentStateIds`,
/// `getResolvedAlertStateIds`), read as OneUptime: the state flagged resolved, and any placed at
/// or after the first one flagged.
async fn resolved_state_ids(
    pool: &PgPool,
    table: &'static str,
    project_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
    // `table` is one of two names written here, never the caller's.
    let sql = format!(
        r#"SELECT "_id" FROM "{table}"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND (COALESCE("isResolvedState", FALSE) = TRUE OR "order" >= (
                  SELECT MIN("order") FROM "{table}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE))"#
    );
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|error| DbError::Database(format!("Reading the resolved states failed: {error}")))
}

/// A read the person may not make - a role that may not read the kind, or a plan without it -
/// is a read of nothing (`MemoryReads.orNothing`).
async fn read_or_nothing(
    state: &ServiceKnowledgeState,
    table_name: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Option<&str>,
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let sort = sort.map(|column| {
        let mut sort = Map::new();
        sort.insert(column.to_string(), json!("DESC"));
        sort
    });
    match state
        .db
        .find_by(
            table(table_name)?,
            query,
            Some(&select),
            sort.as_ref(),
            0,
            limit,
            props,
            false,
        )
        .await
    {
        Ok(found) => Ok(found.rows),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The table `name`.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A query of `entries`.
fn query<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// A select of `columns`.
fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// A select of `columns` and of the ids of the records `lists` relate.
fn relation_select(columns: &[&str], lists: &[&str]) -> Map<String, Value> {
    let mut select = select(columns);
    for list in lists {
        select.insert((*list).to_string(), json!({ "_id": true }));
    }
    select
}

/// Any of `ids`.
fn any_of(ids: &[Uuid]) -> Value {
    json!({
        "_type": "Includes",
        "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
    })
}

/// The id `row` holds in `key`.
fn id_at(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// The ids of the records `row` relates in `key`.
fn listed_ids(row: &PgRow, key: &str) -> Vec<Uuid> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|related| {
            related
                .iter()
                .filter_map(ou_db_pg::relation_id::read)
                .filter_map(|id| Uuid::parse_str(&id).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The text `row` holds in `key`.
fn text_at<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// The whole number `row` holds in `key`.
fn number_at(row: &PgRow, key: &str) -> Option<i64> {
    row.get(key).and_then(|value| {
        value
            .as_i64()
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.fract() == 0.0)
                    .map(|n| n as i64)
            })
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    })
}

/// When `row` says in `key`; the epoch when it does not (`new Date(... || 0)`).
fn time_at(row: &PgRow, key: &str) -> DateTime<Utc> {
    text_at(row, key)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map_or(DateTime::<Utc>::UNIX_EPOCH, |at| at.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(title: &str, cause: Option<&str>, day: u32) -> LearnedCase {
        LearnedCase {
            kind: MemorySubjectKind::Incident,
            id: Uuid::new_v4(),
            number: Some(i64::from(day)),
            title: title.to_string(),
            cause: cause.map(str::to_string),
            is_confirmed_analysis: false,
            fix: None,
            postmortem: None,
            code_fix_outcomes: Vec::new(),
            happened_at: DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T10:00:00Z"))
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
        }
    }

    #[test]
    fn a_service_id_must_be_one() {
        let id = Uuid::new_v4();
        assert_eq!(read_service_id(&format!(" {id} ")).ok(), Some(id));
        assert_eq!(
            read_service_id("checkout").err(),
            Some(DbError::BadData(SERVICE_ID_REFUSED_MESSAGE.to_string()))
        );
        assert!(read_service_id(&id.simple().to_string()).is_err());
    }

    #[test]
    fn causes_that_read_alike_are_one_failure_the_most_frequent_first() {
        let cases = vec![
            case(
                "Checkout down",
                Some("Too many connections to the database"),
                12,
            ),
            case(
                "Disk alarm",
                Some("Disk full on db-1: no space left on device"),
                11,
            ),
            case(
                "Checkout slow",
                Some("Connection pool exhausted after the deploy"),
                10,
            ),
            case("Login errors", None, 9),
        ];
        let modes = group_into_failure_modes(cases);
        let titles: Vec<Vec<&str>> = modes
            .iter()
            .map(|mode| mode.cases.iter().map(|case| case.title.as_str()).collect())
            .collect();
        assert_eq!(
            titles,
            vec![
                vec!["Checkout down", "Checkout slow"],
                vec!["Disk alarm"],
                vec!["Login errors"]
            ]
        );
    }

    #[test]
    fn the_summary_names_the_newest_records_the_cause_and_the_fix() {
        let mut newest = case("Checkout down", None, 12);
        newest.postmortem = Some(PostmortemTakeaway {
            root_cause: None,
            contributing_factors: Vec::new(),
            prevention_takeaways: vec!["Alert on pool saturation".to_string()],
        });
        let mut older = case("Checkout slow", Some("The pool ran out"), 10);
        older.is_confirmed_analysis = true;
        older.fix = Some(VerifiedFix {
            text: "ran the runbook \"Recycle\"".to_string(),
            runbook_name: Some("Recycle".to_string()),
            commands: Vec::new(),
        });
        let service = Uuid::new_v4();
        let summary = summarize(
            service,
            &[FailureMode {
                cases: vec![newest.clone(), older.clone()],
            }],
        );
        assert_eq!(
            summary,
            json!({
                "serviceId": service.to_string(),
                "failures": [{
                    "count": 2,
                    "lastSeenAt": "2026-12-12T10:00:00.000Z",
                    "records": [
                        {
                            "kind": "incident",
                            "id": newest.id.to_string(),
                            "number": 12,
                            "title": "Checkout down",
                            "happenedAt": "2026-12-12T10:00:00.000Z"
                        },
                        {
                            "kind": "incident",
                            "id": older.id.to_string(),
                            "number": 10,
                            "title": "Checkout slow",
                            "happenedAt": "2026-12-10T10:00:00.000Z"
                        }
                    ],
                    "cause": "The pool ran out",
                    "isConfirmedAnalysis": true,
                    "fix": { "runbookName": "Recycle", "commands": [] },
                    "preventionTakeaways": ["Alert on pool saturation"]
                }]
            })
        );
    }

    #[test]
    fn a_cause_on_the_page_is_held_to_its_length() {
        let long = "word ".repeat(200);
        let shown = short_text(&long, 600);
        assert!(shown.ends_with('…'));
        assert!(utf16_len(&shown) <= 601);
        assert_eq!(short_text("  short  ", 600), "short");
    }

    #[test]
    fn a_record_says_nothing_learned_without_a_cause_fix_or_takeaway() {
        let record = |root_cause: Option<&str>| RecordFacts {
            kind: MemorySubjectKind::Alert,
            id: Uuid::new_v4(),
            number: None,
            title: "Untitled".to_string(),
            root_cause: root_cause.map(str::to_string),
            postmortem: None,
            happened_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        let learned = learn(
            vec![record(None), record(Some("  ")), record(Some("Bad config"))],
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(learned.len(), 1);
        assert_eq!(learned[0].cause.as_deref(), Some("Bad config"));
        assert!(!learned[0].is_confirmed_analysis);
    }
}
