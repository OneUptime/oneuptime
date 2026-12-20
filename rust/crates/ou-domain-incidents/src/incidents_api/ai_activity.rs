//! `IncidentAlertAiActivityAPI` and related HTTP route handlers.

use super::*;

pub(super) const AUTO_REMEDIATION_SUGGESTION_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AUTO_REMEDIATION_SUGGESTION,
    DatabaseRequestType::Read,
);
pub(super) const RUNNER_JOB_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::RUNNER_JOB, DatabaseRequestType::Read);
pub(super) const AI_AGENT_TASK_PULL_REQUEST_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AI_AGENT_TASK_PULL_REQUEST,
    DatabaseRequestType::Read,
);
pub(super) const LLM_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::LLM_LOG, DatabaseRequestType::Read);
pub(super) const AI_INSIGHT_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::AI_INSIGHT, DatabaseRequestType::Read);
pub(super) const DATA_SECURITY_AI_PROPOSAL_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_AI_PROPOSAL,
    DatabaseRequestType::Read,
);
pub(super) const DATA_SECURITY_AI_DECISION_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_AI_DECISION,
    DatabaseRequestType::Read,
);
pub(super) const DATA_SECURITY_ISSUE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_ISSUE,
    DatabaseRequestType::Read,
);
pub(super) const CODE_REPOSITORY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::CODE_REPOSITORY,
    DatabaseRequestType::Read,
);

pub(super) const SERVICE_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::SERVICE, DatabaseRequestType::Read);

/// Computes the caller's read permissions across all tables consulted by AI Activity readers.
pub(super) fn ai_activity_access_for(
    props: &InteractionProps,
    project_id: &str,
) -> AiActivityAccess {
    AiActivityAccess {
        can_read_incidents: INCIDENT_READ.is_held(props, project_id),
        can_read_alerts: ALERT_READ.is_held(props, project_id),
        can_read_fixes: AUTO_REMEDIATION_SUGGESTION_READ.is_held(props, project_id),
        can_read_commands: RUNNER_JOB_READ.is_held(props, project_id),
        can_read_pages: ONCALL_EXECUTION_LOG_READ.is_held(props, project_id),
        can_read_pull_requests: AI_AGENT_TASK_PULL_REQUEST_READ.is_held(props, project_id),
        can_read_models: LLM_LOG_READ.is_held(props, project_id),
        can_read_preventive_insights: AI_INSIGHT_READ.is_held(props, project_id),
        can_read_monitors: MONITOR_READ.is_held(props, project_id),
        can_read_services: SERVICE_READ.is_held(props, project_id),
        can_read_data_security_proposals: DATA_SECURITY_AI_PROPOSAL_READ.is_held(props, project_id),
        can_read_data_security_decisions: DATA_SECURITY_AI_DECISION_READ.is_held(props, project_id),
        can_read_data_security_issues: DATA_SECURITY_ISSUE_READ.is_held(props, project_id),
        can_read_code_repositories: CODE_REPOSITORY_READ.is_held(props, project_id),
    }
}

/// The read permissions of an AI log's subject kind (`"incident"` or `"alert"`).
pub(super) fn ai_subject_read_access(subject_kind: &str) -> &'static TableAccess {
    if subject_kind == "incident" {
        &INCIDENT_READ
    } else {
        &ALERT_READ
    }
}

/// Builds the map of incidents and alerts in `project_id` that the caller may read, as Node's AI
/// readers read them with the caller's props: their table permissions, private records and, on
/// a server with the app's database service, everything else that service checks - labels and
/// what the caller owns ([`readable_ids_through_service`]).
pub(super) async fn readable_ai_subjects(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    access: AiActivityAccess,
) -> Result<HashMap<(String, String), ReadableSubject>, DomainError> {
    let teams = caller_teams(state, props, project_id).await;
    let service = state.record_service();
    let mut subjects: HashMap<(String, String), ReadableSubject> = HashMap::new();
    if access.can_read_incidents {
        let incidents: Vec<_> = state
            .incidents_store
            .list_incidents(project_id)
            .await?
            .into_iter()
            .filter(|inc| can_access_related_record(&inc.privacy, project_id, props, &teams))
            .collect();
        let ids = incidents.iter().map(|inc| inc.id.to_lowercase()).collect();
        let readable =
            readable_ids_through_service(service.as_deref(), props, project_id, "Incident", ids)
                .await?;
        for inc in incidents {
            let s = ReadableSubject::from_incident(&inc);
            if readable.as_ref().is_none_or(|ids| ids.contains(&s.id)) {
                subjects.insert(("incident".to_string(), s.id.clone()), s);
            }
        }
    }
    if access.can_read_alerts {
        let alerts: Vec<_> = state
            .incidents_store
            .list_alerts(project_id)
            .await?
            .into_iter()
            .filter(|alert| can_access_related_record(&alert.privacy, project_id, props, &teams))
            .collect();
        let ids = alerts.iter().map(|alert| alert.id.to_lowercase()).collect();
        let readable =
            readable_ids_through_service(service.as_deref(), props, project_id, "Alert", ids)
                .await?;
        for alert in alerts {
            let s = ReadableSubject::from_alert(&alert);
            if readable.as_ref().is_none_or(|ids| ids.contains(&s.id)) {
                subjects.insert(("alert".to_string(), s.id.clone()), s);
            }
        }
    }
    Ok(subjects)
}

/// The ids of `ids` (lower-cased) of `table` the caller may read, read through the app's
/// database service with their props - labels, what they own and private records included - as
/// Node's AI readers read the incidents and alerts their entries are about
/// (`IncidentService.findBy` under the caller's props). A read refused for permission or plan
/// reads none. `None` on a server without the service (the in-memory stores), where the
/// store's own privacy check stands alone.
pub(super) async fn readable_ids_through_service(
    service: Option<&PgService>,
    props: &InteractionProps,
    project_id: &str,
    table: &str,
    ids: Vec<String>,
) -> Result<Option<HashSet<String>>, DomainError> {
    let Some(service) = service else {
        return Ok(None);
    };
    if ids.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let descriptor = find_table(table)
        .ok_or_else(|| DomainError::Internal(format!("The schema has no table {table}.")))?;
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match service
        .find_by(
            descriptor,
            query,
            Some(&select),
            None,
            0,
            limit,
            props,
            false,
        )
        .await
    {
        Ok(found) => Ok(Some(
            found
                .rows
                .iter()
                .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                .map(|id| id.to_lowercase())
                .collect(),
        )),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Some(HashSet::new())),
        Err(error) => Err(error.into()),
    }
}

/// The project's AI log entries whose incident/alert subject is in `subjects`.
pub(super) async fn readable_ai_logs(
    state: &IncidentsDomainState,
    project_id: &str,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> Result<Vec<AiActivityLogEntry>, DomainError> {
    let logs = state
        .incidents_store
        .list_ai_activity_logs(project_id)
        .await?
        .into_iter()
        .filter(|log| {
            subjects.contains_key(&(
                log.subject_kind.to_lowercase(),
                log.subject_id.to_lowercase(),
            ))
        })
        .collect();
    Ok(logs)
}

pub(super) async fn ai_activity_incident_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, "incident").await
}

pub(super) async fn ai_activity_alert_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, "alert").await
}

pub(super) async fn ai_activity_logs(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    subject_kind: &str,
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
    // `IncidentAlertAiLogsReader.assertCanReadSubjects`.
    ai_subject_read_access(subject_kind).assert_held(&props, &project_id, "read")?;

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

    let kinds: Option<Vec<String>> = match body_map.get("kinds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(k) = item.as_str().filter(|k| AI_LOG_KINDS.contains(k)) else {
                    return Err(DomainError::BadData(format!(
                        "kinds must be a list of: {}.",
                        AI_LOG_KINDS.join(", ")
                    )));
                };
                parsed.push(k.to_string());
            }
            Some(parsed)
        }
        Some(_) => {
            return Err(DomainError::BadData(format!(
                "kinds must be a list of: {}.",
                AI_LOG_KINDS.join(", ")
            )));
        }
    };

    let access = ai_activity_access_for(&props, &project_id);
    let subjects = readable_ai_subjects(&state, &props, &project_id, access).await?;
    let logs = readable_ai_logs(&state, &project_id, &subjects).await?;
    let body_out = build_logs_response(
        subject_kind,
        &logs,
        &subjects,
        access,
        before,
        kinds.as_deref(),
    );
    Ok(json_no_cache(&body_out))
}

pub(super) async fn ai_activity_incident_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, "incident").await
}

pub(super) async fn ai_activity_alert_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, "alert").await
}

pub(super) async fn ai_activity_insights(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    subject_kind: &str,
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
    // `IncidentAlertAiInsightsReader` asks `assertCanReadSubjects` too.
    ai_subject_read_access(subject_kind).assert_held(&props, &project_id, "read")?;

    let now = state.clock.now();
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let access = ai_activity_access_for(&props, &project_id);
    let subjects = readable_ai_subjects(&state, &props, &project_id, access).await?;
    let logs = readable_ai_logs(&state, &project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(&project_id)
        .await?;

    let window_subjects: Vec<ReadableSubject> = subjects
        .values()
        .filter(|s| s.kind == subject_kind && s.created_at >= window_start)
        .cloned()
        .collect();

    let mut monitor_names: HashMap<String, String> = HashMap::new();
    let mut service_names: HashMap<String, String> = HashMap::new();
    if access.can_read_monitors || access.can_read_services {
        for m in state.incidents_store.list_monitors(&project_id).await? {
            if access.can_read_monitors {
                monitor_names.insert(m.id.to_lowercase(), m.name);
            }
        }
        for res in state
            .incidents_store
            .list_affected_resources(&project_id)
            .await?
        {
            if res.kind.eq_ignore_ascii_case("monitor") && access.can_read_monitors {
                monitor_names
                    .entry(res.id.to_lowercase())
                    .or_insert(res.name);
            } else if res.kind.eq_ignore_ascii_case("service") && access.can_read_services {
                service_names
                    .entry(res.id.to_lowercase())
                    .or_insert(res.name);
            }
        }
    }

    let caller_uid = props.user_id.as_deref();
    let body_out = build_insights_response(
        subject_kind,
        now,
        &window_subjects,
        &logs,
        &subjects,
        &monitor_names,
        &service_names,
        &extras,
        access,
        caller_uid,
    );
    Ok(json_no_cache(&body_out))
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
    let project_id = project_id.as_str();
    let now = state.clock.now();
    let access = ai_activity_access_for(props, project_id);
    let subjects = readable_ai_subjects(state, props, project_id, access).await?;
    let logs = readable_ai_logs(state, project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(project_id)
        .await?;
    // Data Security is read through the app's database service, which the in-memory stores
    // have none of: there it is left out.
    let data_security = match state.record_service() {
        Some(service) => {
            DataSecurityReads {
                service: &service,
                props,
                project_id,
            }
            .read_all(now)
            .await?
        }
        None => DataSecurityOutcomeRows::default(),
    };
    Ok(build_outcomes_response(
        now,
        &logs,
        &subjects,
        &extras,
        access,
        &data_security,
    ))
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
    let project_id = project_id.to_lowercase();
    let project_id = project_id.as_str();
    let part = request.part.as_str();
    let outcome = request.outcome.as_str();
    let is_part_outcome = AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .any(|(name, outcomes)| *name == part && outcomes.contains(&outcome));
    if !is_part_outcome {
        return Err(DomainError::BadData(format!(
            "The outcome must be one of the outcomes of {part}, as the page counts them."
        )));
    }
    let now = state.clock.now();
    let window_end = request.window_end.filter(|end| *end < now).unwrap_or(now);
    let page_size = request.page_size.max(1);

    // The Data Security parts, its verdicts and the leaks have readers of their own.
    if let Some(data_security_part) = DataSecurityPart::of_request(part) {
        let service = state.record_service().ok_or_else(|| {
            DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
        })?;
        return DataSecurityReads {
            service: &service,
            props,
            project_id,
        }
        .read_records(
            data_security_part,
            outcome,
            window_end,
            request.skip,
            page_size,
        )
        .await;
    }

    let access = ai_activity_access_for(props, project_id);
    let subjects = readable_ai_subjects(state, props, project_id, access).await?;
    let logs = readable_ai_logs(state, project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(project_id)
        .await?;
    build_outcomes_records_response(
        part,
        outcome,
        window_end,
        request.skip,
        page_size,
        &logs,
        &subjects,
        &extras,
        access,
    )
    .ok_or_else(|| DomainError::NotAuthorized(CANNOT_READ_PART_MESSAGE.to_string()))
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
