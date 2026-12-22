//! Helper methods for `RecordHooks` (`Incident` and `Alert` create/update/delete side effects).

use std::collections::HashMap;

use super::*;

impl RecordHooks {
    /// `IncidentService.onBeforeUpdate` (`stripServiceOwnedScopeColumns` +
    /// `applyStatusPageScopeToUpdate`, `#14443` Finding 8).
    pub(super) async fn before_incident_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        update_by.data.remove("isScopedToStatusPages");
        if !update_by.props.is_root {
            update_by.data.remove("statusPagesNotifiedOnCreation");
        }
        if update_by.data.contains_key("statusPages") {
            apply_status_page_scope_to_update(ctx, update_by).await?;
        }
        Ok(())
    }
    /// `IncidentService.onBeforeCreate`.
    pub(super) async fn before_incident(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<Option<CarriedIncidentAlerts>, DbError> {
        let names = &INCIDENT;
        leave_out_screenshots(&mut create_by.data, "createdStateLog");
        refuse_episode_written(names, create_by)?;
        let project_id = project_of_create(names, create_by)?;
        let is_root = create_by.props.is_root;
        let declared_by_hand = declared_by_hand(create_by.misc_data_props.get("declaredByHand"))?;
        let data = &mut create_by.data;

        // A private incident is shown on no status page, and tells no subscriber
        // (`StatusPageVisibility.normalizeWrite`).
        let is_private = data.get("isPrivate").filter(|value| !value.is_null());
        if is_private.is_some_and(|value| to_stored_boolean(Some(value)) != Some(false)) {
            data.insert("isVisibleOnStatusPage".to_string(), json!(false));
            data.insert(NOTIFIES_SUBSCRIBERS_ON_CREATE.to_string(), json!(false));
        }
        hold_created_notification(data, names.owner_notified_column);

        // Declared now, unless the create says when.
        if !is_set(data, "declaredAt") {
            data.insert("declaredAt".to_string(), json!(now_text()));
        }
        // A severity sent blank is none.
        let blank_severity = data
            .get("incidentSeverityId")
            .is_some_and(|severity| !js::is_falsy(Some(severity)) && id_text(severity).is_empty());
        if blank_severity {
            data.remove("incidentSeverityId");
        }

        // The state it starts in: the one picked, else its template's, else - declared by
        // hand - the acknowledged state, else the project's created state.
        let picked = read_consistent(data, &names.state_keys, names.state_title)?;
        // A monitor names the incident of its criteria there, by an id of its own: only an id
        // can name one of the project's templates.
        let template = match read_consistent(data, &TEMPLATE_KEYS, "Incident Template")? {
            Some(id) if Uuid::parse_str(&id).is_ok() => {
                incident_template(ctx, &id, &project_id).await?
            }
            _ => None,
        };
        let template_state = template
            .as_ref()
            .map(|template| id_of(template, "initialIncidentStateId"))
            .filter(|id| !id.is_empty());
        let states = if picked.is_some() || template_state.is_some() || declared_by_hand {
            project_states(ctx, names, &project_id).await?
        } else {
            Vec::new()
        };
        let mut start = None;
        if let Some(picked) = picked {
            start = Some(picked_start(&states, picked)?);
        } else if let Some(state) = template_state {
            start = starting_stage(&states, &state).map(|stage| (state, stage));
        }
        // The status pages the declarer picked, as opposed to those its template fills in.
        let pages_picked = data
            .get("statusPages")
            .is_some_and(|pages| !pages.is_null());
        let scoped_to_nothing = match &template {
            Some(template) => apply_template(data, template)?,
            None => false,
        };
        scope_to_status_pages(data, is_root, scoped_to_nothing);

        let policies = count_on_call_policies(data.get("onCallDutyPolicies"));
        let stage = start
            .as_ref()
            .map_or(StartingStage::Open, |(_, stage)| *stage);
        if declared_by_hand
            && stage == StartingStage::Open
            && policies == 0
            && project_switch(ctx, &project_id, "requireOnCallPolicyWhenDeclaringIncident").await
        {
            return refuse(MISSING_ON_CALL_POLICY_MESSAGE);
        }
        if start.is_none()
            && declared_by_hand
            && policies == 0
            && project_switch(ctx, &project_id, "startIncidentsDeclaredByHandAcknowledged").await
        {
            start = acknowledged_start(&states);
        }
        let (state_id, stage) = match start {
            Some(start) => start,
            None => (
                created_state_id(ctx, names, &project_id).await?,
                StartingStage::Open,
            ),
        };
        // Validate project-scoped references (including lists & relations copied from the
        // template above) before checking status-page readability, owner picks, or burning an
        // incident number (#14245).
        check_create_for_table(ctx, create_by).await?;
        let data = &mut create_by.data;
        // The status pages the declarer picked must be pages they can read, before its number
        // is taken too.
        if pages_picked {
            check_status_pages_picked(ctx, data, &project_id, &create_by.props).await?;
        }
        // The owners the declarer picked, on the incident as it will be saved - with its
        // template's labels - before its number is taken: a pick they may not add refuses it.
        let misc = &create_by.misc_data_props;
        check_owners_picked_on_create(ctx, names.owner_picks(), data, misc, &create_by.props)
            .await?;
        data.insert(
            "holdsMonitors".to_string(),
            json!(stage != StartingStage::Resolved),
        );

        // Validate alert-linking, alert-acknowledgement, and owner carry-over miscDataProps
        // before burning an incident number (#14332).
        let carried_alerts = validate_incident_alert_links_on_create(
            ctx,
            &project_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        let postmortem_status = starting_postmortem_status(ctx, data, &project_id).await?;
        let (number, prefix) = take_next_number(self.postgres.as_ref(), names, &project_id).await?;
        stamp(data, &names.state_keys, Some(&state_id));
        if let Some(status) = postmortem_status {
            stamp(data, &POSTMORTEM_STATUS_KEYS, Some(&status));
        }
        write_number(data, names, number, prefix.as_deref());
        decide_subscribers(
            data,
            NOTIFIES_SUBSCRIBERS_ON_CREATE,
            "subscriberNotificationStatusOnIncidentCreated",
            SUBSCRIBERS_SKIPPED_ON_CREATE_MESSAGE,
        );
        Ok(carried_alerts)
    }

    /// `AlertService.onBeforeCreate`.
    pub(super) async fn before_alert(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let names = &ALERT;
        leave_out_screenshots(&mut create_by.data, "createdStateLog");
        hold_created_notification(&mut create_by.data, names.owner_notified_column);
        // The owners picked in the form are asked about now, before anything is saved.
        let (data, misc) = (&create_by.data, &create_by.misc_data_props);
        check_owners_picked_on_create(ctx, names.owner_picks(), data, misc, &create_by.props)
            .await?;
        refuse_episode_written(names, create_by)?;
        let project_id = project_of_create(names, create_by)?;
        let state_id = match read_consistent(&create_by.data, &names.state_keys, names.state_title)?
        {
            Some(picked) => picked,
            None => created_state_id(ctx, names, &project_id).await?,
        };
        stamp(&mut create_by.data, &names.state_keys, Some(&state_id));
        let (number, prefix) = take_next_number(self.postgres.as_ref(), names, &project_id).await?;
        write_number(&mut create_by.data, names, number, prefix.as_deref());
        Ok(())
    }
}

/// Node's `IncidentDeclaredByHandStartReader.readDeclaredByHand`: whether a person declared the
/// incident (`miscDataProps.declaredByHand`), refusing anything but true or false.
pub(super) fn declared_by_hand(value: Option<&Value>) -> Result<bool, DbError> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => refuse("declaredByHand must be true or false."),
    }
}

/// Validates `miscDataProps.alertIdsToLink`, `acknowledgeAlertsToLink`, and
/// `carryOverAlertOwners` on `Incident` create (`IncidentAlertService`).
pub(super) async fn validate_incident_alert_links_on_create(
    ctx: HookContext<'_>,
    project_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<Option<CarriedIncidentAlerts>, DbError> {
    let raw_ids = misc.get("alertIdsToLink").filter(|v| !v.is_null());
    let alert_ids: Vec<String> = match raw_ids {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let mut seen = HashSet::new();
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let text = id_text(item);
                let trimmed = text.trim();
                if trimmed.is_empty() || !is_uuid(trimmed) {
                    return refuse("alertIdsToLink must only contain alert ids.");
                }
                let lower = trimmed.to_ascii_lowercase();
                if seen.insert(lower.clone()) {
                    ids.push(lower);
                }
            }
            if ids.is_empty() {
                return refuse("Please select at least one alert to link to the incident.");
            }
            if ids.len() > MAX_ALERTS_PER_INCIDENT_LINK_ACTION {
                return refuse(format!(
                    "You can link at most {MAX_ALERTS_PER_INCIDENT_LINK_ACTION} alerts to an incident at a time. {} were selected.",
                    ids.len()
                ));
            }
            ids
        }
        Some(_) => return refuse("alertIdsToLink must be an array of alert ids."),
    };

    let acknowledge_requested = match misc.get("acknowledgeAlertsToLink") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return refuse("acknowledgeAlertsToLink must be true or false."),
    };
    if acknowledge_requested && alert_ids.is_empty() {
        return refuse("acknowledgeAlertsToLink requires alertIdsToLink.");
    }

    let carry_over_alert_owners = match misc.get("carryOverAlertOwners") {
        None | Some(Value::Null) => !alert_ids.is_empty(),
        Some(Value::Bool(flag)) => {
            if *flag && alert_ids.is_empty() {
                return refuse("carryOverAlertOwners requires alertIdsToLink.");
            }
            *flag
        }
        Some(_) => return refuse("carryOverAlertOwners must be true or false."),
    };

    if alert_ids.is_empty() {
        return Ok(None);
    }

    // Verify all referenced alerts belong to `project_id` (and are readable by caller).
    let alert_table = table("Alert")?;
    let mut alert_state_by_id: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for alert_id in &alert_ids {
        let q = object([("_id", json!(alert_id)), ("projectId", json!(project_id))]);
        let sel = columns(&["_id", "currentAlertStateId"]);
        let found = ctx
            .service
            .find_by(alert_table, q, Some(&sel), None, 0, 1, props, false)
            .await?;
        let Some(row) = found.rows.first() else {
            return refuse("One or more selected alerts were not found in this project.");
        };
        alert_state_by_id.insert(alert_id.clone(), id_of(row, "currentAlertStateId"));
    }

    let mut acknowledged_alert_state_id: Option<String> = None;
    let mut alert_ids_to_acknowledge: Vec<String> = Vec::new();

    if acknowledge_requested {
        let alert_states = project_states(ctx, &ALERT, project_id).await?;
        let Some((ack_state_id, _)) = acknowledged_start(&alert_states) else {
            return refuse("Acknowledged alert state not found for this project.");
        };

        // Check Create permission on AlertStateTimeline when caller is neither root nor master admin.
        if !props.is_root && !props.is_master_admin {
            let tl_table = table("AlertStateTimeline")?;
            let held = ou_db_pg::RbacEngine::held_permissions_for(props, Some(project_id));
            let can_create = ctx
                .service
                .rbac()
                .check_table_permission(
                    tl_table,
                    props,
                    ou_db_pg::DatabaseRequestType::Create,
                    &held,
                )
                .is_ok();
            if !can_create {
                return Err(DbError::NotAuthorized(
                    "You do not have permission to acknowledge alerts in this project.".to_string(),
                ));
            }
        }

        for alert_id in &alert_ids {
            let current_state = alert_state_by_id
                .get(alert_id)
                .map(String::as_str)
                .unwrap_or_default();
            let already_ack_or_resolved = !current_state.is_empty()
                && (is_acknowledged_among(&alert_states, current_state)
                    || is_resolved_among(&alert_states, current_state));
            if !already_ack_or_resolved {
                alert_ids_to_acknowledge.push(alert_id.clone());
            }
        }
        acknowledged_alert_state_id = Some(ack_state_id);
    }

    let declared_by_rule_name = misc
        .get(DECLARED_BY_ALERT_INCIDENT_RULE_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| props.is_root && !name.is_empty())
        .map(str::to_string);

    Ok(Some(CarriedIncidentAlerts {
        alert_ids_to_link: alert_ids,
        acknowledged_alert_state_id,
        alert_ids_to_acknowledge,
        carry_over_alert_owners,
        declared_by_rule_name,
    }))
}

/// Post-create execution for `alertIdsToLink`, `carryOverAlertOwners`, and `acknowledgeAlertsToLink`.
pub(super) async fn apply_carried_incident_alerts(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    incident_id: &str,
    project_id: &str,
    created: &PgRow,
    caller_props: &InteractionProps,
    alerts: &CarriedIncidentAlerts,
) -> Result<(), DbError> {
    let root = InteractionProps::root();
    let link_table = table("IncidentAlert")?;

    // 0. The alerts are told of once, in one "Declared from N alerts" entry, rather than once for
    //    each link: declaring the incident from them is what made it, so the entry is the first
    //    line of its feed. The declaring person is OneUptime's own engine's creator, or the
    //    caller (`getDeclaringUserId`).
    let declaring_user = if caller_props.is_root {
        id_of(created, "createdByUserId")
    } else {
        caller_props.user_id.clone().unwrap_or_default()
    };
    let rule_id = id_of(created, "alertIncidentRuleId");
    super::lifecycle::write_declared_from_alerts(
        ctx.service,
        feeds,
        &WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id),
        &alerts.alert_ids_to_link,
        (Some(declaring_user.as_str()), caller_props),
        (
            alerts.declared_by_rule_name.as_deref(),
            Some(rule_id.as_str()).filter(|id| !id.is_empty()),
        ),
        created.get("createdAt").and_then(moment_of),
    )
    .await;

    // 1. Insert IncidentAlert links.
    for alert_id in &alerts.alert_ids_to_link {
        let existing = ctx
            .service
            .count_by(
                link_table,
                object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("alertId", json!(alert_id)),
                ]),
                None,
                &root,
                false,
            )
            .await?;
        if existing.count == 0 {
            let mut link_row = object([
                ("projectId", json!(project_id)),
                ("incidentId", json!(incident_id)),
                ("alertId", json!(alert_id)),
            ]);
            if !declaring_user.is_empty() {
                link_row.insert("createdByUserId".to_string(), json!(declaring_user));
            }
            let mut link = CreateBy::new(link_row, root.clone());
            link.misc_data_props.insert(
                super::lifecycle::DECLARED_WITH_INCIDENT_KEY.to_string(),
                json!(true),
            );
            ctx.service
                .create_with(link_table, link)
                .await
                .map_err(|err| {
                    tracing::error!(
                        incident_id = %incident_id,
                        alert_id = %alert_id,
                        error = %err,
                        "Creating IncidentAlert link failed in IncidentService.onCreateSuccess"
                    );
                    err
                })?;
        }
    }

    // 2. Carry over alert owners (users & teams) to the new incident when enabled.
    if alerts.carry_over_alert_owners {
        let mut user_ids: HashSet<String> = HashSet::new();
        let mut team_ids: HashSet<String> = HashSet::new();
        for alert_id in &alerts.alert_ids_to_link {
            let alert_users = find_rows(
                ctx,
                "AlertOwnerUser",
                object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                ]),
                columns(&["userId"]),
                None,
                500,
            )
            .await?;
            for row in alert_users {
                let uid = id_of(&row, "userId");
                if !uid.is_empty() {
                    user_ids.insert(uid);
                }
            }
            let alert_teams = find_rows(
                ctx,
                "AlertOwnerTeam",
                object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                ]),
                columns(&["teamId"]),
                None,
                500,
            )
            .await?;
            for row in alert_teams {
                let tid = id_of(&row, "teamId");
                if !tid.is_empty() {
                    team_ids.insert(tid);
                }
            }
        }
        let owner_user_table = table("IncidentOwnerUser")?;
        for uid in user_ids {
            let exists = ctx
                .service
                .count_by(
                    owner_user_table,
                    object([
                        ("projectId", json!(project_id)),
                        ("incidentId", json!(incident_id)),
                        ("userId", json!(uid)),
                    ]),
                    None,
                    &root,
                    false,
                )
                .await?
                .count
                > 0;
            if !exists {
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("userId", json!(uid)),
                    ("isOwnerNotified", json!(true)),
                ]);
                ctx.service
                    .create_with(owner_user_table, CreateBy::new(row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            user_id = %uid,
                            error = %err,
                            "Carrying over alert user owner failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
        let owner_team_table = table("IncidentOwnerTeam")?;
        for tid in team_ids {
            let exists = ctx
                .service
                .count_by(
                    owner_team_table,
                    object([
                        ("projectId", json!(project_id)),
                        ("incidentId", json!(incident_id)),
                        ("teamId", json!(tid)),
                    ]),
                    None,
                    &root,
                    false,
                )
                .await?
                .count
                > 0;
            if !exists {
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("teamId", json!(tid)),
                    ("isOwnerNotified", json!(true)),
                ]);
                ctx.service
                    .create_with(owner_team_table, CreateBy::new(row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            team_id = %tid,
                            error = %err,
                            "Carrying over alert team owner failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
    }

    // 3. Acknowledge unacknowledged alerts when requested.
    if let Some(ref ack_state_id) = alerts.acknowledged_alert_state_id {
        if !alerts.alert_ids_to_acknowledge.is_empty() {
            let alert_states = project_states(ctx, &ALERT, project_id).await?;
            let is_private = created.get("isPrivate") == Some(&json!(true));
            let inc_num = created
                .get("incidentNumberWithPrefix")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    created
                        .get("incidentNumber")
                        .and_then(Value::as_i64)
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "#".to_string())
                });
            let cause = if is_private {
                "Acknowledged because a private incident was declared from this alert.".to_string()
            } else {
                format!("Acknowledged because Incident {inc_num} was declared from this alert.")
            };
            let tl_table = table("AlertStateTimeline")?;
            let now = now_text();

            for alert_id in &alerts.alert_ids_to_acknowledge {
                // Re-read current state in case link-time sync already moved it.
                let latest = find_rows(
                    ctx,
                    "Alert",
                    object([("_id", json!(alert_id)), ("projectId", json!(project_id))]),
                    columns(&["currentAlertStateId"]),
                    None,
                    1,
                )
                .await?;
                let current_state = latest
                    .first()
                    .map(|r| id_of(r, "currentAlertStateId"))
                    .unwrap_or_default();
                if !current_state.is_empty()
                    && (is_acknowledged_among(&alert_states, &current_state)
                        || is_resolved_among(&alert_states, &current_state))
                {
                    continue;
                }
                let mut tl_row = object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                    ("alertStateId", json!(ack_state_id)),
                    ("startsAt", json!(now)),
                    ("rootCause", json!(cause)),
                ]);
                if let Some(ref uid) = caller_props.user_id {
                    tl_row.insert("createdByUserId".to_string(), json!(uid));
                }
                ctx.service
                    .create_with(tl_table, CreateBy::new(tl_row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            alert_id = %alert_id,
                            error = %err,
                            "Acknowledging linked alert failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
    }

    Ok(())
}

/// The incident template a create names, of the project, with what it fills in - read as
/// OneUptime reads it; `None` when the project has none of that id.
pub(super) async fn incident_template(
    ctx: HookContext<'_>,
    template_id: &str,
    project_id: &str,
) -> Result<Option<PgRow>, DbError> {
    let mut select = columns(&[
        "initialIncidentStateId",
        "incidentSeverityId",
        "changeMonitorStatusToId",
        "title",
        "description",
        "isScopedToStatusPages",
        "customFields",
    ]);
    for list in TEMPLATE_LISTS {
        select.insert(list.to_string(), json!({"_id": true}));
    }
    let query = object([
        ("_id", json!(template_id)),
        ("projectId", json!(project_id)),
    ]);
    let rows = find_rows(ctx, "IncidentTemplate", query, select, None, 1).await?;
    Ok(rows.into_iter().next())
}

/// `IncidentService.assertCallerCanPickStatusPagesOnCreate`: the status pages a signed-in
/// declarer picks for a new incident must be pages they can read, but for the pages of an
/// incident template they can read - declaring from it picks those anyway. Asked once the
/// pages are known to be the project's, so another project's page is refused as such.
pub(super) async fn check_status_pages_picked(
    ctx: HookContext<'_>,
    data: &PgRow,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let pages = status_page_ids(data.get("statusPages"));
    if props.is_root || pages.is_empty() {
        return Ok(());
    }
    let readable = readable_status_pages(ctx, &pages, props).await?;
    let mut unreadable: Vec<&String> = pages
        .iter()
        .filter(|page| !readable.contains(page))
        .collect();
    if !unreadable.is_empty() {
        let of_templates = status_pages_of_readable_templates(ctx, project_id, props).await?;
        unreadable.retain(|page| !of_templates.contains(page));
    }
    if unreadable.is_empty() {
        return Ok(());
    }
    Err(DbError::NotAuthorized(unreadable_status_pages_message(
        "incident",
    )))
}

/// What an incident template fills in on an incident that does not say it itself: its
/// severity, the monitor status it moves monitors to, its title and description, its lists
/// and custom fields. Whether the template scopes the incident to no status page at all.
pub(super) fn apply_template(data: &mut PgRow, template: &PgRow) -> Result<bool, DbError> {
    let stamp_from = |data: &mut PgRow, keys: &[&str], column: &str| {
        let id = id_of(template, column);
        if !id.is_empty() {
            stamp(data, keys, Some(&id));
        }
    };
    if read_consistent(data, &SEVERITY_KEYS, "Incident Severity")?.is_none() {
        stamp_from(data, &SEVERITY_KEYS, "incidentSeverityId");
    }
    if !is_present(data, &CHANGE_MONITOR_STATUS_KEYS) {
        stamp_from(data, &CHANGE_MONITOR_STATUS_KEYS, "changeMonitorStatusToId");
    }
    for column in ["title", "description"] {
        if let (false, Some(Value::String(text))) =
            (data.contains_key(column), template.get(column))
        {
            data.insert(column.to_string(), json!(text));
        }
    }
    let mut scoped_to_nothing = false;
    for list in TEMPLATE_LISTS {
        if data.contains_key(list) {
            continue;
        }
        let stubs: Vec<Value> = template
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row.get("_id").filter(|id| !js::is_falsy(Some(id))))
            .map(|id| json!({"_id": js::to_string(id)}))
            .collect();
        if !stubs.is_empty() {
            data.insert(list.to_string(), Value::Array(stubs));
        } else if list == "statusPages" && !js::is_falsy(template.get("isScopedToStatusPages")) {
            scoped_to_nothing = true;
        }
    }
    if let Some(merged) =
        merged_custom_fields(template.get("customFields"), data.get("customFields"))
    {
        data.insert("customFields".to_string(), merged);
    }
    Ok(scoped_to_nothing)
}

/// Node's `mergeTemplateCustomFields`: the template's custom fields under the create's own;
/// `None` when the template has none or the create's are no object.
pub(super) fn merged_custom_fields(template: Option<&Value>, own: Option<&Value>) -> Option<Value> {
    let template = template
        .and_then(Value::as_object)
        .filter(|fields| !fields.is_empty())?;
    match own {
        None | Some(Value::Null) => Some(Value::Object(template.clone())),
        Some(Value::Object(own)) => {
            let mut merged = template.clone();
            merged.extend(own.clone());
            Some(Value::Object(merged))
        }
        Some(_) => None,
    }
}

/// Node's `IncidentScopeAddedPagesNotification.getStatusPageId`: the status page an entry of a
/// write's list names, as its id is compared - trimmed and in lower case.
pub(super) fn status_page_id(entry: &Value) -> Option<String> {
    if js::is_falsy(Some(entry)) {
        return None;
    }
    let id = match entry {
        Value::Object(relation) => {
            let named = |key: &str| relation.get(key).filter(|value| !value.is_null());
            let wire = (relation.get("_type").and_then(Value::as_str) == Some("ObjectID"))
                .then(|| relation.get("value"))
                .flatten()
                .filter(|value| !js::is_falsy(Some(value)));
            named("_id")
                .or_else(|| named("id"))
                .or(wire)
                .unwrap_or(entry)
        }
        _ => entry,
    };
    let text = match id {
        Value::String(text) => text.clone(),
        Value::Object(_) | Value::Array(_) => id_text(id),
        _ => return None,
    };
    let text = js::trim(&text).to_lowercase();
    (!text.is_empty() && text != "[object object]").then_some(text)
}

/// Node's `IncidentScopeAddedPagesNotification.normalizeStatusPageIds`: the status pages a
/// write's list names - or the one page a write names alone - each once, as their ids compare.
pub(in crate::hooks) fn status_page_ids(pages: Option<&Value>) -> Vec<String> {
    let entries: Vec<&Value> = match pages {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(entries)) => entries.iter().collect(),
        Some(entry) => vec![entry],
    };
    let mut ids: Vec<String> = Vec::new();
    for id in entries.into_iter().filter_map(status_page_id) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// `IncidentService.applyStatusPageScopeToCreate`: the status pages an incident is scoped to,
/// each once, and whether it is scoped at all; only OneUptime says which pages were told.
pub(super) fn scope_to_status_pages(data: &mut PgRow, is_root: bool, scoped_to_nothing: bool) {
    if !is_root {
        data.remove("statusPagesNotifiedOnCreation");
    }
    let pages = data.get("statusPages").filter(|pages| !pages.is_null());
    let ids = status_page_ids(pages);
    if pages.is_some() {
        let stubs = ids.iter().map(|id| json!({"_id": id})).collect();
        data.insert("statusPages".to_string(), Value::Array(stubs));
    }
    data.insert(
        "isScopedToStatusPages".to_string(),
        json!(!ids.is_empty() || scoped_to_nothing),
    );
}

/// `IncidentService.applyStatusPageScopeToUpdate` (`#14443` Finding 8): when an update writes
/// `Incident.statusPages`, preserves pages the caller cannot read, refuses pages the caller
/// adds without read access, normalizes stubs, and recomputes `isScopedToStatusPages` from the
/// resulting list.
pub(super) async fn apply_status_page_scope_to_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let requested = status_page_ids(update_by.data.get("statusPages"));
    let final_ids = if update_by.props.is_root {
        requested
    } else {
        let select = object([("_id", json!(true)), ("statusPages", json!({"_id": true}))]);
        let incidents = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let held_by_incident: Vec<Vec<String>> = incidents
            .iter()
            .map(|incident| status_page_ids(incident.get("statusPages")))
            .collect();

        let hidden =
            hidden_status_pages_for_update(ctx, &held_by_incident, &update_by.props).await?;

        let mut merged = requested;
        for id in hidden {
            if !merged.contains(&id) {
                merged.push(id);
            }
        }

        let added = added_status_page_ids(&held_by_incident, &merged);
        if !added.is_empty() {
            let readable: HashSet<String> = readable_status_pages(ctx, &added, &update_by.props)
                .await?
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect();
            if added.iter().any(|page| !readable.contains(page)) {
                return Err(DbError::NotAuthorized(unreadable_status_pages_message(
                    "incident",
                )));
            }
        }

        merged
    };

    let stubs: Vec<Value> = final_ids.iter().map(|id| json!({"_id": id})).collect();
    update_by
        .data
        .insert("statusPages".to_string(), Value::Array(stubs));
    update_by.data.insert(
        "isScopedToStatusPages".to_string(),
        json!(!final_ids.is_empty()),
    );
    Ok(())
}

/// `IncidentService.getScopedStatusPageIdsHiddenFromCaller`: status pages already on the matched
/// incidents that the caller cannot read. Refuses multi-incident updates when matched incidents
/// hide different sets of status pages.
pub(super) async fn hidden_status_pages_for_update(
    ctx: HookContext<'_>,
    held_by_incident: &[Vec<String>],
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let mut all_held: Vec<String> = Vec::new();
    for held in held_by_incident {
        for id in held {
            if !all_held.contains(id) {
                all_held.push(id.clone());
            }
        }
    }
    if all_held.is_empty() {
        return Ok(Vec::new());
    }
    let readable: HashSet<String> = readable_status_pages(ctx, &all_held, props)
        .await?
        .into_iter()
        .map(|id| id.to_lowercase())
        .collect();
    resolve_hidden_status_pages(held_by_incident, &readable)
}

/// Pure helper computing the shared hidden status page list across matched incidents, refusing
/// when matched incidents hide different sets of unreadable pages.
pub(super) fn resolve_hidden_status_pages(
    held_by_incident: &[Vec<String>],
    readable: &HashSet<String>,
) -> Result<Vec<String>, DbError> {
    let hidden_by_incident: Vec<Vec<String>> = held_by_incident
        .iter()
        .map(|held| {
            let mut hidden: Vec<String> = held
                .iter()
                .filter(|id| !readable.contains(id.as_str()))
                .cloned()
                .collect();
            hidden.sort();
            hidden
        })
        .collect();
    let Some(first) = hidden_by_incident.first() else {
        return Ok(Vec::new());
    };
    if hidden_by_incident.iter().any(|hidden| hidden != first) {
        return refuse(DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE);
    }
    Ok(first.clone())
}

/// `IncidentService.getStatusPageIdsAddedToAny`: status page IDs in `after` that are not already
/// present on at least one of the matched incidents.
pub(super) fn added_status_page_ids(
    held_by_incident: &[Vec<String>],
    after: &[String],
) -> Vec<String> {
    let mut added: Vec<String> = Vec::new();
    for held in held_by_incident {
        for id in after {
            if !held.contains(id) && !added.contains(id) {
                added.push(id.clone());
            }
        }
    }
    added
}

/// Node's `IncidentDeclaredByHandStart.countOnCallPolicies`: the on-call policies a write
/// lists, each once.
pub(super) fn count_on_call_policies(policies: Option<&Value>) -> usize {
    let Some(Value::Array(policies)) = policies else {
        return 0;
    };
    let ids: HashSet<String> = policies
        .iter()
        .map(policy_id)
        .filter(|id| !id.is_empty())
        .collect();
    ids.len()
}

/// The id an entry of a write's on-call policies names (`IncidentDeclaredByHandStart.readId`).
pub(super) fn policy_id(value: &Value) -> String {
    match value {
        Value::String(text) => js::trim(text).to_lowercase(),
        Value::Object(record) => {
            if let (Some(Value::String(text)), false) =
                (record.get("value"), record.contains_key("_id"))
            {
                return js::trim(text).to_lowercase();
            }
            let named = |key: &str| record.get(key).filter(|value| !value.is_null());
            named("_id")
                .or_else(|| named("id"))
                .map_or_else(String::new, policy_id)
        }
        _ => String::new(),
    }
}

/// Whether the project has `column` switched on, read as OneUptime reads it; a project that
/// can't be read has it off, as Node's readers fall back.
pub(super) async fn project_switch(ctx: HookContext<'_>, project_id: &str, column: &str) -> bool {
    let project = find_rows(
        ctx,
        "Project",
        object([("_id", json!(project_id))]),
        columns(&[column]),
        None,
        1,
    )
    .await
    .map(|rows| rows.first().and_then(|row| row.get(column)) == Some(&json!(true)));
    or_logged(
        project,
        false,
        &format!("Could not read the project's {column}; it is read as off"),
    )
}

/// The first of `rows` from the top of their list that is flagged `flag` (Node's
/// `getStateListBuiltInRows`): by place, a row without one last, then by id.
pub(super) fn first_flagged<T>(
    rows: &[T],
    is_flagged: impl Fn(&T) -> bool,
    place: impl Fn(&T) -> (Option<i32>, String),
) -> Option<&T> {
    rows.iter().filter(|row| is_flagged(row)).min_by(|a, b| {
        let ((a_order, a_id), (b_order, b_id)) = (place(a), place(b));
        (a_order.is_none(), a_order, a_id).cmp(&(b_order.is_none(), b_order, b_id))
    })
}

/// Node's `IncidentDeclaredByHandStartReader.getStartingState`, once its switch is on: the
/// project's acknowledged state, and where an incident in it starts.
pub(super) fn acknowledged_start(states: &[StateDefinition]) -> Option<(String, StartingStage)> {
    let state = first_flagged(
        states,
        |state| state.is_acknowledged_state,
        |state| (state.order, state.id.clone()),
    )?;
    starting_stage(states, &state.id).map(|stage| (state.id.clone(), stage))
}

/// `IncidentService.getStartingPostmortemStatusId`: the postmortem status a new incident
/// starts in, unless its create picks one - completed once its postmortem is published, a
/// draft once it has a note, else not started. A project whose statuses can't be read gives
/// none, as Node's logs and goes on.
pub(super) async fn starting_postmortem_status(
    ctx: HookContext<'_>,
    data: &PgRow,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    if read_consistent(data, &POSTMORTEM_STATUS_KEYS, "Postmortem Status")?.is_some() {
        return Ok(None);
    }
    let statuses = read(
        ctx,
        "IncidentPostmortemStatus",
        object([("projectId", json!(project_id))]),
        &[
            "_id",
            "name",
            "order",
            "isNotStartedStatus",
            "isDraftStatus",
            "isCompletedStatus",
            "isArchived",
        ],
        Some(("order", "ASC")),
    )
    .await;
    let statuses = or_logged(
        statuses,
        Vec::new(),
        "Reading the postmortem statuses failed in IncidentService.onBeforeCreate",
    );
    Ok(postmortem_status_among(&statuses, data))
}

/// `PostmortemStatusUtil.getStartingStatus`: the status among the project's `statuses` a new
/// incident's postmortem starts in, by what its create's `data` writes - completed once it is
/// published, a draft once it has a note, else not started; not started where the project has
/// no completed or draft status.
pub(super) fn postmortem_status_among(statuses: &[PgRow], data: &PgRow) -> Option<String> {
    let note = normalize_postmortem_note(data.get("postmortemNote"));
    let is_published =
        to_stored_boolean(data.get("showPostmortemOnStatusPage")) == Some(true) && !note.is_empty();
    let pick = |flag: &str| pick_flagged_postmortem_status(statuses, flag);
    let status = if is_published {
        pick("isCompletedStatus").or_else(|| pick("isNotStartedStatus"))
    } else if !note.is_empty() {
        pick("isDraftStatus").or_else(|| pick("isNotStartedStatus"))
    } else {
        pick("isNotStartedStatus")
    };
    status.map(|row| id_of(row, "_id"))
}

/// Progress bucket of an incident's postmortem status (`PostmortemProgress` in
/// `Common/Utils/Incident/PostmortemStatus.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostmortemProgress {
    NotStarted,
    InProgress,
    Done,
}

/// `IncidentPostmortemPublication.isWrittenBy`: whether an update writes the note or the
/// status-page publish switch.
pub(super) fn is_postmortem_written_by(data: &PgRow) -> bool {
    data.contains_key("postmortemNote") || data.contains_key("showPostmortemOnStatusPage")
}

/// `PostmortemStatusUtil.isStatusWrittenBy`: whether an update explicitly writes the
/// postmortem's status under either key (`postmortemStatusId` or `postmortemStatus`).
pub(super) fn is_postmortem_status_written_by(data: &PgRow) -> bool {
    POSTMORTEM_STATUS_KEYS
        .iter()
        .any(|key| data.contains_key(*key))
}

fn normalize_postmortem_note(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(note)) => {
            js::trim(&note.replace("\r\n", "\n").replace('\r', "\n")).to_string()
        }
        _ => String::new(),
    }
}

fn pick_flagged_postmortem_status<'a>(statuses: &'a [PgRow], flag: &str) -> Option<&'a PgRow> {
    first_flagged(
        statuses,
        |row| row.get(flag) == Some(&json!(true)),
        |row| (row.get("order").and_then(list_order), id_of(row, "_id")),
    )
}

fn postmortem_is_published(note: Option<&Value>, show: Option<&Value>) -> bool {
    to_stored_boolean(show) == Some(true) && !normalize_postmortem_note(note).is_empty()
}

fn postmortem_state_after_update(stored: Option<&PgRow>, written: &PgRow) -> (bool, String) {
    let show_after = if written.contains_key("showPostmortemOnStatusPage") {
        to_stored_boolean(written.get("showPostmortemOnStatusPage")) == Some(true)
    } else {
        stored.and_then(|row| to_stored_boolean(row.get("showPostmortemOnStatusPage")))
            == Some(true)
    };
    let note_after = if written.contains_key("postmortemNote") {
        normalize_postmortem_note(written.get("postmortemNote"))
    } else {
        normalize_postmortem_note(stored.and_then(|row| row.get("postmortemNote")))
    };
    (show_after, note_after)
}

fn is_postmortem_published_by_update(stored: Option<&PgRow>, written: &PgRow) -> bool {
    let was_published = stored.is_some_and(|row| {
        postmortem_is_published(
            row.get("postmortemNote"),
            row.get("showPostmortemOnStatusPage"),
        )
    });
    let (show_after, note_after) = postmortem_state_after_update(stored, written);
    !was_published && show_after && !note_after.is_empty()
}

fn is_postmortem_note_started_by_update(stored: Option<&PgRow>, written: &PgRow) -> bool {
    if !written.contains_key("postmortemNote") {
        return false;
    }
    let had_note =
        stored.is_some_and(|row| !normalize_postmortem_note(row.get("postmortemNote")).is_empty());
    let (_, note_after) = postmortem_state_after_update(stored, written);
    !had_note && !note_after.is_empty()
}

/// `PostmortemStatusUtil.getProgress`: classifies `status_id` by where it sits relative to the
/// project's built-in `Draft` and `Completed` statuses (`getStateListReachedBuiltIn`).
fn postmortem_progress(statuses: &[PgRow], status_id: Option<&str>) -> Option<PostmortemProgress> {
    let sid = status_id.map(str::trim).unwrap_or_default();
    if sid.is_empty() {
        return Some(PostmortemProgress::NotStarted);
    }
    let row = statuses
        .iter()
        .find(|candidate| id_of(candidate, "_id").eq_ignore_ascii_case(sid))?;
    let Some(row_order) = row.get("order").and_then(list_order) else {
        return Some(PostmortemProgress::NotStarted);
    };
    if let Some(completed_order) = pick_flagged_postmortem_status(statuses, "isCompletedStatus")
        .and_then(|s| s.get("order").and_then(list_order))
    {
        if row_order >= completed_order {
            return Some(PostmortemProgress::Done);
        }
    }
    if let Some(draft_order) = pick_flagged_postmortem_status(statuses, "isDraftStatus")
        .and_then(|s| s.get("order").and_then(list_order))
    {
        if row_order >= draft_order {
            return Some(PostmortemProgress::InProgress);
        }
    }
    Some(PostmortemProgress::NotStarted)
}

/// `PostmortemStatusUtil.getAutomaticMove`: returns the target `IncidentPostmortemStatus._id`
/// to advance an incident to after an update, or `None` if it should remain unchanged.
pub(super) fn automatic_postmortem_status_move(
    statuses: &[PgRow],
    stored: Option<&PgRow>,
    written: &PgRow,
    status_id_before: Option<&str>,
) -> Option<String> {
    if is_postmortem_status_written_by(written) {
        return None;
    }
    let progress = postmortem_progress(statuses, status_id_before)?;
    let target = if is_postmortem_published_by_update(stored, written) {
        (progress != PostmortemProgress::Done)
            .then(|| pick_flagged_postmortem_status(statuses, "isCompletedStatus"))
            .flatten()
    } else if progress == PostmortemProgress::NotStarted
        && is_postmortem_note_started_by_update(stored, written)
    {
        pick_flagged_postmortem_status(statuses, "isDraftStatus")
    } else {
        None
    }?;
    let target_id = id_of(target, "_id");
    if target_id.is_empty()
        || status_id_before.is_some_and(|before| before.trim().eq_ignore_ascii_case(&target_id))
    {
        return None;
    }
    Some(target_id)
}

/// `IncidentService.movePostmortemStatusAfterUpdate`: hook-free compare-and-set advancing
/// `postmortemStatusId` from `status_id_before` to `Draft` (first note written) or `Completed`
/// (postmortem published on status page) unless the update explicitly set `postmortemStatusId`.
pub(super) async fn move_postmortem_status_after_update(
    ctx: HookContext<'_>,
    incident_id: Uuid,
    project_id: &str,
    written: &PgRow,
    before_row: Option<&PgRow>,
    statuses_by_project: &mut HashMap<String, Vec<PgRow>>,
) -> Result<(), DbError> {
    if is_postmortem_status_written_by(written) {
        return Ok(());
    }
    let status_id_before: Option<String> = match before_row {
        Some(row) => {
            let sid = id_of(row, "postmortemStatusId");
            (!sid.is_empty()).then_some(sid)
        }
        None => {
            let select = columns(&["postmortemStatusId"]);
            let current = ctx
                .service
                .find_one_by_id(
                    ctx.table,
                    incident_id,
                    Some(&select),
                    &InteractionProps::root(),
                )
                .await?;
            let Some(row) = current else {
                return Ok(());
            };
            let sid = id_of(&row, "postmortemStatusId");
            (!sid.is_empty()).then_some(sid)
        }
    };
    let project_key = project_id.to_lowercase();
    if !statuses_by_project.contains_key(&project_key) {
        let fetched = read(
            ctx,
            "IncidentPostmortemStatus",
            object([("projectId", json!(project_id))]),
            &[
                "_id",
                "name",
                "order",
                "isNotStartedStatus",
                "isDraftStatus",
                "isCompletedStatus",
                "isArchived",
            ],
            Some(("order", "ASC")),
        )
        .await?;
        statuses_by_project.insert(project_key.clone(), fetched);
    }
    let Some(statuses) = statuses_by_project.get(&project_key) else {
        return Ok(());
    };
    let Some(target_id) = automatic_postmortem_status_move(
        statuses,
        before_row,
        written,
        status_id_before.as_deref(),
    ) else {
        return Ok(());
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(incident_id.to_string()));
    query.insert(
        "postmortemStatusId".to_string(),
        match status_id_before.as_deref() {
            Some(id) => json!(id),
            None => Value::Null,
        },
    );
    let mut update_data = Map::new();
    update_data.insert("postmortemStatusId".to_string(), json!(target_id));
    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;
    let _ = ctx
        .service
        .update_by(ctx.table, UpdateBy::new(query, update_data, root_no_hooks))
        .await?;
    Ok(())
}

/// Node's `changeIncidentState` / `changeAlertState`, as `onCreateSuccess` runs them: the new
/// record's first state timeline row, in the state it was created in - unless its timeline is
/// in that state already - written by OneUptime, its owners told already.
pub(super) async fn first_state(
    ctx: HookContext<'_>,
    record: Record,
    created: &PgRow,
    by: &InteractionProps,
) -> Result<(), DbError> {
    let names = record.names();
    let [state_column, _] = names.timeline_state_keys;
    let record_id = id_of(created, "_id");
    let project_id = id_of(created, "projectId");
    let state_id = id_of(created, names.state_keys[0]);
    let last = find_rows(
        ctx,
        names.timeline_table,
        object([
            (names.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id", state_column]),
        Some(("createdAt", "DESC")),
        1,
    )
    .await?;
    let in_state_already = last
        .first()
        .is_some_and(|row| id_of(row, state_column) == state_id);
    if !in_state_already {
        let row = first_state_row(record, created, last.is_empty());
        let mut props = InteractionProps::root();
        if record == Record::Incident {
            written_by_api_key(&mut props, by);
        }
        ctx.service
            .create(table(names.timeline_table)?, row, &props, Vec::new())
            .await?;
    }
    Ok(())
}

/// The first state timeline row of `created`, the record's first row when `is_first`.
pub(super) fn first_state_row(record: Record, created: &PgRow, is_first: bool) -> PgRow {
    let names = record.names();
    let [state_column, _] = names.timeline_state_keys;
    let mut row = object([
        (names.record_column, json!(id_of(created, "_id"))),
        (state_column, json!(id_of(created, names.state_keys[0]))),
        ("projectId", json!(id_of(created, "projectId"))),
        ("isOwnerNotified", json!(true)),
    ]);
    if record == Record::Incident {
        // The switch as the created incident holds it: its column's default when the create
        // did not write it, as Node reads the row the database returns.
        let notifies = created
            .get(NOTIFIES_SUBSCRIBERS_ON_CREATE)
            .is_none_or(|switch| !js::is_falsy(Some(switch)));
        row.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            json!(notifies),
        );
        let declared_at = created.get("declaredAt").filter(|_| is_first);
        if let Some(declared_at) = declared_at.filter(|at| !js::is_falsy(Some(at))) {
            row.insert("startsAt".to_string(), declared_at.clone());
        }
        let status = if notifies { "Success" } else { "Pending" };
        row.insert("subscriberNotificationStatus".to_string(), json!(status));
    }
    for (from, to) in [
        ("createdStateLog", "stateChangeLog"),
        ("rootCause", "rootCause"),
    ] {
        if let Some(value) = created.get(from).filter(|value| !js::is_falsy(Some(value))) {
            row.insert(to.to_string(), value.clone());
        }
    }
    row
}

/// Node's `FeedApiKeyActorUtil`: a write made with an API key by no person is OneUptime's, made
/// for the key, which it names - "API key" for one with no name.
pub(in crate::hooks) fn written_by_api_key(props: &mut InteractionProps, by: &InteractionProps) {
    if let (None, Some(api_key_id)) = (&by.user_id, &by.api_key_id) {
        let name = js::trim(by.api_key_name.as_deref().unwrap_or_default());
        let name = if name.is_empty() { "API key" } else { name };
        props.api_key_id = Some(api_key_id.clone());
        props.api_key_name = Some(js::slice(name, 100).to_string());
    }
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident or an alert on an OpenStack part: what
/// the rules on the projects and domains it reaches add (`miscDataProps.monitorCreateAdditions
/// .openStackRules`, from OneUptime's own write only) - their owners, told as each rule says, and
/// the feed's lines of which rules did it (`OpenStackScopedRules.finishIncident`, `finishAlert`).
/// Their labels went on with the create. Never fails the record.
pub(super) async fn finish_open_stack_rules(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    record: Record,
    (project_id, record_id): (&str, &str),
    create_by: &CreateBy,
) {
    let matched = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(|additions| additions.get("openStackRules"))
        .and_then(ScopedRulesMatch::from_json);
    let (Some(matched), Some(pool)) = (matched, postgres.or(ctx.service.primary_pool())) else {
        return;
    };
    let (Ok(project_id), Ok(record_id)) = (Uuid::parse_str(project_id), Uuid::parse_str(record_id))
    else {
        return;
    };
    let scoped = match record {
        Record::Incident => ScopedRecord::Incident,
        Record::Alert => ScopedRecord::Alert,
    };
    openstack_scoped_rules::finish(ctx.service, pool, scoped, project_id, record_id, &matched)
        .await;
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident on an OpenStack part: the notices a
/// monitor decided on before the create (`miscDataProps.monitorCreateAdditions.openStackNotices`,
/// from OneUptime's own write only), written down once the incident exists
/// (`OpenStackProjectNotices.recordPreparedForIncident`). Never fails the incident.
pub(super) async fn record_open_stack_notices(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    incident_id: &str,
    project_id: &str,
    create_by: &CreateBy,
) {
    let notices = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(|additions| additions.get("openStackNotices"))
        .and_then(Value::as_object);
    let (Some(notices), Some(pool)) = (notices, postgres.or(ctx.service.primary_pool())) else {
        return;
    };
    ou_model_hooks::openstack_notice_deliveries::record_prepared_for_incident(
        ctx.service,
        pool,
        project_id,
        incident_id,
        notices,
    )
    .await;
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident: the roles a monitor's criteria give
/// people on the incident it opens (`miscDataProps.monitorCreateAdditions.memberRoles`, from
/// OneUptime's own write only), each to a member of the project who does not hold it yet.
/// Each role that can't be given is logged, and the next given.
pub(super) async fn add_member_roles(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    create_by: &CreateBy,
) {
    let additions = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(Value::as_object);
    let Some(additions) = additions else {
        return;
    };
    let monitor_name = additions
        .get("monitorName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let roles = additions.get("memberRoles").and_then(Value::as_array);
    for role in roles.into_iter().flatten() {
        let id = |key: &str| {
            role.get(key)
                .and_then(Value::as_str)
                .filter(|id| is_uuid(id))
        };
        let (Some(user_id), Some(role_id)) = (id("userId"), id("roleId")) else {
            continue;
        };
        let given = add_member_role(ctx, incident_id, project_id, user_id, role_id, monitor_name);
        or_logged(given.await, (), "Failed to assign incident member role");
    }
}

/// One role a monitor gives: to a member of the project, once.
pub(super) async fn add_member_role(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    user_id: &str,
    role_id: &str,
    monitor_name: Option<&str>,
) -> Result<(), DbError> {
    if !is_project_member(ctx, project_id, user_id).await? {
        return Ok(());
    }
    let members = table("IncidentMember")?;
    let mut member = object([
        ("incidentId", json!(incident_id)),
        ("userId", json!(user_id)),
        ("incidentRoleId", json!(role_id)),
    ]);
    let root = InteractionProps::root();
    let given = ctx
        .service
        .count_by(members, member.clone(), None, &root, false)
        .await?;
    if given.count > 0 {
        return Ok(());
    }
    member.insert("projectId".to_string(), json!(project_id));
    let mut create_by = CreateBy::new(member, root);
    if let Some(monitor_name) = monitor_name {
        let cause = json!({"kind": "monitor", "monitorName": monitor_name});
        create_by.misc_data_props = object([("incidentRoleAssignmentCause", cause)]);
    }
    ctx.service.create_with(members, create_by).await?;
    Ok(())
}

/// Node's `uniqueIds`: the ids a list names, each once.
pub(super) fn unique_ids(list: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(id_text)
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect()
}

/// Node's `OwnerRuleAssignment.addOwners` of the owners a create picked
/// (`miscDataProps.ownerUsers` / `ownerTeams`) for its record `record_id` of `project_id`,
/// added as `props`: teams first, then people, each not owning the record yet. A person who
/// is not a member of the project, and a team of another project, is skipped; one who owns it
/// already, left. Where its owners' rows say whether an owner was told of it, `told` says.
pub(in crate::hooks) async fn add_owners(
    ctx: HookContext<'_>,
    picks: OwnerPicks<'_>,
    record_id: &str,
    project_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
    told: Option<bool>,
) -> Result<(), DbError> {
    if js::is_falsy(misc.get("ownerTeams")) && js::is_falsy(misc.get("ownerUsers")) {
        return Ok(());
    }
    let kinds = [
        (picks.owner_team_table, "teamId", "ownerTeams"),
        (picks.owner_user_table, "userId", "ownerUsers"),
    ];
    let mut pending = Vec::new();
    for (owner_table, owner_column, key) in kinds {
        let ids = unique_ids(misc.get(key));
        let owners = if ids.is_empty() {
            HashSet::new()
        } else {
            let query = object([
                (picks.record_column, json!(record_id)),
                (owner_column, json!({"_type": "Includes", "value": ids})),
            ]);
            read(ctx, owner_table, query, &[owner_column], None)
                .await?
                .iter()
                .map(|row| id_of(row, owner_column))
                .collect()
        };
        let new_ids = ids.into_iter().filter(|id| !owners.contains(id));
        pending.extend(new_ids.map(|id| (owner_table, owner_column, id)));
    }
    for (owner_table, owner_column, owner_id) in pending {
        if owner_column == "userId" && !is_project_member(ctx, project_id, &owner_id).await? {
            continue;
        }
        let mut owner = object([
            (picks.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
            (owner_column, json!(owner_id)),
        ]);
        if let Some(told) = told {
            owner.insert("isOwnerNotified".to_string(), json!(told));
        }
        let added = ctx
            .service
            .create(table(owner_table)?, owner, props, Vec::new())
            .await;
        match added {
            Ok(added) => {
                if let Some(told) = told {
                    told_as_asked(ctx, owner_table, &added.record, told).await?;
                }
            }
            Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => {}
            Err(DbError::BadData(message)) if message.contains(NOT_IN_PROJECT) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Whether an owner is told is OneUptime's to say, also on a row added as the person who
/// picked the owner (Node's `ServerSetColumns`): a column most owner tables let nobody create,
/// which a person's create leaves out, is written once the row is.
pub(super) async fn told_as_asked(
    ctx: HookContext<'_>,
    owner_table: &str,
    owner: &PgRow,
    is_owner_notified: bool,
) -> Result<(), DbError> {
    if owner.get("isOwnerNotified") != Some(&json!(is_owner_notified)) {
        let row = object([("_id", json!(id_of(owner, "_id")))]);
        let told = object([("isOwnerNotified", json!(is_owner_notified))]);
        let root = InteractionProps::root();
        ctx.service
            .update_one_by(table(owner_table)?, row, told, &root)
            .await?;
    }
    Ok(())
}

/// Node's `releaseCreatedNotificationHeldForOwners`: once the owners are in, the record's
/// "Created" notification is let go - for the notification job to send - unless it was let go
/// or sent meanwhile; a release that fails is logged, and the job sends it once the hold has
/// lasted its longest.
pub(super) async fn release_created_notification(
    postgres: Option<&PgPool>,
    names: &Names,
    created: &PgRow,
) {
    let held_at = created.get("createdNotificationHeldAt").and_then(moment_of);
    let (Some(pool), Some(held_at)) = (postgres, held_at) else {
        return;
    };
    let (table, column) = (names.table, names.owner_notified_column);
    let sql = format!(
        r#"WITH "updated" AS (UPDATE "{table}" SET "{column}" = $1, "createdNotificationHeldAt" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $3::uuid AND "{column}" = $4 AND "createdNotificationHeldAt" = $5 RETURNING "_id") SELECT "_id" FROM "updated""#
    );
    let released = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(false)
        .bind(None::<DateTime<Utc>>)
        .bind(id_of(created, "_id"))
        .bind(true)
        .bind(held_at)
        .execute(pool)
        .await;
    or_logged(
        released.map(|_| ()),
        (),
        &format!(
            "Releasing the {table} Created notification held for the owners failed in {}.onCreateSuccess. The owners are told once the hold has lasted {HELD_FOR_AT_MOST_MINUTES} minutes",
            names.service
        ),
    );
}

/// When a state timeline row starts (`IncidentStateTimelineService.onBeforeCreate`): when its
/// create says, to the millisecond - a moment that can't be read kept as it is, for the write
/// to refuse - and now when it says nothing.
pub(super) fn timeline_starts_at(at: Option<&Value>) -> Value {
    match at.filter(|at| !js::is_falsy(Some(at))) {
        None => json!(now_text()),
        Some(at) => moment_of(at).map_or_else(|| at.clone(), |at| json!(millis_text(&at))),
    }
}
