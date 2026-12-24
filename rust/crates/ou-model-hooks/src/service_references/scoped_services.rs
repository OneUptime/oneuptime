use super::monitor_parents::NewParents;
use super::*;

// ---------------------------------------------------------------------------------------------
// The services that check their references with `ProjectScopedReferenceValidator`.
// ---------------------------------------------------------------------------------------------

pub(super) const ON_CALL_POLICIES: (&str, &str) = ("onCallDutyPolicies", "On-Call Policy");

pub(super) const ALERT: Scoped = Scoped {
    subject: "alert",
    relations: &[
        ("alertSeverity", "Alert Severity"),
        ("monitorStatusWhenThisAlertWasCreated", "Monitor Status"),
        ("monitor", "Monitor"),
    ],
    lists: &[("labels", "Label"), ON_CALL_POLICIES],
    affected: true,
    slos: Some("serviceLevelObjectives"),
};

pub(super) const INCIDENT: Scoped = Scoped {
    subject: "incident",
    relations: &[
        ("incidentSeverity", "Incident Severity"),
        ("changeMonitorStatusTo", "Monitor Status"),
    ],
    lists: &[
        ("monitors", "Monitor"),
        ("labels", "Label"),
        ON_CALL_POLICIES,
        ("statusPages", "Status Page"),
    ],
    affected: true,
    slos: Some("serviceLevelObjectives"),
};

pub(super) const INCIDENT_TEMPLATE: Scoped = Scoped {
    subject: "incident template",
    relations: &[
        ("initialIncidentState", "Incident State"),
        ("incidentSeverity", "Incident Severity"),
        ("changeMonitorStatusTo", "Monitor Status"),
    ],
    lists: &[
        ("monitors", "Monitor"),
        ("labels", "Label"),
        ON_CALL_POLICIES,
        ("statusPages", "Status Page"),
    ],
    affected: true,
    slos: None,
};

pub(super) const MAINTENANCE_LISTS: &[(&str, &str)] = &[
    ("monitors", "Monitor"),
    ("labels", "Label"),
    ("statusPages", "Status Page"),
];

pub(super) const SCHEDULED_MAINTENANCE: Scoped = Scoped {
    subject: "maintenance event",
    relations: &[("changeMonitorStatusTo", "Monitor Status")],
    lists: MAINTENANCE_LISTS,
    affected: true,
    slos: None,
};

pub(super) const SCHEDULED_MAINTENANCE_TEMPLATE: Scoped = Scoped {
    subject: "scheduled maintenance template",
    relations: &[("changeMonitorStatusTo", "Monitor Status")],
    lists: MAINTENANCE_LISTS,
    affected: true,
    slos: None,
};

pub(super) const MONITOR_SECRET: Scoped = Scoped {
    subject: "monitor secret",
    relations: &[],
    lists: &[("monitors", "Monitor"), ("labels", "Label")],
    affected: false,
    slos: None,
};

pub(super) const ALERT_EPISODE: Scoped = Scoped {
    subject: "alert episode",
    relations: &[("alertSeverity", "Alert Severity")],
    lists: &[],
    affected: false,
    slos: None,
};

pub(super) const INCIDENT_EPISODE: Scoped = Scoped {
    subject: "incident episode",
    relations: &[("incidentSeverity", "Incident Severity")],
    lists: &[],
    affected: false,
    slos: None,
};

pub(super) const MONITOR_LISTS_CHECK: Scoped = Scoped {
    subject: "monitor",
    relations: &[],
    lists: &[
        ("dependsOnMonitors", "Monitor"),
        ("suppressAlertsWhenParentMonitorStatuses", "Monitor Status"),
    ],
    affected: true,
    slos: None,
};

pub(super) fn scoped(table: &str) -> Option<&'static Scoped> {
    Some(match table {
        "Alert" => &ALERT,
        "AlertEpisode" => &ALERT_EPISODE,
        "Incident" => &INCIDENT,
        "IncidentEpisode" => &INCIDENT_EPISODE,
        "IncidentTemplate" => &INCIDENT_TEMPLATE,
        "MonitorSecret" => &MONITOR_SECRET,
        "ScheduledMaintenance" => &SCHEDULED_MAINTENANCE,
        "ScheduledMaintenanceTemplate" => &SCHEDULED_MAINTENANCE_TEMPLATE,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// MonitorService's template.
// ---------------------------------------------------------------------------------------------

pub(super) const MONITOR_TEMPLATE_TITLE: &str = "Monitor Template";

/// MonitorService's `validateMonitorTemplateReference`: a template of the project, as the caller
/// may read it, of the monitor's type.
pub(super) async fn check_monitor_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    monitor_type: Option<&Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Err(DbError::BadData(
            "Project ID is required when linking a monitor template.".to_string(),
        ));
    };
    let query = json!({ "_id": template, "projectId": project });
    let columns = ["_id", "projectId", "monitorType"];
    let Some(template) = find_one(service, "MonitorTemplate", query, &columns, props).await? else {
        return Err(DbError::BadData(
            MONITOR_TEMPLATE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let template_type = template.get("monitorType").filter(|kind| !kind.is_null());
    if monitor_type.is_none_or(Value::is_null) || template_type != monitor_type {
        return Err(DbError::BadData(
            "Monitor template type must match the monitor type.".to_string(),
        ));
    }
    Ok(())
}

pub(super) async fn check_monitor_create(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let data = &create_by.data;
    if let Some(template) = named(ctx.table, data, "monitorTemplate", MONITOR_TEMPLATE_TITLE)? {
        let project = tenant(&create_by.props);
        let monitor_type = data.get("monitorType");
        check_monitor_template(
            ctx.service,
            &template,
            project.as_deref(),
            monitor_type,
            &create_by.props,
        )
        .await?;
    }
    MONITOR_LISTS_CHECK.check_create(ctx, create_by).await
}

pub(super) async fn check_monitor_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let template = named(
        ctx.table,
        &update_by.data,
        "monitorTemplate",
        MONITOR_TEMPLATE_TITLE,
    )?;
    if let Some(template) = template {
        let rows = rows_of_update(ctx, update_by, &["monitorType"], &[]).await?;
        for row in &rows {
            let project = project_to_check_row_in(&update_by.props, row);
            check_monitor_template(
                ctx.service,
                &template,
                project.as_deref(),
                row.get("monitorType"),
                &update_by.props,
            )
            .await?;
        }
    }
    let parents = NewParents::of_update(ctx, update_by).await?;
    parents.check_not_itself()?;
    MONITOR_LISTS_CHECK.check_update(ctx, update_by).await?;
    parents.check_no_circle(ctx.service).await
}

// ---------------------------------------------------------------------------------------------
// The SLO rules (`SloRecordSourceSettings`).
// ---------------------------------------------------------------------------------------------

pub(super) const SLO_KEYS: [&str; 2] = ["serviceLevelObjectiveId", "serviceLevelObjective"];

/// `SLO_RECORD_OUTPUT_PROJECT_SCOPED_RELATION_COLUMNS`, with what a refusal calls their records.
pub(super) const SLO_ROUTING_LISTS: [(&str, &str); 6] = [
    ("onCallDutyPolicies", "On-Call Policy"),
    ("incidentOnCallDutyPolicies", "On-Call Policy"),
    ("alertLabels", "Label"),
    ("incidentLabels", "Label"),
    ("alertOwnerTeams", "Team"),
    ("incidentOwnerTeams", "Team"),
];

/// `SLO_RECORD_OUTPUT_OWNER_USER_COLUMNS`.
pub(super) const SLO_OWNER_USER_LISTS: [&str; 2] = ["alertOwnerUsers", "incidentOwnerUsers"];

/// The SLO a write names, under both of its names.
pub(super) fn slo_values(data: &PgRow) -> Vec<Value> {
    SLO_KEYS
        .iter()
        .map(|key| data.get(*key).cloned().unwrap_or(Value::Null))
        .collect()
}

/// `readSeverityIds`: the severities a write names, under both of their names.
pub(super) fn slo_rule_severities(
    data: &PgRow,
) -> Result<(Option<String>, Option<String>), DbError> {
    let alert = read_consistent(
        data,
        &["alertSeverityId", "alertSeverity"],
        "alert severity",
    )?;
    let incident = read_consistent(
        data,
        &["incidentSeverityId", "incidentSeverity"],
        "incident severity",
    )?;
    Ok((alert, incident))
}

/// `validateSeverityReferences`.
pub(super) async fn check_slo_rule_severities(
    service: &PgService,
    project: Option<&str>,
    subject: &str,
    (alert, incident): &(Option<String>, Option<String>),
) -> Result<(), DbError> {
    let references: Vec<ProjectScopedReference> = [
        (alert, "Alert Severity", "AlertSeverity"),
        (incident, "Incident Severity", "IncidentSeverity"),
    ]
    .into_iter()
    .filter_map(|(id, model, target)| {
        id.as_ref()
            .map(|id| ProjectScopedReference::new(model, id.clone(), target))
    })
    .collect();
    if project.is_none() || references.is_empty() {
        return Ok(());
    }
    validate_references_belong_to_project(service, project, &references, Some(subject)).await
}

/// `getIntroducedRelationIds`: the ids a list names that the rules do not hold already, each
/// once.
pub(super) fn introduced_ids(values: &[String], stored: Option<&HashSet<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .filter(|id| {
            let key = normalize(id);
            !stored.is_some_and(|stored| stored.contains(&key)) && seen.insert(key)
        })
        .collect()
}

/// `validateRoutingReferences`: the lists' new records are the project's, and the owner users
/// its members.
pub(super) async fn check_slo_rule_routing(
    service: &PgService,
    project: Option<&str>,
    subject: &str,
    data: &PgRow,
    added: &(dyn Fn(&str) -> Vec<String> + Sync),
    stored: Option<&HashMap<&'static str, HashSet<String>>>,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Ok(());
    };
    let mut references = Vec::new();
    for (column, model) in SLO_ROUTING_LISTS {
        let target = match column {
            "alertOwnerTeams" | "incidentOwnerTeams" => "Team",
            "alertLabels" | "incidentLabels" => "Label",
            _ => "OnCallDutyPolicy",
        };
        let ids = list_ids(data, column, &added(column));
        let stored = stored.and_then(|stored| stored.get(column));
        references.extend(
            introduced_ids(&ids, stored)
                .into_iter()
                .map(|id| ProjectScopedReference::new(model, id, target)),
        );
    }
    if !references.is_empty() {
        validate_references_belong_to_project(service, Some(project), &references, Some(subject))
            .await?;
    }
    let mut users = Vec::new();
    for column in SLO_OWNER_USER_LISTS {
        let ids = list_ids(data, column, &added(column));
        let stored = stored.and_then(|stored| stored.get(column));
        users.extend(introduced_ids(&ids, stored));
    }
    check_owner_users_are_members(service, project, subject, &users).await
}

/// `validateOwnerUsersAreProjectMembers`.
pub(super) async fn check_owner_users_are_members(
    service: &PgService,
    project: &str,
    subject: &str,
    user_ids: &[String],
) -> Result<(), DbError> {
    let mut known: HashSet<String> = HashSet::new();
    let mut requested: Vec<(String, &String)> = Vec::new();
    for id in user_ids {
        let key = normalize(id);
        if !key.is_empty() && known.insert(key.clone()) {
            requested.push((key, id));
        }
    }
    if requested.is_empty() {
        return Ok(());
    }
    let ids: Vec<&&String> = requested.iter().map(|(_, id)| id).collect();
    let query = json!({ "projectId": project, "userId": { "_type": "Includes", "value": ids } });
    let memberships = find_rows(
        service,
        "TeamMember",
        query,
        &["userId"],
        &lookup_props(),
        LIMIT_PER_PROJECT,
    )
    .await?;
    let members: HashSet<String> = memberships
        .iter()
        .filter_map(|membership| row_text(membership, "userId"))
        .map(normalize)
        .collect();
    let others: Vec<String> = requested
        .iter()
        .filter(|(key, _)| !members.contains(key))
        .map(|(_, id)| format!("\"{id}\""))
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "This {subject} names owner users who are not members of this project: {}. Please pick users from this project and try again.",
        others.join(", ")
    )))
}

pub(super) fn slo_rule_subject(table: &str) -> Option<&'static str> {
    match table {
        "ServiceLevelObjectiveBurnRateRule" => Some("SLO burn rate rule"),
        "ServiceLevelObjectiveErrorBudgetPolicyTier" => Some("SLO error budget policy tier"),
        _ => None,
    }
}

pub(super) async fn check_slo_rule_create(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    subject: &str,
) -> Result<(), DbError> {
    let project = create_project(create_by);
    let data = &create_by.data;
    check_slos(ctx.service, project.as_deref(), subject, &slo_values(data)).await?;
    let severities = slo_rule_severities(data)?;
    check_slo_rule_severities(ctx.service, project.as_deref(), subject, &severities).await?;
    let none = |_: &str| Vec::new();
    check_slo_rule_routing(ctx.service, project.as_deref(), subject, data, &none, None).await
}

pub(super) async fn check_slo_rule_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    subject: &str,
) -> Result<(), DbError> {
    let values = slo_values(&update_by.data);
    if !slo_ids(&values).is_empty() {
        for project in projects_to_check_update_in(ctx, update_by).await? {
            check_slos(ctx.service, Some(&project), subject, &values).await?;
        }
    }
    let severities = slo_rule_severities(&update_by.data)?;
    if severities.0.is_some() || severities.1.is_some() {
        for project in projects_to_check_update_in(ctx, update_by).await? {
            check_slo_rule_severities(ctx.service, Some(&project), subject, &severities).await?;
        }
    }
    let columns: Vec<&'static str> = SLO_ROUTING_LISTS
        .iter()
        .map(|(column, _)| *column)
        .chain(SLO_OWNER_USER_LISTS)
        .filter(|column| {
            update_by
                .data
                .get(*column)
                .is_some_and(|value| !value.is_null())
                || !added_to(update_by, column).is_empty()
        })
        .collect();
    if columns.is_empty() {
        return Ok(());
    }
    let rows = rows_of_update(ctx, update_by, &[], &columns).await?;
    let added = |column: &str| added_to(update_by, column);
    for project in projects_of(&rows, &update_by.props) {
        let mut stored: HashMap<&'static str, HashSet<String>> = HashMap::new();
        for column in &columns {
            let in_column = stored.entry(column).or_default();
            let rules = rows
                .iter()
                .filter(|rule| row_text(rule, "projectId").is_none_or(|owner| owner == project));
            for rule in rules {
                let ids = rule
                    .get(*column)
                    .map(resolve_reference_ids)
                    .unwrap_or_default();
                in_column.extend(ids.iter().map(|id| normalize(id)));
            }
        }
        check_slo_rule_routing(
            ctx.service,
            Some(&project),
            subject,
            &update_by.data,
            &added,
            Some(&stored),
        )
        .await?;
    }
    Ok(())
}
