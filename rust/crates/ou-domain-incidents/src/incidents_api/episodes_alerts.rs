//! `IncidentEpisodeAPI`, `AlertAPI`, note attachments, and `PublicNoteApprovalRoutes` handlers.

use super::*;

// ============================================================================
// IncidentEpisodeAPI, IncidentEpisodeMemberAPI, AlertAPI, AlertEpisodeMemberAPI
// ============================================================================

pub(super) async fn generate_episode_postmortem_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(episode_id_raw): Path<String>,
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
    let episode_id = parse_uuid(&episode_id_raw, "Invalid Episode ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditIncidentEpisode"],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate postmortem for this episode. You need to have one of these permissions: Project Owner, Project Admin, Edit Incident Episode."
                .to_string(),
        ));
    }

    // `findOneById` with the caller's props (table permission + label/Owned/unpaid per-record RBAC).
    INCIDENT_EPISODE_READ.assert_held(&props, &project_id, "read")?;
    let episode = state
        .incidents_store
        .get_episode(EpisodeKind::Incident, &episode_id)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Episode not found".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "IncidentEpisode",
        &episode_id,
        || DomainError::NotFound("Episode not found".to_string()),
    )
    .await?;
    // A private episode the caller may not see is not found (`IncidentEpisodePrivacyFilter`).
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&episode.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Episode not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let draft = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::EpisodePostmortem,
            record_id: episode_id,
            record_title: episode.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "postmortemNote": draft })))
}

pub(super) async fn get_episode_public_note_reach(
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
        INCIDENT_EPISODE_PUBLIC_NOTE_WRITE_PERMISSIONS,
        "episode",
    )?;
    let episode_id = parse_public_note_event_id(&body_map)?;

    let episode = state
        .incidents_store
        .get_episode(EpisodeKind::Incident, &episode_id)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Episode not found.".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "IncidentEpisode",
        &episode_id,
        || DomainError::NotFound("Episode not found.".to_string()),
    )
    .await?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&episode.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Episode not found.".to_string()));
    }

    let pages = state.incidents_store.list_status_pages(&project_id).await?;
    let mut visible_pages = 0usize;
    let mut notified = 0usize;
    if episode.is_visible_on_status_page {
        for sp in pages {
            if episode
                .status_page_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&sp.id))
            {
                visible_pages += 1;
                if sp.enable_notifications {
                    notified += sp.email_subscriber_count
                        + sp.sms_subscriber_count
                        + sp.webhook_subscriber_count;
                }
            }
        }
    }

    Ok(json_no_cache(&json!({
        "isVisibleOnStatusPage": episode.is_visible_on_status_page && visible_pages > 0,
        "statusPageCount": visible_pages,
        "notifiedSubscriberCount": notified,
    })))
}

pub(super) async fn add_incidents_to_episode(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    add_records_to_episode(state, headers, body, EpisodeKind::Incident).await
}

pub(super) async fn add_alerts_to_episode(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    add_records_to_episode(state, headers, body, EpisodeKind::Alert).await
}

/// What differs between adding incidents and adding alerts to an episode
/// (`IncidentEpisodeMemberService.addIncidentsToEpisode`, `AlertEpisodeMemberService`).
#[derive(Debug)]
pub(super) struct EpisodeMembers {
    product: &'static str,
    episode_key: &'static str,
    ids_key: &'static str,
    singular: &'static str,
    plural: &'static str,
    create_access: TableAccess,
    not_found_reason: &'static str,
    in_another_episode_reason: &'static str,
}

pub(super) const INCIDENT_EPISODE_MEMBERS: EpisodeMembers = EpisodeMembers {
    product: "Incidents",
    episode_key: "incidentEpisodeId",
    ids_key: "incidentIds",
    singular: "incident",
    plural: "incidents",
    create_access: TableAccess::from_ir(
        ir_table_permissions::INCIDENT_EPISODE_MEMBER,
        DatabaseRequestType::Create,
    ),
    not_found_reason:
        "This incident does not exist in this project, or you do not have access to it.",
    in_another_episode_reason:
        "Already in another episode. An incident can be in only one episode in this project.",
};

pub(super) const ALERT_EPISODE_MEMBERS: EpisodeMembers = EpisodeMembers {
    product: "Alerts",
    episode_key: "alertEpisodeId",
    ids_key: "alertIds",
    singular: "alert",
    plural: "alerts",
    create_access: TableAccess::from_ir(
        ir_table_permissions::ALERT_EPISODE_MEMBER,
        DatabaseRequestType::Create,
    ),
    not_found_reason: "This alert does not exist in this project, or you do not have access to it.",
    in_another_episode_reason:
        "Already in another episode. An alert can be in only one episode in this project.",
};

/// `EpisodeMembersAdd.parseEpisodeId`.
pub(super) fn parse_episode_id(value: Option<&Value>, key: &str) -> Result<String, DomainError> {
    let message = format!("{key} must be the ID of the episode to add to.");
    let raw = value
        .and_then(|v| {
            v.as_str().or_else(|| {
                let obj = v.as_object()?;
                if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                    obj.get("value").and_then(Value::as_str)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| DomainError::BadData(message.clone()))?;
    parse_uuid(raw, &message)
}

/// `EpisodeMembersAdd.parseIds`: a list of ids, each named once, one to
/// `MAX_EPISODE_MEMBERS_PER_ADD` of them.
pub(super) fn parse_episode_member_ids(
    value: Option<&Value>,
    members: &EpisodeMembers,
) -> Result<Vec<String>, DomainError> {
    let (key, singular) = (members.ids_key, members.singular);
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        DomainError::BadData(format!("{key} must be an array of {singular} IDs."))
    })?;
    let invalid = format!("{key} must only contain {singular} IDs.");
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for item in items {
        let raw = item
            .as_str()
            .or_else(|| {
                let obj = item.as_object()?;
                if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                    obj.get("value").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .ok_or_else(|| DomainError::BadData(invalid.clone()))?;
        let id = parse_uuid(raw, &invalid)?;
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err(DomainError::BadData(format!(
            "Please select at least one {singular} to add to the episode."
        )));
    }
    if ids.len() > MAX_EPISODE_MEMBERS_PER_ADD {
        return Err(DomainError::BadData(format!(
            "You can add at most {MAX_EPISODE_MEMBERS_PER_ADD} {} to an episode at a time. {} were selected.",
            members.plural,
            ids.len()
        )));
    }
    Ok(ids)
}

/// `addIncidentsToEpisode` / `addAlertsToEpisode`: each record is added, already in the
/// episode, or not added with the reason Node gives.
pub(super) async fn add_records_to_episode(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    kind: EpisodeKind,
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
    let members = match kind {
        EpisodeKind::Incident => &INCIDENT_EPISODE_MEMBERS,
        EpisodeKind::Alert => &ALERT_EPISODE_MEMBERS,
    };
    require_credentials_while_on(&state, &props, members.product).await?;
    let tenant_id = props.tenant_id.as_deref().map(str::to_lowercase);

    let episode_id = parse_episode_id(body_map.get(members.episode_key), members.episode_key)?;
    let record_ids = parse_episode_member_ids(body_map.get(members.ids_key), members)?;
    let project_id = tenant_id.ok_or_else(|| {
        DomainError::BadData(format!(
            "A project is required to add {} to an episode.",
            members.plural
        ))
    })?;
    // `checkCallerMayAddMembers`: `ModelPermission.checkCreatePermissions` on the member.
    assert_credential_can_write(&props)?;
    members
        .create_access
        .assert_held(&props, &project_id, "create")?;

    // The episode is read with the caller's props: a private or label-excluded one they may not
    // see is not there for them (`IncidentEpisodePrivacyFilter` + per-record RBAC).
    let episode_table_name = match kind {
        EpisodeKind::Incident => "IncidentEpisode",
        EpisodeKind::Alert => "AlertEpisode",
    };
    let record_table_name = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    let teams = caller_teams(&state, &props, &project_id).await;
    let episode = state
        .incidents_store
        .get_episode(kind, &episode_id)
        .await?
        .filter(|e| {
            e.project_id.eq_ignore_ascii_case(&project_id)
                && can_access_related_record(&e.privacy, &project_id, &props, &teams)
        })
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The episode to add the {} to does not exist in this project, or you do not have access to it.",
                members.plural
            ))
        })?;
    match assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        episode_table_name,
        &episode_id,
        || {
            DomainError::BadData(format!(
                "The episode to add the {} to does not exist in this project, or you do not have access to it.",
                members.plural
            ))
        },
    )
    .await
    {
        Ok(()) => {}
        Err(DomainError::NotAuthorized(msg)) if msg == SUBSCRIPTION_UNPAID_MESSAGE => {
            return Err(DomainError::NotAuthorized(msg));
        }
        Err(
            DomainError::NotAuthorized(_)
            | DomainError::NotFound(_)
            | DomainError::BadData(_),
        ) => {
            return Err(DomainError::BadData(format!(
                "The episode to add the {} to does not exist in this project, or you do not have access to it.",
                members.plural
            )));
        }
        Err(other) => return Err(other),
    }

    let is_incident = kind == EpisodeKind::Incident;
    let (member_table_name, ep_col, rec_col, ep_privacy_kind, rec_privacy_kind) = if is_incident {
        (
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            PRIV_INCIDENT_EPISODE,
            PRIV_INCIDENT,
        )
    } else {
        (
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            PRIV_ALERT_EPISODE,
            PRIV_ALERT,
        )
    };
    let record_service = state.record_service();
    let member_table = record_service
        .as_ref()
        .and_then(|_| find_table(member_table_name));

    // A private episode may only be added to through owners whose permissions grant creating
    // episode members (`IncidentEpisodeMemberService.assertEpisodeReached`).
    if let (Some(service), Some(m_table), Ok(ep_uuid)) = (
        record_service.as_deref(),
        member_table,
        Uuid::parse_str(&episode_id),
    ) {
        if !props.is_root
            && episode.privacy.is_private
            && !service
                .private_record_reached(
                    m_table,
                    DatabaseRequestType::Create,
                    ep_uuid,
                    ep_privacy_kind,
                    &props,
                )
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?
        {
            return Err(DomainError::NotAuthorized(format!(
                "You do not have permission to add {} to this episode. {}",
                members.plural,
                private_parent_write_reason(ep_privacy_kind.noun)
            )));
        }
    }

    let existing_set: HashSet<String> = state
        .incidents_store
        .list_members_of_episode(kind, &episode_id)
        .await?
        .into_iter()
        .map(|m| m.record_id.to_lowercase())
        .collect();

    let mut added = Vec::new();
    let mut already_in_episode = Vec::new();
    let mut not_added = Vec::new();
    let now = state.clock.now();
    let added_by_str = if props.user_id.is_some() {
        "manual"
    } else {
        "api"
    };
    let private_record_reason = format!(
        "This {} is private, and none of the teams of yours that own it may add it to an episode.",
        members.singular
    );

    for rec_id in record_ids {
        // Read with the caller's props: a record of another project, or a private one the
        // caller may not see, does not exist for them.
        let privacy = match kind {
            EpisodeKind::Incident => state
                .incidents_store
                .get_incident(&rec_id)
                .await?
                .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
                .map(|i| i.privacy),
            EpisodeKind::Alert => state
                .incidents_store
                .get_alert(&rec_id)
                .await?
                .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
                .map(|a| a.privacy),
        };
        let Some(rec_privacy) = privacy
            .filter(|privacy| can_access_related_record(privacy, &project_id, &props, &teams))
        else {
            not_added.push(json!({ "id": rec_id, "reason": members.not_found_reason }));
            continue;
        };
        match assert_record_readable_via_pg(
            &state,
            &props,
            &project_id,
            record_table_name,
            &rec_id,
            || DomainError::NotFound(members.not_found_reason.to_string()),
        )
        .await
        {
            Ok(()) => {}
            Err(DomainError::NotAuthorized(msg)) if msg == SUBSCRIPTION_UNPAID_MESSAGE => {
                return Err(DomainError::NotAuthorized(msg));
            }
            Err(
                DomainError::NotAuthorized(_) | DomainError::NotFound(_) | DomainError::BadData(_),
            ) => {
                not_added.push(json!({ "id": rec_id, "reason": members.not_found_reason }));
                continue;
            }
            Err(other) => return Err(other),
        }
        if existing_set.contains(&rec_id) {
            already_in_episode.push(rec_id);
            continue;
        }
        let membership = state
            .grouping_engine
            .assert_single_membership(&project_id, kind, &rec_id, &episode_id)
            .await;
        if matches!(membership, Err(DomainError::RecordInAnotherEpisode(_))) {
            not_added.push(json!({ "id": rec_id, "reason": members.in_another_episode_reason }));
            continue;
        }
        membership?;

        if let (Some(service), Some(m_table)) = (record_service.as_deref(), member_table) {
            match insert_episode_member_via_pg(
                service,
                m_table,
                PgEpisodeMemberInsert {
                    project_id: &project_id,
                    episode_id: &episode_id,
                    rec_id: &rec_id,
                    ep_col,
                    rec_col,
                    added_by_str,
                    now,
                    is_private: rec_privacy.is_private,
                    rec_privacy_kind,
                    private_record_reason: &private_record_reason,
                    in_another_episode_reason: members.in_another_episode_reason,
                },
                &props,
            )
            .await?
            {
                EpisodeMemberInsertOutcome::Added => added.push(rec_id),
                EpisodeMemberInsertOutcome::AlreadyInEpisode => already_in_episode.push(rec_id),
                EpisodeMemberInsertOutcome::NotAdded(reason) => {
                    not_added.push(json!({ "id": rec_id, "reason": reason }));
                }
            }
        } else {
            state
                .incidents_store
                .add_episode_member(EpisodeMemberRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: project_id.clone(),
                    kind,
                    episode_id: episode_id.clone(),
                    record_id: rec_id.clone(),
                    added_at: now,
                })
                .await?;
            added.push(rec_id);
        }
    }

    if !added.is_empty() {
        finalize_episode_members_added(
            &state,
            record_service.as_deref(),
            EpisodeMemberBatch {
                kind,
                project_id: &project_id,
                episode_id: &episode_id,
                member_table_name,
                ep_col,
                rec_col,
                added: &added,
            },
            &props,
        )
        .await;
    }

    Ok(json_no_cache(&json!({
        "added": added,
        "alreadyInEpisode": already_in_episode,
        "notAdded": not_added,
    })))
}

struct PgEpisodeMemberInsert<'a> {
    project_id: &'a str,
    episode_id: &'a str,
    rec_id: &'a str,
    ep_col: &'a str,
    rec_col: &'a str,
    added_by_str: &'a str,
    now: DateTime<Utc>,
    is_private: bool,
    rec_privacy_kind: ou_db_pg::record_privacy::PrivateRecordKind,
    private_record_reason: &'a str,
    in_another_episode_reason: &'a str,
}

enum EpisodeMemberInsertOutcome {
    Added,
    AlreadyInEpisode,
    NotAdded(String),
}

async fn insert_episode_member_via_pg(
    service: &ou_db_pg::PgService,
    m_table: &'static ou_schema_ir::PgTableDescriptor,
    input: PgEpisodeMemberInsert<'_>,
    props: &InteractionProps,
) -> Result<EpisodeMemberInsertOutcome, DomainError> {
    if !props.is_root && input.is_private {
        if let Ok(rec_uuid) = Uuid::parse_str(input.rec_id) {
            let reached = service
                .private_record_reached(
                    m_table,
                    DatabaseRequestType::Create,
                    rec_uuid,
                    input.rec_privacy_kind,
                    props,
                )
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            if !reached {
                return Ok(EpisodeMemberInsertOutcome::NotAdded(
                    input.private_record_reason.to_string(),
                ));
            }
        }
    }

    let mut row = PgRow::new();
    row.insert(
        "projectId".to_string(),
        Value::String(input.project_id.to_string()),
    );
    row.insert(
        input.ep_col.to_string(),
        Value::String(input.episode_id.to_string()),
    );
    row.insert(
        input.rec_col.to_string(),
        Value::String(input.rec_id.to_string()),
    );
    row.insert(
        "addedBy".to_string(),
        Value::String(input.added_by_str.to_string()),
    );
    row.insert("addedAt".to_string(), Value::String(input.now.to_rfc3339()));
    if let Some(uid) = &props.user_id {
        row.insert("addedByUserId".to_string(), Value::String(uid.clone()));
        row.insert("createdByUserId".to_string(), Value::String(uid.clone()));
    }

    if !props.is_root {
        if let Err(err) = service
            .check_create_scope_of(m_table, &row, props, None)
            .await
        {
            return Ok(EpisodeMemberInsertOutcome::NotAdded(err.to_string()));
        }
    }

    let mut create_by = CreateBy::new(row, actor_root_props(input.project_id, props));
    create_by
        .misc_data_props
        .insert(EPISODE_MEMBERS_ADDED_TOGETHER.to_string(), json!(true));
    match service.create_with(m_table, create_by).await {
        Ok(_) => Ok(EpisodeMemberInsertOutcome::Added),
        Err(DbError::BadData(msg)) if msg.contains("already a member of this episode") => {
            Ok(EpisodeMemberInsertOutcome::AlreadyInEpisode)
        }
        Err(DbError::BadData(msg)) if msg.contains("already in another episode") => Ok(
            EpisodeMemberInsertOutcome::NotAdded(input.in_another_episode_reason.to_string()),
        ),
        Err(err) => {
            tracing::error!(
                project_id = %input.project_id,
                episode_id = %input.episode_id,
                record_id = %input.rec_id,
                error = %err,
                "Could not add record to episode via PgService"
            );
            Ok(EpisodeMemberInsertOutcome::NotAdded(err.to_string()))
        }
    }
}

struct EpisodeMemberBatch<'a> {
    kind: EpisodeKind,
    project_id: &'a str,
    episode_id: &'a str,
    member_table_name: &'a str,
    ep_col: &'a str,
    rec_col: &'a str,
    added: &'a [String],
}

async fn finalize_episode_members_added(
    state: &IncidentsDomainState,
    record_service: Option<&ou_db_pg::PgService>,
    batch: EpisodeMemberBatch<'_>,
    props: &InteractionProps,
) {
    let EpisodeMemberBatch {
        kind,
        project_id,
        episode_id,
        member_table_name,
        ep_col,
        rec_col,
        added,
    } = batch;
    let is_incident = kind == EpisodeKind::Incident;
    let member_type = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid)) = (
        state.incidents_store.pg_pool(),
        Uuid::parse_str(project_id),
        Uuid::parse_str(episode_id),
    ) {
        if let Some(service) = record_service {
            if let Err(err) =
                sync_episode_count_and_templates(pool, is_incident, proj_uuid, ep_uuid, true).await
            {
                tracing::error!(
                    episode_id = %ep_uuid,
                    error = %err,
                    "Failed syncing episode count/templates after add-members API call"
                );
            }
            enqueue_episode_members_added_post(
                Some(pool),
                project_id,
                member_type,
                episode_id,
                added,
                props.user_id.as_deref(),
            )
            .await;
            let added_uuids: Vec<Uuid> = added
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            if let Err(err) = raise_episode_severity_via_service(
                pool,
                service,
                is_incident,
                proj_uuid,
                ep_uuid,
                &added_uuids,
                props,
            )
            .await
            {
                tracing::error!(
                    episode_id = %ep_uuid,
                    error = %err,
                    "Failed raising episode severity after add-members API call"
                );
            }
        } else {
            for rec_id in added {
                if let Ok(rec_uuid) = Uuid::parse_str(rec_id) {
                    if let Err(err) = sync_episode_after_member_change(
                        pool,
                        is_incident,
                        proj_uuid,
                        ep_uuid,
                        rec_uuid,
                    )
                    .await
                    {
                        tracing::error!(
                            episode_id = %ep_uuid,
                            record_id = %rec_uuid,
                            error = %err,
                            "Failed syncing episode severity/templates after add-members API call"
                        );
                    }
                    if let Some(actor_uuid) = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                    {
                        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{member_table_name}"
                               SET "addedByUserId" = COALESCE("addedByUserId", $3),
                                   "createdByUserId" = COALESCE("createdByUserId", $3)
                               WHERE "{ep_col}" = $1 AND "{rec_col}" = $2 AND "deletedAt" IS NULL"#
                        )))
                        .bind(ep_uuid)
                        .bind(rec_uuid)
                        .bind(actor_uuid)
                        .execute(pool)
                        .await
                        {
                            tracing::warn!(
                                episode_id = %ep_uuid,
                                record_id = %rec_uuid,
                                error = %err,
                                "Failed stamping addedByUserId on episode member"
                            );
                        }
                    }
                }
            }
            enqueue_episode_members_added_post(
                Some(pool),
                project_id,
                member_type,
                episode_id,
                added,
                props.user_id.as_deref(),
            )
            .await;
        }
    } else {
        enqueue_episode_members_added_post(
            state.incidents_store.pg_pool(),
            project_id,
            member_type,
            episode_id,
            added,
            props.user_id.as_deref(),
        )
        .await;
    }
}

pub(super) async fn generate_alert_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(alert_id_raw): Path<String>,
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
    require_credentials_while_on(&state, &props, "Alerts").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let alert_id = parse_uuid(&alert_id_raw, "Invalid Alert ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "EditAlert",
            "CreateAlertInternalNote",
        ],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate notes for this alert.".to_string(),
        ));
    }

    // `findOneById` with the caller's props (table permission + label/Owned/unpaid per-record RBAC).
    ALERT_READ.assert_held(&props, &project_id, "read")?;
    let alert = state
        .incidents_store
        .get_alert(&alert_id)
        .await?
        .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Alert not found".to_string()))?;
    assert_record_readable_via_pg(&state, &props, &project_id, "Alert", &alert_id, || {
        DomainError::NotFound("Alert not found".to_string())
    })
    .await?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&alert.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Alert not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::AlertNote,
            record_id: alert_id,
            record_title: alert.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

/// `ScheduledMaintenanceAPI.generateNoteFromAI`: a public or internal note of a scheduled
/// maintenance event, drafted by OneUptime AI from the event, its state timeline and its notes,
/// for whoever may write one.
pub(super) async fn generate_scheduled_maintenance_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(scheduled_maintenance_id_raw): Path<String>,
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
    require_credentials_while_on(&state, &props, "ScheduledMaintenance").await?;
    let scheduled_maintenance_id = parse_uuid(
        &scheduled_maintenance_id_raw,
        "Invalid Scheduled Maintenance ID",
    )?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "EditProjectScheduledMaintenance",
            "CreateScheduledMaintenanceInternalNote",
            "CreateScheduledMaintenancePublicNote",
        ],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate notes for this scheduled maintenance."
                .to_string(),
        ));
    }

    let audience = note_audience_in(&body_map)?;

    // `findOneById` with the caller's props: their permissions, labels and ownership.
    let not_found = || DomainError::NotFound("Scheduled Maintenance not found".to_string());
    let pool = state.incidents_store.pg_pool().ok_or_else(not_found)?;
    let table = find_table("ScheduledMaintenance").ok_or_else(|| {
        DomainError::Internal("ScheduledMaintenance table metadata missing".to_string())
    })?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(scheduled_maintenance_id));
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    select.insert("projectId".to_string(), json!(true));
    select.insert("title".to_string(), json!(true));
    let found = active_incidents_pg_service(pool, &state)
        .find_by(table, query, Some(&select), None, 0, 1, &props, false)
        .await
        .map_err(DomainError::from)?;
    let maintenance = found.rows.first().ok_or_else(not_found)?;
    let record_project_id = maintenance
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(not_found)?;
    let title = maintenance
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    assert_project_ai_enabled(&state, &record_project_id).await?;
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id: record_project_id,
            kind: DraftKind::ScheduledMaintenanceNote(audience),
            record_id: scheduled_maintenance_id,
            record_title: title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

// ============================================================================
// Note Attachments & PublicNoteApprovalRoutes
// ============================================================================

/// The record a note is part of, which the note's service reads it through.
#[derive(Debug, Clone, Copy)]
pub(super) enum NoteParent {
    Incident,
    Alert,
    IncidentEpisode,
}

pub(super) async fn get_note_attachment_common(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    (project_id_raw, note_id_raw, file_id_raw): (String, String, String),
    note_kind: NoteKind,
    note_read: &TableAccess,
    parent_kind: NoteParent,
) -> Result<Response, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let note_id = parse_uuid(&note_id_raw, "Attachment not found")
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
    // Read with the caller's props, as Node reads the note: a 401 without credentials, the
    // database layer's refusal without read permission on the note's table.
    assert_credentials_present(&props)?;
    note_read.assert_held(&props, &project_id, "read")?;

    let note = state
        .incidents_store
        .get_note(note_kind, &note_id)
        .await?
        .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;

    let note_table_name = match note_kind {
        NoteKind::IncidentPublicNote => "IncidentPublicNote",
        NoteKind::IncidentInternalNote => "IncidentInternalNote",
        NoteKind::IncidentEpisodePublicNote => "IncidentEpisodePublicNote",
        NoteKind::AlertInternalNote => "AlertInternalNote",
        NoteKind::ScheduledMaintenancePublicNote => "ScheduledMaintenancePublicNote",
    };
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        note_table_name,
        &note_id,
        || DomainError::NotFound("Attachment not found".to_string()),
    )
    .await?;

    // The note is read as its service reads it (`applyIncidentRelatedRecordPrivacyFilter`,
    // `applyAlertRelatedRecordPrivacyFilter`, `applyIncidentEpisodeRelatedRecordPrivacyFilter`):
    // a note of a parent the caller may not see, or of one that is gone, is not found.
    let teams = caller_teams(&state, &props, &project_id).await;
    let parent = match parent_kind {
        NoteParent::Incident => state
            .incidents_store
            .get_incident(&note.parent_id)
            .await?
            .map(|inc| inc.privacy),
        NoteParent::Alert => state
            .incidents_store
            .get_alert(&note.parent_id)
            .await?
            .map(|alert| alert.privacy),
        NoteParent::IncidentEpisode => state
            .incidents_store
            .get_episode(EpisodeKind::Incident, &note.parent_id)
            .await?
            .map(|episode| episode.privacy),
    };
    if !reaches_child_of(parent.as_ref(), &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }

    let file = find_project_attachment(
        state.incidents_store.as_ref(),
        &note.attachment_ids,
        &file_id,
        &note.project_id,
    )
    .await?;
    Ok(file_response(file))
}

pub(super) async fn get_incident_public_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentPublicNote,
        &INCIDENT_PUBLIC_NOTE_READ,
        NoteParent::Incident,
    )
    .await
}

pub(super) async fn get_incident_internal_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentInternalNote,
        &INCIDENT_INTERNAL_NOTE_READ,
        NoteParent::Incident,
    )
    .await
}

pub(super) async fn get_incident_episode_public_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentEpisodePublicNote,
        &INCIDENT_EPISODE_PUBLIC_NOTE_READ,
        NoteParent::IncidentEpisode,
    )
    .await
}

pub(super) async fn get_alert_internal_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::AlertInternalNote,
        &ALERT_INTERNAL_NOTE_READ,
        NoteParent::Alert,
    )
    .await
}

/// The kind of public note a `PublicNoteApprovalRoutes` route is mounted for.
#[derive(Debug, Clone, Copy)]
pub(super) struct PublicNoteRoute {
    pub(super) kind: PublicNoteKind,
    pub(super) product: &'static str,
}

impl PublicNoteRoute {
    /// `ServerProductRoutes.refuseWhileOff`: after the caller is read, before the route.
    async fn refuse_while_off(
        self,
        state: &IncidentsDomainState,
        props: &InteractionProps,
    ) -> Result<(), DomainError> {
        refuse_while_off(state, props, self.product).await
    }

    /// Who may read the notes.
    const fn read_access(self) -> &'static TableAccess {
        match self.kind {
            PublicNoteKind::Incident => &INCIDENT_PUBLIC_NOTE_READ,
            PublicNoteKind::IncidentEpisode => &INCIDENT_EPISODE_PUBLIC_NOTE_READ,
            PublicNoteKind::ScheduledMaintenance => &SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ,
        }
    }
}

/// What takes the approvals of public notes here (`PublicNoteApprovalEngine`).
fn public_note_asks(state: &IncidentsDomainState) -> Result<PublicNoteAsks, DomainError> {
    state
        .schedule_change_teller()
        .map(|teller| teller.public_note_asks().clone())
        .ok_or_else(|| {
            DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
        })
}

/// The ID a path names (`readNoteId`).
fn note_id_of(raw: &str) -> Result<Uuid, DomainError> {
    let refusal = "A valid note ID is required.";
    Uuid::parse_str(&parse_uuid(raw, refusal)?)
        .map_err(|_| DomainError::BadData(refusal.to_string()))
}

/// `POST <note path>/:noteId/approve` and `/reject`: the caller is a signed-in member of the
/// project before the note ID and the comment (reason) are read.
pub(super) async fn handle_public_note_decide(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(note_id_raw): Path<String>,
    body: Option<Json<Value>>,
    notes: PublicNoteRoute,
    approve: bool,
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
    notes.refuse_while_off(&state, &props).await?;
    assert_authenticated_user(&props, NOT_A_PERSON)?;
    assert_authenticated_project_member(&props)?;
    let note_id = note_id_of(&note_id_raw)?;

    let text_key = if approve { "comment" } else { "reason" };
    let text = match body_map.get(text_key) {
        None | Some(Value::Null) => "",
        Some(Value::String(text)) => text,
        Some(_) => return Err(DomainError::BadData(format!("{text_key} must be text."))),
    };
    let decision = if approve {
        NoteDecision::Approve { comment: text }
    } else {
        NoteDecision::Reject { reason: text }
    };
    let outcome = public_note_asks(&state)?
        .decide(notes.kind, note_id, decision, &props)
        .await?;
    Ok(json_no_cache(&outcome))
}

/// `POST <note path>/:noteId/resubmit` and `/discard-edit`: the caller is a principal of the
/// project before the note ID is read.
pub(super) async fn handle_public_note_edit_action(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(note_id_raw): Path<String>,
    notes: PublicNoteRoute,
    discard: bool,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    notes.refuse_while_off(&state, &props).await?;
    assert_authenticated_project_principal(&props)?;
    let note_id = note_id_of(&note_id_raw)?;
    let asks = public_note_asks(&state)?;
    let outcome = if discard {
        asks.discard_edit(notes.kind, note_id, &props).await?
    } else {
        asks.resubmit(notes.kind, note_id, &props).await?
    };
    Ok(json_no_cache(&outcome))
}

/// `POST <note path>/approval/notes`: the caller is a principal of the project before the
/// note IDs are read.
pub(super) async fn handle_public_note_approval_notes(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    notes: PublicNoteRoute,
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
    let project_id = project_uuid(&assert_authenticated_project_principal(&props)?)?;
    let not_a_list = || DomainError::BadData("noteIds must be a list of note IDs.".to_string());
    let raw_list = body_map
        .get("noteIds")
        .and_then(Value::as_array)
        .ok_or_else(not_a_list)?;
    if raw_list.len() > PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT {
        return Err(DomainError::BadData(format!(
            "Ask about at most {PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT} notes at a time."
        )));
    }
    // `readNoteIds`: each an ID as `ObjectID.isValidUUID` reads one, each once.
    let mut ids: Vec<Uuid> = Vec::new();
    for item in raw_list {
        let id = item
            .as_str()
            .filter(|text| is_uuid_text(text))
            .and_then(|text| Uuid::parse_str(text).ok())
            .ok_or_else(not_a_list)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let summaries = public_note_asks(&state)?
        .describe_notes(notes.kind, project_id, &ids, &props)
        .await?;
    Ok(json_no_cache(&json!({ "notes": summaries })))
}

/// `POST <note path>/approval/policy`: who approves is told to those who read the notes they
/// approve.
pub(super) async fn handle_public_note_approval_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    notes: PublicNoteRoute,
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
    if !notes.read_access().is_held(&props, &project_id) {
        return Err(DomainError::NotAuthorized(
            "Reading who approves public notes takes a role that can read them.".to_string(),
        ));
    }
    let policy = public_note_asks(&state)?
        .describe_policy(notes.kind, project_uuid(&project_id)?)
        .await?;
    Ok(json_no_cache(&policy))
}

fn project_uuid(project_id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(project_id).map_err(|_| {
        DomainError::BadData(
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
                .to_string(),
        )
    })
}
