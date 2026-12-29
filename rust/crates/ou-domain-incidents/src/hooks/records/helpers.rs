//! Helper methods for `RecordHooks` (`Incident` and `Alert` create/update/delete side effects).

use std::borrow::Cow;
use std::collections::HashMap;

use super::*;
use ou_config::each_once;
use ou_db_pg::{
    is_reference_refusal, record_privacy, resolve_reference_ids, DatabaseRequestType,
    OwnerTableRegistry, PendingRecord,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::user_markdown;
use ou_model_hooks::network_device_owners::{NetworkDeviceOwners, DEVICE_WITH_OWNERS_UNREAD};
use ou_model_hooks::DashboardUrl;
use ou_schema_ir::PgTableDescriptor;

impl RecordHooks {
    /// `IncidentService.onBeforeUpdate` (`StatusPageVisibility.normalizeWrite` +
    /// `StatusPageVisibilityQuery.getRowWriteSql` + `stripServiceOwnedScopeColumns` +
    /// `applyStatusPageScopeToUpdate`, `#14443` Finding 8, `A4-T2-03`, `A4-T2-18`).
    pub(super) async fn before_incident_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<HashMap<String, StatusPageScopeCarry>, DbError> {
        apply_status_page_visibility_on_update(update_by);
        update_by.data.remove("isScopedToStatusPages");
        if !update_by.props.is_root {
            update_by.data.remove("statusPagesNotifiedOnCreation");
        }
        if update_by.data.contains_key("statusPages") {
            return apply_status_page_scope_to_update_with_notifications(ctx, update_by).await;
        }
        Ok(HashMap::new())
    }
    /// `IncidentService.onBeforeCreate`.
    pub(super) async fn before_incident(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<Option<CarriedIncidentAlerts>, DbError> {
        let names = &INCIDENT;
        leave_out_screenshots(&mut create_by.data, "createdStateLog");
        refuse_episode_written(names, &create_by.data, &create_by.props)?;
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
        let template = template_to_declare_from(ctx, create_by, &project_id).await?;
        let data = &mut create_by.data;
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
            false,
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
        refuse_episode_written(names, &create_by.data, &create_by.props)?;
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

    let alert_state_by_id = states_of_alerts_to_link(ctx, project_id, &alert_ids, props).await?;

    let mut acknowledged_alert_state_id: Option<String> = None;
    let mut alert_ids_to_acknowledge: Vec<String> = Vec::new();

    if acknowledge_requested {
        let alert_states = project_states(ctx, &ALERT, project_id).await?;
        let Some((ack_state_id, _)) = acknowledged_start(&alert_states) else {
            return refuse("This project has no Acknowledged alert state, so the alerts cannot be acknowledged. Declare the incident without acknowledging them, or add an Acknowledged state in the alert settings.");
        };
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
        check_may_acknowledge(
            ctx,
            project_id,
            &alert_ids_to_acknowledge,
            &ack_state_id,
            props,
        )
        .await?;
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

/// The state of each alert an incident is to be declared from, once the caller may link them all
/// (`IncidentAlertService.validateAlertIdsForNewIncident`). OneUptime writes the links after the
/// incident is saved, so what a link takes is asked here: the permission to link alerts to
/// incidents, to read each alert, and for a private one the permission of a team that owns it,
/// or of a person who does.
async fn states_of_alerts_to_link(
    ctx: HookContext<'_>,
    project_id: &str,
    alert_ids: &[String],
    props: &InteractionProps,
) -> Result<HashMap<String, String>, DbError> {
    let links = table("IncidentAlert")?;
    if !props.is_root {
        let link = object([
            ("projectId", json!(project_id)),
            ("incidentId", json!(Uuid::new_v4())),
            ("alertId", json!(alert_ids.first())),
        ]);
        let rbac = ctx.service.rbac();
        match rbac.check_create_permission(links, &link, props, Vec::new()) {
            Err(DbError::NotAuthorized(_) | DbError::BadData(_)) => {
                return refuse(
                    "You do not have permission to link alerts to incidents in this project.",
                );
            }
            answer => drop(answer?),
        }
    }

    let query = object([
        ("_id", json!({ "_type": "Includes", "value": alert_ids })),
        ("projectId", json!(project_id)),
    ]);
    let select = columns(&["_id", "currentAlertStateId", "isPrivate"]);
    let limit = MAX_ALERTS_PER_INCIDENT_LINK_ACTION as u32;
    let found = ctx
        .service
        .find_by(
            table("Alert")?,
            query,
            Some(&select),
            None,
            0,
            limit,
            props,
            false,
        )
        .await;
    // An alert the caller may not read is refused as one that does not exist.
    let alerts = match found {
        Ok(found) => found.rows,
        Err(
            DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
            | DbError::BadData(_),
        ) => Vec::new(),
        Err(error) => return Err(error),
    };
    if alerts.len() < alert_ids.len() {
        return refuse("One or more of the selected alerts do not exist in this project, or you do not have access to them.");
    }

    let mut states = HashMap::with_capacity(alerts.len());
    for alert in &alerts {
        let id = id_of(alert, "_id").to_ascii_lowercase();
        if alert.get("isPrivate") == Some(&json!(true)) {
            let create = DatabaseRequestType::Create;
            let private = validate_uuid(&id)?;
            if !ctx
                .service
                .private_record_reached(links, create, private, PRIV_ALERT, props)
                .await?
            {
                return Err(DbError::NotAuthorized("Some of the alerts are private, and none of the teams of yours that own them may link them to an incident.".to_string()));
            }
        }
        states.insert(id, id_of(alert, "currentAlertStateId"));
    }
    Ok(states)
}

/// Whether the caller may acknowledge each of these alerts, which takes what acknowledging it on
/// its own page takes (`AlertStateChangeAuthorization`): labels, owners and privacy included.
/// OneUptime writes the acknowledgements after the incident is saved, so it is asked here.
async fn check_may_acknowledge(
    ctx: HookContext<'_>,
    project_id: &str,
    alert_ids: &[String],
    acknowledged_state_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let state_timeline = table("AlertStateTimeline")?;
    for alerts in alert_ids.chunks(ALERTS_CHECKED_AT_ONCE) {
        let checks = alerts.iter().map(|alert_id| {
            let acknowledgement = object([
                ("projectId", json!(project_id)),
                ("alertId", json!(alert_id)),
                ("alertStateId", json!(acknowledged_state_id)),
                ("startsAt", json!(now_text())),
            ]);
            ctx.service
                .check_caller_may_create(state_timeline, acknowledgement, props)
        });
        match futures::future::try_join_all(checks).await {
            Err(DbError::NotAuthorized(_) | DbError::BadData(_)) => {
                return refuse("You do not have permission to acknowledge one or more of these alerts. Declare the incident without acknowledging them, or ask a Project Admin for permission.");
            }
            answer => drop(answer?),
        }
    }
    Ok(())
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
    each_once(entries.into_iter().filter_map(status_page_id))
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

/// `IncidentService.getScopedStatusPageIdsHiddenFromCaller`: status pages already on the matched
/// incidents that the caller cannot read. Refuses multi-incident updates when matched incidents
/// hide different sets of status pages.
pub(super) async fn hidden_status_pages_for_update(
    ctx: HookContext<'_>,
    held_by_incident: &[Vec<String>],
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let all_held = each_once(held_by_incident.iter().flatten().cloned());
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
    let mut known: HashSet<&String> = HashSet::new();
    for held in held_by_incident {
        let held: HashSet<&String> = held.iter().collect();
        let not_held = after.iter().filter(|id| !held.contains(id));
        added.extend(not_held.filter(|id| known.insert(id)).cloned());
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

/// `IncidentPostmortemPublication.isNoteChanged`: whether an update writes a note that reads
/// differently from the one `stored` holds. The Edit Postmortem form sends the note with every
/// save, so writing back the note the incident holds is no change.
pub(super) fn is_postmortem_note_changed(stored: &PgRow, written: &PgRow) -> bool {
    written.contains_key("postmortemNote")
        && normalize_postmortem_note(written.get("postmortemNote"))
            != normalize_postmortem_note(stored.get("postmortemNote"))
}

/// `IncidentPostmortemPublication.normalizeNote`: the note as the status page reads it - line
/// endings as `\n`, without the white space around it, and empty for no note.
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
/// in that state already - written by OneUptime, its owners told already. A create that goes on
/// after its server stopped gives its `feeds`, and does what is left of a row that is there.
pub(super) async fn first_state(
    ctx: HookContext<'_>,
    record: Record,
    created: &PgRow,
    by: &InteractionProps,
    feeds: Option<&RecordFeeds>,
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
    let mut props = InteractionProps::root();
    if record == Record::Incident {
        written_by_api_key(&mut props, by);
    }
    if !in_state_already {
        let row = first_state_row(record, created, last.is_empty());
        ctx.service
            .create(table(names.timeline_table)?, row, &props, Vec::new())
            .await?;
    } else if let Some(feeds) = feeds {
        let record = record.workspace(&project_id, &record_id);
        feeds
            .go_on_with_first_state(ctx.service, &record, props)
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
        let status_message = if notifies {
            INCIDENT_FIRST_STATE_SKIPPED_MESSAGE
        } else {
            SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE
        };
        row.insert("subscriberNotificationStatus".to_string(), json!("Skipped"));
        row.insert(
            "subscriberNotificationStatusMessage".to_string(),
            json!(status_message),
        );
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

/// Gives a state change that a person makes, and that says no cause, the one that names them:
/// `said` and their name, linked (`IncidentStateTimelineService.onBeforeCreate` and its kin). The
/// timeline, the feed and the email to an alert's owners show it.
pub(super) async fn name_who_changed_state(
    ctx: HookContext<'_>,
    dashboard_url: &DashboardUrl,
    create_by: &mut CreateBy,
    project_id: &str,
    said: &str,
) -> Result<(), DbError> {
    let data = &mut create_by.data;
    if is_set(data, "rootCause") {
        return Ok(());
    }
    let changed_by = read_consistent(
        data,
        &["createdByUserId", "createdByUser"],
        "Created By User",
    )?
    .or_else(|| create_by.props.user_id.clone())
    .filter(|user_id| !user_id.is_empty());
    let Some(user_id) = changed_by else {
        return Ok(());
    };
    let person = user_markdown(ctx.service, dashboard_url, &user_id, Some(project_id)).await?;
    let cause = FeedMarkdown::template(&[said, ""], &[MarkdownArg::Markdown(&person)]);
    data.insert("rootCause".to_string(), json!(cause.into_string()));
    Ok(())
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
/// Their labels went on with the create. Never fails the record: what could not be done is left to
/// its follow-up job.
pub(super) async fn finish_open_stack_rules(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    record: Record,
    (project_id, record_id): (&str, &str),
    on_create: &OnCreate,
) {
    let create_by = &on_create.create_by;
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
    let is_finished =
        openstack_scoped_rules::finish(ctx.service, pool, scoped, project_id, record_id, &matched)
            .await;
    if !is_finished {
        on_create.steps_left.leave();
    }
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident: the roles a monitor's criteria give
/// people on the incident it opens (`miscDataProps.monitorCreateAdditions.memberRoles`, from
/// OneUptime's own write only), each to a member of the project it is free for.
/// Each role that can't be given is logged, and the next given: one that was not refused is left to
/// the incident's follow-up job.
pub(super) async fn add_member_roles(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    on_create: &OnCreate,
) {
    let create_by = &on_create.create_by;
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
        if let Err(error) = given.await {
            tracing::error!(
                incident_id,
                "Failed to assign incident member role: {error}"
            );
            on_create.steps_left.leave_unless_refused(&error);
        }
    }
}

/// One role a monitor gives: to a member of the project, where it is free for them.
async fn add_member_role(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    user_id: &str,
    role_id: &str,
    monitor_name: Option<&str>,
) -> Result<(), DbError> {
    let Some(role) = IncidentRole::read(ctx, project_id, role_id).await? else {
        return Ok(());
    };
    let cause = monitor_name.map(|name| RoleCause::Monitor {
        monitor_name: name.to_string(),
    });
    let incident = (project_id, incident_id);
    let root = InteractionProps::root();
    role.give(
        ctx,
        &INCIDENT_ROLES,
        incident,
        user_id,
        root,
        cause.as_ref(),
    )
    .await?;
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

/// What a create carries beside its record, its owners among it: with those of the network device
/// that the record's monitor watches, where the monitor could not read them
/// ([`DEVICE_WITH_OWNERS_UNREAD`]). Only OneUptime's own create hands the device over.
pub(super) async fn with_owners_of_device<'a>(
    postgres: Option<&PgPool>,
    project_id: &str,
    on_create: &'a OnCreate,
) -> Cow<'a, Map<String, Value>> {
    let misc = &on_create.create_by.misc_data_props;
    let device = misc
        .get(DEVICE_WITH_OWNERS_UNREAD)
        .filter(|_| on_create.create_by.props.is_root)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let (Some(pool), Ok(project_id), Some(device)) =
        (postgres, Uuid::parse_str(project_id), device)
    else {
        return Cow::Borrowed(misc);
    };
    let owners = on_create.steps_left.or_left(
        NetworkDeviceOwners::read(pool, project_id, device).await,
        NetworkDeviceOwners::default(),
        "The owners of the network device a new record is about could not be read",
    );
    let mut misc = misc.clone();
    for (key, ids) in [
        ("ownerUsers", owners.user_ids),
        ("ownerTeams", owners.team_ids),
    ] {
        let mut all = unique_ids(misc.get(key));
        all.extend(ids.iter().map(Uuid::to_string));
        misc.insert(key.to_string(), json!(all));
    }
    Cow::Owned(misc)
}

/// Node's `OwnerRuleAssignment.addOwners` of the owners a create picked
/// (`miscDataProps.ownerUsers` / `ownerTeams`) for its record `record_id` of `project_id`,
/// added as `props`: teams first, then people, each not owning the record yet. A person who
/// is not a member of the project, and a team of another project, is skipped; one who owns it
/// already, left. One that cannot be added is logged and keeps no other from being. Where its
/// owners' rows say whether an owner was told of it, `told` says.
///
/// # Errors
///
/// When one could not be added: a failure that may pass, before a refusal.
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
    let mut failure = None;
    for (owner_table, owner_column, owner_id) in pending {
        let owner = object([
            (picks.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
            (owner_column, json!(owner_id)),
        ]);
        if let Err(error) =
            add_owner(ctx, owner_table, picks.record_column, owner, props, told).await
        {
            tracing::error!(
                record_id,
                project_id,
                %owner_id,
                error = %error,
                "An owner of a new record could not be added; the others are"
            );
            if failure.as_ref().is_none_or(DbError::is_refusal) {
                failure = Some(error);
            }
        }
    }
    failure.map_or(Ok(()), Err)
}

/// One of them, unless the person or the team is not the project's, or owns it by now. Whether
/// an owner is told is OneUptime's to say, also on a row added as the person who picked them:
/// most owner tables let nobody else set it.
///
/// When the creator's own read permission does not reach the record they just created (for
/// example a private incident, alert, or episode created by a Project Member or API key, or a
/// record created under a label/owned read scope), `PgService::create_with` refuses the owner row
/// as referencing an unreadable parent. For that refusal alone, after verifying the picked team
/// belongs to the project and checking the creator's own create permission and create scope,
/// OneUptime writes the row on the creator's behalf (Node's `OwnerRuleAssignment.createOwnerForCreator`).
async fn add_owner(
    ctx: HookContext<'_>,
    owner_table: &str,
    record_column: &str,
    owner: Map<String, Value>,
    props: &InteractionProps,
    told: Option<bool>,
) -> Result<(), DbError> {
    let (project_id, user_id) = (id_of(&owner, "projectId"), id_of(&owner, "userId"));
    if !user_id.is_empty() && !is_project_member(ctx, &project_id, &user_id).await? {
        return Ok(());
    }
    let owner_tbl = table(owner_table)?;
    let make_create = |as_props: InteractionProps| {
        let mut create_by = CreateBy::new(owner.clone(), as_props);
        if let Some(told) = told {
            create_by.server_set_columns = object([("isOwnerNotified", json!(told))]);
        }
        create_by
    };
    let added = ctx
        .service
        .create_with(owner_tbl, make_create(props.clone()))
        .await;
    match added {
        Ok(_) | Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => Ok(()),
        Err(DbError::BadData(ref message)) if is_reference_refusal(message) => {
            if !props.is_root
                && !props.is_master_admin
                && is_unreadable_new_parent(ctx, record_column, &owner, &project_id, props).await?
            {
                return add_owner_for_creator(
                    ctx,
                    owner_tbl,
                    record_column,
                    &owner,
                    make_create,
                    props,
                )
                .await;
            }
            Ok(())
        }
        Err(DbError::NotAuthorized(_))
            if !props.is_root
                && !props.is_master_admin
                && is_private_parent_unreached(
                    ctx,
                    owner_tbl,
                    record_column,
                    &owner,
                    &project_id,
                    props,
                )
                .await? =>
        {
            add_owner_for_creator(ctx, owner_tbl, record_column, &owner, make_create, props).await
        }
        Err(error) => Err(error),
    }
}

/// Whether `props` lacks private-record write reach on the newly created parent record
/// (for example when a team just added by `ownerTeams` lets the creator see the private record,
/// so `check_private_parent` returns `NotAuthorized` instead of a reference refusal before
/// `auto_owner_on_create` makes the creator an owner).
async fn is_private_parent_unreached(
    ctx: HookContext<'_>,
    owner_tbl: &'static PgTableDescriptor,
    record_column: &str,
    owner: &Map<String, Value>,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let team_id = id_of(owner, "teamId");
    if !team_id.is_empty() && !is_team_in_project(ctx, project_id, &team_id).await? {
        return Ok(false);
    }
    let Some(kind) = record_privacy::kind_of(ctx.table.table_name) else {
        return Ok(false);
    };
    let Ok(record_uuid) = Uuid::parse_str(&id_of(owner, record_column)) else {
        return Ok(false);
    };
    Ok(!ctx
        .service
        .private_record_reached(
            owner_tbl,
            DatabaseRequestType::Create,
            record_uuid,
            kind,
            props,
        )
        .await?)
}

/// Whether the reference refusal on an owner row came only from the newly created parent record
/// being unreadable to `props` (rather than from a picked team belonging to another project).
async fn is_unreadable_new_parent(
    ctx: HookContext<'_>,
    record_column: &str,
    owner: &Map<String, Value>,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let team_id = id_of(owner, "teamId");
    if !team_id.is_empty() && !is_team_in_project(ctx, project_id, &team_id).await? {
        return Ok(false);
    }
    let record_id = id_of(owner, record_column);
    let Ok(record_uuid) = Uuid::parse_str(&record_id) else {
        return Ok(false);
    };
    let select = object([("_id", json!(true))]);
    match ctx
        .service
        .find_one_by_id(ctx.table, record_uuid, Some(&select), props)
        .await
    {
        Ok(None) => Ok(true),
        Ok(Some(_)) => Ok(false),
        Err(DbError::NotAuthorized(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

async fn is_team_in_project(
    ctx: HookContext<'_>,
    project_id: &str,
    team_id: &str,
) -> Result<bool, DbError> {
    let query = object([("_id", json!(team_id)), ("projectId", json!(project_id))]);
    let found = read(ctx, "Team", query, &["_id"], None).await?;
    Ok(!found.is_empty())
}

async fn add_owner_for_creator(
    ctx: HookContext<'_>,
    owner_tbl: &'static PgTableDescriptor,
    record_column: &str,
    owner: &Map<String, Value>,
    make_create: impl Fn(InteractionProps) -> CreateBy,
    props: &InteractionProps,
) -> Result<(), DbError> {
    ctx.service
        .rbac()
        .check_create_permission(owner_tbl, owner, props, Vec::new())?;
    let pending = pending_parent_for_owner_check(ctx, record_column, owner, props).await?;
    ctx.service
        .check_create_scope_of(owner_tbl, owner, props, pending.as_ref())
        .await?;
    tracing::info!(
        owner_table = owner_tbl.table_name,
        parent_table = ctx.table.table_name,
        "An owner picked when creating a record is added by OneUptime for its creator: the new record is outside what their own read permissions reach."
    );
    match ctx
        .service
        .create_with(owner_tbl, make_create(props.on_behalf_of()))
        .await
    {
        Ok(_) | Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => Ok(()),
        Err(DbError::BadData(ref message)) if is_reference_refusal(message) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn pending_parent_for_owner_check(
    ctx: HookContext<'_>,
    record_column: &str,
    owner: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<Option<PendingRecord>, DbError> {
    let is_person = !props.is_root
        && !props.is_master_admin
        && props
            .user_id
            .as_deref()
            .is_some_and(|user| !user.trim().is_empty());
    if !is_person || !OwnerTableRegistry::has_owner_tables(ctx.table.table_name) {
        return Ok(None);
    }
    let Ok(record_uuid) = Uuid::parse_str(&id_of(owner, record_column)) else {
        return Ok(None);
    };
    let label_ids = match ctx.table.access_control_column {
        Some(col) => {
            let select = object([("_id", json!(true)), (col, json!({ "_id": true }))]);
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            ctx.service
                .find_one_by_id(ctx.table, record_uuid, Some(&select), &root)
                .await?
                .and_then(|row| row.get(col).map(resolve_reference_ids))
                .unwrap_or_default()
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect()
        }
        None => Vec::new(),
    };
    Ok(Some(PendingRecord {
        table_name: ctx.table.table_name,
        id: record_uuid,
        label_ids,
        owned_by_creator: true,
    }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_status_pages_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        assert_eq!(status_page_ids(Some(&twice)), ids);
        let held = [ids[1..].to_vec(), ids[..1].to_vec()];
        assert_eq!(added_status_page_ids(&held, &ids), ids);
    }
}
