//! `IncidentPostmortemActionItemAPI` and `IncidentVideoCallAPI` HTTP route handlers.

use super::*;
use crate::hooks::{write_feed_entry, FeedEntryWrite, FeedRecordKind, TRACKED_FROM_NOTE_FLAG};
use crate::postmortem_note_action_items::{
    action_items_tracked_markdown, due_date, read_action_items, untracked_action_items,
};
use crate::state::IncidentRecord;
use ou_model_hooks::feed::GRAY_500;

// ============================================================================
// IncidentPostmortemActionItemAPI
// ============================================================================

/// What Node's `CommonAPI.assertAuthenticatedUser` tells a caller who is not a person.
pub(super) const SIGNED_IN_USER_REQUIRED: &str = "A logged-in user session is required.";

/// `IncidentPostmortemActionItem` create permissions.
pub(super) const ACTION_ITEM_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Create,
);

/// `IncidentPostmortemActionItem` read permissions.
pub(super) const ACTION_ITEM_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Read,
);

/// `IncidentPostmortemActionItem` update permissions.
pub(super) const ACTION_ITEM_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Update,
);

/// Most characters of what a caller adds for OneUptime AI
/// (`MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH`).
pub(super) const MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH: usize = 3000;

/// `IncidentPostmortemActionItemService.trackFromPostmortemNote`: each item of the postmortem's
/// Action Items section that the incident does not track yet becomes an action item - done when
/// the note ticks it off, due on the day the note gives, in the reader's time zone, with the
/// priority and the first link it has there - and one feed entry says so.
pub(super) async fn track_action_items_from_postmortem(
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
    // `ServerProductRoutes.refuseWhileOff(Incidents)`, then `getSignedInProps`.
    refuse_while_off(&state, &props, "Incidents").await?;
    let _user_id = assert_authenticated_user(&props, SIGNED_IN_USER_REQUIRED)?;
    let project_id = assert_tenant_scoped(&props)?;

    let incident_id = read_body_id(body_map.get("incidentId"), "incident")?;

    // The incident is read with the caller's props: the database layer refuses a caller who
    // may not read incidents, and one they cannot see (private, label-excluded, or another
    // project's) is not found.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let incident_not_found = || {
        DomainError::BadData(
            "The incident was not found, or you cannot read it. Open the incident again, then track its action items."
                .to_string(),
        )
    };
    let teams = caller_teams(&state, &props, &project_id).await;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| {
            i.project_id.eq_ignore_ascii_case(&project_id)
                && can_access_related_record(&i.privacy, &project_id, &props, &teams)
        })
        .ok_or_else(incident_not_found)?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        incident_not_found,
    )
    .await?;

    let timezone = body_map
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or("UTC");
    let listed = read_action_items(&incident.postmortem_note);
    let tracked_titles: Vec<String> = state
        .incidents_store
        .list_action_items(&incident_id)
        .await?
        .into_iter()
        .map(|item| item.title)
        .collect();
    let untracked = untracked_action_items(&listed, &tracked_titles);
    if !untracked.is_empty() {
        // Each item is created with the caller's props.
        assert_credential_can_write(&props)?;
        ACTION_ITEM_CREATE.assert_held(&props, &project_id, "create")?;
        if let Some(service) = pg_service_for_request(&state) {
            if let Some(item_table) = find_table("IncidentPostmortemActionItem") {
                // Enforce PrivateRecordWriteCheck on private parent incidents before inserting.
                if !props.is_root && incident.privacy.is_private {
                    if let Ok(inc_uuid) = Uuid::parse_str(&incident_id) {
                        let reached = service
                            .private_record_reached(
                                item_table,
                                DatabaseRequestType::Create,
                                inc_uuid,
                                PRIV_INCIDENT,
                                &props,
                            )
                            .await
                            .map_err(|e| DomainError::Internal(e.to_string()))?;
                        if !reached {
                            return Err(DomainError::NotAuthorized(format!(
                                "You do not have permission to create postmortem action items for this incident. {}",
                                private_parent_write_reason(PRIV_INCIDENT.noun)
                            )));
                        }
                    }
                }
                let mut caller_props = props.clone();
                caller_props.tenant_id = Some(project_id.clone());
                caller_props.is_multi_tenant_request = false;
                for item in &untracked {
                    let mut row = PgRow::new();
                    row.insert("projectId".to_string(), json!(project_id));
                    row.insert("incidentId".to_string(), json!(incident_id));
                    row.insert("title".to_string(), json!(item.title));
                    // When an item was closed, and by whom, is written by its hooks: a person
                    // may not write those columns.
                    row.insert(
                        "status".to_string(),
                        json!(if item.is_done { "Done" } else { "Open" }),
                    );
                    if let Some(day) = item.due_day {
                        row.insert(
                            "dueDate".to_string(),
                            json!(due_date(day, timezone).to_rfc3339()),
                        );
                    }
                    if let Some(priority) = item.priority {
                        row.insert("priority".to_string(), json!(priority));
                    }
                    if let Some(link) = &item.link {
                        row.insert("link".to_string(), json!(link));
                    }
                    let mut create_by = CreateBy::new(row, caller_props.clone());
                    create_by
                        .misc_data_props
                        .insert(TRACKED_FROM_NOTE_FLAG.to_string(), json!(true));
                    service
                        .create_with(item_table, create_by)
                        .await
                        .map_err(DomainError::from)?;
                }
                let titles: Vec<&str> = untracked.iter().map(|item| item.title.as_str()).collect();
                write_feed_entry(
                    &service,
                    FeedEntryWrite {
                        kind: FeedRecordKind::Incident,
                        project_id: &project_id,
                        record_id: &incident_id,
                        event_type: "PostmortemNote",
                        markdown: action_items_tracked_markdown(&titles).into_string(),
                        more_info: None,
                        display_color: Some(GRAY_500.to_string()),
                    },
                    &caller_props,
                )
                .await;
                return Ok(json_no_cache(&json!({
                    "trackedCount": untracked.len(),
                    "listedCount": listed.len(),
                })));
            }
        }
    }

    for item in &untracked {
        state
            .incidents_store
            .upsert_action_item(PostmortemActionItemRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.clone(),
                incident_id: incident_id.clone(),
                title: item.title.clone(),
                due_date: item.due_day.map(|day| due_date(day, timezone).to_rfc3339()),
                is_completed: item.is_done,
            })
            .await?;
    }

    Ok(json_no_cache(&json!({
        "trackedCount": untracked.len(),
        "listedCount": listed.len(),
    })))
}

/// `PostmortemActionItemCodeTasks.start` (`#16598` / `R3-T7-01`): enforces write-capable
/// session credentials, per-record `IncidentPostmortemActionItem` & `Incident` RBAC,
/// `PrivateRecordWriteCheck`, `CodeRepository` per-record RBAC (`CodeTaskAccess`),
/// billing plan / subscription checks, and `CodeTaskGate` readiness before queuing a
/// Runner-claimable `CodeRequest` `AIRun`.
pub(super) async fn start_action_item_code_task(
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
    // `ServerProductRoutes.refuseWhileOff(Incidents)`, then `getSignedInProps`.
    refuse_while_off(&state, &props, "Incidents").await?;
    let user_id = assert_authenticated_user(&props, SIGNED_IN_USER_REQUIRED)?;
    assert_credential_can_write(&props)?;
    let project_id = assert_tenant_scoped(&props)?;

    let kind = body_map
        .get("kind")
        .and_then(Value::as_str)
        .filter(|&k| k == "PullRequest" || k == "Test")
        .ok_or_else(|| {
            DomainError::BadData(
                "Say what OneUptime AI should write for the action item: PullRequest or Test."
                    .to_string(),
            )
        })?;

    let action_item_id = read_body_id(body_map.get("actionItemId"), "action item")?;
    let repository_id = read_body_id(body_map.get("repositoryId"), "repository")?;

    // The item is read with the caller's props: refused without a read permission, and
    // not found when it is another project's, label-excluded, or its private incident is
    // out of sight.
    ACTION_ITEM_READ.assert_held(&props, &project_id, "read")?;
    let item_not_found = || {
        DomainError::BadData(
            "The action item was not found, or you cannot read it. Open the postmortem again, then ask again."
                .to_string(),
        )
    };
    let item = state
        .incidents_store
        .get_action_item(&action_item_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id));
    let incident = match &item {
        Some(item) => {
            state
                .incidents_store
                .get_incident(&item.incident_id)
                .await?
        }
        None => None,
    };
    let teams = caller_teams(&state, &props, &project_id).await;
    let item = item
        .filter(|_| {
            incident.as_ref().is_some_and(|inc| {
                can_access_related_record(&inc.privacy, &project_id, &props, &teams)
            })
        })
        .ok_or_else(item_not_found)?;
    let incident = incident.ok_or_else(item_not_found)?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "IncidentPostmortemActionItem",
        &action_item_id,
        item_not_found,
    )
    .await?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &item.incident_id,
        item_not_found,
    )
    .await?;

    let edit_action_item_refusal = "Asking OneUptime AI to write an action item's pull request takes permission to edit the action item. Ask a Project Admin for the Edit Postmortem Action Item permission.";
    if !ACTION_ITEM_UPDATE.is_held(&props, &project_id) {
        return Err(DomainError::NotAuthorized(
            edit_action_item_refusal.to_string(),
        ));
    }
    assert_record_updatable_via_pg(
        &state,
        &props,
        &project_id,
        "IncidentPostmortemActionItem",
        &action_item_id,
        || DomainError::NotAuthorized(edit_action_item_refusal.to_string()),
        |_| DomainError::NotAuthorized(edit_action_item_refusal.to_string()),
    )
    .await?;

    // PrivateRecordWriteCheck: a private incident's action item can only start a code task
    // through an owner whose permissions allow updating it (`PostmortemActionItemCodeTasks.ts:154`).
    if incident.privacy.is_private && !props.is_root {
        if let Some(service) = pg_service_for_request(&state) {
            if let (Some(item_table), Ok(inc_uuid)) = (
                find_table("IncidentPostmortemActionItem"),
                Uuid::parse_str(&item.incident_id),
            ) {
                let reached = service
                    .private_record_reached(
                        item_table,
                        DatabaseRequestType::Update,
                        inc_uuid,
                        PRIV_INCIDENT,
                        &props,
                    )
                    .await
                    .map_err(|e| DomainError::Internal(e.to_string()))?;
                if !reached {
                    return Err(DomainError::NotAuthorized(format!(
                        "You do not have permission to ask for this action item's pull request. {}",
                        private_parent_write_reason(PRIV_INCIDENT.noun)
                    )));
                }
            }
        } else if !props.is_master_admin {
            let is_owner = incident
                .privacy
                .owner_user_ids
                .iter()
                .any(|u| u.eq_ignore_ascii_case(&user_id))
                || incident
                    .privacy
                    .owner_team_ids
                    .iter()
                    .any(|t| teams.iter().any(|ct| ct.eq_ignore_ascii_case(t)));
            if !is_owner {
                return Err(DomainError::NotAuthorized(format!(
                    "You do not have permission to ask for this action item's pull request. {}",
                    private_parent_write_reason(PRIV_INCIDENT.noun)
                )));
            }
        }
    }

    if item.is_completed {
        return Err(DomainError::BadData(
            "This action item is closed. Reopen it first, then ask OneUptime AI for its pull request."
                .to_string(),
        ));
    }
    assert_project_ai_enabled(&state, &project_id).await?;

    // Billing plan & subscription check (`CodeTaskGate`).
    if state.is_billing_enabled() && !props.is_root && !props.is_master_admin {
        if props.is_subscription_unpaid {
            return Err(DomainError::PaymentRequired(
                CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
            ));
        }
        if props
            .current_plan
            .is_some_and(|plan| plan < PlanType::Growth)
        {
            return Err(DomainError::PaymentRequired(
                CODE_TASK_PLAN_REQUIRED_MESSAGE.to_string(),
            ));
        }
    }

    // `CodeTaskAccess.getReadableRepository` + `canAskInRepository` (enforcing per-record
    // label allow/block & Owned scope on `CodeRepository`).
    if !CODE_REPOSITORY_READ.is_held(&props, &project_id) {
        return Err(DomainError::NotFound(
            CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "CodeRepository",
        &repository_id,
        || DomainError::NotFound(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE.to_string()),
    )
    .await?;
    if !CODE_REPOSITORY_UPDATE.is_held(&props, &project_id) {
        return Err(DomainError::NotAuthorized(
            CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
        ));
    }
    assert_record_updatable_via_pg(
        &state,
        &props,
        &project_id,
        "CodeRepository",
        &repository_id,
        || DomainError::NotAuthorized(CODE_TASK_ASK_REFUSED_MESSAGE.to_string()),
        |_| DomainError::NotAuthorized(CODE_TASK_ASK_REFUSED_MESSAGE.to_string()),
    )
    .await?;

    let instructions = body_map
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if instructions.encode_utf16().count() > MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH {
        return Err(DomainError::BadData(format!(
            "What you add for OneUptime AI can be at most {MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH} characters. Shorten it, and put the rest in the action item's description."
        )));
    }

    let task_id = state
        .ai_provider
        .start_code_task_for_caller(&StartCodeTaskRequest {
            project_id,
            action_item_id: item.id,
            kind: kind.to_string(),
            repository_id,
            instructions: (!instructions.is_empty()).then(|| instructions.to_string()),
            user_id: Some(user_id),
            is_billing_enabled: state.is_billing_enabled(),
            enforce_gate: true,
            cache: state.cache_backend(),
            caller_props: Some(props.clone()),
        })
        .await?;

    Ok(json_no_cache(&json!({ "taskId": task_id })))
}

// ============================================================================
// IncidentVideoCallAPI
// ============================================================================

/// `IncidentVideoCall` create permissions.
pub(super) const INCIDENT_VIDEO_CALL_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_VIDEO_CALL,
    DatabaseRequestType::Create,
);

/// `Incident` update permissions: accepting a call's root cause edits the incident.
pub(super) const INCIDENT_UPDATE: TableAccess =
    TableAccess::from_ir(ir_table_permissions::INCIDENT, DatabaseRequestType::Update);

/// `MAX_ACCEPTED_ROOT_CAUSE_LENGTH` as `TranscriptText.formatCount` writes it.
pub(super) const MAX_ACCEPTED_ROOT_CAUSE_LENGTH_TEXT: &str = "50,000";

/// `IncidentVideoCallAPI.assertCanWorkOnCalls` (`CommonAPI.assertCanCreateTable` on
/// `IncidentVideoCall`): who may add, read again, remove and dismiss is whoever may start
/// the incident's calls, never with a read-only credential.
pub(super) fn assert_may_work_on_calls(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    if INCIDENT_VIDEO_CALL_CREATE.is_held(props, project_id) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(
        "You do not have permission to work on this incident's calls. Ask for the Incident Member role, or the Create Incident Video Call permission.".to_string(),
    ))
}

/// The call a request works on (`IncidentVideoCallAPI.getCallToWorkOn`): adds, reads again or
/// removes its transcript, has its summary written again, or dismisses the root cause suggested
/// from it. These routes write as OneUptime, so what starting a call of its incident takes is asked
/// here, and refused in the same words: a permission to start calls that reaches this incident - by
/// its labels, by who owns it and, for a private one, by whose permission it is. The incident's
/// page asks the same before it offers any of it (`record_access`).
pub(super) async fn load_call_to_work_on(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    call_id_raw: &str,
) -> Result<IncidentVideoCallRecord, DomainError> {
    assert_may_work_on_calls(props, project_id)?;
    let (call, incident) = load_authorized_call(state, props, project_id, call_id_raw).await?;
    // A call whose incident is gone is found only by who sees every record of the project: there
    // is no incident left to ask about.
    let (Some(service), Some(_)) = (pg_service_for_request(state), incident) else {
        return Ok(call);
    };
    let table = find_table("IncidentVideoCall").ok_or_else(|| {
        DomainError::Internal("IncidentVideoCall table metadata missing".to_string())
    })?;
    let another_call = PgRow::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("incidentId".to_string(), json!(call.incident_id)),
    ]);
    let mut caller_props = props.clone();
    caller_props.tenant_id = Some(project_id.to_string());
    caller_props.is_multi_tenant_request = false;
    service
        .check_caller_may_create(table, another_call, &caller_props)
        .await
        .map_err(DomainError::from)?;
    Ok(call)
}

/// The call the path names, where the caller may read it, and its incident while there is one.
pub(super) async fn load_authorized_call(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    call_id_raw: &str,
) -> Result<(IncidentVideoCallRecord, Option<IncidentRecord>), DomainError> {
    // `IncidentVideoCallAPI.getCall`: an ID as `ObjectID.isValidUUID` reads one, then the call
    // read with the caller's props - refused without a permission to read calls.
    if !is_uuid_text(call_id_raw) {
        return Err(DomainError::BadData(
            "A valid video call ID is required.".to_string(),
        ));
    }
    INCIDENT_VIDEO_CALL_READ.assert_held(props, project_id, "read")?;
    let call_id = call_id_raw.to_lowercase();
    let call = state
        .incidents_store
        .get_video_call(&call_id)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Video call not found.".to_string()))?;

    // Per-record RBAC on IncidentVideoCall (including @CanAccessIfCanReadOn parent Incident
    // label allow/block, Owned scope, privacy, and unpaid lockout).
    assert_record_readable_via_pg(
        state,
        props,
        project_id,
        "IncidentVideoCall",
        &call_id,
        || DomainError::NotFound("Video call not found.".to_string()),
    )
    .await?;

    // `IncidentVideoCallService` reads a call only of an incident the caller may see
    // (`applyIncidentRelatedRecordPrivacyFilter`): one whose incident is gone is not found.
    let teams = caller_teams(state, props, project_id).await;
    let incident = state
        .incidents_store
        .get_incident(&call.incident_id)
        .await?;
    if !reaches_child_of(
        incident.as_ref().map(|inc| &inc.privacy),
        project_id,
        props,
        &teams,
    ) {
        return Err(DomainError::NotFound("Video call not found.".to_string()));
    }
    Ok((call, incident))
}

pub(super) async fn add_video_call_transcript(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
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
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    let mut call = load_call_to_work_on(&state, &props, &project_id, &call_id_raw).await?;

    let text = body_map
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData(
                "Add the transcript: upload the file your meeting tool saved (.vtt, .srt or .txt), or paste its text."
                    .to_string(),
            )
        })?;
    if let Some(transcripts) = state.call_transcripts() {
        let file_name = body_map.get("fileName").and_then(Value::as_str);
        let prepared = transcript_text::prepare(text, file_name).map_err(DomainError::BadData)?;
        let save = TranscriptToSave {
            prepared: &prepared,
            source: UPLOAD_SOURCE,
            user_id: props.user_id.as_deref(),
            sign_in_account_id: None,
        };
        let kept = keep_call_transcript(&transcripts, &call, &save).await?;
        return Ok(json_no_cache(&Value::Object(kept)));
    }
    call.transcript = Some(text.to_string());
    call.transcript_source = Some("Upload".to_string());
    read_call_transcript(
        &state,
        &project_id,
        &mut call,
        text,
        props.user_id.as_deref(),
    )
    .await;
    state
        .incidents_store
        .upsert_video_call(call.clone())
        .await?;

    Ok(json_no_cache(&json!({
        "transcriptSource": "Upload",
        "transcriptInfo": {
            "lineCount": text.lines().count(),
            "characterCount": text.chars().count(),
        },
        "callSummaryStatus": call.call_summary_status,
    })))
}

/// Has OneUptime AI read `transcript` into `call`'s summary, as `IncidentCallSummary` does:
/// its summary and the root cause it suggests, or - the AI refused it, as it does for a
/// project with no LLM provider, or failed - a summary that failed. The transcript is the
/// call's either way.
pub(super) async fn read_call_transcript(
    state: &IncidentsDomainState,
    project_id: &str,
    call: &mut IncidentVideoCallRecord,
    transcript: &str,
    user_id: Option<&str>,
) {
    match state
        .ai_provider
        .summarize_call_transcript(project_id, &call.id, transcript, user_id)
        .await
    {
        Ok(out) => {
            call.call_summary_status = CallSummaryStatus::Ready;
            call.call_summary = Some(out.summary);
            call.call_summary_text = Some(out.summary_text);
            call.root_cause_suggestion_status = out
                .suggested_root_cause
                .as_ref()
                .map(|_| RootCauseSuggestionStatus::Suggested);
            call.suggested_root_cause = out.suggested_root_cause;
        }
        Err(_) => {
            call.call_summary_status = CallSummaryStatus::Failed;
            call.call_summary = None;
            call.call_summary_text = None;
            call.suggested_root_cause = None;
            call.root_cause_suggestion_status = None;
        }
    }
}

pub(super) fn id_of_call(call: &IncidentVideoCallRecord) -> Result<Uuid, DomainError> {
    Uuid::parse_str(&call.id)
        .map_err(|_| DomainError::BadData("A valid video call ID is required.".to_string()))
}

fn incident_id_of(call: &IncidentVideoCallRecord) -> Result<Uuid, DomainError> {
    Uuid::parse_str(&call.incident_id)
        .map_err(|_| DomainError::NotFound("Incident not found.".to_string()))
}

/// What OneUptime AI's reading of a transcript answers with
/// (`IncidentVideoCallAPI.describeStart`).
pub(super) fn describe_reading(started: &ReadingStart) -> Map<String, Value> {
    let mut described = Map::new();
    described.insert("callSummaryStatus".to_string(), json!(started.status));
    if let Some(message) = &started.message {
        described.insert("callSummaryStatusMessage".to_string(), json!(message));
    }
    described
}

/// Keeps a transcript on a call, and answers with it (`IncidentVideoCallAPI.saveTranscript`).
pub(super) async fn keep_call_transcript(
    transcripts: &CallTranscripts,
    call: &IncidentVideoCallRecord,
    save: &TranscriptToSave<'_>,
) -> Result<Map<String, Value>, DomainError> {
    let started = transcripts.save(id_of_call(call)?, save).await?;
    let mut answer = describe_reading(&started);
    answer.insert("transcriptSource".to_string(), json!(save.source));
    answer.insert("transcriptInfo".to_string(), save.prepared.info.to_json());
    Ok(answer)
}

/// Asks a call's provider for its transcript, and keeps the one it gives.
pub(super) async fn read_call_transcript_from_provider(
    transcripts: &CallTranscripts,
    call: &IncidentVideoCallRecord,
    user_id: Option<&str>,
) -> Result<Response, DomainError> {
    let answer = transcripts
        .ask_provider(id_of_call(call)?, Utc::now())
        .await?;
    let (lines, format) = match answer.read {
        TranscriptRead::Found { lines, format } => (lines, format),
        TranscriptRead::Unavailable { reason, message } => {
            return Ok(json_no_cache(&json!({
                "added": false, "reason": reason.as_str(), "message": message
            })));
        }
    };
    let prepared =
        transcript_text::prepare_lines(&lines, format, None).map_err(DomainError::BadData)?;
    let save = TranscriptToSave {
        prepared: &prepared,
        source: PROVIDER_SOURCE,
        user_id,
        sign_in_account_id: answer.sign_in_account_id.as_deref(),
    };
    let mut kept = keep_call_transcript(transcripts, call, &save).await?;
    kept.insert("added".to_string(), json!(true));
    Ok(json_no_cache(&Value::Object(kept)))
}

pub(super) async fn read_video_call_transcript_from_provider(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    let call = load_call_to_work_on(&state, &props, &project_id, &call_id_raw).await?;
    if let Some(transcripts) = state.call_transcripts() {
        return read_call_transcript_from_provider(&transcripts, &call, props.user_id.as_deref())
            .await;
    }
    #[cfg(any(test, feature = "testing"))]
    if let Some(provider) = state.transcript_provider.as_ref() {
        let mut call = call;
        return match provider.fetch_from_provider(&project_id, &call).await? {
            ProviderTranscriptResult::Unavailable { reason, message } => {
                Ok(json_no_cache(&json!({
                    "added": false,
                    "reason": reason,
                    "message": message,
                })))
            }
            ProviderTranscriptResult::Found { text, format } => {
                call.transcript = Some(text.clone());
                call.transcript_source = Some("Provider".to_string());
                read_call_transcript(
                    &state,
                    &project_id,
                    &mut call,
                    &text,
                    props.user_id.as_deref(),
                )
                .await;
                state
                    .incidents_store
                    .upsert_video_call(call.clone())
                    .await?;

                Ok(json_no_cache(&json!({
                    "added": true,
                    "transcriptSource": "Provider",
                    "transcriptInfo": {
                        "format": format,
                        "lineCount": text.lines().count(),
                    },
                    "callSummaryStatus": call.call_summary_status,
                })))
            }
        };
    }
    Ok(json_no_cache(&json!({
        "added": false,
        "reason": "NotSupported",
        "message": "OneUptime cannot ask the provider for this call's transcript. Add the transcript yourself.",
    })))
}

pub(super) async fn remove_video_call_transcript(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    let mut call = load_call_to_work_on(&state, &props, &project_id, &call_id_raw).await?;
    if let Some(transcripts) = state.call_transcripts() {
        let outcome = transcripts
            .remove_by_person(id_of_call(&call)?, props.user_id.as_deref())
            .await?;
        return Ok(json_no_cache(&json!({
            "removed": outcome.removed,
            "messagesLeftIn": outcome.messages_left_in,
            "mayHaveMessagesLeft": outcome.may_have_messages_left,
        })));
    }
    let had_transcript = call.transcript.is_some();
    let messages_left_in = call.undeletable_channel_names.clone();
    call.transcript = None;
    call.transcript_source = None;
    call.call_summary_status = CallSummaryStatus::NotStarted;
    call.call_summary = None;
    call.call_summary_text = None;
    call.suggested_root_cause = None;
    call.root_cause_suggestion_status = None;
    call.posted_channel_names.clear();
    state.incidents_store.upsert_video_call(call).await?;

    Ok(json_no_cache(&json!({
        "removed": had_transcript,
        "messagesLeftIn": messages_left_in,
        "mayHaveMessagesLeft": !messages_left_in.is_empty(),
    })))
}

pub(super) async fn regenerate_video_call_summary(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    let mut call = load_call_to_work_on(&state, &props, &project_id, &call_id_raw).await?;
    let transcript = call
        .transcript
        .clone()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            DomainError::BadData("This call has no transcript to read. Add one first.".to_string())
        })?;

    if let Some(transcripts) = state.call_transcripts() {
        let started = transcripts
            .start_reading(id_of_call(&call)?, props.user_id.as_deref())
            .await?;
        return Ok(json_no_cache(&Value::Object(describe_reading(&started))));
    }
    read_call_transcript(
        &state,
        &project_id,
        &mut call,
        &transcript,
        props.user_id.as_deref(),
    )
    .await;
    state
        .incidents_store
        .upsert_video_call(call.clone())
        .await?;

    Ok(json_no_cache(&json!({
        "callSummaryStatus": call.call_summary_status,
    })))
}

pub(super) async fn review_root_cause_suggestion(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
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
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;

    let decision = match body_map.get("decision").and_then(Value::as_str) {
        Some("Accepted") => RootCauseSuggestionStatus::Accepted,
        Some("Dismissed") => RootCauseSuggestionStatus::Dismissed,
        Some("Suggested") => RootCauseSuggestionStatus::Suggested,
        _ => {
            return Err(DomainError::BadData(
                "Decision must be Accepted, Dismissed or Suggested.".to_string(),
            ));
        }
    };

    // Dismissing (and undoing it) is work on the call; accepting is an edit of the incident.
    let call = if decision == RootCauseSuggestionStatus::Accepted {
        let (call, _) = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;
        call
    } else {
        load_call_to_work_on(&state, &props, &project_id, &call_id_raw).await?
    };
    let no_suggestion = || {
        DomainError::BadData(
            "OneUptime AI did not suggest a root cause from this call.".to_string(),
        )
    };
    if call.call_summary_status != CallSummaryStatus::Ready
        || call.suggested_root_cause.is_none()
        || call.root_cause_suggestion_status.is_none()
    {
        return Err(no_suggestion());
    }

    if decision == RootCauseSuggestionStatus::Accepted {
        let raw_root_cause = body_map
            .get("rootCause")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData("Write the root cause to save.".to_string()))?;
        // JavaScript's `length`: UTF-16 code units of the text as sent.
        if raw_root_cause.encode_utf16().count() > MAX_ACCEPTED_ROOT_CAUSE_LENGTH {
            return Err(DomainError::BadData(format!(
                "The root cause is too long: it can be up to {MAX_ACCEPTED_ROOT_CAUSE_LENGTH_TEXT} characters."
            )));
        }
        let root_cause = raw_root_cause.trim();
        // `IncidentService.updateOneById` with the caller's props (enforcing per-record label
        // allow/block, Owned scope, PrivateRecordWriteCheck, and AuditLog on PostgreSQL).
        assert_credential_can_write(&props)?;
        INCIDENT_UPDATE.assert_held(&props, &project_id, "update")?;
        if let Some(service) = pg_service_for_request(&state) {
            if let Some(inc_table) = find_table("Incident") {
                let mut caller_props = props.clone();
                caller_props.tenant_id = Some(project_id.clone());
                caller_props.is_multi_tenant_request = false;
                let query = Map::from_iter([
                    ("_id".to_string(), json!(call.incident_id)),
                    ("projectId".to_string(), json!(project_id)),
                ]);
                let data = Map::from_iter([("rootCause".to_string(), json!(root_cause))]);
                let updated = service
                    .update_by(inc_table, UpdateBy::new(query, data, caller_props.clone()))
                    .await
                    .map_err(DomainError::from)?;
                if updated == 0 {
                    // Refused to somebody who reads the incident, and not found by anybody else.
                    return Err(service
                        .get_unwritten_by_id_error(
                            inc_table,
                            incident_id_of(&call)?,
                            &caller_props,
                            DatabaseRequestType::Update,
                        )
                        .await
                        .into());
                }
            }
        } else {
            let mut inc = state
                .incidents_store
                .get_incident(&call.incident_id)
                .await?
                .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
            inc.root_cause = Some(root_cause.to_string());
            state.incidents_store.upsert_incident(inc).await?;
        }
    }

    let reviewed = (decision != RootCauseSuggestionStatus::Suggested)
        .then(|| (state.clock.now(), props.user_id.clone()));
    let is_kept = state
        .incidents_store
        .review_suggested_root_cause(&call.id, decision, reviewed)
        .await?;
    // The transcript was removed meanwhile, and the suggestion with it. An accepted root cause is
    // the incident's by now.
    if !is_kept && decision != RootCauseSuggestionStatus::Accepted {
        return Err(no_suggestion());
    }

    Ok(json_no_cache(&json!({
        "rootCauseSuggestionStatus": decision,
    })))
}
