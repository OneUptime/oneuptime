use super::*;

// ---------------------------------------------------------------------------------------------
// The other services' own checks.
// ---------------------------------------------------------------------------------------------

/// The status page rules' `assertReferencesAreInScope`: the page and the group are the
/// project's, and the group is on the page.
pub(super) async fn check_status_page_rule(
    service: &PgService,
    table: &PgTableDescriptor,
    project: Option<&str>,
    page: Option<&str>,
    group: Option<&str>,
) -> Result<(), DbError> {
    let (subject, other_page) = if table.table_name == "StatusPageMonitorGroupRule" {
        (
            "status page monitor group rule",
            "The group this rule adds monitor groups to belongs to a different status page. Pick a group on the status page the rule is for.",
        )
    } else {
        (
            "status page monitor rule",
            "The group this rule adds monitors to belongs to a different status page. Pick a group on the status page the rule is for.",
        )
    };
    let references: Vec<ProjectScopedReference> = [
        (page, "Status Page", "StatusPage"),
        (group, "Status Page Group", "StatusPageGroup"),
    ]
    .into_iter()
    .filter_map(|(id, model, target)| {
        id.map(|id| ProjectScopedReference::new(model, id.to_string(), target))
    })
    .collect();
    validate_references_belong_to_project(service, project, &references, Some(subject)).await?;
    let (Some(page), Some(group)) = (page, group) else {
        return Ok(());
    };
    let query = json!({ "_id": group });
    let columns = ["_id", "statusPageId"];
    let Some(found) =
        find_one(service, "StatusPageGroup", query, &columns, &lookup_props()).await?
    else {
        return Ok(());
    };
    if row_text(&found, "statusPageId") != Some(normalize(page).as_str()) {
        return Err(DbError::BadData(other_page.to_string()));
    }
    Ok(())
}

/// The SSO providers' teams (`SsoProviderTeamGrant.getTeamIds` and `findProjectTeams`).
pub(super) async fn check_sso_teams(
    service: &PgService,
    project: Option<&str>,
    value: Option<&Value>,
    added: &[String],
) -> Result<(), DbError> {
    let entries: Vec<&Value> = match value {
        Some(Value::Array(entries)) => entries.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other],
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let id = read(entry)
            .filter(|id| is_uuid(id))
            .ok_or_else(|| DbError::BadData(SSO_TEAMS_NOT_REFERENCES_MESSAGE.to_string()))?;
        ids.push(id.to_lowercase());
    }
    ids.extend(added.iter().map(|id| id.to_lowercase()));
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let Some(project) = project else {
        return Err(DbError::BadData(
            SSO_TEAMS_WITHOUT_PROJECT_MESSAGE.to_string(),
        ));
    };
    let query = json!({ "_id": { "_type": "Includes", "value": ids }, "projectId": project });
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let teams = find_rows(service, "Team", query, &["_id"], &lookup_props(), limit).await?;
    if teams.len() != ids.len() {
        return Err(DbError::BadData(
            SSO_TEAMS_NOT_IN_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// TeamComplianceSettingService's `assertSeveritiesBelongToProject`, for each list of severities
/// the write names.
pub(super) async fn check_compliance_severities(
    service: &PgService,
    project: &str,
    data: &PgRow,
    added: &(dyn Fn(&str) -> Vec<String> + Sync),
) -> Result<(), DbError> {
    let kinds = [
        ("incidentSeverities", "IncidentSeverity", "incident"),
        ("alertSeverities", "AlertSeverity", "alert"),
    ];
    for (list, target, kind) in kinds {
        let mut ids = list_ids(data, list, &added(list));
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        if let Some(invalid) = ids.iter().find(|id| !is_uuid(id)) {
            return Err(invalid_id_format(invalid));
        }
        let query = json!({ "_id": { "_type": "Includes", "value": ids }, "projectId": project });
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = find_rows(service, target, query, &["_id"], &lookup_props(), limit).await?;
        if found.len() != ids.len() {
            return Err(DbError::BadData(format!(
                "One or more of the selected {kind} severities do not exist in this project."
            )));
        }
    }
    Ok(())
}

/// DatabaseServerEndpointService's `findEditableDatabaseServer`: the database, as the caller
/// may edit it in the project.
pub(super) async fn check_editable_database(
    service: &PgService,
    database: &str,
    project: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let target = table_named("DatabaseServer")?;
    let query = json!({ "_id": database, "projectId": project });
    let query = query.as_object().cloned().unwrap_or_default();
    let mut editing = UpdateBy::new(query, Map::new(), props.clone());
    editing.limit = 1;
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let editable = service
        .find_rows_and_hold_update_to_them(target, &mut editing, &select)
        .await?;
    if editable.is_empty() {
        return Err(DbError::NotAuthorized(
            DATABASE_NOT_EDITABLE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// NetworkSiteService's `readStrictRelationId`: a value written under a key of the probe names
/// an id or clears it.
pub(super) fn refuse_unreadable_ids(
    data: &PgRow,
    keys: &[&str],
    title: &str,
) -> Result<(), DbError> {
    for key in keys {
        let Some(value) = data.get(*key) else {
            continue;
        };
        let clears = value.is_null() || value.as_str() == Some("");
        if !clears && read(value).is_none() {
            return Err(DbError::BadData(format!(
                "{key} must contain a valid {title} ID."
            )));
        }
    }
    Ok(())
}

/// A template read as the caller; `refusal` unless it is one of the project's.
pub async fn check_template_read_by_caller(
    service: &PgService,
    target: &str,
    id: &str,
    project: &str,
    props: &InteractionProps,
    refusal: &str,
) -> Result<(), DbError> {
    let query = json!({ "_id": id });
    let template = find_one(service, target, query, &["_id", "projectId"], props).await?;
    let project = normalize(project);
    if template.is_some_and(|template| row_text(&template, "projectId") == Some(project.as_str())) {
        return Ok(());
    }
    Err(DbError::BadData(refusal.to_string()))
}

/// NetworkDeviceAutoImportRuleService's `validateMonitorTemplateSelection`, as far as it holds
/// the template to the project and the caller. The template a rule has already is asked for by
/// what would make monitors from it, such as switching the rule on.
pub async fn check_import_rule_monitor_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    is_exclusion: bool,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if is_exclusion {
        return Err(DbError::BadData(
            "Exclusion rules cannot select a monitor template.".to_string(),
        ));
    }
    let Some(project) = project else {
        return Err(DbError::BadData(
            "A project is required when selecting a monitor template.".to_string(),
        ));
    };
    if !props.is_root && !props.is_master_admin {
        check_table_level_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
        check_table_level_block_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
    }
    check_template_read_by_caller(
        service,
        "MonitorTemplate",
        template,
        project,
        props,
        MONITOR_TEMPLATE_NOT_FOUND_MESSAGE,
    )
    .await
}

/// `validateOidTemplateSelection`.
pub(super) async fn check_import_rule_oid_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Ok(());
    };
    check_template_read_by_caller(
        service,
        "NetworkDeviceOidTemplate",
        template,
        project,
        props,
        OID_TEMPLATE_NOT_FOUND_MESSAGE,
    )
    .await
}

/// KubernetesClusterService's `validateAiAccessBindingsBelongToProject`, for the Runner.
pub(super) async fn check_runner(
    service: &PgService,
    runner: &str,
    project: Option<&str>,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Err(DbError::BadData(
            RUNNER_PROJECT_UNRESOLVED_MESSAGE.to_string(),
        ));
    };
    check_in_project(
        service,
        "Runner",
        runner,
        project,
        RUNNER_NOT_IN_PROJECT_MESSAGE,
    )
    .await
}

/// NetworkSiteAssignmentRuleService's `assertSiteBelongsToProject`: a site of no project
/// passes.
pub(super) async fn check_site(
    service: &PgService,
    site: &str,
    project: &str,
) -> Result<(), DbError> {
    let query = json!({ "_id": site });
    let columns = ["_id", "projectId"];
    let found = find_one(service, "NetworkSite", query, &columns, &lookup_props()).await?;
    let in_project = found
        .is_some_and(|found| row_text(&found, "projectId").is_none_or(|owner| owner == project));
    if in_project {
        return Ok(());
    }
    Err(DbError::BadData(
        NETWORK_SITE_NOT_IN_PROJECT_MESSAGE.to_string(),
    ))
}

/// TelemetryIngestionTeamLabelBudgetService's `readTargetId`: the id column, else the relation.
pub(super) fn budget_target(data: &PgRow, id_column: &str, relation: &str) -> Option<String> {
    let value = data
        .get(id_column)
        .filter(|value| !value.is_null())
        .or_else(|| data.get(relation))?;
    read(value).filter(|id| is_uuid(id))
}

/// PacketCaptureService's checks of the probe and the network device a capture names.
pub(super) async fn check_packet_capture(
    ctx: HookContext<'_>,
    data: &PgRow,
    project: Option<&str>,
) -> Result<(), DbError> {
    let not_found = || DbError::BadData(PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE.to_string());
    if let Some(probe) = named(ctx.table, data, "probe", "Probe")? {
        let project = project.ok_or_else(not_found)?;
        let facts = read_probe(ctx.service, &probe)
            .await?
            .ok_or_else(not_found)?;
        if facts.is_global || facts.project.is_none() {
            return Err(DbError::BadData(
                PACKET_CAPTURE_GLOBAL_PROBE_MESSAGE.to_string(),
            ));
        }
        if facts.project.as_deref() != Some(project) {
            return Err(not_found());
        }
    }
    let Some(device) = named(ctx.table, data, "networkDevice", "Network Device")? else {
        return Ok(());
    };
    let project = project.ok_or_else(not_found)?;
    let query = json!({ "_id": device });
    let columns = ["_id", "projectId"];
    let found = find_one(
        ctx.service,
        "NetworkDevice",
        query,
        &columns,
        &lookup_props(),
    )
    .await?;
    if found.is_some_and(|found| row_text(&found, "projectId") == Some(project)) {
        return Ok(());
    }
    Err(DbError::BadData(
        PACKET_CAPTURE_DEVICE_NOT_FOUND_MESSAGE.to_string(),
    ))
}

/// A collector's table: the rule its probe answers to, the relation the probe is written under
/// and its title, and, for a connection test, what it tests and the words when that is not the
/// project's.
pub(super) struct CollectorTable {
    pub(super) collector: Collector,
    pub(super) probe: (&'static str, &'static str),
    pub(super) tested: Option<(&'static str, &'static str, &'static str)>,
}

pub(super) fn collector_table(table: &str) -> Option<CollectorTable> {
    let collection_probe = ("collectionProbe", "Collection Probe");
    let probe = ("probe", "Probe");
    Some(match table {
        "Host" => CollectorTable {
            collector: HOST_COLLECTOR,
            probe: ("collectionProbe", "collection probe"),
            tested: None,
        },
        "HostConnectionTest" => CollectorTable {
            collector: HOST_COLLECTOR,
            probe: ("probe", "probe"),
            tested: Some(("host", "host", "The selected host does not exist.")),
        },
        "OpenStackCloud" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "OpenStackCloudCheck" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe,
            tested: Some((
                "openStackCloud",
                "OpenStack Cloud",
                "OpenStack cloud not found.",
            )),
        },
        "OpenStackCloudConnectionTest" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe,
            tested: Some(("openStackCloud", "OpenStack Cloud", "Cloud not found.")),
        },
        "StorageArrayConnection" => CollectorTable {
            collector: STORAGE_ARRAY_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "StorageArrayConnectionTest" => CollectorTable {
            collector: STORAGE_ARRAY_COLLECTOR,
            probe,
            tested: Some((
                "storageArrayConnection",
                "Connection",
                "Connection not found.",
            )),
        },
        "VMwareVCenter" => CollectorTable {
            collector: VMWARE_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "VMwareVCenterConnectionTest" => CollectorTable {
            collector: VMWARE_COLLECTOR,
            probe,
            tested: Some(("vmwareVCenter", "vCenter", "vCenter not found.")),
        },
        "XcpNgConnection" => CollectorTable {
            collector: XCP_NG_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "XcpNgConnectionTest" => CollectorTable {
            collector: XCP_NG_COLLECTOR,
            probe,
            tested: Some((
                "xcpNgConnection",
                "XCP-ng Connection",
                "XCP-ng connection not found.",
            )),
        },
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Each service's own check, on a create and on an update.
// ---------------------------------------------------------------------------------------------

/// Each Node service's own check, on a create, of the references `takeover` says it takes
/// over.
pub(crate) async fn check_create(
    ctx: HookContext<'_>,
    takeover: &Takeover,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let table = ctx.table;
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Create,
        props: &create_by.props,
    };
    if !takeover.applies_to(write) {
        return Ok(());
    }
    if let Some(scoped) = scoped(table.table_name) {
        return scoped.check_create(ctx, create_by).await;
    }
    if let Some(subject) = slo_rule_subject(table.table_name) {
        return check_slo_rule_create(ctx, create_by, subject).await;
    }
    if let Some(collector) = collector_table(table.table_name) {
        return check_collector_create(ctx, create_by, &collector).await;
    }
    let data = &create_by.data;
    let props = &create_by.props;
    let project = create_project(create_by);
    let service = ctx.service;
    match table.table_name {
        "Monitor" => check_monitor_create(ctx, create_by).await,
        "ServiceLevelObjectiveMonitorRule" => {
            check_slos(
                service,
                project.as_deref(),
                "SLO monitor rule",
                &slo_values(data),
            )
            .await
        }
        "AlertEpisodeMember" | "IncidentEpisodeMember" => {
            check_episode_member(ctx, create_by, project.as_deref()).await
        }
        "IncidentAlert" => check_incident_alert(ctx, create_by, project.as_deref()).await,
        "DatabaseServerEndpoint" => {
            let database = named(table, data, "databaseServer", "database")?;
            match (database, project) {
                (Some(database), Some(project)) if !props.is_root => {
                    check_editable_database(service, &database, &project, props).await
                }
                _ => Ok(()),
            }
        }
        "VMwareHealthRuleOverride" => {
            let Some(vcenter) = named(table, data, "vmwareVCenter", "vCenter")? else {
                return Ok(());
            };
            let refusal =
                || DbError::BadData(VMWARE_HEALTH_RULE_OVERRIDE_VCENTER_ERROR.to_string());
            let project = project.ok_or_else(refusal)?;
            let query = json!({ "_id": vcenter, "projectId": project });
            find_one(service, "VMwareVCenter", query, &["_id"], props)
                .await?
                .map(|_| ())
                .ok_or_else(refusal)
        }
        "NetworkDeviceAutoImportRule" => {
            let monitor_template = named(table, data, "monitorTemplate", "Monitor Template")?;
            if let Some(template) = monitor_template {
                let is_exclusion = data.get("isExclusion") == Some(&Value::Bool(true));
                check_import_rule_monitor_template(
                    service,
                    &template,
                    project.as_deref(),
                    is_exclusion,
                    props,
                )
                .await?;
            }
            let oid_template = named(table, data, "oidTemplate", "OID Collection Template")?;
            match oid_template {
                Some(template) => {
                    check_import_rule_oid_template(service, &template, project.as_deref(), props)
                        .await
                }
                None => Ok(()),
            }
        }
        "KubernetesCluster" => match named(table, data, "aiAccessRunner", "AI access Runner")? {
            Some(runner) => check_runner(service, &runner, project.as_deref()).await,
            None => Ok(()),
        },
        "NetworkSiteAssignmentRule" => {
            let site = named(table, data, "site", "Network Site")?;
            match (site, project) {
                (Some(site), Some(project)) => check_site(service, &site, &project).await,
                _ => Ok(()),
            }
        }
        "TelemetryIngestionTeamLabelBudget" => {
            let Some(project) = project else {
                return Ok(());
            };
            let targets = [
                ("teamId", "team", "Team", TEAM_NOT_IN_PROJECT_MESSAGE),
                ("labelId", "label", "Label", LABEL_NOT_IN_PROJECT_MESSAGE),
            ];
            for (id_column, relation, target, refusal) in targets {
                if let Some(id) = budget_target(data, id_column, relation) {
                    check_in_project(service, target, &id, &project, refusal).await?;
                }
            }
            Ok(())
        }
        "StatusPageMonitorRule" | "StatusPageMonitorGroupRule" => {
            let page = named(table, data, "statusPage", "Status Page")?;
            let group = named(table, data, "statusPageGroup", "Status Page Group")?;
            let Some(page) = page else {
                return Ok(());
            };
            check_status_page_rule(
                service,
                table,
                project.as_deref(),
                Some(&page),
                group.as_deref(),
            )
            .await
        }
        "TeamComplianceSetting" => match project {
            Some(project) => {
                check_compliance_severities(service, &project, data, &|_| Vec::new()).await
            }
            None => Ok(()),
        },
        "ProjectOIDC" | "ProjectSSO" => {
            check_sso_teams(service, project.as_deref(), data.get("teams"), &[]).await
        }
        "PacketCapture" => check_packet_capture(ctx, data, project.as_deref()).await,
        "MonitorProbe" | "NetworkDevice" | "NetworkSite" => {
            if table.table_name == "NetworkSite" {
                refuse_unreadable_ids(data, &relation_keys(table, "probe"), "Probe")?;
            }
            let probe = named(table, data, "probe", "Probe")?;
            match (probe, project) {
                (Some(probe), Some(project)) => {
                    check_attachable_probe(service, &probe, &project).await
                }
                _ => Ok(()),
            }
        }
        // TeamMember: the person a membership invites is not a member until it exists; the
        // invitation itself (TeamMemberService.onBeforeCreate) decides who may be invited.
        _ => Ok(()),
    }
}

/// The episode a person adds a record to and the record, as the person may read them
/// (AlertEpisodeMemberService's and IncidentEpisodeMemberService's
/// `checkCallerCanSeeBothEnds`).
pub(super) async fn check_episode_member(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    project: Option<&str>,
) -> Result<(), DbError> {
    let (episode, record, kind) = if ctx.table.table_name == "AlertEpisodeMember" {
        (
            ("alertEpisode", "The episode to add the alert to does not exist in this project, or you do not have access to it."),
            ("alert", "The alert to add does not exist in this project, or you do not have access to it."),
            privacy::ALERT_EPISODE,
        )
    } else {
        (
            ("incidentEpisode", "The episode to add the incident to does not exist in this project, or you do not have access to it."),
            ("incident", "The incident to add does not exist in this project, or you do not have access to it."),
            privacy::INCIDENT_EPISODE,
        )
    };
    let episode_id = named(ctx.table, &create_by.data, episode.0, "episode")?;
    let record_id = named(ctx.table, &create_by.data, record.0, record.0)?;
    let Some(project) = project else {
        return Ok(());
    };
    let props = &create_by.props;
    if let Some(id) = episode_id {
        let target = target_of(ctx.table, episode.0)?;
        check_readable_by_caller(ctx.service, target, &id, project, props, episode.1).await?;
        // assertEpisodeReached: a private episode is added to only through the teams that own
        // it, and the people named as its owners.
        let refusal = format!(
            "You do not have permission to add {}s to this episode. {PRIVATE_WRITE_REASON}",
            record.0
        );
        check_reached(ctx, kind, &id, props, refusal).await?;
    }
    if let Some(id) = record_id {
        let target = target_of(ctx.table, record.0)?;
        check_readable_by_caller(ctx.service, target, &id, project, props, record.1).await?;
    }
    Ok(())
}

/// Node's `PrivateRecordWriteCheck.reaches`, refused in `refusal`: a create of `ctx.table`, a
/// part of the private record `id` of `kind`, reaches it only through the teams that own it
/// and the people named as its owners.
pub(super) async fn check_reached(
    ctx: HookContext<'_>,
    kind: PrivateRecordKind,
    id: &str,
    props: &InteractionProps,
    refusal: String,
) -> Result<(), DbError> {
    let record = validate_uuid(id)?;
    let create = DatabaseRequestType::Create;
    if ctx
        .service
        .private_record_reached(ctx.table, create, record, kind, props)
        .await?
    {
        return Ok(());
    }
    Err(DbError::NotAuthorized(refusal))
}

/// IncidentAlertService's check of the incident and the alert a link names: as the person may
/// read them, then held to the project for everyone.
pub(super) async fn check_incident_alert(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    project: Option<&str>,
) -> Result<(), DbError> {
    let incident = named(ctx.table, &create_by.data, "incident", "incident")?;
    let alert = named(ctx.table, &create_by.data, "alert", "alert")?;
    let Some(project) = project else {
        return Ok(());
    };
    if !create_by.props.is_root {
        let reads = [
            (
                incident.as_deref(),
                "Incident",
                "The incident to link does not exist in this project, or you do not have access to it.",
            ),
            (
                alert.as_deref(),
                "Alert",
                "The alert to link does not exist in this project, or you do not have access to it.",
            ),
        ];
        for (id, target, refusal) in reads {
            if let Some(id) = id {
                check_readable_by_caller(
                    ctx.service,
                    target,
                    id,
                    project,
                    &create_by.props,
                    refusal,
                )
                .await?;
            }
        }
        // A link is as much a part of the alert as of the incident: a private alert is linked
        // only with the permission of a team that owns it, or of a person who does. The
        // incident's side is held by its own parent rule, in PgService.
        if let Some(alert) = alert.as_deref() {
            let refusal = format!(
                "You do not have permission to link this alert to an incident. {}",
                private_parent_write_reason("alert")
            );
            check_reached(ctx, privacy::ALERT, alert, &create_by.props, refusal).await?;
        }
    }
    let references: Vec<ProjectScopedReference> = [(incident, "Incident"), (alert, "Alert")]
        .into_iter()
        .filter_map(|(id, model)| id.map(|id| ProjectScopedReference::new(model, id, model)))
        .collect();
    validate_references_belong_to_project(
        ctx.service,
        Some(project),
        &references,
        Some("incident alert link"),
    )
    .await
}

/// A collector's probe, and a connection test's tested connection, on a create.
pub(super) async fn check_collector_create(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    collector: &CollectorTable,
) -> Result<(), DbError> {
    let data = &create_by.data;
    let probe = named(ctx.table, data, collector.probe.0, collector.probe.1)?;
    let tested = collector
        .tested
        .map(|(relation, title, refusal)| {
            named(ctx.table, data, relation, title).map(|id| (relation, id, refusal))
        })
        .transpose()?;
    let Some(project) = create_project(create_by) else {
        return Ok(());
    };
    if let Some(probe) = probe {
        check_collecting_probe(ctx.service, &probe, &project, collector.collector).await?;
    }
    if let Some((relation, Some(id), refusal)) = tested {
        let target = target_of(ctx.table, relation)?;
        check_in_project(ctx.service, target, &id, &project, refusal).await?;
    }
    Ok(())
}

/// Each Node service's own check, on an update, of the references it takes over: what the
/// update names, in each project whose rows it writes.
pub(crate) async fn check_update(
    ctx: HookContext<'_>,
    takeover: &Takeover,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let table = ctx.table;
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Update,
        props: &update_by.props,
    };
    if !takeover.applies_to(write) {
        return Ok(());
    }
    if let Some(scoped) = scoped(table.table_name) {
        return scoped.check_update(ctx, update_by).await;
    }
    if let Some(subject) = slo_rule_subject(table.table_name) {
        return check_slo_rule_update(ctx, update_by, subject).await;
    }
    let service = ctx.service;
    match table.table_name {
        "Monitor" => check_monitor_update(ctx, update_by).await,
        "NetworkDeviceAutoImportRule" => {
            let data = update_by.data.clone();
            let props = update_by.props.clone();
            if let Some(template) = named(table, &data, "oidTemplate", "OID Collection Template")? {
                check_import_rule_oid_template(
                    service,
                    &template,
                    tenant(&props).as_deref(),
                    &props,
                )
                .await?;
            }
            let Some(template) = named(table, &data, "monitorTemplate", "Monitor Template")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &["isExclusion"], &[]).await?;
            for row in &rows {
                let project =
                    tenant(&props).or_else(|| row_text(row, "projectId").map(String::from));
                let is_exclusion = data.get("isExclusion").or_else(|| row.get("isExclusion"))
                    == Some(&Value::Bool(true));
                check_import_rule_monitor_template(
                    service,
                    &template,
                    project.as_deref(),
                    is_exclusion,
                    &props,
                )
                .await?;
            }
            Ok(())
        }
        "KubernetesCluster" => {
            let Some(runner) = named(table, &update_by.data, "aiAccessRunner", "AI access Runner")?
            else {
                return Ok(());
            };
            let projects = projects_to_check_update_in(ctx, update_by).await?;
            if projects.is_empty() {
                return check_runner(service, &runner, None).await;
            }
            for project in projects {
                check_runner(service, &runner, Some(&project)).await?;
            }
            Ok(())
        }
        "NetworkSiteAssignmentRule" => {
            let Some(site) = named(table, &update_by.data, "site", "Network Site")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_site(service, &site, &project).await?;
            }
            Ok(())
        }
        "StatusPageMonitorRule" | "StatusPageMonitorGroupRule" => {
            let Some(group) = named(
                table,
                &update_by.data,
                "statusPageGroup",
                "Status Page Group",
            )?
            else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &["statusPageId"], &[]).await?;
            for row in &rows {
                let project = project_to_check_row_in(&update_by.props, row);
                check_status_page_rule(
                    service,
                    table,
                    project.as_deref(),
                    row_text(row, "statusPageId"),
                    Some(&group),
                )
                .await?;
            }
            Ok(())
        }
        "TeamComplianceSetting" => {
            let names = ["incidentSeverities", "alertSeverities"]
                .iter()
                .any(|list| {
                    !list_ids(&update_by.data, list, &added_to(update_by, list)).is_empty()
                });
            if !names {
                return Ok(());
            }
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            let added = |list: &str| added_to(update_by, list);
            for project in distinct_projects(&rows) {
                check_compliance_severities(service, &project, &update_by.data, &added).await?;
            }
            Ok(())
        }
        "ProjectOIDC" | "ProjectSSO" => {
            let added = added_to(update_by, "teams");
            let teams = update_by.data.get("teams").cloned();
            if teams.as_ref().is_none_or(Value::is_null) && added.is_empty() {
                return Ok(());
            }
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for row in &rows {
                let project = row_text(row, "projectId");
                check_sso_teams(service, project, teams.as_ref(), &added).await?;
            }
            Ok(())
        }
        "NetworkDevice" | "NetworkSite" => {
            let keys = relation_keys(table, "probe");
            if table.table_name == "NetworkSite" {
                refuse_unreadable_ids(&update_by.data, &keys, "Probe")?;
            }
            let Some(probe) = named(table, &update_by.data, "probe", "Probe")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_attachable_probe(service, &probe, &project).await?;
            }
            Ok(())
        }
        name => {
            let Some(collector) = collector_table(name) else {
                // The rest take no update of what they check (OneUptime's own excepted): a
                // connection test's probe and what it tests, a capture's probe and device, an
                // override's vCenter, a budget's team or label, a membership's person.
                return Ok(());
            };
            let (relation, title) = collector.probe;
            if !is_present(&update_by.data, &relation_keys(table, relation)) {
                return Ok(());
            }
            let Some(probe) = named(table, &update_by.data, relation, title)? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_collecting_probe(service, &probe, &project, collector.collector).await?;
            }
            Ok(())
        }
    }
}

/// The base hooks of every table whose Node service checks some of its references itself: it
/// says which (`relations_checked_by_service`, `lists_checked_by_service`), and checks them as
/// the service does, after the project check.
#[derive(Debug, Clone, Copy)]
pub struct ServiceReferenceHooks {
    pub(super) takeover: &'static Takeover,
}

#[async_trait]
impl ModelHooks for ServiceReferenceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_create(ctx, self.takeover, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_update(ctx, self.takeover, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    fn relations_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        if self.takeover.applies_to(write) {
            self.takeover.relations.to_vec()
        } else {
            Vec::new()
        }
    }

    fn lists_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        if self.takeover.applies_to(write) {
            self.takeover.lists.to_vec()
        } else {
            Vec::new()
        }
    }
}

/// Whether `table_name` has a service-level reference check entry in `TAKEOVERS`.
pub fn has_takeover(table_name: &str) -> bool {
    takeover_for(table_name).is_some()
}

/// Looks up the `Takeover` entry for `table_name`, if any.
pub(crate) fn takeover_for(table_name: &str) -> Option<&'static Takeover> {
    TAKEOVERS.iter().find(|entry| entry.table == table_name)
}

/// Runs the service's own create-time reference check (`ServiceReferenceHooks::on_before_create`)
/// for `ctx.table` on `create_by` (#14245).
///
/// A table whose own `on_before_create` fills in references before checking them (such as
/// `Incident` applying an `IncidentTemplate` before taking its incident number) overrides
/// `ModelHooks::takes_over_base_on_before_create` to return `true` and calls this function once
/// template defaults are applied. No-op for tables not in `TAKEOVERS`.
pub async fn check_create_for_table(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let Some(takeover) = takeover_for(ctx.table.table_name) else {
        return Ok(());
    };
    check_create(ctx, takeover, create_by).await
}

/// Runs the service's own update-time reference check for `ctx.table` on `update_by`.
/// No-op for tables not in `TAKEOVERS`.
pub async fn check_update_for_table(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(takeover) = takeover_for(ctx.table.table_name) else {
        return Ok(());
    };
    check_update(ctx, takeover, update_by).await
}

/// Refuses `probe` where a save of a record of `table` in `project` that names it would.
pub async fn check_probe_may_collect(
    service: &PgService,
    table: &str,
    probe: &str,
    project: &str,
) -> Result<(), DbError> {
    match collector_table(table) {
        Some(found) => check_collecting_probe(service, probe, project, found.collector).await,
        None => Ok(()),
    }
}

/// Puts each service's own reference checks under its table's own hooks in `registry`.
pub fn register_service_reference_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for takeover in &TAKEOVERS {
        registry.register_base(takeover.table, Arc::new(ServiceReferenceHooks { takeover }))?;
    }
    Ok(())
}
