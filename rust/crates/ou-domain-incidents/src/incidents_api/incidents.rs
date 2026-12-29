//! `IncidentAPI` HTTP route handlers.

use super::*;
use ou_base_api::file_response::attachment_file_response;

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
    Ok(attachment_file_response(
        &file.name,
        &file.file_type,
        &file.bytes,
        &headers,
    ))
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
