//! `IncidentAlertAiActivityAPI` and related HTTP route handlers.

use super::*;
use crate::ai_activity::{
    canonical_log_kind, is_command_failed, outcomes_window_start, AI_INSIGHTS_MAX_PREVENTIVE,
};
use crate::ai_outcomes_data_security::{any_of, date_of, id_of, text_of, window_query};
use crate::state::{AiActivityStoreExtras, AiHeldPageRow, AiPreventiveInsightRow};
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::table_permission::{check_model_permissions, may_read_columns};
use ou_db_pg::ScopePredicate;

pub(super) const AUTO_REMEDIATION_SUGGESTION_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AUTO_REMEDIATION_SUGGESTION,
    DatabaseRequestType::Read,
);
pub(super) const RUNNER_JOB_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::RUNNER_JOB, DatabaseRequestType::Read);
/// What a Runner job ran, which fewer people read than the job (not a Viewer).
const COMMAND_TEXT_COLUMNS: [&str; 2] = ["payload", "script"];
pub(super) const AI_AGENT_TASK_PULL_REQUEST_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AI_AGENT_TASK_PULL_REQUEST,
    DatabaseRequestType::Read,
);
pub(super) const ONCALL_EXECUTION_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_EXECUTION_LOG,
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

/// The states of a finding of AI Insights that is still open.
const OPEN_FINDING_STATUSES: [&str; 3] = ["Detected", "ActionRequired", "FixOpened"];

/// `props` as they read in `project_id` alone.
fn in_project(props: &InteractionProps, project_id: &str) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        is_multi_tenant_request: false,
        ..props.clone()
    }
}

/// Computes the caller's read permissions across all tables consulted by AI Activity readers.
pub(super) fn ai_activity_access_for(
    props: &InteractionProps,
    project_id: &str,
) -> AiActivityAccess {
    // On-call and pull requests come with some plans only.
    let reader = in_project(props, project_id);
    let is_held_and_on_plan = |read: &TableAccess| {
        read.is_held(props, project_id)
            && check_model_permissions(&read.model, &reader, read.op).is_ok()
    };
    AiActivityAccess {
        can_read_incidents: INCIDENT_READ.is_held(props, project_id),
        can_read_alerts: ALERT_READ.is_held(props, project_id),
        can_read_fixes: AUTO_REMEDIATION_SUGGESTION_READ.is_held(props, project_id),
        can_read_commands: RUNNER_JOB_READ.is_held(props, project_id),
        can_read_command_text: find_table(RUNNER_JOB_READ.model.table_name)
            .is_some_and(|jobs| may_read_columns(jobs, &COMMAND_TEXT_COLUMNS, &reader)),
        can_read_pages: is_held_and_on_plan(&ONCALL_EXECUTION_LOG_READ),
        can_read_pull_requests: is_held_and_on_plan(&AI_AGENT_TASK_PULL_REQUEST_READ),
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
/// readers read them with the caller's props: their table permissions, private records, labels and
/// what the caller owns ([`readable_rows`]).
pub(super) async fn readable_ai_subjects(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    access: AiActivityAccess,
) -> Result<HashMap<(String, String), ReadableSubject>, DomainError> {
    let teams = caller_teams(state, props, project_id).await;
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
        let readable = readable_rows(state, props, project_id, &INCIDENT_READ, ids).await?;
        for inc in incidents {
            let s = ReadableSubject::from_incident(&inc);
            if readable.contains(&s.id) {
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
        let readable = readable_rows(state, props, project_id, &ALERT_READ, ids).await?;
        for alert in alerts {
            let s = ReadableSubject::from_alert(&alert);
            if readable.contains(&s.id) {
                subjects.insert(("alert".to_string(), s.id.clone()), s);
            }
        }
    }
    Ok(subjects)
}

/// A read of `columns` of the project's rows that `query` names, by `props`.
fn read_in_project<const N: usize>(
    props: &InteractionProps,
    project_id: &str,
    query: [(&str, Value); N],
    columns: &[&str],
) -> FindBy {
    let mut asked = Map::from_iter([("projectId".to_string(), json!(project_id))]);
    asked.extend(query.map(|(column, value)| (column.to_string(), value)));
    let mut read = FindBy::new(asked, in_project(props, project_id));
    let select = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)));
    read.select = Some(select.collect());
    read
}

/// The newest `limit` rows that `read` finds, by `column`.
fn newest_first(mut read: FindBy, column: &str, limit: usize) -> FindBy {
    read.sort = Some(Map::from_iter([(column.to_string(), json!("DESC"))]));
    read.limit = u32::try_from(limit).unwrap_or(u32::MAX);
    read
}

/// The rows of `table` that `read` finds through the server's record service, which holds a read to
/// what its reader may see: the permissions of their role, the labels and the ownership it is
/// limited to, and private records. None where their role or the project's plan reads none of them
/// (`readIfPermitted` of Node's AI readers).
async fn permitted_rows(
    service: &PgService,
    table: &str,
    read: FindBy,
) -> Result<Vec<PgRow>, DomainError> {
    let table = find_table(table)
        .ok_or_else(|| DomainError::Internal(format!("The schema has no table {table}.")))?;
    match service.find_with(table, read).await {
        Ok(found) => Ok(found.rows),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// The ids of `rows`, lower-cased.
fn ids_of(rows: &[PgRow]) -> HashSet<String> {
    rows.iter()
        .filter_map(|row| id_of(row.get("_id")))
        .collect()
}

/// Those of `ids` (lower-cased) whose rows of the table `read` is about the caller may read. In a
/// store without a record service (in memory) their role alone decides.
async fn readable_rows(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    read: &TableAccess,
    ids: Vec<String>,
) -> Result<HashSet<String>, DomainError> {
    if ids.is_empty() || !read.is_held(props, project_id) {
        return Ok(HashSet::new());
    }
    let Some(service) = pg_service_for_request(state) else {
        return Ok(ids.into_iter().collect());
    };
    let mut by_id = read_in_project(props, project_id, [("_id", any_of(&ids))], &["_id"]);
    by_id.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let rows = permitted_rows(&service, read.model.table_name, by_id).await?;
    Ok(ids_of(&rows))
}

/// Those of `tasks` (ids of AI runs, lower-cased) that are Code tasks the caller may read as Code
/// lists them (`AIRunOutputReadFilter.applyToRunRow`): none that carries a private incident or
/// alert they do not see. Whoever reads the incident or alert a task is about needs no permission
/// for AI runs.
async fn readable_fix_tasks(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    tasks: Vec<String>,
) -> Result<HashSet<String>, DomainError> {
    let Some(service) = pg_service_for_request(state) else {
        return Ok(tasks.into_iter().collect());
    };
    if tasks.is_empty() {
        return Ok(HashSet::new());
    }
    let root = InteractionProps::root();
    let mut by_id = read_in_project(&root, project_id, [("_id", any_of(&tasks))], &["_id"]);
    by_id.limit = u32::try_from(tasks.len()).unwrap_or(u32::MAX);
    let reader = AiRunReader::of(&in_project(props, project_id));
    by_id.narrowed_by = vec![ScopePredicate::AiRun(AiRunCondition::Run(reader))];
    Ok(ids_of(&permitted_rows(&service, "AIRun", by_id).await?))
}

/// The names of those of `ids` that the caller may read in the table `read` is about, by id: a
/// monitor or a service that they may not read is never named (`readNames`).
async fn readable_names(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    read: &TableAccess,
    ids: HashSet<String>,
) -> Result<HashMap<String, String>, DomainError> {
    let Some(service) = pg_service_for_request(state) else {
        return Ok(HashMap::new());
    };
    if ids.is_empty() || !read.is_held(props, project_id) {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = ids.into_iter().collect();
    let columns = ["_id", "name"];
    let mut by_id = read_in_project(props, project_id, [("_id", any_of(&ids))], &columns);
    by_id.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let rows = permitted_rows(&service, read.model.table_name, by_id).await?;
    let named = |row: &PgRow| Some((id_of(row.get("_id"))?, text_of(row, "name")?));
    Ok(rows.iter().filter_map(named).collect())
}

/// The newest open findings of AI Insights, as the caller finds them there.
async fn readable_open_findings(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Vec<AiPreventiveInsightRow>, DomainError> {
    let is_open = json!({ "_type": "Includes", "value": OPEN_FINDING_STATUSES });
    let columns = [
        "_id",
        "title",
        "insightType",
        "severity",
        "status",
        "lastSeenAt",
        "occurrenceCount",
    ];
    let open = read_in_project(props, project_id, [("status", is_open)], &columns);
    let newest = newest_first(open, "lastSeenAt", AI_INSIGHTS_MAX_PREVENTIVE);
    let rows = permitted_rows(service, AI_INSIGHT_READ.model.table_name, newest).await?;
    let finding = |row: &PgRow| {
        let text = |column| text_of(row, column).unwrap_or_default();
        Some(AiPreventiveInsightRow {
            id: id_of(row.get("_id"))?,
            title: text("title"),
            insight_type: text("insightType"),
            severity: text("severity"),
            status: text("status"),
            last_seen_at: date_of(row.get("lastSeenAt")),
            occurrence_count: row.get("occurrenceCount").and_then(Value::as_i64),
        })
    };
    Ok(rows.iter().filter_map(finding).collect())
}

/// The pages held for OneUptime AI since `start`, up to `end` when there is one, of the on-call
/// policies that the caller may read.
async fn readable_held_pages(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    start: DateTime<Utc>,
    end: Option<DateTime<Utc>>,
) -> Result<Vec<AiHeldPageRow>, DomainError> {
    let held = [
        ("aiHoldOutcome", json!({ "_type": "NotNull" })),
        ("createdAt", window_query(start, end)),
    ];
    let columns = [
        "_id",
        "createdAt",
        "aiHoldOutcome",
        "triggeredByIncidentId",
        "triggeredByAlertId",
    ];
    let held = read_in_project(props, project_id, held, &columns);
    let newest = newest_first(held, "createdAt", AI_OUTCOMES_SCAN_LIMIT as usize);
    let table = ONCALL_EXECUTION_LOG_READ.model.table_name;
    let rows = permitted_rows(service, table, newest).await?;
    let page = |row: &PgRow| {
        let about = |kind: &str, column: &str| Some((kind.to_string(), id_of(row.get(column))?));
        let subject = about("incident", "triggeredByIncidentId")
            .or_else(|| about("alert", "triggeredByAlertId"));
        let (subject_kind, subject_id) = subject.unzip();
        Some(AiHeldPageRow {
            id: id_of(row.get("_id"))?,
            subject_kind,
            subject_id,
            outcome: text_of(row, "aiHoldOutcome")?.trim().to_string(),
            created_at: date_of(row.get("createdAt"))?,
        })
    };
    Ok(rows.iter().filter_map(page).collect())
}

/// What AI Results counts since `start`, up to `end` when there is one, as the caller may read it:
/// the log entries about `subjects`, the pages held for OneUptime AI and the pull requests of its
/// fixes. A pull request is counted by its own row, never by the entry of its Code task: that
/// stands for it only in a store without a record service (in memory), which has no such rows.
async fn readable_outcome_rows(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    subjects: &HashMap<(String, String), ReadableSubject>,
    start: DateTime<Utc>,
    end: Option<DateTime<Utc>>,
) -> Result<(Vec<AiActivityLogEntry>, AiActivityStoreExtras), DomainError> {
    let service = pg_service_for_request(state);
    let is_counted = |log: &AiActivityLogEntry| {
        log.created_at >= start
            && end.is_none_or(|end| log.created_at <= end)
            && (service.is_none() || canonical_log_kind(&log.kind) != "FixTask")
    };
    let logs = readable_ai_logs(state, props, project_id, subjects, is_counted).await?;
    let mut extras = state
        .incidents_store
        .list_ai_activity_extras(project_id)
        .await?;
    if let Some(service) = &service {
        extras.held_pages = readable_held_pages(service, props, project_id, start, end).await?;
    }
    let fixes = &extras.pull_request_fixes;
    let ids = fixes.iter().map(|fix| fix.id.to_lowercase()).collect();
    let pull_requests = &AI_AGENT_TASK_PULL_REQUEST_READ;
    let readable = readable_rows(state, props, project_id, pull_requests, ids).await?;
    extras
        .pull_request_fixes
        .retain(|fix| readable.contains(&fix.id.to_lowercase()));
    Ok((logs, extras))
}

/// The project's AI log entries that `is_asked_for` keeps and the caller may read: each is about an
/// incident or alert of `subjects`, and they may read a fix itself, and the Code task of a fix pull
/// request.
pub(super) async fn readable_ai_logs(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    subjects: &HashMap<(String, String), ReadableSubject>,
    is_asked_for: impl Fn(&AiActivityLogEntry) -> bool,
) -> Result<Vec<AiActivityLogEntry>, DomainError> {
    let mut logs = state
        .incidents_store
        .list_ai_activity_logs(project_id)
        .await?;
    logs.retain(|log| {
        let subject = (
            log.subject_kind.to_lowercase(),
            log.subject_id.to_lowercase(),
        );
        is_asked_for(log) && subjects.contains_key(&subject)
    });
    let of_kind = |kind: &str| -> Vec<String> {
        let of_kind = logs
            .iter()
            .filter(|log| canonical_log_kind(&log.kind) == kind);
        of_kind.map(|log| log.id.to_lowercase()).collect()
    };
    let (fixes, tasks) = (of_kind("Fix"), of_kind("FixTask"));
    let suggestions = &AUTO_REMEDIATION_SUGGESTION_READ;
    let fixes = readable_rows(state, props, project_id, suggestions, fixes).await?;
    let tasks = readable_fix_tasks(state, props, project_id, tasks).await?;
    logs.retain(|log| match canonical_log_kind(&log.kind) {
        "Fix" => fixes.contains(&log.id.to_lowercase()),
        "FixTask" => tasks.contains(&log.id.to_lowercase()),
        _ => true,
    });
    Ok(logs)
}

/// Whether `log` is a command: a Runner job that OneUptime AI had run.
fn is_command(log: &AiActivityLogEntry) -> bool {
    canonical_log_kind(&log.kind) == "Command"
}

/// The ids of the Runner jobs among `logs` that `is_asked_for` keeps, lower-cased. The pages ask
/// with them which jobs the caller may read, as Node does (`IncidentAlertAiLogsReader.readCommands`,
/// `AiActivityFailedCommands`): what somebody's chat ran about an incident is theirs alone.
fn ids_of_commands(
    logs: &[AiActivityLogEntry],
    is_asked_for: impl Fn(&AiActivityLogEntry) -> bool,
) -> Vec<String> {
    let commands = logs
        .iter()
        .filter(|log| is_command(log) && is_asked_for(log));
    commands.map(|log| log.id.to_lowercase()).collect()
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
    let is_of_page = |log: &AiActivityLogEntry| log.subject_kind.eq_ignore_ascii_case(subject_kind);
    let mut logs = readable_ai_logs(&state, &props, &project_id, &subjects, is_of_page).await?;
    let commands = ids_of_commands(&logs, |_| true);
    let readable = readable_rows(&state, &props, &project_id, &RUNNER_JOB_READ, commands).await?;
    logs.retain(|log| !is_command(log) || readable.contains(&log.id.to_lowercase()));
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
    let is_of_page = |log: &AiActivityLogEntry| {
        log.subject_kind.eq_ignore_ascii_case(subject_kind) && log.created_at >= window_start
    };
    let logs = readable_ai_logs(&state, &props, &project_id, &subjects, is_of_page).await?;
    let failed = ids_of_commands(&logs, is_command_failed);
    let readable_failed =
        readable_rows(&state, &props, &project_id, &RUNNER_JOB_READ, failed).await?;
    let mut extras = state
        .incidents_store
        .list_ai_activity_extras(&project_id)
        .await?;
    if let Some(service) = pg_service_for_request(&state) {
        extras.preventive_insights = readable_open_findings(&service, &props, &project_id).await?;
    }

    let window_subjects: Vec<ReadableSubject> = subjects
        .values()
        .filter(|s| s.kind == subject_kind && s.created_at >= window_start)
        .cloned()
        .collect();

    let of_logs = logs
        .iter()
        .filter_map(|log| subjects.get(&(subject_kind.to_string(), log.subject_id.to_lowercase())));
    let told_of: Vec<&ReadableSubject> = window_subjects.iter().chain(of_logs).collect();
    let monitors = told_of.iter().flat_map(|s| s.monitor_ids.iter().cloned());
    let services = told_of.iter().flat_map(|s| s.service_ids.iter().cloned());
    let (monitors, services) = (monitors.collect(), services.collect());
    let monitor_names =
        readable_names(&state, &props, &project_id, &MONITOR_READ, monitors).await?;
    let service_names =
        readable_names(&state, &props, &project_id, &SERVICE_READ, services).await?;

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
        &readable_failed,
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
    let start = outcomes_window_start(now);
    let (logs, extras) =
        readable_outcome_rows(state, props, project_id, &subjects, start, None).await?;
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
    let start = outcomes_window_start(window_end);
    let (logs, extras) =
        readable_outcome_rows(state, props, project_id, &subjects, start, Some(window_end)).await?;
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
