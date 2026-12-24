//! `IncidentAlertAiActivityAPI` and related HTTP route handlers.

use super::*;
use crate::ai_activity::{
    build_outcomes, outcomes_window_start, OutcomePart, OutcomeReads,
    AI_OUTCOMES_RECORDS_PAGE_SIZE, AI_OUTCOMES_SCAN_LIMIT,
};
use crate::ai_outcomes_data_security::DataSecurityPart;
use ou_ai::activity_insights::{LogKind, PageReader};
use ou_ai::investigation_card::SubjectKind;

const LLM_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::LLM_LOG, DatabaseRequestType::Read);

/// Reads what OneUptime AI did in `project_id` as `props` may see it there.
fn page_reader(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<PageReader, DomainError> {
    let unavailable =
        || DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string());
    let service = pg_service_for_request(state).ok_or_else(unavailable)?;
    let pool = state.incidents_store.pg_pool().ok_or_else(unavailable)?;
    let id = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    Ok(PageReader {
        service,
        pool: pool.clone(),
        project_id: id,
        props: InteractionProps {
            tenant_id: Some(project_id.to_string()),
            is_multi_tenant_request: false,
            ..props.clone()
        },
    })
}

/// Refuses whoever may not read incidents, or alerts (`assertCanReadSubjects`).
fn assert_can_read_subjects(
    kind: SubjectKind,
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    let read = match kind {
        SubjectKind::Incident => &INCIDENT_READ,
        SubjectKind::Alert => &ALERT_READ,
    };
    read.assert_held(props, project_id, "read")
}

pub(super) async fn ai_activity_incident_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, SubjectKind::Incident).await
}

pub(super) async fn ai_activity_alert_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, SubjectKind::Alert).await
}

/// The kinds of entries that a request names; none when it asks for every kind.
fn log_kinds_of(asked: Option<&Value>) -> Result<Vec<LogKind>, DomainError> {
    let named: Option<Vec<LogKind>> = match asked {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| name.as_str().and_then(LogKind::named))
            .collect(),
        Some(_) => None,
    };
    named.ok_or_else(|| {
        let names = LogKind::ALL.map(LogKind::name).join(", ");
        DomainError::BadData(format!("kinds must be a list of: {names}."))
    })
}

async fn ai_activity_logs(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    kind: SubjectKind,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    assert_can_read_subjects(kind, &props, &project_id)?;

    let before: Option<DateTime<Utc>> = match body_map.get("before") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            DateTime::parse_from_rfc3339(s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| DomainError::BadData("before must be an ISO date.".to_string()))?,
        ),
        Some(_) => {
            return Err(DomainError::BadData(
                "before must be an ISO date.".to_string(),
            ))
        }
    };
    let kinds = log_kinds_of(body_map.get("kinds"))?;

    let reader = page_reader(&state, &props, &project_id)?;
    let log = reader.activity_log(kind, &kinds, before).await?;
    Ok(json_no_cache(&log))
}

pub(super) async fn ai_activity_incident_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, SubjectKind::Incident).await
}

pub(super) async fn ai_activity_alert_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, SubjectKind::Alert).await
}

async fn ai_activity_insights(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    kind: SubjectKind,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    assert_can_read_subjects(kind, &props, &project_id)?;
    let reader = page_reader(&state, &props, &project_id)?;
    let insights = reader.project_insights(kind, state.clock.now()).await?;
    Ok(json_no_cache(&insights))
}

pub(super) async fn ai_activity_outcomes(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let body_out = read_ai_outcomes(&state, &props, &project_id).await?;
    Ok(json_no_cache(&body_out))
}

/// What OneUptime AI's work came to across `project_id` (`AiOutcomesReader.read`): the
/// `AiOutcomes` of AI Results, every part read as `props` may read it and a part they may not
/// read left out (null). The route asks it for a signed-in person; the MCP server's
/// `get_ai_outcomes` for its caller, an API key too, as Node's did.
pub async fn read_ai_outcomes(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Value, DomainError> {
    let project_id = project_id.to_lowercase();
    let now = state.clock.now();
    let reader = page_reader(state, props, &project_id)?;
    let reads = OutcomeReads { by: &reader };
    let window_start = outcomes_window_start(now);
    let rows = reads
        .counted_rows(&OutcomePart::ALL, window_start, None, false)
        .await?;
    let data_security = reads.data_security_rows(now).await?;
    let can_read_models = LLM_LOG_READ.is_held(props, &project_id);
    Ok(build_outcomes(now, &rows, can_read_models, &data_security))
}

/// What a records request asks for (`AiOutcomesRecordsReadOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiOutcomeRecordsRequest {
    /// One of `AI_OUTCOMES_PARTS`.
    pub part: String,
    /// One of the part's outcomes (`AI_OUTCOMES_PART_OUTCOMES`).
    pub outcome: String,
    /// When the number was counted; now when left out, and never later than now.
    pub window_end: Option<DateTime<Utc>>,
    /// The records the reader already has.
    pub skip: usize,
    /// How many to list (`AI_OUTCOMES_RECORDS_PAGE_SIZE` on the page).
    pub page_size: usize,
}

/// The records one number of AI Results counts (`AiOutcomesReader.readRecords`, #7768): the rows
/// of its part that count under its outcome, newest first, a page at a time, each with what
/// `props` may see of it. Refused (422) for a part they may not read. The part and outcome are
/// checked against Node's lists first.
pub async fn read_ai_outcome_records(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    request: &AiOutcomeRecordsRequest,
) -> Result<Value, DomainError> {
    let part = request.part.as_str();
    let outcome = request.outcome.as_str();
    let refused = || {
        DomainError::BadData(format!(
            "The outcome must be one of the outcomes of {part}, as the page counts them."
        ))
    };
    let is_part_outcome = AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .any(|(name, outcomes)| *name == part && outcomes.contains(&outcome));
    if !is_part_outcome {
        return Err(refused());
    }
    let now = state.clock.now();
    let window_end = request.window_end.filter(|end| *end < now).unwrap_or(now);
    let page_size = request.page_size.max(1);

    let reader = page_reader(state, props, &project_id.to_lowercase())?;
    let reads = OutcomeReads { by: &reader };
    if let Some(part) = OutcomePart::of_request(part) {
        return reads
            .records(part, outcome, window_end, request.skip, page_size)
            .await;
    }
    // Data Security's parts, its verdicts and the leaks are read in their own way.
    let part = DataSecurityPart::of_request(part).ok_or_else(refused)?;
    reads
        .data_security_records(part, outcome, window_end, request.skip, page_size)
        .await
}

pub(super) async fn ai_activity_outcomes_records(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;

    let part = body_map
        .get("part")
        .and_then(Value::as_str)
        .filter(|p| AI_OUTCOMES_PARTS.contains(p))
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The part must be one of: {}.",
                AI_OUTCOMES_PARTS.join(", ")
            ))
        })?;

    // `isAiOutcomesPartOutcome`: one of the outcomes the part counts.
    let part_outcomes: &[&str] = AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .find(|(name, _)| *name == part)
        .map_or(&[], |(_, outcomes)| outcomes);
    let outcome = body_map
        .get("outcome")
        .and_then(Value::as_str)
        .filter(|o| part_outcomes.contains(o))
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The outcome must be one of the outcomes of {part}, as the page counts them."
            ))
        })?;

    let window_end: Option<DateTime<Utc>> = match body_map.get("windowEnd") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            DateTime::parse_from_rfc3339(s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| {
                    DomainError::BadData("The windowEnd field must be an ISO date.".to_string())
                })?,
        ),
        Some(_) => {
            return Err(DomainError::BadData(
                "The windowEnd field must be an ISO date.".to_string(),
            ));
        }
    };

    let skip: usize = match body_map.get("skip") {
        None | Some(Value::Null) => 0,
        Some(v) => {
            // A JavaScript whole number (`Number.isInteger`): `10.0` is one.
            let n = v
                .as_f64()
                .filter(|n| n.fract() == 0.0 && (0.0..=AI_OUTCOMES_SCAN_LIMIT as f64).contains(n))
                .ok_or_else(|| {
                    DomainError::BadData(format!(
                        "The skip field must be a whole number from 0 to {AI_OUTCOMES_SCAN_LIMIT}."
                    ))
                })?;
            n as usize
        }
    };

    let request = AiOutcomeRecordsRequest {
        part: part.to_string(),
        outcome: outcome.to_string(),
        window_end,
        skip,
        page_size: AI_OUTCOMES_RECORDS_PAGE_SIZE,
    };
    let body_out = read_ai_outcome_records(&state, &props, &project_id, &request).await?;
    Ok(json_no_cache(&body_out))
}
