//! `CodeFixRunAPI`: a code-fix run, the events it logged and its LLM calls, for the run's
//! page and its logs.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::access::{holds_any_of, select_of, table, text_at, uuid_at};
use super::{
    answer, assert_authenticated_project_member, body_of, caller, is_uuid, next_err,
    CodeTaskApiState,
};

/// The most events a run is read with (`MAX_EVENTS`): as many of its steps as of its model calls,
/// [`MAX_LLM_LOGS`], which are events of it too.
const MAX_EVENTS: u32 = 1_000;

/// The most LLM calls a run is read with (`MAX_LLM_LOGS`).
const MAX_LLM_LOGS: u32 = 500;

/// What a run is read with (`RUN_SELECT`).
const RUN_COLUMNS: [&str; 14] = [
    "_id",
    "status",
    "createdAt",
    "startedAt",
    "completedAt",
    "errorMessage",
    "triggeredByTelemetryExceptionId",
    "totalTokens",
    "codeFixTaskType",
    "taskNumber",
    "attemptCount",
    "llmCallCount",
    "toolCallCount",
    "codeRepositoryId",
];

/// What the run's page reads of its events.
const EVENT_COLUMNS: [&str; 6] = [
    "_id",
    "sequence",
    "eventType",
    "toolName",
    "resultSummary",
    "createdAt",
];

/// What its logs read of its events (`LOG_EVENT_SELECT`).
const LOG_EVENT_COLUMNS: [&str; 8] = [
    "_id",
    "sequence",
    "eventType",
    "toolName",
    "resultSummary",
    "citationId",
    "createdAt",
    "contentPayload",
];

/// What its logs read of its LLM calls (`LLM_LOG_SELECT`).
const LLM_LOG_COLUMNS: [&str; 13] = [
    "_id",
    "modelName",
    "llmProviderName",
    "status",
    "statusMessage",
    "totalTokens",
    "completionTokens",
    "cachedInputTokens",
    "cacheCreationTokens",
    "durationMs",
    "requestStartedAt",
    "requestCompletedAt",
    "createdAt",
];

/// Who reads what a run logged in full (`callerCanReadRunContent`).
const CONTENT_READERS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// A run the caller may not read, or that is not there.
const RUN_NOT_FOUND_MESSAGE: &str =
    "Code fix run not found (or it does not belong to this project).";

/// `getAccessCheckedProps`: a person in the project, which they may read.
async fn access_checked(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    run_id: &str,
    raw: &Bytes,
) -> Result<(InteractionProps, Uuid), Response> {
    let body = body_of(raw);
    let params = HashMap::from([("runId".to_string(), run_id.to_string())]);
    let mut props = caller(state, headers, params, &body).await?;
    let checked = async {
        if props.is_anonymous() || props.user_id.is_none() {
            if props.is_anonymous() {
                return Err(DbError::NotAuthenticated(
                    super::AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
                ));
            }
            return Err(DbError::NotAuthorized(
                "A logged-in user session is required.".to_string(),
            ));
        }
        if props.normalized_tenant_id().is_none() {
            return Err(DbError::BadData(
                "Project ID is required (tenantid header).".to_string(),
            ));
        }
        let project_id = assert_authenticated_project_member(&props)?;
        props.is_multi_tenant_request = false;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(project_id.to_string()));
        let project = state
            .db
            .find_by(
                table("Project")?,
                query,
                Some(&select_of(&["_id"])),
                None,
                0,
                1,
                &props,
                false,
            )
            .await?;
        if project.rows.is_empty() {
            return Err(DbError::NotAuthorized(
                "Project not found (or you do not have access to it).".to_string(),
            ));
        }
        Ok(project_id)
    }
    .await;
    match checked {
        Ok(project_id) => Ok((props, project_id)),
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// The run, when the caller may read it and its repository (`findReadableRun` and
/// `callerCanReadRunRepository`).
async fn readable_run(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    run_id: &str,
) -> Result<PgRow, DbError> {
    let not_found = || DbError::BadData(RUN_NOT_FOUND_MESSAGE.to_string());
    let run_id = Some(run_id)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(not_found)?;
    if !state
        .runs(project_id)
        .is_readable_run(run_id, props)
        .await?
    {
        return Err(not_found());
    }
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(run_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("runType".to_string(), json!("CodeFix"));
    let found = state
        .db
        .find_by(
            table("AIRun")?,
            query,
            Some(&select_of(&RUN_COLUMNS)),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let run = found.rows.into_iter().next().ok_or_else(not_found)?;
    if let Some(repository_id) = uuid_at(&run, "codeRepositoryId") {
        let readable = state
            .access(props, project_id)
            .find_readable_repository(repository_id)
            .await?;
        if readable.is_none() {
            return Err(not_found());
        }
    }
    Ok(run)
}

/// `runToJson`: the run as Node's models write it, its recipe read as Node reads it.
fn run_json(run: PgRow) -> Result<Value, DbError> {
    let recipe = CodeFixTaskType::from_database_value(text_at(&run, "codeFixTaskType").as_deref());
    let mut json = encode_row_for_wire(table("AIRun")?, run);
    json.insert("codeFixTaskType".to_string(), json!(recipe.as_str()));
    Ok(Value::Object(json))
}

/// The rows of `table_name` the query finds, as Node's models write them.
async fn read_rows(
    state: &CodeTaskApiState,
    table_name: &str,
    query: Map<String, Value>,
    columns: &[&str],
    sort: (&str, &str),
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let descriptor = table(table_name)?;
    let mut order = Map::new();
    order.insert(sort.0.to_string(), json!(sort.1));
    let found = state
        .db
        .find_by(
            descriptor,
            query,
            Some(&select_of(columns)),
            Some(&order),
            0,
            limit,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .map(|row| encode_row_for_wire(descriptor, row))
        .collect())
}

/// `POST /code-fix-run/get/:runId`: the run and its events.
pub(crate) async fn get_run(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id) = match access_checked(&state, headers, &run_id, &raw).await {
        Ok(checked) => checked,
        Err(refusal) => return refusal,
    };
    let result = async {
        let run = readable_run(&state, &props, project_id, &run_id).await?;
        let id = text_at(&run, "_id").unwrap_or_default();
        let mut query = Map::new();
        query.insert("aiRunId".to_string(), json!(id));
        let events = read_rows(
            &state,
            "AIRunEvent",
            query,
            &EVENT_COLUMNS,
            ("sequence", "ASC"),
            MAX_EVENTS,
            &InteractionProps::root(),
        )
        .await?;
        Ok(json!({
            "run": run_json(run)?,
            "events": events.into_iter().map(Value::Object).collect::<Vec<_>>(),
        }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-fix-run/logs/:runId`: the run, its events - what they logged only for a
/// Project Owner or Admin - and its LLM calls, as the caller may read them.
pub(crate) async fn get_logs(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id) = match access_checked(&state, headers, &run_id, &raw).await {
        Ok(checked) => checked,
        Err(refusal) => return refusal,
    };
    let result = async {
        let run = readable_run(&state, &props, project_id, &run_id).await?;
        let id = text_at(&run, "_id").unwrap_or_default();
        let can_read_content = holds_any_of(&props, &project_id.to_string(), &CONTENT_READERS);
        let mut query = Map::new();
        query.insert("aiRunId".to_string(), json!(id));
        let mut events = read_rows(
            &state,
            "AIRunEvent",
            query,
            &LOG_EVENT_COLUMNS,
            ("sequence", "ASC"),
            MAX_EVENTS,
            &InteractionProps::root(),
        )
        .await?;
        if !can_read_content {
            for event in &mut events {
                event.remove("contentPayload");
            }
        }
        let mut query = Map::new();
        query.insert("aiRunId".to_string(), json!(id));
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        let llm_logs = read_rows(
            &state,
            "LlmLog",
            query,
            &LLM_LOG_COLUMNS,
            ("createdAt", "ASC"),
            MAX_LLM_LOGS,
            &props,
        )
        .await?;
        Ok(json!({
            "run": run_json(run)?,
            "events": events.into_iter().map(Value::Object).collect::<Vec<_>>(),
            "llmLogs": llm_logs.into_iter().map(Value::Object).collect::<Vec<_>>(),
            "canReadContent": can_read_content,
        }))
    }
    .await;
    answer(result, &props)
}
