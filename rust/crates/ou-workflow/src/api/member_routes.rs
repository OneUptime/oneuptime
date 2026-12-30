//! Member and cluster-key workflow API routes (OAuth refresh, update, manual run, run-step, samples, records, schema).

use std::collections::BTreeSet;

use ou_schema_ir::{
    effective_pg_column_create_permissions, effective_pg_column_read_permissions,
    effective_pg_column_update_permissions, PgRelationDescriptor,
};

use super::step_samples::{
    collect_step_samples, sampled_component_ids, StepSampleRun, STEP_SAMPLES_MAX_RUNS,
    STEP_SAMPLES_PAGE_SIZE,
};
use super::*;
use crate::scheduler::WorkflowScheduler;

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
    let body = parse_request_body(headers, raw_body)?;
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
) -> Response {
    answer(update_workflow(&state, &workflow_id).await)
}

/// `WorkflowAPI.updateWorkflow`: the workflow's schedule is reconciled first - its logs say so
/// when it cannot be read - then the answer says what was found: no workflow, no trigger, a
/// trigger that is no component, or `Updated`.
pub(super) async fn update_workflow(
    state: &WorkflowState,
    workflow_id: &str,
) -> Result<Response, Response> {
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
    // The save is made by now, so what fails here is not the save's to answer with.
    let store = state.store.as_ref();
    if let Err(err) = WorkflowScheduler::take_saved(store, &wf.id, Utc::now()).await {
        tracing::error!(workflow_id = %wf.id, %err, "Could not take a workflow's schedule as it was saved; the next minute does");
    }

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
    if !member.can_run_workflows {
        return Err(WorkflowError::NotAuthorized(
            WORKFLOW_RUN_REFUSED_MESSAGE.into(),
        ));
    }
    // `assertInProject`: one of another project and one that does not exist are refused alike.
    let wf = store
        .get_workflow(&ask.workflow_id)
        .await?
        .filter(|wf| same_project_id(&wf.project_id, &member.project_id))
        .ok_or_else(|| WorkflowError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.into()))?;
    let access = RunByHand {
        props,
        may_edit: member.can_edit_workflows,
        may_run_only: member.can_run_workflows,
        run_only_permissions: WORKFLOW_RUN_ONLY_PERMISSIONS,
        one_step: false,
        action: RunAsAction::Run,
        refusal: WORKFLOW_RUN_REFUSED_MESSAGE,
    };
    store.assert_may_run_by_hand(&wf, &access).await?;
    let data = ask.data.into();
    let data = resolve_run_record_values(store, &wf, &member.project_id, props, data).await?;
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

/// Of the workflows `ids` (in lower case) of the project `props` are for, those whose requests
/// for approval the caller may not decide, each with why: who approves or rejects one lets the
/// run go on, so it takes what Run Workflow takes ([`start_run_by_hand`]).
pub async fn refused_approvals(
    store: &dyn WorkflowStore,
    props: &InteractionProps,
    ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, WorkflowError> {
    let member = member_from_interaction_props(props)
        .filter(|member| member.can_run_workflows && !member.project_id.is_empty());
    let Some(member) = member else {
        let why = WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE;
        return Ok(ids.iter().map(|id| (id.clone(), why.to_string())).collect());
    };
    let access = RunByHand {
        props,
        may_edit: member.can_edit_workflows,
        may_run_only: member.can_run_workflows,
        run_only_permissions: WORKFLOW_RUN_ONLY_PERMISSIONS,
        one_step: false,
        action: RunAsAction::Decide,
        refusal: WORKFLOW_APPROVAL_REFUSED_MESSAGE,
    };
    store
        .refused_by_hand(&member.project_id, ids, &access)
        .await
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
        .filter(crate::js::is_truthy)
        .cloned()
        .unwrap_or_else(|| JsObject::new().into());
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
pub(super) fn is_dry_run_asked(body: &JsValue) -> bool {
    body.get("isDryRun") == Some(&JsValue::Bool(true))
}

/// `req.body?.failOnUnresolvedReferences === true`.
pub(super) fn is_fail_on_unresolved_references_asked(body: &JsValue) -> bool {
    body.get("failOnUnresolvedReferences") == Some(&JsValue::Bool(true))
}

/// `WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE` (Common/Types/Workflow/WorkflowRunAgain.ts).
pub(super) const WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE: &str = "This run cannot be run again, because what it started with was not kept. A test of one step, a run that started with too much to keep, and a run from before OneUptime kept these are not kept.";

/// A run `member` starts of `wf` with `data`, past the gates of
/// `QueueWorkflow.addWorkflowToQueue`: an archived workflow does not run, and one that is
/// off runs as a test run - off pauses its trigger, not a person testing it.
pub(super) fn member_run(
    wf: WorkflowDefinition,
    member: AuthenticatedMember,
    data: JsValue,
) -> Result<ExecuteWorkflowRequest, Response> {
    if wf.is_archived {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
        ));
    }
    let started_by_user_id = member.user_id.filter(|id| !id.trim().is_empty());
    if !wf.is_enabled && started_by_user_id.is_none() {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_TURNED_OFF_MESSAGE,
        ));
    }
    Ok(ExecuteWorkflowRequest {
        is_test_run: !wf.is_enabled && started_by_user_id.is_some(),
        started_by_user_id,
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
        .filter(|run| same_project_id(&run.project_id, &member.project_id))
        .ok_or_else(not_authorized_for_project)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, &run.workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;
    // readTriggerValues: what a run started with is kept as an object, or not at all.
    // (Node also refuses a run with no workflow, which a run here cannot be.)
    if run.trigger_values.as_object().is_none() {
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
        .and_then(JsValue::as_str)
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
        ..member_run(wf, member, JsObject::new().into())?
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
    value: Option<&JsValue>,
) -> Result<BTreeMap<String, JsValue>, Response> {
    let raw = match value {
        None | Some(JsValue::Null) => return Ok(BTreeMap::new()),
        Some(JsValue::Object(raw)) => raw,
        Some(_) => return Err(bad_request(
            "Pinned step outputs must be a JSON object mapping step IDs to their return values.",
        )),
    };
    if raw.len() > MAX_PINNED_STEPS {
        return Err(bad_request(
            "Pinned step outputs can include at most 50 upstream steps.",
        ));
    }
    let serialized = js_json::stringify(&raw.clone().into());
    if crate::js::utf16_len(&serialized) > MAX_PINNED_STEP_OUTPUTS_LENGTH {
        return Err(bad_request(
            "Pinned step outputs must be smaller than 100\u{a0}KB.",
        ));
    }
    let mut normalized = BTreeMap::new();
    for (step_id, entry) in raw.iter() {
        let step_id = crate::js::js_trim(&step_id);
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
            Some(JsValue::Object(return_values)) if entry.len() == 1 => return_values,
            _ => entry,
        };
        normalized.insert(step_id.to_string(), output.clone().into());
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
    // The same permission the runs list needs.
    if let Some(props) = request.props.as_ref() {
        assert_may_read_runs(props).map_err(db_error_to_workflow_response)?;
    } else if !member.can_read_logs {
        return Err(json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            STEP_SAMPLES_READ_REFUSED_MESSAGE,
        ));
    }

    // Read the workflow with the caller's own permissions when the session resolver ran,
    // enforcing label allow/block, Owned scope, and unpaid-subscription lockout on Workflow.
    let authorized_wf_id = match request.props.as_ref() {
        Some(props) => state
            .store
            .read_workflow_for_caller(workflow_id, &member.project_id, props)
            .await
            .map_err(error_answer)?
            .ok_or_else(not_authorized_for_project)?,
        None => workflow_in_project(state, &member, workflow_id).await?.id,
    };

    // Paginate WorkflowLog newest first (up to STEP_SAMPLES_MAX_RUNS in pages of
    // STEP_SAMPLES_PAGE_SIZE), stopping early once every requested component has a
    // successful non-empty sample (matching Node `StepSamplesAPI.readRuns`).
    let mut runs: Vec<StepSampleRun> = Vec::new();
    let mut skip = 0usize;
    while skip < STEP_SAMPLES_MAX_RUNS {
        let limit = STEP_SAMPLES_PAGE_SIZE.min(STEP_SAMPLES_MAX_RUNS - skip);
        let page = state
            .store
            .list_step_sample_runs_for_caller(
                &authorized_wf_id,
                &member.project_id,
                skip,
                limit,
                request.props.as_ref(),
            )
            .await
            .map_err(error_answer)?;
        let page_len = page.len();
        runs.extend(page);

        if page_len < STEP_SAMPLES_PAGE_SIZE || wanted.is_empty() {
            break;
        }
        let sampled = sampled_component_ids(&runs);
        if wanted.iter().all(|id| sampled.contains(id)) {
            break;
        }
        skip += STEP_SAMPLES_PAGE_SIZE;
    }

    let samples = collect_step_samples(&runs, &wanted);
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
pub(super) fn parse_component_ids(value: Option<&JsValue>) -> Result<Vec<String>, Response> {
    const NOT_A_LIST: &str = "componentIds must be a list of step IDs.";
    let ids = match value {
        None | Some(JsValue::Null) => return Ok(Vec::new()),
        Some(JsValue::Array(ids)) => ids,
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
pub(super) fn parse_search(value: Option<&JsValue>) -> Result<String, Response> {
    let search = match value {
        None | Some(JsValue::Null) => return Ok(String::new()),
        Some(JsValue::String(search)) => search,
        Some(_) => return Err(bad_request("search must be text.")),
    };
    if crate::js::utf16_len(search) > RUN_RECORD_SEARCH_MAX_LENGTH {
        return Err(bad_request(SEARCH_TOO_LONG_MESSAGE));
    }
    Ok(search.clone())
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

const SYSTEM_COLUMN_IDS: [&str; 17] = [
    "_id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "createdByUserId",
    "createdByUser",
    "archivedAt",
    "archivedByUserId",
    "archivedByUser",
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
    "lastModifiedByUser",
];

const RECORD_ACTOR_COLUMNS: [&str; 7] = [
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
    "lastModifiedByUser",
];

const DISPLAY_COLUMN_IDS: [&str; 4] = ["name", "title", "subject", "email"];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelSchemaColumnDto {
    id: &'static str,
    title: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'static str>,
    #[serde(rename = "type")]
    column_type: &'static str,
    is_relation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    related_table_name: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    related_columns: Option<Vec<ModelSchemaColumnDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    relation_id_column: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_table_name: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_title: Option<&'static str>,
    required: bool,
    has_default: bool,
    is_tenant_column: bool,
    is_system_column: bool,
    can_create: bool,
    can_update: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    example: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    placeholder: Option<&'static str>,
}

pub(super) async fn handle_model_schema(
    State(state): State<Arc<WorkflowState>>,
    Path(table_name): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Response {
    answer(model_schema(&state, &table_name, raw_query.as_deref(), &headers).await)
}

/// `ModelSchemaAPI.getModelSchema`, behind `getUserMiddleware` only: no member is needed,
/// but a token that is no session's is refused.
///
/// Matches Node's `describeColumns` (`packages/App/FeatureSet/Workflow/API/ModelSchema.ts`):
/// emits `type` (`TableColumnType` string), `title`, `description`, `required`, `hasDefault`,
/// `isTenantColumn`, `isSystemColumn`, `canCreate`, `canUpdate`, relation descriptors
/// (`isRelation`, `relatedTableName`, `relatedColumns`, `relationIdColumn`), linked-record
/// picker hints (`linkedTableName`, `linkedTitle`), and what the empty box of a field shows in
/// gray (`example`, `placeholder`), sorted by `title`.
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
    let access = if express_query(raw_query).get("access") == Some(&"write".into()) {
        "write"
    } else {
        "read"
    };
    let columns = describe_schema_columns(table, true, access);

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

fn has_read_perms(read: &[&str]) -> bool {
    !read.is_empty() && !read.iter().all(|reader| *reader == "CurrentUser")
}

fn has_access_perms(read: &[&str], create: &[&str], update: &[&str], access: &str) -> bool {
    if access == "write" {
        return !create.is_empty() || !update.is_empty();
    }
    has_read_perms(read)
}

/// Effective `(read, create, update)` permission lists for a scalar column, mirroring
/// Node's `DatabaseBaseModel.getColumnAccessControlForAllColumns`.
fn effective_scalar_acls(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
) -> (
    Vec<&'static str>,
    &'static [&'static str],
    &'static [&'static str],
) {
    if column.name == "_id" {
        return (
            table.read_permissions().to_vec(),
            table.create_permissions(),
            table.update_permissions(),
        );
    }
    if matches!(column.name, "createdAt" | "deletedAt" | "updatedAt") {
        let read: Vec<&'static str> = table
            .read_permissions()
            .iter()
            .map(|&perm| {
                if perm == "UnAuthorizedSsoUser" {
                    "ProjectApiKey"
                } else {
                    perm
                }
            })
            .collect();
        return (read, table.create_permissions(), table.update_permissions());
    }
    if RECORD_ACTOR_COLUMNS.contains(&column.name) {
        return (record_actor_read_permissions(table), &[], &[]);
    }
    (
        effective_pg_column_read_permissions(table, column).to_vec(),
        effective_pg_column_create_permissions(table, column),
        effective_pg_column_update_permissions(table, column),
    )
}

fn record_actor_read_permissions(table: &PgTableDescriptor) -> Vec<&'static str> {
    let source = table
        .find_column("createdByUserId")
        .and_then(PgColumnDescriptor::declared_read_permissions)
        .unwrap_or_else(|| table.read_permissions());
    source
        .iter()
        .copied()
        .filter(|&perm| perm != "Public")
        .collect()
}

fn effective_relation_acls(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> (
    Vec<&'static str>,
    &'static [&'static str],
    &'static [&'static str],
) {
    if relation.property_name == "lastModifiedByUser" {
        return (record_actor_read_permissions(table), &[], &[]);
    }
    (
        relation.read_permissions().to_vec(),
        relation.create_permissions(),
        relation.update_permissions(),
    )
}

fn is_linkable_model(table: &PgTableDescriptor) -> bool {
    if table.table_name == "User" {
        return true;
    }
    let has_tenant = table
        .tenant_column
        .is_some_and(|tenant| !tenant.is_empty() && tenant != "_id");
    let has_display_column = DISPLAY_COLUMN_IDS
        .iter()
        .any(|id| table.find_column(id).is_some());
    has_tenant
        && table.crud_api_path.is_some()
        && !table.read_permissions().is_empty()
        && has_display_column
}

fn linked_record_for_scalar(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    column_type: &str,
    is_tenant_column: bool,
) -> (Option<&'static str>, Option<&'static str>) {
    if is_tenant_column || column_type != "Object ID" {
        return (None, None);
    }
    if column.name == "_id" {
        return if is_linkable_model(table) {
            (Some(table.table_name), None)
        } else {
            (None, None)
        };
    }
    for relation in table.relations() {
        if relation.relation_type != "many-to-one" {
            continue;
        }
        let fk_col = relation
            .many_to_one_relation_column
            .or(relation.join_column);
        if fk_col != Some(column.name) {
            continue;
        }
        if let Some(target) = find_pg_table(relation.target_table) {
            if is_linkable_model(target) {
                return (Some(target.table_name), relation.title);
            }
        }
        return (None, None);
    }
    (None, None)
}

/// What the empty box of a column without an example says (`@TableColumn({ placeholder })`).
fn placeholder_of(column: &PgColumnDescriptor) -> Option<&'static str> {
    (column.name == "masterPassword").then_some("Enter a new master password")
}

fn describe_schema_columns(
    table: &PgTableDescriptor,
    include_relations: bool,
    access: &str,
) -> Vec<ModelSchemaColumnDto> {
    let mut descriptors = Vec::new();

    for column in table.columns() {
        let Some(title) = column.title.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let (read, create, update) = effective_scalar_acls(table, column);
        if !has_access_perms(&read, create, update, access) {
            continue;
        }
        let column_type = column.column_type.unwrap_or(column.sql_type);
        let is_tenant_column = table.tenant_column == Some(column.name);
        let is_system_column = SYSTEM_COLUMN_IDS.contains(&column.name) || column.computed;
        let has_default = column.default_on_create || column.default_value.is_some();
        let (linked_table_name, linked_title) = if include_relations {
            linked_record_for_scalar(table, column, column_type, is_tenant_column)
        } else {
            (None, None)
        };

        descriptors.push(ModelSchemaColumnDto {
            id: column.name,
            title,
            description: column.description.filter(|d| !d.trim().is_empty()),
            column_type,
            is_relation: false,
            related_table_name: None,
            related_columns: None,
            relation_id_column: None,
            linked_table_name,
            linked_title,
            required: column.required,
            has_default,
            is_tenant_column,
            is_system_column,
            can_create: !create.is_empty(),
            can_update: !update.is_empty(),
            example: column.example,
            placeholder: placeholder_of(column),
        });
    }

    if include_relations {
        for relation in table.relations() {
            let Some(title) = relation.title.filter(|t| !t.trim().is_empty()) else {
                continue;
            };
            let (read, create, update) = effective_relation_acls(table, relation);
            if !has_access_perms(&read, create, update, access) {
                continue;
            }
            let Some(related_table) = find_pg_table(relation.target_table) else {
                continue;
            };
            let related_columns = describe_schema_columns(related_table, false, "read");
            if related_columns.is_empty() {
                continue;
            }
            let is_many = relation.relation_type == "many-to-many";
            let fk_col = relation
                .many_to_one_relation_column
                .or(relation.join_column);
            let relation_id_column = (!is_many)
                .then_some(fk_col)
                .flatten()
                .filter(|col| table.find_column(col).is_some());
            let is_tenant_column = table.tenant_column.is_some() && fk_col == table.tenant_column;
            let (linked_table_name, linked_title) =
                if !is_tenant_column && is_many && is_linkable_model(related_table) {
                    (Some(related_table.table_name), Some(title))
                } else {
                    (None, None)
                };

            descriptors.push(ModelSchemaColumnDto {
                id: relation.property_name,
                title,
                description: relation.description.filter(|d| !d.trim().is_empty()),
                column_type: if is_many { "Entity Array" } else { "Entity" },
                is_relation: true,
                related_table_name: Some(related_table.table_name),
                related_columns: Some(related_columns),
                relation_id_column,
                linked_table_name,
                linked_title,
                required: relation.required,
                has_default: false,
                is_tenant_column,
                is_system_column: SYSTEM_COLUMN_IDS.contains(&relation.property_name),
                can_create: !create.is_empty(),
                can_update: !update.is_empty(),
                example: None,
                placeholder: None,
            });
        }
    }

    descriptors.sort_by(|a, b| {
        a.title
            .to_ascii_lowercase()
            .cmp(&b.title.to_ascii_lowercase())
            .then_with(|| a.title.cmp(b.title))
            .then_with(|| a.id.cmp(b.id))
    });
    descriptors
}
