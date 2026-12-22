//! Member and cluster-key workflow API routes (OAuth refresh, update, manual run, run-step, samples, records, schema).

use super::*;

// ============================================================================
// POST /api/workflow-variable/{id}/refresh-oauth-token [member]
// ============================================================================

/// "Refresh now" for an OAuth 2.0 workflow variable (Node's `WorkflowVariableAPI`): a new
/// access token from its identity provider, whether or not the one it holds has expired.
/// The answer says when the new token expires, and never carries it.
pub(super) async fn handle_refresh_oauth_token(
    State(state): State<Arc<WorkflowState>>,
    Path(variable_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(refresh_oauth_token(&state, &variable_id, raw_query.as_deref(), &headers, &body).await)
}

pub(super) async fn refresh_oauth_token(
    state: &WorkflowState,
    variable_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    // `UserMiddleware.getUserMiddleware`, then `refuseWhileOff(ProductKey.Workflows)`.
    let body = parse_request_body(headers, raw_body, false)?;
    let Some(resolver) = &state.auth_resolver else {
        return Err(next_err(&DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        )));
    };
    let props = resolve_user_middleware(
        resolver.as_ref(),
        &auth_input(raw_query, headers, Some(&body)),
    )
    .await
    .map_err(|refusal| db_error_to_workflow_response(refusal.error))?;
    refuse_while_workflows_off(state).await?;
    assert_project_principal(&props).map_err(|error| next_err(&error))?;
    // `ObjectID` takes any text: a malformed id would reach PostgreSQL as one.
    let id = Uuid::parse_str(variable_id)
        .ok()
        .filter(|_| is_uuid(variable_id))
        .ok_or_else(|| {
            next_err(&DbError::BadData(
                crate::oauth2_token::VARIABLE_NOT_FOUND_MESSAGE.to_string(),
            ))
        })?;
    let token = state
        .engine
        .oauth_refresher
        .refresh_now(id, &props)
        .await
        .map_err(|refusal| match refusal {
            RefreshNowRefusal::Refused(error) => next_err(&error),
            // The identity provider's words are what the person has to fix.
            RefreshNowRefusal::NotRefreshed(error) => error_answer(error),
        })?;
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    Ok(Json(json!({
        "oauthAccessTokenExpiresAt": token.expires_at.map(iso),
        "oauthLastRefreshedAt": token.refreshed_at.map(iso),
    }))
    .into_response())
}

/// `CommonAPI.assertAuthenticatedProjectPrincipal`: someone signed in, or an API key, of
/// the project the request names.
pub(super) fn assert_project_principal(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()));
    };
    let is_someone = props.user_id.is_some() || props.user_type == UserType::Api;
    if !is_someone || props.tenant_access(&project_id).is_none() {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

// ============================================================================
// 1. POST /workflow/update/{workflowId} [cluster-key]
// ============================================================================

pub(super) async fn handle_update_workflow(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
) -> Response {
    answer(update_workflow(&state, &workflow_id, raw_query.as_deref(), &headers, peer).await)
}

/// `WorkflowAPI.updateWorkflow`: the workflow's schedule is reconciled first, then the
/// answer says what was found: no workflow, no trigger, a trigger that is no component,
/// or `Updated`.
pub(super) async fn update_workflow(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> Result<Response, Response> {
    verify_cluster_key(state, headers, peer, raw_query).await?;
    let workflow = state
        .store
        .get_workflow(workflow_id)
        .await
        .map_err(error_answer)?;
    let Some(wf) = workflow else {
        state.schedule_reconciler.lock().remove(workflow_id);
        return Ok(update_status("Workflow not found"));
    };

    // Reconcile `schedule` trigger cron (removes stale schedule if workflow is off/archived/changed).
    let active_cron =
        if wf.is_enabled && !wf.is_archived && wf.trigger_id.as_deref() == Some("schedule") {
            wf.trigger_arguments
                .get("schedule")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
    state
        .schedule_reconciler
        .lock()
        .insert(wf.id.clone(), active_cron);

    let Some(trigger_id) = wf.trigger_id.as_deref().filter(|id| !id.is_empty()) else {
        return Ok(update_status("Trigger not found in workflow"));
    };
    if state.engine.registry.get(trigger_id).is_none() {
        return Ok(update_status("Component not found"));
    }
    Ok(update_status("Updated"))
}

/// `{ "status": <status> }`, as the update route answers.
pub(super) fn update_status(status: &str) -> Response {
    (StatusCode::OK, Json(json!({ "status": status }))).into_response()
}

// ============================================================================
// 2. POST /workflow/manual/run/{workflowId} & /run-again/{workflowLogId}
// ============================================================================

pub(super) async fn handle_manual_run(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        manual_run(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// A run of a workflow someone starts by hand outside the dashboard's routes - an AI agent
/// over MCP, with an API key or as a person - and what it asks for (`handleTriggerWorkflow`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunByHandAsk {
    /// The workflow.
    pub workflow_id: String,
    /// What its trigger runs with.
    pub data: Value,
    /// Whether the steps that change things only say what they would have done.
    pub is_dry_run: bool,
    /// Whether a step fails on a `{{...}}` reference that resolves to nothing.
    pub fail_on_unresolved_references: bool,
}

/// Starts a run of a workflow by hand as `props` - a person or an API key - in the project
/// their props are for, as Node's MCP tool `trigger_workflow` started one: Run Workflow's own
/// gates (`WorkflowRunAccess.assertMayRunWorkflow`: the permission, the workflow's project,
/// what it runs as, its labels and owned scope), the record a record trigger is named by
/// looked up as them (`resolveRunRecordValues`), then the run queued
/// (`QueueWorkflow.addWorkflowToQueue`). A person's run is theirs, which lets a workflow that
/// is off run as a test run; an API key's names nobody, so an off workflow is refused, as Node
/// refused it. Unlike the routes, an API key may start one, as Node's tool let it.
pub async fn start_run_by_hand(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    props: &InteractionProps,
    ask: RunByHandAsk,
) -> Result<(), WorkflowError> {
    let member = member_from_interaction_props(props)
        .filter(|member| !member.project_id.is_empty())
        .ok_or_else(|| WorkflowError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.into()))?;
    // `assertHoldsAnyOf(WORKFLOW_RUN_PERMISSIONS)`, before anything is read.
    if !(member.can_run_workflows || member.can_edit_workflows) {
        return Err(WorkflowError::NotAuthorized(
            WORKFLOW_RUN_REFUSED_MESSAGE.into(),
        ));
    }
    // `assertInProject`: one of another project and one that does not exist are refused alike.
    let wf = store
        .get_workflow(&ask.workflow_id)
        .await?
        .filter(|wf| wf.project_id == member.project_id)
        .ok_or_else(|| WorkflowError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.into()))?;
    let access = RunByHand {
        props,
        may_edit: member.can_edit_workflows,
        may_run_only: member.can_run_workflows,
        run_only_permissions: WORKFLOW_RUN_ONLY_PERMISSIONS,
        one_step: false,
        refusal: WORKFLOW_RUN_REFUSED_MESSAGE,
    };
    store.assert_may_run_by_hand(&wf, &access).await?;
    let data = resolve_run_record_values(store, &wf, &member.project_id, props, ask.data).await?;
    let started_by_user_id = props.user_id.clone();
    let run = ExecuteWorkflowRequest {
        is_test_run: !wf.is_enabled && started_by_user_id.is_some(),
        started_by_user_id,
        is_dry_run: ask.is_dry_run,
        fail_on_unresolved_references: ask.fail_on_unresolved_references,
        ..run_request(wf.id, data)
    };
    crate::engine::enqueue_workflow_run(store, queue, run, None)
        .await
        .map(|_| ())
}

/// `ManualAPI.manuallyRunWorkflow`.
pub(super) async fn manual_run(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let member = assert_project_member(&request, raw_query, headers)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;
    // `(req.body?.data as JSONObject) || {}`; a dry run, and failing on a reference that
    // resolves to nothing, only when asked for with `true`.
    let data = request
        .body
        .get("data")
        .filter(|data| crate::js::is_truthy(data))
        .cloned()
        .unwrap_or(json!({}));
    // A record trigger runs with a record, which a person may name by its number - INC-8 -
    // rather than its ID: it is looked up in this project, with their own permissions, before
    // the run is queued (`resolveRunRecordValues`).
    let data = resolve_run_record_values(
        state.store.as_ref(),
        &wf,
        &member.project_id,
        &looked_up_as(&request, &member),
        data,
    )
    .await
    .map_err(error_answer)?;
    let run = ExecuteWorkflowRequest {
        is_dry_run: is_dry_run_asked(&request.body),
        fail_on_unresolved_references: is_fail_on_unresolved_references_asked(&request.body),
        ..member_run(wf, member, data)?
    };
    enqueue_run(state, run).await?;
    Ok(scheduled())
}

/// `req.body?.isDryRun === true`.
pub(super) fn is_dry_run_asked(body: &Value) -> bool {
    body.get("isDryRun") == Some(&Value::Bool(true))
}

/// `req.body?.failOnUnresolvedReferences === true`.
pub(super) fn is_fail_on_unresolved_references_asked(body: &Value) -> bool {
    body.get("failOnUnresolvedReferences") == Some(&Value::Bool(true))
}

/// `WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE` (Common/Types/Workflow/WorkflowRunAgain.ts).
pub(super) const WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE: &str = "This run cannot be run again, because what it started with was not kept. A test of one step, a run that started with too much to keep, and a run from before OneUptime kept these are not kept.";

/// A run `member` starts of `wf` with `data`, past the gates of
/// `QueueWorkflow.addWorkflowToQueue`: an archived workflow does not run, and one that is
/// off runs as a test run - off pauses its trigger, not a person testing it.
pub(super) fn member_run(
    wf: WorkflowDefinition,
    member: AuthenticatedMember,
    data: Value,
) -> Result<ExecuteWorkflowRequest, Response> {
    if wf.is_archived {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
        ));
    }
    Ok(ExecuteWorkflowRequest {
        is_test_run: !wf.is_enabled,
        started_by_user_id: Some(member.user_id),
        ..run_request(wf.id, data)
    })
}

pub(super) async fn handle_manual_run_again(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_log_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_again(
            &state,
            &workflow_log_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `ManualAPI.runAgain`: the run's project first, so a run of another project and one that
/// does not exist are refused alike; then whether the member may run its workflow.
pub(super) async fn run_again(
    state: &WorkflowState,
    workflow_log_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let member = assert_project_member(&request, raw_query, headers)?;
    let run = state
        .store
        .get_log(workflow_log_id)
        .await
        .map_err(error_answer)?
        .filter(|run| run.project_id == member.project_id)
        .ok_or_else(not_authorized_for_project)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, &run.workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;
    // readTriggerValues: what a run started with is kept as an object, or not at all.
    // (Node also refuses a run with no workflow, which a run here cannot be.)
    if !run.trigger_values.is_object() {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE,
        ));
    }
    enqueue_run(state, member_run(wf, member, run.trigger_values)?).await?;
    Ok(scheduled())
}

// ============================================================================
// 3. POST /workflow/run-step/{workflowId}, /step-samples, /run-records, GET /model-schema
// ============================================================================

pub(super) async fn handle_run_step(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_step(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `RunStepAPI.runSingleStep`: the step is checked before the member.
pub(super) async fn run_step(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let Some(component_id) = request
        .body
        .get("componentId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Err(json_err(StatusCode::BAD_REQUEST, "componentId is required"));
    };
    let member = assert_project_member(&request, raw_query, headers)?;
    if !member.can_edit_workflows {
        return Err(json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            WORKFLOW_STEP_RUN_REFUSED_MESSAGE,
        ));
    }
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, true).await?;
    let pinned_step_outputs = parse_pinned_step_outputs(request.body.get("pinnedStepOutputs"))?;
    let step = ExecuteWorkflowRequest {
        is_dry_run: is_dry_run_asked(&request.body),
        fail_on_unresolved_references: is_fail_on_unresolved_references_asked(&request.body),
        run_only_component_id: Some(component_id.to_string()),
        pinned_step_outputs,
        ..member_run(wf, member, json!({}))?
    };
    enqueue_run(state, step).await?;
    Ok(scheduled())
}

/// The most upstream steps a run of one step may pin (`parsePinnedStepOutputs`).
pub(super) const MAX_PINNED_STEPS: usize = 50;

/// The longest the pinned outputs may be as JSON, in UTF-16 units.
pub(super) const MAX_PINNED_STEP_OUTPUTS_LENGTH: usize = 100 * 1024;

/// The longest step id a pinned output may be keyed by.
pub(super) const MAX_STEP_ID_LENGTH: usize = 200;

/// `RunStepAPI.parsePinnedStepOutputs`: the upstream steps' outputs a run of one step starts
/// from, keyed by step id (trimmed), each an object - or `{ "returnValues": {...} }`, which
/// is unwrapped - at most [`MAX_PINNED_STEPS`] of them and shorter than 100 KB as JSON.
pub(super) fn parse_pinned_step_outputs(
    value: Option<&Value>,
) -> Result<BTreeMap<String, Value>, Response> {
    let raw = match value {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Object(raw)) => raw,
        Some(_) => return Err(bad_request(
            "Pinned step outputs must be a JSON object mapping step IDs to their return values.",
        )),
    };
    if raw.len() > MAX_PINNED_STEPS {
        return Err(bad_request(
            "Pinned step outputs can include at most 50 upstream steps.",
        ));
    }
    let serialized = crate::js::json_stringify(&Value::Object(raw.clone()));
    if crate::js::utf16_len(&serialized) > MAX_PINNED_STEP_OUTPUTS_LENGTH {
        return Err(bad_request(
            "Pinned step outputs must be smaller than 100\u{a0}KB.",
        ));
    }
    let mut normalized = BTreeMap::new();
    for (step_id, entry) in raw {
        let step_id = crate::js::js_trim(step_id);
        if step_id.is_empty() || crate::js::utf16_len(step_id) > MAX_STEP_ID_LENGTH {
            return Err(bad_request(
                "Each key in pinnedStepOutputs must be a valid step ID.",
            ));
        }
        let Some(entry) = entry.as_object() else {
            return Err(bad_request(&format!(
                "Pinned output for step \"{step_id}\" must be a JSON object."
            )));
        };
        let output = match entry.get("returnValues") {
            Some(Value::Object(return_values)) if entry.len() == 1 => return_values,
            _ => entry,
        };
        normalized.insert(step_id.to_string(), Value::Object(output.clone()));
    }
    Ok(normalized)
}

pub(super) fn bad_request(sentence: &str) -> Response {
    json_err(StatusCode::BAD_REQUEST, sentence)
}

pub(super) async fn handle_step_samples(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        step_samples(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `StepSamplesAPI.getStepSamples`, which is not behind the product switch.
pub(super) async fn step_samples(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, false).await?;
    validate_uuid(workflow_id)?;
    let wanted = parse_component_ids(request.body.get("componentIds"))?;
    let member = assert_project_member(&request, raw_query, headers)?;
    if !member.can_read_logs {
        return Err(json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            STEP_SAMPLES_READ_REFUSED_MESSAGE,
        ));
    }
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    let logs = state
        .store
        .list_logs_for_workflow(&wf.id, 10)
        .await
        .map_err(error_answer)?;

    let mut samples: BTreeMap<String, Value> = BTreeMap::new();
    for log in &logs {
        for entry in &log.step_trace {
            if !wanted.is_empty() && !wanted.contains(&entry.node_id) {
                continue;
            }
            samples
                .entry(entry.node_id.clone())
                .or_insert_with(|| redact_preview_secret_keys(&entry.return_values));
        }
    }

    Ok((StatusCode::OK, Json(json!({ "samples": samples }))).into_response())
}

/// `ObjectID.validateUUID`: an id that is no UUID is refused, quoting at most 80 of its
/// UTF-16 units (`refusedValue`).
pub(super) fn validate_uuid(id: &str) -> Result<(), Response> {
    if is_uuid(id) {
        return Ok(());
    }
    Err(bad_request(&format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )))
}

/// `ObjectID.isValidUUID`: 8-4-4-4-12 hex digits, in either case.
pub(super) fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The most of a refused value a refusal quotes (`MAX_REFUSED_VALUE_LENGTH`).
pub(super) const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// `refusedValue`: `text` when it is at most [`MAX_REFUSED_VALUE_LENGTH`] UTF-16 units,
/// else that many (one fewer rather than half a surrogate pair) and `…`.
pub(super) fn refused_value(text: &str) -> String {
    if crate::js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}\u{2026}")
}

/// The most steps one request for step samples names (`STEP_SAMPLES_MAX_COMPONENT_IDS`).
pub(super) const STEP_SAMPLES_MAX_COMPONENT_IDS: usize = 200;

/// `StepSamplesAPI.parseComponentIds`: the steps asked for, each named once, in order.
pub(super) fn parse_component_ids(value: Option<&Value>) -> Result<Vec<String>, Response> {
    const NOT_A_LIST: &str = "componentIds must be a list of step IDs.";
    let ids = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(bad_request(NOT_A_LIST)),
    };
    if ids.len() > STEP_SAMPLES_MAX_COMPONENT_IDS {
        return Err(bad_request("componentIds can name at most 200 steps."));
    }
    let mut wanted: Vec<String> = Vec::new();
    for id in ids {
        let Some(id) = id.as_str().filter(|id| {
            !crate::js::js_trim(id).is_empty() && crate::js::utf16_len(id) <= MAX_STEP_ID_LENGTH
        }) else {
            return Err(bad_request(NOT_A_LIST));
        };
        if !wanted.iter().any(|seen| seen == id) {
            wanted.push(id.to_string());
        }
    }
    Ok(wanted)
}

/// `RunRecordsAPI.parseSearch`.
pub(super) fn parse_search(value: Option<&Value>) -> Result<String, Response> {
    let search = match value {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(search)) => search,
        Some(_) => return Err(bad_request("search must be text.")),
    };
    if crate::js::utf16_len(search) > RUN_RECORD_SEARCH_MAX_LENGTH {
        return Err(bad_request(SEARCH_TOO_LONG_MESSAGE));
    }
    Ok(search.clone())
}

pub(super) fn redact_preview_secret_keys(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("password")
                    || lower.contains("authorization")
                {
                    out.insert(
                        k.clone(),
                        Value::String(WORKFLOW_LOG_REDACTED_VALUE.to_string()),
                    );
                } else {
                    out.insert(k.clone(), redact_preview_secret_keys(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_preview_secret_keys).collect()),
        other => other.clone(),
    }
}

pub(super) async fn handle_run_records(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_records(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `RunRecordsAPI.searchRunRecords`: the records Run Workflow can run a workflow with, for
/// people who may run it - Run Workflow's own gate - read with their own permissions, in the
/// workflow's project, never a private incident, alert or episode (`RunRecordSearch.search`).
pub(super) async fn run_records(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    validate_uuid(workflow_id)?;
    let search = parse_search(request.body.get("search"))?;
    let member = assert_project_member(&request, raw_query, headers)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;

    let Some((table, _)) = wf.trigger_id.as_deref().and_then(record_trigger) else {
        return Err(bad_request(NOT_A_RECORD_TRIGGER_MESSAGE));
    };
    let records = search_run_records(
        state.store.as_ref(),
        table,
        &member.project_id,
        &looked_up_as(&request, &member),
        &search,
    )
    .await
    .map_err(|error| error_answer(as_cannot_read(table, error)))?;
    Ok((StatusCode::OK, Json(json!({ "records": records }))).into_response())
}

/// Who a run's record is looked up as: the caller, as the session's resolver read them. A
/// member a test signs in by token was read by none, and holds no permission to read with.
pub(super) fn looked_up_as(
    request: &MemberRequest,
    member: &AuthenticatedMember,
) -> InteractionProps {
    request.props.clone().unwrap_or_else(|| InteractionProps {
        tenant_id: Some(member.project_id.clone()),
        ..InteractionProps::default()
    })
}

/// The record trigger events, the combined one first so its suffix is not read as
/// `on-update`'s.
pub(super) const RECORD_TRIGGER_EVENTS: [&str; 4] =
    ["on-create-or-update", "on-create", "on-update", "on-delete"];

/// The table and event of a record trigger (`getRunRecordTrigger`): `<table>-<event>`, for
/// a table whose `enableWorkflowOn` gives it that trigger.
pub(crate) fn record_trigger(
    trigger_id: &str,
) -> Option<(&'static PgTableDescriptor, &'static str)> {
    RECORD_TRIGGER_EVENTS.into_iter().find_map(|event| {
        let model_id = trigger_id.strip_suffix(event)?.strip_suffix('-')?;
        let table = find_model_table(model_id, event)?;
        Some((table, event))
    })
}

/// The table whose name in dashes is `model_id`, if it has the trigger `event`.
pub(super) fn find_model_table(model_id: &str, event: &str) -> Option<&'static PgTableDescriptor> {
    pg_tables().iter().find(|table| {
        pascal_case_to_dashes(table.table_name) == model_id && has_workflow_trigger(table, event)
    })
}

/// Whether `table`'s `enableWorkflowOn` gives it the trigger for `event`: on-create-or-update
/// takes both create and update (`hasCreateOrUpdateTrigger`).
pub(super) fn has_workflow_trigger(table: &PgTableDescriptor, event: &str) -> bool {
    match event {
        "on-create" => table.workflow_create,
        "on-update" => table.workflow_update,
        "on-delete" => table.workflow_delete,
        _ => table.workflow_create && table.workflow_update,
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelSchemaColumnDto {
    id: &'static str,
    sql_type: &'static str,
    column_type: Option<&'static str>,
    required: bool,
    nullable: bool,
    is_tenant_column: bool,
    is_system_column: bool,
    can_create: bool,
    can_update: bool,
    can_read: bool,
}

pub(super) async fn handle_model_schema(
    State(state): State<Arc<WorkflowState>>,
    Path(table_name): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Response {
    answer(model_schema(&state, &table_name, raw_query.as_deref(), &headers).await)
}

/// `ModelSchemaAPI.getModelSchema`, behind getUserMiddleware only: no member is needed,
/// but a token that is no session's is refused.
///
/// Not ported: Node's column descriptors (`describeColumns`) - titles, descriptions,
/// relations and their columns, linked records, defaults and examples, sorted by title -
/// which ou-schema-ir does not hold. These are the columns as ou-schema-ir describes them,
/// chosen by Node's access rule.
pub(super) async fn model_schema(
    state: &WorkflowState,
    table_name: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    read_session(state, raw_query, headers, None).await?;
    let Some(table) = find_pg_table(table_name) else {
        return Err(bad_request(&format!(
            "No model found for tableName: {table_name}"
        )));
    };
    // parseAccess: write only when the query says exactly that.
    let access = if express_query(raw_query).get("access") == Some(&json!("write")) {
        "write"
    } else {
        "read"
    };
    let columns: Vec<ModelSchemaColumnDto> = table
        .columns()
        .iter()
        .filter(|column| has_column_access(column, access))
        .map(|c| ModelSchemaColumnDto {
            id: c.name,
            sql_type: c.sql_type,
            column_type: c.column_type,
            required: c.required,
            nullable: c.nullable,
            is_tenant_column: table.tenant_column == Some(c.name),
            is_system_column: matches!(
                c.name,
                "_id" | "createdAt" | "updatedAt" | "deletedAt" | "version" | "createdByUserId"
            ) || c.computed,
            can_create: !c.create_permissions().is_empty(),
            can_update: !c.update_permissions().is_empty(),
            can_read: !c.read_permissions().is_empty(),
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "tableName": table.table_name,
            "access": access,
            "columns": columns
        })),
    )
        .into_response())
}

/// `hasAccess`: write is a create or update permission; read is a read permission held by
/// someone other than the current user alone.
pub(super) fn has_column_access(column: &PgColumnDescriptor, access: &str) -> bool {
    if access == "write" {
        return !column.create_permissions().is_empty() || !column.update_permissions().is_empty();
    }
    let readers = column.read_permissions();
    !readers.is_empty() && !readers.iter().all(|reader| *reader == "CurrentUser")
}
