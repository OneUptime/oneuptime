use super::owners_and_billing::*;
use super::*;
use crate::props::{DatabaseRequestType, PlanType};
use ou_schema_ir::find_pg_table;

use ou_schema_ir::SchemaIrDocument;
use std::collections::BTreeSet;
use std::path::Path;

/// A picture pasted into Markdown is shown by a Markdown column or by a custom field, and a record
/// shows those of its columns first, in the model's own order.
#[test]
fn every_record_that_can_show_a_picture_in_markdown_is_known() -> Result<(), String> {
    let table = |name| find_table(name).ok_or(format!("no {name}"));
    assert_eq!(
        markdown_columns(table("Incident")?),
        [
            "description",
            "rootCause",
            "postmortemNote",
            "remediationNotes"
        ]
    );
    let (mut with_columns, mut with_fields_alone) = (0, Vec::new());
    for table in pg_tables() {
        let columns = markdown_columns(table);
        let is_markdown = |column: &&PgColumnDescriptor| column.column_type == Some("Markdown");
        let known = table.columns().iter().filter(is_markdown).count();
        assert_eq!(columns.len(), known, "{}", table.table_name);
        // A model that gains custom fields has to be listed with the table that defines them.
        let definitions = custom_field_definition_table(table);
        let holds_fields = find_column(table, CUSTOM_FIELDS_COLUMN).is_some();
        assert_eq!(definitions.is_some(), holds_fields, "{}", table.table_name);
        if let Some(definitions) = definitions {
            let definitions = find_table(definitions).ok_or(definitions)?;
            assert!(find_column(definitions, "customFieldType").is_some());
        }
        assert_eq!(
            can_show_markdown_files(table),
            holds_fields || !columns.is_empty(),
            "{}",
            table.table_name
        );
        if !columns.is_empty() {
            with_columns += 1;
        } else if holds_fields {
            with_fields_alone.push(table.table_name);
        }
    }
    assert_eq!(with_columns, 75);
    assert_eq!(
        with_fields_alone,
        [
            "InventoryItem",
            "Monitor",
            "MonitorTemplate",
            "OnCallDutyPolicy",
            "ProjectUserProfile",
            "Service",
            "Team"
        ]
    );
    Ok(())
}

#[test]
fn metadata_registries_cover_real_schema_ir_tables() -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_pg_table("Incident").ok_or("missing Incident")?;
    assert!(is_retired_column(incident, "deletedByUserId"));
    assert!(is_retired_column(incident, "deletedByUser"));
    assert!(!is_retired_column(incident, "title"));
    assert!(is_excluded_for_read("_id"));
    assert!(is_excluded_for_read("createdAt"));
    assert!(!is_excluded_for_read("title"));
    assert_eq!(
        operational_wildcard_for(incident, DatabaseRequestType::Read),
        Some("ReadAllOperationalResources")
    );
    assert_eq!(
        operational_wildcard_for(incident, DatabaseRequestType::Update),
        Some("EditAllOperationalResources")
    );
    assert!(list_relation_columns(incident).contains(&"labels"));
    let labels_rel = find_relation(incident, "labels").ok_or("missing labels rel")?;
    assert_eq!(
        join_table_columns(incident, labels_rel),
        ("incidentId".to_string(), "labelId".to_string())
    );
    // A list whose join table names its columns its own way.
    let fleets = find_pg_table("IoTFleet").ok_or("missing IoTFleet")?;
    let fleet_labels = find_relation(fleets, "labels").ok_or("missing labels rel")?;
    assert_eq!(
        join_table_columns(fleets, fleet_labels),
        ("iotFleetId".to_string(), "labelId".to_string())
    );
    assert_eq!(
        target_table_of(labels_rel).map(|t| t.table_name),
        Some("Label")
    );

    let project = find_pg_table("Project").ok_or("missing Project")?;
    assert_eq!(
        operational_wildcard_for(project, DatabaseRequestType::Read),
        None
    );

    // CountByGroup column rules
    let id_col = incident.find_column("_id").ok_or("missing _id")?;
    assert!(!is_count_by_group_column(id_col));
    let state_col = incident
        .find_column("currentIncidentStateId")
        .ok_or("missing currentIncidentStateId")?;
    assert!(is_count_by_group_column(state_col));
    assert!(!is_server_owned_on_create(state_col));
    // An incident's state an update writes is held to its timeline's rule and recorded on
    // it, and a monitor's status is a status event, so their update permissions say who may
    // write them.
    assert!(!is_server_owned_on_update(incident, state_col));
    let monitor = find_pg_table("Monitor").ok_or("missing Monitor")?;
    let status_col = monitor
        .find_column("currentMonitorStatusId")
        .ok_or("missing currentMonitorStatusId")?;
    assert!(!is_server_owned_on_create(status_col));
    assert!(!is_server_owned_on_update(monitor, status_col));
    assert!(!status_col.update_permissions().is_empty());
    // No permission may update a timeline row's end, which OneUptime writes.
    let timeline = find_pg_table("IncidentStateTimeline").ok_or("missing timeline")?;
    let ends_at_col = timeline.find_column("endsAt").ok_or("missing endsAt")?;
    assert!(!is_server_owned_on_create(ends_at_col));
    assert!(is_server_owned_on_update(timeline, ends_at_col));

    let created_at = incident
        .find_column("createdAt")
        .ok_or("missing createdAt")?;
    assert!(is_server_owned_on_create(created_at));
    assert!(is_server_owned_on_update(incident, created_at));

    // Computed columns with empty update permissions stay server-owned on update,
    // while computed columns that grant update permissions (for hook-derived writes)
    // defer to their update permissions.
    let incident_number = incident
        .find_column("incidentNumber")
        .ok_or("missing incidentNumber")?;
    assert!(is_server_owned_on_create(incident_number));
    assert!(is_server_owned_on_update(incident, incident_number));

    let template = find_table("IncidentTemplate").ok_or("missing IncidentTemplate")?;
    let is_scoped = template
        .find_column("isScopedToStatusPages")
        .ok_or("missing isScopedToStatusPages")?;
    assert!(is_server_owned_on_create(is_scoped));
    assert!(!is_server_owned_on_update(template, is_scoped));

    // List order registry (5 numbered + 40 @ListOrderColumn = 45)
    assert_eq!(LIST_ORDER_SPECS.len(), 45);
    assert_eq!(
        LIST_ORDER_SPECS
            .iter()
            .filter(|spec| spec.is_numbered_list)
            .count(),
        5
    );
    let esc = list_order_spec("OnCallDutyPolicyEscalationRule").ok_or("esc")?;
    assert!(esc.is_numbered_list);
    assert_eq!(esc.column, "order");
    let site_rule = list_order_spec("NetworkSiteAssignmentRule").ok_or("site")?;
    assert!(site_rule.descending);
    assert_eq!(site_rule.column, "priority");
    assert!(list_order_spec("Incident").is_none());

    // OwnerTableRegistry & LinkTableRelation
    assert!(OwnerTableRegistry::ALL.len() >= 42);
    let inc_owner = OwnerTableRegistry::get("Incident").ok_or("inc owner")?;
    assert_eq!(inc_owner.owner_user_table, "IncidentOwnerUser");
    assert_eq!(inc_owner.owner_team_table, "IncidentOwnerTeam");
    assert_eq!(inc_owner.fk_column, "incidentId");
    assert!(!inc_owner.owned_scope_leaves_reads);
    assert!(OwnerTableRegistry::has_owner_tables("Monitor"));
    assert!(!OwnerTableRegistry::has_owner_tables("Label"));
    let probe_owner = OwnerTableRegistry::get("Probe").ok_or("probe owner")?;
    assert!(probe_owner.owned_scope_leaves_reads);

    let members_link = find_link_table_relation("Team", "members").ok_or("team members")?;
    assert_eq!(members_link.link_table, "TeamMember");
    assert!(find_link_table_relation("Incident", "members").is_none());

    // BillingPlanGateRegistry
    let mut billing = BillingPlanGateRegistry::default();
    let scim_gate = billing.get("ProjectSCIM").ok_or("scim gate")?;
    assert_eq!(
        scim_gate.required_for(DatabaseRequestType::Create),
        Some(PlanType::Scale)
    );
    let sp_scim_gate = billing
        .get("StatusPageSCIM")
        .ok_or("status page scim gate")?;
    assert_eq!(
        sp_scim_gate.required_for(DatabaseRequestType::Create),
        Some(PlanType::Scale)
    );
    let ai_gate = billing.get("AIAgent").ok_or("ai gate")?;
    assert_eq!(ai_gate.required_for(DatabaseRequestType::Read), None);
    assert_eq!(
        ai_gate.required_for(DatabaseRequestType::Create),
        Some(PlanType::Growth)
    );
    assert_eq!(
        ai_gate.required_for(DatabaseRequestType::Update),
        Some(PlanType::Growth)
    );
    assert_eq!(ai_gate.required_for(DatabaseRequestType::Delete), None);
    billing.register(
        "CustomTable",
        BillingPlanGate {
            create: Some(PlanType::Scale),
            ..BillingPlanGate::default()
        },
    );
    assert_eq!(
        billing
            .get("CustomTable")
            .and_then(|g| g.required_for(DatabaseRequestType::Create)),
        Some(PlanType::Scale)
    );

    // ParentAccessRule (@CanAccessIfCanReadOn + owner tables)
    let inc_feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
    let feed_rule = parent_access_rule(inc_feed).ok_or("feed parent")?;
    assert_eq!(feed_rule.parent_table, "Incident");
    assert_eq!(feed_rule.parent_fk_column, "incidentId");
    let inc_owner_u = find_pg_table("IncidentOwnerUser").ok_or("IncidentOwnerUser")?;
    let owner_rule = parent_access_rule(inc_owner_u).ok_or("owner parent")?;
    assert_eq!(owner_rule.parent_table, "Incident");
    assert!(parent_access_rule(incident).is_none());

    // OwnerOnlyColumn & ScopeExempt & join FK helper
    assert!(is_owner_only_column("UserSMS", "phone"));
    assert!(is_owner_only_column("UserWebhook", "secret"));
    assert!(!is_owner_only_column("UserSMS", "name"));
    assert!(!is_owner_only_column("Incident", "title"));
    assert!(is_scope_exempt_permission("ProjectOwner"));
    assert!(is_scope_exempt_permission("BillingViewer"));
    assert!(!is_scope_exempt_permission("ReadIncident"));
    assert_eq!(table_name_to_join_fk("AIAgent"), "aiAgentId");
    assert_eq!(table_name_to_join_fk("Incident"), "incidentId");
    assert_eq!(table_name_to_join_fk(""), "id");

    Ok(())
}

#[test]
fn a_name_no_table_has_is_searched_for_and_not_found() {
    assert_eq!(find_table("AIAgent").map(|t| t.table_name), Some("AIAgent"));
    assert!(find_table("NoSuchTable").is_none());
    assert!(find_table("").is_none());
}

fn rule(relation: &str, fk: &str, parent: &str) -> Option<ParentAccessRule> {
    Some(ParentAccessRule {
        parent_relation: relation.to_string(),
        parent_fk_column: fk.to_string(),
        parent_table: parent.to_string(),
    })
}

#[test]
fn the_user_a_row_belongs_to_is_the_column_its_node_model_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let ir_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
    let doc = SchemaIrDocument::from_gzip_path(&ir_path)?;

    let mut declared_count = 0usize;
    for model in &doc.postgres_models {
        let expected = model.current_user_can_access_column_by.as_deref();
        if let Some(col) = expected {
            declared_count += 1;
            let table = find_table(&model.table_name).ok_or(model.table_name.as_str())?;
            assert!(
                find_column(table, col).is_some(),
                "{}.{col}",
                model.table_name
            );
        }
        assert_eq!(
            current_user_column(&model.table_name),
            expected,
            "current_user_column mismatch for {}",
            model.table_name
        );
    }
    assert!(declared_count >= 28);

    // TableView.ts: @CurrentUserCanAccessRecordBy("createdByUserId"); User.ts: "_id".
    assert_eq!(current_user_column("TableView"), Some("createdByUserId"));
    assert_eq!(current_user_column("User"), Some("_id"));
    assert_eq!(current_user_column("UserEmail"), Some("userId"));
    // A model that declares none, though it has a userId column.
    assert_eq!(current_user_column("IncidentOwnerUser"), None);
    // Every model a caller may read, change or delete as themselves names its column.
    for table in ou_schema_ir::pg_tables() {
        let as_themselves = [
            table.read_permissions(),
            table.update_permissions(),
            table.delete_permissions(),
        ]
        .iter()
        .any(|perms| perms.contains(&"CurrentUser"));
        assert!(
            !as_themselves || current_user_column(table.table_name).is_some(),
            "{}",
            table.table_name
        );
    }
    Ok(())
}

#[test]
fn parent_rules_are_the_ones_the_node_models_declare() -> Result<(), Box<dyn std::error::Error>> {
    let ir_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
    let doc = SchemaIrDocument::from_gzip_path(&ir_path)?;

    let mut single_parent_count = 0usize;
    let mut multi_parent_count = 0usize;
    for model in &doc.postgres_models {
        let table = find_table(&model.table_name).ok_or(model.table_name.as_str())?;
        match model.can_access_if_can_read_on.as_deref() {
            Some(rel_name) => {
                let rel = find_relation(table, rel_name)
                    .ok_or_else(|| format!("{}.{rel_name} relation missing", model.table_name))?;
                if rel.relation_type == "many-to-many" {
                    multi_parent_count += 1;
                    assert_eq!(parent_access_rule(table), None, "{}", model.table_name);
                    let list_rule = parent_list_rule(table)
                        .ok_or_else(|| format!("{} missing parent_list_rule", model.table_name))?;
                    assert_eq!(list_rule.parent_relation, rel_name);
                    assert_eq!(list_rule.parent_table, rel.target_table);
                } else {
                    single_parent_count += 1;
                    let access_rule = parent_access_rule(table).ok_or_else(|| {
                        format!("{} missing parent_access_rule", model.table_name)
                    })?;
                    assert_eq!(access_rule.parent_relation, rel_name);
                    assert_eq!(access_rule.parent_table, rel.target_table);
                    assert_eq!(parent_list_rule(table), None, "{}", model.table_name);
                }
            }
            None => {
                assert_eq!(parent_access_rule(table), None, "{}", model.table_name);
                assert_eq!(parent_list_rule(table), None, "{}", model.table_name);
            }
        }
    }
    assert!(single_parent_count >= 218);
    assert!(multi_parent_count >= 2);

    // StatusPageOIDC.ts: @CanAccessIfCanReadOn("statusPage").
    let oidc = find_table("StatusPageOIDC").ok_or("StatusPageOIDC")?;
    assert_eq!(
        parent_access_rule(oidc),
        rule("statusPage", "statusPageId", "StatusPage")
    );
    // These models declare none: reading them needs no read on a parent.
    for child in [
        "MonitorSecret",
        "OnCallDutyPolicyScheduleLayer",
        "OnCallDutyPolicyScheduleLayerUser",
    ] {
        let table = find_table(child).ok_or(child)?;
        assert_eq!(parent_access_rule(table), None, "{child}");
    }
    // StatusPageAnnouncement.ts names a many-to-many parent ("statusPages").
    let announcement = find_table("StatusPageAnnouncement").ok_or("announcement")?;
    assert_eq!(
        find_relation(announcement, "statusPages").map(|r| r.relation_type),
        Some("many-to-many")
    );
    assert_eq!(parent_access_rule(announcement), None);
    assert!(parent_list_rule(announcement).is_some());
    Ok(())
}

#[test]
fn owner_table_registry_covers_every_owner_table_pair_in_schema() {
    let all_tables: BTreeSet<&str> = ou_schema_ir::pg_tables()
        .iter()
        .map(|t| t.table_name)
        .collect();
    let expected_resources: BTreeSet<String> = all_tables
        .iter()
        .filter_map(|name| name.strip_suffix("OwnerUser"))
        .filter(|base| all_tables.contains(format!("{base}OwnerTeam").as_str()))
        .map(str::to_string)
        .collect();
    let registered_resources: BTreeSet<String> = OwnerTableRegistry::ALL
        .iter()
        .map(|entry| entry.table_name.to_string())
        .collect();

    assert_eq!(
        registered_resources.len(),
        OwnerTableRegistry::ALL.len(),
        "duplicate resource entry in OwnerTableRegistry::ALL"
    );
    assert_eq!(
        registered_resources, expected_resources,
        "OwnerTableRegistry::ALL must match every *OwnerUser / *OwnerTeam pair in the schema"
    );
    for entry in OwnerTableRegistry::ALL {
        assert!(
            all_tables.contains(entry.table_name),
            "{}",
            entry.table_name
        );
        assert!(
            all_tables.contains(entry.owner_user_table),
            "{}",
            entry.owner_user_table
        );
        assert!(
            all_tables.contains(entry.owner_team_table),
            "{}",
            entry.owner_team_table
        );
    }
}

#[test]
fn owner_only_columns_account_for_every_project_scoped_user_table() {
    // Project-scoped `User*` tables that hold preferences, rules, logs, or SSO links rather than
    // private notification destination addresses/tokens guarded by `@OwnerOnlyColumn`.
    const NON_CONTACT_USER_TABLES: &[&str] = &[
        "UserIncomingCallNumber",
        "UserNotificationEmailRollupBatch",
        "UserNotificationEmailRollupItem",
        "UserNotificationEmailRollupSetting",
        "UserNotificationRule",
        "UserNotificationSetting",
        "UserOnCallCalendarFeed",
        "UserOnCallLog",
        "UserOnCallLogTimeline",
        "UserOnCallShiftReminder",
        "UserOnCallShiftReminderLog",
        "UserProjectSsoConsent",
        "UserProjectSsoIdentity",
    ];

    let listed: BTreeSet<&str> = OWNER_ONLY_COLUMNS.iter().map(|&(t, _)| t).collect();
    let exempt: BTreeSet<&str> = NON_CONTACT_USER_TABLES.iter().copied().collect();
    assert!(
        listed.is_disjoint(&exempt),
        "table appears in both OWNER_ONLY_COLUMNS and NON_CONTACT_USER_TABLES"
    );

    let schema_user_tables: BTreeSet<&str> = ou_schema_ir::pg_tables()
        .iter()
        .filter(|t| t.table_name.starts_with("User") && t.find_column("projectId").is_some())
        .map(|t| t.table_name)
        .collect();
    let covered: BTreeSet<&str> = listed.union(&exempt).copied().collect();
    assert_eq!(
        covered, schema_user_tables,
        "a project-scoped User* table is neither in OWNER_ONLY_COLUMNS nor NON_CONTACT_USER_TABLES"
    );
}

#[test]
fn billing_plan_gate_registry_matches_schema_ir_and_scim_scale_access(
) -> Result<(), Box<dyn std::error::Error>> {
    let ir_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
    let doc = SchemaIrDocument::from_gzip_path(&ir_path)?;
    let registry = BillingPlanGateRegistry::default();

    let parse_opt = |raw: Option<&str>| -> Option<PlanType> { raw.and_then(PlanType::parse) };
    let mut expected_tables = 0usize;
    let mut expected_columns = 0usize;

    for model in &doc.postgres_models {
        if let Some(ref tb) = model.table_billing_access_control {
            expected_tables += 1;
            let expected_gate = BillingPlanGate {
                create: parse_opt(tb.create.as_deref()),
                read: parse_opt(tb.read.as_deref()),
                update: parse_opt(tb.update.as_deref()),
                delete: parse_opt(tb.delete.as_deref()),
            };
            assert_eq!(
                registry.get(&model.table_name),
                Some(expected_gate),
                "table billing gate mismatch for {}",
                model.table_name
            );
            assert_eq!(
                registry.is_readable_below_plan(&model.table_name),
                tb.readable_below_plan,
                "readableBelowPlan mismatch for {}",
                model.table_name
            );
            assert_eq!(
                registry.delete_stays_gated(&model.table_name),
                tb.delete_stays_gated,
                "deleteStaysGated mismatch for {}",
                model.table_name
            );
        }
        for col in &model.columns {
            if let Some(ref cb) = col.billing_access_control {
                expected_columns += 1;
                let expected_col = ColumnBillingPlanGate {
                    create: parse_opt(cb.create.as_deref()),
                    read: parse_opt(cb.read.as_deref()),
                    update: parse_opt(cb.update.as_deref()),
                };
                assert_eq!(
                    registry.get_column(&model.table_name, &col.name),
                    Some(expected_col),
                    "column billing gate mismatch for {}.{}",
                    model.table_name,
                    col.name
                );
            }
        }
    }

    assert_eq!(registry.table_count(), expected_tables);
    assert_eq!(registry.column_count(), expected_columns);
    assert!(expected_tables >= 111);
    assert!(expected_columns >= 80);

    // Verify strict plan tier ordering Free < Growth < Scale < Enterprise.
    assert!(PlanType::Free < PlanType::Growth);
    assert!(PlanType::Growth < PlanType::Scale);
    assert!(PlanType::Scale < PlanType::Enterprise);

    // Both ProjectSCIM and StatusPageSCIM require Scale (so Scale & Enterprise are allowed,
    // while Free & Growth are refused).
    for scim_table in ["ProjectSCIM", "StatusPageSCIM"] {
        let gate = registry.get(scim_table).ok_or(scim_table)?;
        let req = gate
            .required_for(DatabaseRequestType::Create)
            .ok_or("expected Scale requirement")?;
        assert_eq!(req, PlanType::Scale);
        assert!(!PlanType::Free.satisfies(req));
        assert!(!PlanType::Growth.satisfies(req));
        assert!(PlanType::Scale.satisfies(req));
        assert!(PlanType::Enterprise.satisfies(req));
        assert!(registry.is_readable_below_plan(scim_table));
        assert!(!registry.delete_stays_gated(scim_table));
    }

    // ApiKeyPermission is the one table where delete stays gated.
    assert!(registry.delete_stays_gated("ApiKeyPermission"));
    Ok(())
}
