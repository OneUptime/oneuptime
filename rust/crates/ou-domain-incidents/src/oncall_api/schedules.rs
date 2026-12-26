//! `OnCallDutyPolicyScheduleAPI` (`layers` & `save-layers` with 409 Conflict).

use super::*;
use crate::policy_runs::schedule_handoff::ServerUrl;

// ============================================================================
// 2. OnCallDutyPolicyScheduleAPI (`layers` & `save-layers` w/ 409 Conflict)
// ============================================================================

/// `OnCallDutyPolicySchedule` read permissions.
pub(super) const ONCALL_POLICY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY,
    DatabaseRequestType::Read,
);

pub(super) const ONCALL_SCHEDULE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE,
    DatabaseRequestType::Read,
);

/// `OnCallDutyPolicyScheduleLayer` read permissions, which its people
/// (`OnCallDutyPolicyScheduleLayerUser`) share.
pub(super) const ONCALL_SCHEDULE_LAYER_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Read,
);

/// `OnCallDutyPolicyScheduleLayer` delete permissions.
pub(super) const ONCALL_SCHEDULE_LAYER_DELETE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Delete,
);

/// `OnCallDutyPolicyScheduleLayer` update permissions, which its `order` column takes too.
pub(super) const ONCALL_SCHEDULE_LAYER_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Update,
);

/// `OnCallDutyPolicyScheduleLayerUser` delete permissions: a layer's.
pub(super) const ONCALL_SCHEDULE_LAYER_USER_DELETE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Delete,
);

/// `OnCallDutyPolicyScheduleLayerUser` update permissions: a layer's.
pub(super) const ONCALL_SCHEDULE_LAYER_USER_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Update,
);

/// `OnCallDutyPolicyScheduleLayerUser` create permissions, which each column it writes takes
/// too.
pub(super) const ONCALL_SCHEDULE_LAYER_USER_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Create,
);

/// What a schedule that is not there, or not the caller's to read, is answered with
/// (`${singularName} not found.`).
pub(super) const SCHEDULE_NOT_FOUND: &str = "On-Call Schedule not found.";

/// As much of a refused value as a refusal repeats (`refusedValue`): its first 80 UTF-16
/// units, never half of a character, then "…".
pub(super) fn refused_value(text: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    cut.push('\u{2026}');
    cut
}

/// The id a route names, lower-cased (`ObjectID.validateUUID`): a UUID as it was sent, or a
/// 400 that repeats what was.
pub(super) fn validate_route_id(id: &str) -> Result<String, DomainError> {
    if is_uuid_text(id) {
        return Ok(id.to_lowercase());
    }
    Err(DomainError::BadData(format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )))
}

/// Resolves all team IDs the caller belongs to in `project_id` (combining session claims and
/// stored team memberships, lowercased).
pub(super) async fn caller_team_ids_for_schedule(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> HashSet<String> {
    let mut teams: HashSet<String> = props
        .user_team_ids
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    if let Some(uid) = props.user_id.as_deref() {
        if let Ok(project_teams) = state.oncall_store.list_teams(project_id).await {
            for team in project_teams {
                if team
                    .member_user_ids
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(uid))
                {
                    teams.insert(team.id.to_lowercase());
                }
            }
        }
    }
    teams
}

/// The schedule `sched_id` of the caller's project, as the caller reads it
/// (`ScheduleLayersSave`: one the list of schedules does not find for them is answered as
/// missing), and what else they reach of it.
pub(super) async fn read_schedule_of_project(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    sched_id: &str,
    project_id: &str,
) -> Result<(OnCallScheduleRecord, CallerReach), DomainError> {
    let found: Vec<OnCallScheduleRecord> = state
        .oncall_store
        .get_schedule(sched_id)
        .await?
        .into_iter()
        .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
        .collect();
    let (reach, found) = CallerReach::of(state, props, project_id, found).await?;
    let sched = found
        .into_iter()
        .next()
        .ok_or_else(|| DomainError::NotFound(SCHEDULE_NOT_FOUND.to_string()))?;
    Ok((sched, reach))
}

/// `GET /on-call-duty-policy-schedule/:id/layers` (`ScheduleLayersSave.read`): the layers as
/// a save that changes nothing, with the version they are at - what an API caller or
/// Terraform changes and sends back to `save-layers`.
pub(super) async fn get_schedule_layers(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let sched_id = validate_route_id(&id)?;
    // `ScheduleLayersSave.read`: the schedule, then its layers and their people, each read with
    // the caller's own permissions.
    ONCALL_SCHEDULE_READ.assert_held(&props, &project_id, "read")?;
    let (mut sched, reach) =
        read_schedule_of_project(&state, &props, &sched_id, &project_id).await?;
    ONCALL_SCHEDULE_LAYER_READ.assert_held(&props, &project_id, "read")?;
    reach.keep_layers_read(&mut sched).await?;
    Ok(json_no_cache(&unchanged_request(
        &schedule_layers_state_of(&sched),
    )))
}

/// Checks `CallerPlan` / `@TableBillingAccessControl` for `OnCallDutyPolicyScheduleLayer` and
/// `OnCallDutyPolicyScheduleLayerUser` (`PlanType::Growth`; deletes allowed below plan as
/// downgrade leftovers, creates & order updates require Growth; unpaid subscription -> 402).
pub(super) fn check_schedule_layers_billing_plan(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    plan: &ScheduleLayersSavePlan,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    let has_create_or_update = !plan.layer_user_creates.is_empty()
        || (plan.layer_order_updates_are_moves && !plan.layer_order_updates.is_empty())
        || !plan.layer_user_moves.is_empty();
    if !has_create_or_update {
        return Ok(());
    }
    match props.current_plan {
        Some(current) if current.satisfies(PlanType::Growth) => Ok(()),
        Some(_) => Err(DomainError::PaymentRequired(plan_required_message(
            PlanType::Growth,
        ))),
        None if state.is_billing_enabled() => {
            Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()))
        }
        None => Ok(()),
    }
}

/// The permission each change of a save takes, as `ScheduleLayersSave.checkPermissions`
/// checks it - a caller refused any of them saves none of them - plus `CallerPlan` billing
/// checks and project-membership validation (`ProjectReferenceCheck.validateCreate`).
pub(super) async fn check_layers_save(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    schedule: &OnCallScheduleRecord,
    reach: &CallerReach,
    plan: &ScheduleLayersSavePlan,
) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    check_schedule_layers_billing_plan(state, props, plan)?;
    if !plan.layer_deletes.is_empty() {
        reach
            .assert_changes(
                &ONCALL_SCHEDULE_LAYER_DELETE,
                plan.layer_deletes.iter().map(|layer| &layer.id),
                "You do not have permission to delete the layers of this schedule.",
            )
            .await?;
    }
    if plan.layer_order_updates_are_moves && !plan.layer_order_updates.is_empty() {
        reach
            .assert_changes(
                &ONCALL_SCHEDULE_LAYER_UPDATE,
                plan.layer_order_updates.iter().map(|write| &write.layer.id),
                "You do not have permission to change the priority of this schedule's layers.",
            )
            .await?;
    }
    if !plan.layer_user_deletes.is_empty() {
        reach
            .assert_changes(
                &ONCALL_SCHEDULE_LAYER_USER_DELETE,
                plan.layer_user_deletes.iter().map(|row| &row.id),
                "You do not have permission to take people out of this schedule's layers.",
            )
            .await?;
    }
    if !plan.layer_user_moves.is_empty() {
        reach
            .assert_changes(
                &ONCALL_SCHEDULE_LAYER_USER_UPDATE,
                plan.layer_user_moves
                    .iter()
                    .map(|write| &write.layer_user.id),
                "You do not have permission to change the turn order of this schedule's layers.",
            )
            .await?;
    }
    if !plan.layer_user_creates.is_empty() {
        reach.assert_adds_people(&schedule.id).await?;
    }
    // Each person added is a member of the project. Someone added twice is asked about once.
    let mut asked: HashSet<&str> = HashSet::new();
    for create in &plan.layer_user_creates {
        if !asked.insert(&create.user_id) {
            continue;
        }
        let members = state
            .oncall_store
            .find_project_member_ids(project_id, std::slice::from_ref(&create.user_id))
            .await?;
        if !members.contains(&create.user_id) {
            return Err(DomainError::BadData(format!(
                "This on-call schedule layer user references records that are not in this project: User \"{}\". Please pick values from this project and try again.",
                create.user_id
            )));
        }
    }
    Ok(())
}

/// The layers of `schedule` once `plan` is written: the layers deleted gone with their
/// people, the people taken out gone, the places and turns it writes written, and the people
/// added - each by a row of their own - at theirs. A list is read by its places and turns
/// (`build_layer_inputs`, `getVersion`), so rows keep where they are stored.
pub(super) fn layers_after_save(
    schedule: &OnCallScheduleRecord,
    plan: &ScheduleLayersSavePlan,
) -> Vec<StoredScheduleLayer> {
    let deleted_layers: HashSet<&str> = plan
        .layer_deletes
        .iter()
        .map(|layer| layer.id.as_str())
        .collect();
    let deleted_rows: HashSet<&str> = plan
        .layer_user_deletes
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    let layer_places: HashMap<&str, i32> = plan
        .layer_order_updates
        .iter()
        .map(|write| (write.layer.id.as_str(), write.order))
        .collect();
    let row_turns: HashMap<&str, i32> = plan
        .layer_user_order_updates
        .iter()
        .map(|write| (write.layer_user.id.as_str(), write.order))
        .collect();
    let mut layers: Vec<StoredScheduleLayer> = Vec::with_capacity(schedule.layers.len());
    for stored in &schedule.layers {
        let layer_id = stored.id.to_lowercase();
        if deleted_layers.contains(layer_id.as_str()) {
            continue;
        }
        let mut layer = stored.clone();
        layer.order = layer_places
            .get(layer_id.as_str())
            .copied()
            .unwrap_or(layer.order);
        layer
            .layer_users
            .retain(|row| !deleted_rows.contains(row.id.to_lowercase().as_str()));
        for row in &mut layer.layer_users {
            row.order = row_turns
                .get(row.id.to_lowercase().as_str())
                .copied()
                .unwrap_or(row.order);
        }
        layer.layer_users.extend(
            plan.layer_user_creates
                .iter()
                .filter(|create| create.layer_id == layer_id)
                .map(|create| StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: create.user_id.clone(),
                    order: create.order,
                }),
        );
        layers.push(layer);
    }
    layers
}

/// Runs Node's post-save steps after `save_schedule_layers` commits (#13928):
/// 1. Refreshes `currentUserIdOnRoster` / `nextUserIdOnRoster` / handoff times and bumps
///    `shiftConfigVersion` on the schedule (notifying responders and reconciling policy-scoped
///    time logs via `ScheduleChangeTeller` in production).
/// 2. Propagates shift config change (purges Valkey calendar feed caches for schedule & named
///    users and clears cached readiness summaries).
/// 3. Emits `AuditEvent` entries for each deleted/updated layer and deleted/updated/created layer user.
pub(super) async fn run_after_save_schedule_layers(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    schedule_id: &str,
    plan: &ScheduleLayersSavePlan,
    created_layer_user_ids: &[String],
) {
    // 1. Who is on call, worked out once for the whole save and told to the people it
    // reaches, then the schedule's shift version and its reminders
    // (`ScheduleLayersSave.refreshRoster`, `propagateShiftConfigChange`). The server always
    // wires `ScheduleChangeTeller`; an in-memory test state without one refreshes only the
    // schedule's roster snapshot and bumps `shiftConfigVersion` without mutating unscoped
    // project-wide time logs.
    let now = state.clock.now();
    let named: Vec<Uuid> = plan
        .layer_user_deletes
        .iter()
        .chain(&plan.layer_users_of_deleted_layers)
        .map(|row| row.user_id.as_str())
        .chain(
            plan.layer_user_order_updates
                .iter()
                .map(|write| write.layer_user.user_id.as_str()),
        )
        .chain(
            plan.layer_user_creates
                .iter()
                .map(|create| create.user_id.as_str()),
        )
        .filter_map(|user_id| Uuid::parse_str(user_id).ok())
        .collect::<BTreeSet<Uuid>>()
        .into_iter()
        .collect();
    match (
        state.schedule_change_teller(),
        Uuid::parse_str(project_id),
        Uuid::parse_str(schedule_id),
    ) {
        (Some(teller), Ok(project_uuid), Ok(schedule_uuid)) => {
            let server = ServerUrl::new(&state.public_base_url().unwrap_or_default());
            teller
                .tell(
                    state.oncall_store.as_ref(),
                    &server,
                    project_uuid,
                    schedule_uuid,
                    &named,
                    now,
                )
                .await;
        }
        _ => {
            if let Ok(Some(updated)) = state.oncall_store.get_schedule(schedule_id).await {
                if let Ok(layers) = state.escalation_engine.build_layer_inputs(&updated).await {
                    let overrides: Vec<UserOverrideRecord> = state
                        .oncall_store
                        .list_overrides(project_id)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(|o| o.record)
                        .collect();
                    let snapshot = ScheduleResolution::roster_snapshot(
                        &layers,
                        &overrides,
                        None,
                        updated.covers_only_active_hours,
                        now,
                    );
                    let _ = state
                        .oncall_store
                        .refresh_schedule_roster_snapshot(schedule_id, &snapshot, true)
                        .await;
                }
            }
        }
    }

    // 2. The readiness cache, and the calendar feed cache keys of earlier servers.
    state.clear_readiness_cache(Some(project_id));
    if let Some(cache) = state.cache_backend() {
        let sched_key = format!(
            "on-call-calendar-feed-schedule-{}",
            schedule_id.to_lowercase()
        );
        let _ = cache.delete(&sched_key).await;
        let mut user_ids: HashSet<String> = HashSet::new();
        for del in &plan.layer_user_deletes {
            user_ids.insert(del.user_id.to_lowercase());
        }
        for cr in &plan.layer_user_creates {
            user_ids.insert(cr.user_id.to_lowercase());
        }
        for mv in &plan.layer_user_moves {
            user_ids.insert(mv.layer_user.user_id.to_lowercase());
        }
        for uid in user_ids {
            let user_key = format!(
                "on-call-calendar-feed-user-{}:{}",
                project_id.to_lowercase(),
                uid
            );
            let _ = cache.delete(&user_key).await;
        }
    }

    // 3. Record audit log events for every written row (`ScheduleLayersSave.recordInAuditLog`).
    let (actor_type, actor_id) = props.actor_attribution();
    let emit = |table: &str, op: &str, record_id: String| AuditEvent {
        table_name: table.to_string(),
        operation: op.to_string(),
        record_id,
        tenant_id: Some(project_id.to_string()),
        user_id: props.user_id.clone(),
        actor_type: actor_type.to_string(),
        actor_id: actor_id.clone(),
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
        workflow_run_as_audit: None,
    };
    for del in &plan.layer_deletes {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayer",
                "delete",
                del.id.clone(),
            ))
            .await;
    }
    for upd in &plan.layer_order_updates {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayer",
                "update",
                upd.layer.id.clone(),
            ))
            .await;
    }
    for del in &plan.layer_user_deletes {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "delete",
                del.id.clone(),
            ))
            .await;
    }
    for upd in &plan.layer_user_order_updates {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "update",
                upd.layer_user.id.clone(),
            ))
            .await;
    }
    for created_id in created_layer_user_ids {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "create",
                created_id.clone(),
            ))
            .await;
    }
}

/// `POST /on-call-duty-policy-schedule/:id/save-layers` (`ScheduleLayersSave.save`): the
/// changes made on a schedule's Layers page - who takes turns in each layer and in what order,
/// the layers' priority, the layers deleted - saved at once, to the version they were made
/// to (409 once the layers changed since).
pub(super) async fn save_schedule_layers(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_tenant_scoped(&props)?;
    let sched_id = validate_route_id(&id)?;
    let body = body.map_or_else(|| Value::Object(serde_json::Map::new()), |Json(body)| body);
    let request = parse_save_layers_request(&body).map_err(DomainError::BadData)?;

    // 1. The schedule, as the caller reads it.
    ONCALL_SCHEDULE_READ.assert_held(&props, &project_id, "read")?;
    let (existing, reach) =
        read_schedule_of_project(&state, &props, &sched_id, &project_id).await?;

    // 2. The layers and their people as they are saved, at the version the save was made to:
    // a save made to layers that changed since is refused before what it changes is asked of
    // the caller.
    let stored = schedule_layers_state_of(&existing);
    if ScheduleLayersSaveUtil::get_version(&stored) != request.based_on_version {
        return Err(DomainError::Conflict(
            SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
        ));
    }

    // 3. What the save writes: nothing, for a save that changes nothing.
    let plan = plan_save_layers(&stored, &request).map_err(DomainError::BadData)?;
    if plan.is_empty() {
        let version = ScheduleLayersSaveUtil::get_version(&stored);
        return Ok(json_no_cache(&plan.result(version)));
    }

    // 4. The permission and plan each change takes.
    check_layers_save(&state, &props, &project_id, &existing, &reach, &plan).await?;

    // 5. Written at once, held to the version.
    let new_layers = layers_after_save(&existing, &plan);
    let existing_lu_ids: HashSet<String> = existing
        .layers
        .iter()
        .flat_map(|l| l.layer_users.iter().map(|u| u.id.to_lowercase()))
        .collect();
    let created_lu_ids: Vec<String> = new_layers
        .iter()
        .flat_map(|l| l.layer_users.iter())
        .filter(|u| !existing_lu_ids.contains(&u.id.to_lowercase()))
        .map(|u| u.id.clone())
        .collect();
    let saved = state
        .oncall_store
        .compare_and_save_schedule_layers(&existing.id, &request.based_on_version, new_layers)
        .await?;

    // 6. Refresh roster, propagate shift config change, and record audit events.
    run_after_save_schedule_layers(
        &state,
        &props,
        &project_id,
        &existing.id,
        &plan,
        &created_lu_ids,
    )
    .await;

    let version = ScheduleLayersSaveUtil::get_version(&saved);
    Ok(json_no_cache(&plan.result(version)))
}
