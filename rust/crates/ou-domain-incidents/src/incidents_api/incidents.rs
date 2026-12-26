//! `IncidentAPI` HTTP route handlers.

use super::*;
use ou_base_api::WithText;

// ============================================================================
// IncidentAPI Handlers
// ============================================================================

pub(super) async fn get_incident_postmortem_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((project_id_raw, incident_id_raw, file_id_raw)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let incident_id = parse_uuid(&incident_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let file_id = parse_uuid(&file_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;

    let mut path_params = HashMap::new();
    path_params.insert("projectId".to_string(), project_id.clone());
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        path_params,
        HashMap::new(),
        None,
    )
    .await?;
    // Node reads the incident with the caller's props: no credentials is a 401, and a
    // caller who may not read incidents is refused as the database layer refuses.
    assert_credentials_present(&props)?;
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;

    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;

    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        || DomainError::NotFound("Attachment not found".to_string()),
    )
    .await?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }

    let file = find_project_attachment(
        state.incidents_store.as_ref(),
        &incident.postmortem_attachment_ids,
        &file_id,
        &incident.project_id,
    )
    .await?;
    Ok(file_response(file))
}

pub(super) async fn generate_incident_postmortem_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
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
    require_credentials_while_on(&state, &props, "Incidents").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let incident_id = parse_uuid(&incident_id_raw, "Invalid Incident ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    assert_may_draft(
        &INCIDENT_UPDATE,
        &props,
        &project_id,
        "a postmortem for this incident",
    )?;

    // `findOneById` with the caller's props (table permission + label/Owned/unpaid per-record RBAC).
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        || DomainError::NotFound("Incident not found".to_string()),
    )
    .await?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let draft = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::IncidentPostmortem,
            record_id: incident_id,
            record_title: incident.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "postmortemNote": draft })))
}

pub(super) async fn generate_incident_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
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
    require_credentials_while_on(&state, &props, "Incidents").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let incident_id = parse_uuid(&incident_id_raw, "Invalid Incident ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    let audience = note_audience_in(&body_map)?;
    let (adding, note) = match audience {
        NoteAudience::Public => (
            &INCIDENT_PUBLIC_NOTE_CREATE,
            "a public note for this incident",
        ),
        NoteAudience::Internal => (
            &INCIDENT_INTERNAL_NOTE_CREATE,
            "an internal note for this incident",
        ),
    };
    assert_may_draft(adding, &props, &project_id, note)?;

    // `findOneById` with the caller's props (table permission + label/Owned/unpaid per-record RBAC).
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        || DomainError::NotFound("Incident not found".to_string()),
    )
    .await?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::IncidentNote(audience),
            record_id: incident_id,
            record_title: incident.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

/// Refuses whoever may not save what OneUptime AI is asked to draft: a draft of a postmortem
/// asks what saving the postmortem asks, a draft of a note what adding that kind of note asks.
/// `draft` names it in the refusal.
pub(super) fn assert_may_draft(
    saving: &TableAccess,
    props: &InteractionProps,
    project_id: &str,
    draft: &str,
) -> Result<(), DomainError> {
    if saving.is_held(props, project_id) {
        return Ok(());
    }
    Err(DomainError::BadData(missing_permission_refusal(
        "generate",
        draft,
        saving.permissions(),
        None,
    )))
}

/// The template the Dashboard sent (`template`), as text.
pub(super) fn template_in(body_map: &Map<String, Value>) -> Option<String> {
    body_map
        .get("template")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The note type the Dashboard sent, as Node reads it: `(noteType as string) || "internal"`.
/// Every value JavaScript counts as false means no type was sent, and any other value that
/// is not "public" or "internal" is refused.
pub(super) fn note_audience_in(body_map: &Map<String, Value>) -> Result<NoteAudience, DomainError> {
    let note_type = match body_map.get("noteType") {
        None | Some(Value::Null | Value::Bool(false)) => "internal",
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => "internal",
        Some(Value::String(s)) if s.is_empty() => "internal",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => "",
    };
    match note_type {
        "public" => Ok(NoteAudience::Public),
        "internal" => Ok(NoteAudience::Internal),
        _ => Err(DomainError::BadData(
            "Note type must be 'public' or 'internal'".to_string(),
        )),
    }
}

pub(super) async fn get_subscriber_audience(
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
    let project_id = assert_tenant_scoped(&props)?;
    // `IncidentSubscriberAudienceBuilder.assertCallerMaySeeAudience`, before the body is read.
    if !holds_any_permission(&props, &project_id, SUBSCRIBER_AUDIENCE_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            SUBSCRIBER_AUDIENCE_REFUSAL.to_string(),
        ));
    }

    let request = parse_subscriber_audience_request(&body_map)?;
    let audience = build_subscriber_audience(&state, &project_id, &props, request).await?;
    Ok(json_no_cache(&json!(audience)))
}

pub(super) async fn get_incident_public_note_reach(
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
    let project_id = assert_tenant_scoped(&props)?;
    assert_may_ask_public_note_reach(
        &props,
        &project_id,
        INCIDENT_PUBLIC_NOTE_WRITE_PERMISSIONS,
        "incident",
    )?;
    let inc_id = parse_public_note_event_id(&body_map)?;

    let incident = state
        .incidents_store
        .get_incident(&inc_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
    assert_record_readable_via_pg(&state, &props, &project_id, "Incident", &inc_id, || {
        DomainError::NotFound("Incident not found.".to_string())
    })
    .await?;
    // Read with the caller's props in Node: a private incident they may not see is not found.
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found.".to_string()));
    }

    public_note_reach(&state, &project_id, &inc_id, PublicNoteOn::Incident).await
}

/// What a public note posted now on the event does (`PublicNoteReachBuilder.build`): why it tells
/// nobody, or `null` when it tells a status page's subscribers.
pub(super) async fn public_note_reach(
    state: &IncidentsDomainState,
    project_id: &str,
    event_id: &str,
    on: fn(Uuid) -> PublicNoteOn,
) -> Result<Response, DomainError> {
    let id = |id: &str| {
        Uuid::parse_str(id).map_err(|_| DomainError::BadData(NO_PUBLIC_NOTE_EVENT.to_string()))
    };
    let (project_id, event) = (id(project_id)?, on(id(event_id)?));
    let pool = state.incidents_store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    let now = state.clock.now();
    let nothing_sent = why_a_public_note_tells_nobody(pool, project_id, event, now).await?;
    Ok(json_no_cache(&json!({ "nothingSentReason": nothing_sent })))
}

/// Who may post or edit an incident's public notes (`IncidentPublicNote` create and update).
pub(super) const INCIDENT_PUBLIC_NOTE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateIncidentPublicNote",
    "EditIncidentPublicNote",
];

/// Who may post or edit an episode's public notes (`IncidentEpisodePublicNote` create and
/// update).
pub(super) const INCIDENT_EPISODE_PUBLIC_NOTE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateIncidentEpisodePublicNote",
    "EditIncidentEpisodePublicNote",
];

/// `PublicNoteReachBuilder.assertCallerMayAsk`: only a caller who may post or edit the
/// event's public notes asks where they are shown.
pub(super) fn assert_may_ask_public_note_reach(
    props: &InteractionProps,
    project_id: &str,
    write_permissions: &[&str],
    event_name: &str,
) -> Result<(), DomainError> {
    if holds_any_permission(props, project_id, write_permissions) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(format!(
        "You do not have permission to see where this {event_name}'s public notes are shown. You need a permission that lets you post or edit them."
    )))
}

const NO_PUBLIC_NOTE_EVENT: &str = "This request names no event. Send the ID of the incident, episode or maintenance event as eventId.";

/// `PublicNoteReachBuilder.parseEventId`: the event is named by `eventId`.
pub(super) fn parse_public_note_event_id(body: &Map<String, Value>) -> Result<String, DomainError> {
    let raw = body
        .get("eventId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(NO_PUBLIC_NOTE_EVENT.to_string()))?;
    parse_uuid(raw, NO_PUBLIC_NOTE_EVENT)
}

/// The projects a caller belongs to, as a read across projects goes through them
/// (`ActiveIncidentsQuery.getProjectIdsOfRead`, `TenantPermission`):
/// `userGlobalAccessPermission.projectIds`, lower-cased, each once. Whether the caller may
/// read anything in one is asked of that project's own permissions.
pub(super) fn member_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let listed = props
        .user_global_access_permission
        .iter()
        .flat_map(|global| global.project_ids.iter());
    for id in listed.filter_map(|raw| parse_uuid(raw, "").ok()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The projects a read of incidents across projects reads, as
/// `TenantPermission.addTenantScopeToQuery` picks them: each project the caller belongs to
/// whose own permissions let the caller read incidents. None at all is refused as Node refuses
/// it, with the refusal of the last project left out or, for a caller in no project, "Does not
/// have permission to read Incident". Root and the master admin are never refused
/// (`BasePermission`).
pub(super) fn incident_readable_member_projects(
    props: &InteractionProps,
) -> Result<Vec<String>, DomainError> {
    let mut readable = Vec::new();
    let mut refusal = None;
    for project_id in member_project_ids(props) {
        match INCIDENT_READ.assert_held(props, &project_id, "read") {
            Ok(()) => readable.push(project_id),
            Err(refused) => refusal = Some(refused),
        }
    }
    if readable.is_empty() && !props.is_root && !props.is_master_admin {
        return Err(refusal.unwrap_or_else(|| {
            DomainError::NotAuthorized("Does not have permission to read Incident".to_string())
        }));
    }
    Ok(readable)
}

pub(super) const ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE: &str = "This list reads incidents that are not resolved yet. Filter it by the IDs of incident states, one ID or a list of IDs (Includes), or leave currentIncidentStateId out.";

pub(super) fn map_pg_db_error(err: DbError) -> DomainError {
    match err {
        DbError::BadData(msg)
        | DbError::ReauthenticationRequired { message: msg, .. }
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::Conflict(msg) => DomainError::BadData(msg),
        DbError::TooManyRequestsWithRetryAfter { message, .. } => {
            DomainError::TooManyRequests(message)
        }
        DbError::NotAuthenticated(msg) => DomainError::NotAuthenticated(msg),
        DbError::NotAuthorized(msg)
        | DbError::Forbidden(msg)
        | DbError::PaymentRequired(msg)
        | DbError::SsoRequired(msg) => DomainError::NotAuthorized(msg),
        DbError::NotFound(msg) | DbError::TenantNotFound(msg) => DomainError::NotFound(msg),
        failed => failed.into(),
    }
}

pub(super) fn parse_active_incident_states_asked(
    value: Option<&Value>,
) -> Result<Option<HashSet<String>>, DomainError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let read_one_uuid = |item: &Value| -> Result<String, DomainError> {
        let text = match item {
            Value::String(s) => s.as_str(),
            Value::Object(obj) if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
                obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    DomainError::BadData(ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string())
                })?
            }
            _ => {
                return Err(DomainError::BadData(
                    ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string(),
                ));
            }
        };
        parse_uuid(text, ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE)
    };

    let mut asked = HashSet::new();
    if let Some(obj) = raw.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            let Some(arr) = obj.get("value").and_then(Value::as_array) else {
                return Err(DomainError::BadData(
                    ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string(),
                ));
            };
            for item in arr {
                asked.insert(read_one_uuid(item)?.to_ascii_lowercase());
            }
            return Ok(Some(asked));
        }
    }
    asked.insert(read_one_uuid(raw)?.to_ascii_lowercase());
    Ok(Some(asked))
}

pub(super) async fn resolve_active_incident_project_ids(
    props: &InteractionProps,
) -> Result<Vec<String>, DomainError> {
    assert_credentials_present(props)?;
    match props.tenant_id {
        Some(_) if !props.is_multi_tenant_request => {
            let project_id = assert_tenant_scoped(props)?;
            INCIDENT_READ.assert_held(props, &project_id, "read")?;
            Ok(vec![project_id])
        }
        _ => incident_readable_member_projects(props),
    }
}

pub(super) async fn unresolved_incident_state_ids_for_projects(
    state: &IncidentsDomainState,
    project_ids: &[String],
) -> Result<Vec<String>, DomainError> {
    let mut all_ids: Vec<String> = Vec::new();
    for pid in project_ids {
        let states = state
            .incidents_store
            .list_states(pid, StateTimelineRecordKind::Incident)
            .await?;
        let resolved_min_order = states
            .iter()
            .filter(|s| s.is_resolved_state)
            .filter_map(|s| s.order)
            .min();
        for s in states {
            let is_resolved = s.is_resolved_state
                || resolved_min_order
                    .is_some_and(|min_ord| s.order.is_some_and(|ord| ord >= min_ord));
            if !is_resolved {
                all_ids.push(s.id.to_ascii_lowercase());
            }
        }
    }
    Ok(all_ids)
}

pub(super) fn parse_bool_flag(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
    key: &str,
) -> bool {
    if let Some(raw) = query.get(key) {
        if raw.eq_ignore_ascii_case("true") || raw == "1" {
            return true;
        }
    }
    matches!(body.get(key), Some(Value::Bool(true)))
}

pub(super) fn parse_count_up_to(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<Option<u64>, DomainError> {
    let raw = query
        .get("countUpTo")
        .filter(|s| !s.is_empty())
        .and_then(|s| js_parse_int(s))
        .or_else(|| match body.get("countUpTo") {
            Some(Value::Number(n)) => js_parse_int(&n.to_string()),
            Some(Value::String(s)) => js_parse_int(s),
            _ => None,
        });
    let Some(n) = raw else {
        return Ok(None);
    };
    if n < 0 {
        return Err(DomainError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    }
    Ok(Some(n as u64))
}

pub(super) fn active_incidents_pg_service(
    pool: &sqlx::PgPool,
    state: &IncidentsDomainState,
) -> PgService {
    let config = PgServiceConfig {
        encryption_secret: state.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

pub(super) fn active_incidents_effective_props(props: &InteractionProps) -> InteractionProps {
    let mut out = props.clone();
    if out.tenant_id.is_none() {
        out.is_multi_tenant_request = true;
    }
    out
}

pub(super) async fn narrow_active_incidents_query(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    caller_query: Map<String, Value>,
) -> Result<Map<String, Value>, DomainError> {
    let project_ids = resolve_active_incident_project_ids(props).await?;
    let states_asked =
        parse_active_incident_states_asked(caller_query.get("currentIncidentStateId"))?;
    let mut state_ids = unresolved_incident_state_ids_for_projects(state, &project_ids).await?;
    if let Some(asked) = states_asked {
        state_ids.retain(|id| asked.contains(&id.to_ascii_lowercase()));
    }
    let mut narrowed = caller_query;
    narrowed.insert(
        "currentIncidentStateId".to_string(),
        json!({
            "_type": "Includes",
            "value": state_ids,
        }),
    );
    Ok(narrowed)
}

/// Fallback for the in-memory reference store (unit tests without PostgreSQL):
/// applies unresolved state filtering, caller `currentIncidentStateId` and
/// `currentIncidentState.isCreatedState` ("Not acknowledged") filters, `sort`,
/// and emits wire-shaped objects carrying `_id` (plus `currentIncidentState` / `incidentSeverity`
/// when selected).
pub(super) async fn collect_active_incidents_in_memory(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    caller_query: &Map<String, Value>,
    caller_sort: Option<&Map<String, Value>>,
    caller_select: Option<&Map<String, Value>>,
) -> Result<Vec<Value>, DomainError> {
    let project_ids = resolve_active_incident_project_ids(props).await?;
    let states_asked =
        parse_active_incident_states_asked(caller_query.get("currentIncidentStateId"))?;
    let created_state_only = caller_query
        .get("currentIncidentState")
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("isCreatedState"))
        == Some(&Value::Bool(true));

    let mut matched: Vec<(
        crate::state::IncidentRecord,
        Option<crate::state::StateDefinition>,
    )> = Vec::new();
    for pid in project_ids {
        let states = state
            .incidents_store
            .list_states(&pid, StateTimelineRecordKind::Incident)
            .await?;
        let resolved_min_order = states
            .iter()
            .filter(|s| s.is_resolved_state)
            .filter_map(|s| s.order)
            .min();
        let mut state_by_id: HashMap<String, crate::state::StateDefinition> = HashMap::new();
        let mut unresolved_ids: HashSet<String> = HashSet::new();
        for s in states {
            let lower = s.id.to_ascii_lowercase();
            let is_resolved = s.is_resolved_state
                || resolved_min_order
                    .is_some_and(|min_ord| s.order.is_some_and(|ord| ord >= min_ord));
            if !is_resolved {
                unresolved_ids.insert(lower.clone());
            }
            state_by_id.insert(lower, s);
        }

        let teams = caller_teams(state, props, &pid).await;
        for inc in state.incidents_store.list_incidents(&pid).await? {
            let state_key = inc.current_incident_state_id.to_ascii_lowercase();
            if !unresolved_ids.contains(&state_key) {
                continue;
            }
            if let Some(ref asked) = states_asked {
                if !asked.contains(&state_key) {
                    continue;
                }
            }
            let st = state_by_id.get(&state_key).cloned();
            if created_state_only && !st.as_ref().is_some_and(|s| s.is_created_state) {
                continue;
            }
            if !can_access_related_record(&inc.privacy, &pid, props, &teams) {
                continue;
            }
            matched.push((inc, st));
        }
    }

    let asc_created = caller_sort
        .and_then(|s| s.get("createdAt"))
        .and_then(Value::as_str)
        .is_some_and(|dir| dir.eq_ignore_ascii_case("ASC"));
    if asc_created {
        matched.sort_by(|a, b| {
            a.0.created_at
                .cmp(&b.0.created_at)
                .then(a.0.id.cmp(&b.0.id))
        });
    } else {
        matched.sort_by(|a, b| {
            b.0.created_at
                .cmp(&a.0.created_at)
                .then(a.0.id.cmp(&b.0.id))
        });
    }

    let select_state = caller_select
        .and_then(|s| s.get("currentIncidentState"))
        .is_some();
    let rows = matched
        .into_iter()
        .map(|(inc, st)| {
            let mut obj = Map::new();
            obj.insert("_id".to_string(), json!(inc.id));
            obj.insert("projectId".to_string(), json!(inc.project_id));
            obj.insert("title".to_string(), json!(inc.title));
            obj.insert("incidentNumber".to_string(), json!(inc.incident_number));
            obj.insert(
                "incidentNumberWithPrefix".to_string(),
                json!(inc.incident_number_with_prefix),
            );
            obj.insert(
                "currentIncidentStateId".to_string(),
                json!(inc.current_incident_state_id),
            );
            obj.insert(
                "incidentSeverityId".to_string(),
                json!(inc.incident_severity_id),
            );
            obj.insert("isPrivate".to_string(), json!(inc.privacy.is_private));
            obj.insert(
                "createdAt".to_string(),
                json!({ "_type": "DateTime", "value": inc.created_at.to_rfc3339() }),
            );
            if select_state {
                if let Some(s) = st {
                    obj.insert(
                        "currentIncidentState".to_string(),
                        json!({
                            "_id": s.id,
                            "name": s.name,
                            "isCreatedState": s.is_created_state,
                            "isAcknowledgedState": s.is_acknowledged_state,
                            "isResolvedState": s.is_resolved_state,
                        }),
                    );
                }
            }
            Value::Object(obj)
        })
        .collect();
    Ok(rows)
}

/// `LIMIT_PER_PROJECT`: the most records one page of a list reads.
pub(super) const LIMIT_PER_PROJECT: usize = 10_000;

/// JavaScript's `parseInt(text, 10)`: leading white space, a sign, then the digits up to the
/// first that is not one; no digit at all is NaN (`None`).
pub(super) fn js_parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// `BaseAPI.getList`'s page: `skip` and `limit` from the query string, else from the body,
/// read by `parseInt` (no number, or 0, is 0 and `DEFAULT_LIMIT`, 10). A negative one is
/// refused as `PositiveNumber` refuses it, and a limit over `LIMIT_PER_PROJECT` as `getList`
/// refuses it. A body value that is neither text nor a number reads as no number (JavaScript
/// would read an array by its text).
pub(super) fn list_page(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<(usize, usize), DomainError> {
    let read = |key: &str| match query.get(key).filter(|text| !text.is_empty()) {
        Some(text) => js_parse_int(text),
        None => match body.get(key) {
            Some(Value::String(text)) => js_parse_int(text),
            Some(Value::Number(number)) => js_parse_int(&number.to_string()),
            _ => None,
        },
    };
    let skip = read("skip").filter(|n| *n != 0).unwrap_or(0);
    let limit = read("limit").filter(|n| *n != 0).unwrap_or(10);
    let (Ok(skip), Ok(limit)) = (usize::try_from(skip), usize::try_from(limit)) else {
        return Err(DomainError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    };
    if limit > LIMIT_PER_PROJECT {
        return Err(DomainError::BadData(format!(
            "Limit should be less than {LIMIT_PER_PROJECT}"
        )));
    }
    Ok((skip, limit))
}

pub(super) async fn list_active_incidents(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    WithText(body, text): WithText<Option<Json<Value>>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query.clone(),
        Some(body_map.clone()),
    )
    .await?;
    // `requireUserAuthentication` comes before `getList` reads the page.
    assert_credentials_present(&props)?;
    let (skip, limit) = list_page(&query, &body_map)?;
    let count_up_to = parse_count_up_to(&query, &body_map)?;
    let count_cap = count_up_to.map(|c| c.max((skip as u64).saturating_add(limit as u64)));
    let skip_count = parse_bool_flag(&query, &body_map, "skipCount");
    let readable_only = parse_bool_flag(&query, &body_map, "readableColumnsOnly");

    let caller_query = body_map
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut select = body_map.get("select").and_then(Value::as_object).cloned();
    let sort = body_map
        .get("sort")
        .and_then(Value::as_object)
        .cloned()
        .or_else(|| {
            let mut default_sort = Map::new();
            default_sort.insert("createdAt".to_string(), json!("DESC"));
            Some(default_sort)
        });

    if let Some(pool) = state.incidents_store.pg_pool() {
        let narrowed = narrow_active_incidents_query(&state, &props, caller_query).await?;
        let effective_props = active_incidents_effective_props(&props);
        let incident_table = find_table("Incident")
            .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;
        let service = active_incidents_pg_service(pool, &state);

        if readable_only {
            if let Some(ref sel) = select {
                select = Some(service.rbac().without_unreadable_columns(
                    incident_table,
                    sel,
                    &effective_props,
                ));
            }
        }

        let mut find_by = FindBy::new(narrowed.clone(), effective_props.clone());
        find_by.select = select;
        find_by.sort = sort;
        find_by.sort_keys = Some(ou_wire::keys_as_written(&text, &["sort"]));
        find_by.skip = skip as u64;
        find_by.limit = limit as u32;

        let (list_res, count_res) = if skip_count {
            let lr = service.find_with(incident_table, find_by).await;
            (
                lr,
                Ok(ou_db_pg::CountResult {
                    count: 0,
                    is_capped: false,
                }),
            )
        } else {
            tokio::join!(
                service.find_with(incident_table, find_by),
                service.count_by(incident_table, narrowed, count_cap, &effective_props, false)
            )
        };

        let list = list_res.map_err(map_pg_db_error)?;
        let count = count_res.map_err(map_pg_db_error)?;
        let wire_rows: Vec<Value> = list
            .rows
            .into_iter()
            .map(|row| Value::Object(encode_row_for_wire(incident_table, row)))
            .collect();

        let mut envelope = json!({
            "data": wire_rows,
            "count": count.count,
            "skip": skip,
            "limit": limit,
        });
        if count.is_capped {
            if let Some(obj) = envelope.as_object_mut() {
                obj.insert("isCountCapped".to_string(), json!(true));
            }
        }
        return Ok(json_no_cache(&envelope));
    }

    let active = collect_active_incidents_in_memory(
        &state,
        &props,
        &caller_query,
        sort.as_ref(),
        select.as_ref(),
    )
    .await?;
    let total = active.len();
    let page: Vec<_> = active.into_iter().skip(skip).take(limit).collect();

    Ok(json_no_cache(&json!({
        "data": page,
        "count": total,
        "skip": skip,
        "limit": limit,
    })))
}

pub(super) async fn count_active_incidents(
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
    let caller_query = body_map
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(pool) = state.incidents_store.pg_pool() {
        let narrowed = narrow_active_incidents_query(&state, &props, caller_query).await?;
        let effective_props = active_incidents_effective_props(&props);
        let incident_table = find_table("Incident")
            .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;
        let service = active_incidents_pg_service(pool, &state);
        let count = service
            .count_by(incident_table, narrowed, None, &effective_props, false)
            .await
            .map_err(map_pg_db_error)?;
        return Ok(json_no_cache(&json!({ "count": count.count })));
    }

    let active =
        collect_active_incidents_in_memory(&state, &props, &caller_query, None, None).await?;
    Ok(json_no_cache(&json!({ "count": active.len() })))
}
