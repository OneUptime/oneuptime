//! The records a write names are records its caller may read (Node's `RelationListPermission`):
//! which lists and fields that holds, swept over every model as Node's
//! `RelationListReadCoverage` swept them, and the callers no signed-in person is. The Dashboard's
//! own requests are in `ou-model-hooks`' `permissions` tests.

use ou_db_pg::named_records::{
    is_named_only_when_read, is_read_per_record, named_relations, CREDENTIAL_SETTINGS,
    NAMED_ONLY_BY_TABLE_READERS,
};
use ou_db_pg::{
    find_column, find_table, parent_access_rule, parent_list_rule, project_reference_table,
    refusal_message, DbError, InMemoryPgExecutor, InteractionProps, PgRow, PgService,
    PgServiceConfig, PlanType, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_schema_ir::{pg_tables, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The records a list may name without the caller's read of them: every member of the project
/// reads them, and the reference checks hold them to the project (a person to its members, a
/// file to its own project's). A model a list comes to name is weighed here before it is added.
const LISTED_AS_A_WHOLE_TABLE: [&str; 10] = [
    "AlertSeverity",
    "Domain",
    "File",
    "IncidentPostmortemTemplate",
    "IncidentRole",
    "IncidentSeverity",
    "Label",
    "MonitorStatus",
    "Team",
    "User",
];

/// The same, of a field that names one record: the project's settings, and a person's own
/// notification methods, which a rule of somebody else may not name.
const NAMED_AS_A_WHOLE_TABLE: [&str; 42] = [
    "AlertGroupingRule",
    "AlertSeverity",
    "AlertState",
    "CloudCostView",
    "CustomNotificationChannel",
    "CustomRole",
    "DetectionRule",
    "Domain",
    "File",
    "HolidayCalendar",
    "HostCollectorConfig",
    "IncidentGroupingRule",
    "IncidentPostmortemStatus",
    "IncidentRole",
    "IncidentSeverity",
    "IncidentSlaRule",
    "IncidentState",
    "Label",
    "LogPipeline",
    "MonitorStatus",
    "NetworkDeviceOidTemplate",
    "NetworkDeviceRole",
    "NetworkSiteType",
    "ScheduledMaintenanceState",
    "SecurityCasePriority",
    "SecurityCaseStatus",
    "SecurityPlaybook",
    "SecurityWatchlist",
    "StatusPageSubscriberNotificationTemplate",
    "Team",
    "TracePipeline",
    "User",
    "UserCall",
    "UserEmail",
    "UserMattermost",
    "UserMicrosoftTeams",
    "UserPush",
    "UserSMS",
    "UserSlack",
    "UserTelegram",
    "UserWebhook",
    "UserWhatsApp",
];

/// The lists and fields whose records the table's own service holds to the project, whoever
/// writes them, instead of the check of every other write.
const HELD_BY_THEIR_SERVICE: [(&str, &str); 6] = [
    // The teams a connection adds people to: `ProviderTeamGrantHooks`.
    ("ProjectSCIM", "teams"),
    // An SLO's owners: `slo_owners`.
    ("ServiceLevelObjectiveOwnerTeam", "serviceLevelObjective"),
    ("ServiceLevelObjectiveOwnerTeam", "team"),
    ("ServiceLevelObjectiveOwnerUser", "serviceLevelObjective"),
    ("ServiceLevelObjectiveOwnerUser", "user"),
    // The priority a person is told from: `UserNotificationSettingHooks`.
    ("UserNotificationSetting", "minimumSecurityCasePriority"),
];

/// The tables no workflow step writes, although a workflow may start with one of their records.
const WRITTEN_BY_NO_STEP: [&str; 1] = ["IncomingCallLog"];

/// The lists (`true`) or fields of `table` that name records, but the tenant.
fn naming_records(
    table: &'static PgTableDescriptor,
    lists: bool,
) -> impl Iterator<Item = &'static PgRelationDescriptor> {
    table.relations().iter().filter(move |relation| {
        (relation.relation_type == "many-to-many") == lists
            && (lists || relation.join_column.is_some())
            && (lists || relation.join_column != table.tenant_column)
    })
}

/// Who may write `relation` of `table`, by its own name or by its ID column's.
fn writers(
    table: &'static PgTableDescriptor,
    relation: &'static PgRelationDescriptor,
) -> BTreeSet<&'static str> {
    let key = relation
        .join_column
        .and_then(|column| find_column(table, column));
    let by_key = key
        .into_iter()
        .flat_map(|column| [column.create_permissions(), column.update_permissions()]);
    [relation.create_permissions(), relation.update_permissions()]
        .into_iter()
        .chain(by_key)
        .flatten()
        .copied()
        .collect()
}

/// Every list (`true`) or field of `table` a write may name records in, but the parent it is read
/// through and the tenant: its name, and the table of its records.
fn writable(table: &'static PgTableDescriptor, lists: bool) -> Vec<(&'static str, &'static str)> {
    let parents = [
        parent_access_rule(table).map(|rule| rule.parent_relation),
        parent_list_rule(table).map(|rule| rule.parent_relation),
    ];
    naming_records(table, lists)
        .filter(|relation| {
            !parents
                .iter()
                .flatten()
                .any(|parent| parent == relation.property_name)
        })
        .filter(|relation| !writers(table, relation).is_empty())
        .map(|relation| (relation.property_name, relation.target_table))
        .collect()
}

/// Every list and field in which a caller of the API, or a step of their workflow, may name a
/// record of a project or a person, but the row's own person: only that person makes the row.
fn named_by_callers(
    table: &'static PgTableDescriptor,
) -> impl Iterator<Item = &'static PgRelationDescriptor> {
    let by_steps = (table.workflow_create || table.workflow_update)
        && !WRITTEN_BY_NO_STEP.contains(&table.table_name);
    let of_a_project = |relation: &PgRelationDescriptor| {
        relation.target_table == "User"
            || find_table(relation.target_table).is_some_and(|named| named.tenant_column.is_some())
    };
    [true, false]
        .into_iter()
        .flat_map(move |lists| naming_records(table, lists))
        .filter(move |relation| {
            let writers = writers(table, relation);
            // Who did something to a record is OneUptime's to say.
            let is_stamp = writers.is_empty() && relation.property_name.ends_with("ByUser");
            let is_own = relation.target_table == "User" && writers.iter().eq(&["CurrentUser"]);
            of_a_project(relation) && !is_stamp && !is_own && (by_steps || !writers.is_empty())
        })
}

/// The tables the writable lists, or fields, name without the caller's read of them; every other
/// one is asked about.
fn named_without_a_read(lists: bool) -> BTreeSet<&'static str> {
    let mut tables = BTreeSet::new();
    for table in pg_tables() {
        let asked: BTreeSet<&str> = named_relations(table)
            .iter()
            .map(|relation| relation.column)
            .collect();
        for (relation, target) in writable(table, lists) {
            if !asked.contains(relation) {
                tables.insert(target);
            }
        }
    }
    tables
}

#[test]
fn every_list_and_field_a_write_names_records_in_is_weighed() {
    let count = |lists| -> usize {
        pg_tables()
            .iter()
            .map(|table| writable(table, lists).len())
            .sum()
    };
    assert!(count(true) > 300, "{} lists", count(true));
    assert!(count(false) > 250, "{} fields", count(false));
    assert_eq!(
        named_without_a_read(true),
        BTreeSet::from(LISTED_AS_A_WHOLE_TABLE)
    );
    assert_eq!(
        named_without_a_read(false),
        BTreeSet::from(NAMED_AS_A_WHOLE_TABLE)
    );
    for name in LISTED_AS_A_WHOLE_TABLE
        .into_iter()
        .chain(NAMED_AS_A_WHOLE_TABLE)
    {
        assert!(
            find_table(name).is_some_and(|table| !is_named_only_when_read(table)),
            "{name}"
        );
    }
}

/// A record of another project is answered as one that is not there wherever a write names one:
/// a table is in the check of every write (`project_reference_tables`) with each list and field
/// a caller may name records in, or its own service holds them.
#[test]
fn every_record_a_caller_may_name_is_held_to_the_project() {
    let is_checked = |table: &PgTableDescriptor, relation: &str| {
        project_reference_table(table.table_name).is_some_and(|checked| {
            let mut columns = checked.columns.iter();
            columns.any(|column| column.column == relation)
        })
    };
    let mut named = 0;
    let mut unchecked = BTreeSet::new();
    for table in pg_tables() {
        for relation in named_by_callers(table) {
            named += 1;
            if !is_checked(table, relation.property_name) {
                unchecked.insert((table.table_name, relation.property_name));
            }
        }
    }
    assert!(named > 1_200, "{named} lists and fields");
    assert_eq!(
        unchecked,
        BTreeSet::from(HELD_BY_THEIR_SERVICE),
        "write each list and field on the left into project_reference_tables.rs, or into \
         HELD_BY_THEIR_SERVICE with the hooks that read its records in the project"
    );
}

#[test]
fn the_lists_and_fields_asked_about_are_nodes() -> TestResult {
    let relation = |table: &str, column: &str| -> TestResult<(Option<&str>, &str, &str)> {
        let table = find_table(table).ok_or("no such table")?;
        let named = named_relations(table)
            .iter()
            .find(|relation| relation.column == column)
            .ok_or_else(|| format!("{}.{column} is not asked about", table.table_name))?;
        Ok((named.id_column, named.listed.table_name, named.title))
    };
    for (table, column, listed) in [
        ("Incident", "monitors", "Monitor"),
        ("Incident", "statusPages", "StatusPage"),
        ("Incident", "onCallDutyPolicies", "OnCallDutyPolicy"),
        ("Alert", "services", "Service"),
        ("StatusPageAnnouncement", "monitors", "Monitor"),
        ("RunbookRule", "runbooks", "Runbook"),
        (
            "StatusPageSubscriber",
            "statusPageResources",
            "StatusPageResource",
        ),
        ("StatusPage", "forms", "Form"),
    ] {
        let (id_column, named, _) = relation(table, column)?;
        assert_eq!((id_column, named), (None, listed), "{table}.{column}");
    }
    for (table, column, id_column, listed) in [
        ("Alert", "monitor", "monitorId", "Monitor"),
        (
            "StatusPageResource",
            "monitorGroup",
            "monitorGroupId",
            "MonitorGroup",
        ),
        ("RunbookExecution", "incident", "incidentId", "Incident"),
        (
            "RunbookExecution",
            "scheduledMaintenance",
            "scheduledMaintenanceId",
            "ScheduledMaintenance",
        ),
        ("LlmCostBudget", "service", "serviceId", "Service"),
        ("MonitorProbe", "probe", "probeId", "Probe"),
        (
            "StatusPage",
            "smtpConfig",
            "smtpConfigId",
            "ProjectSMTPConfig",
        ),
        (
            "IncidentVideoCall",
            "videoCallConnection",
            "videoCallConnectionId",
            "VideoCallConnection",
        ),
        ("ApiKeyPermission", "apiKey", "apiKeyId", "ApiKey"),
        (
            "AutoRemediationRule",
            "llmProvider",
            "llmProviderId",
            "LlmProvider",
        ),
    ] {
        let (by_id, named, _) = relation(table, column)?;
        assert_eq!(
            (by_id, named),
            (Some(id_column), listed),
            "{table}.{column}"
        );
    }
    // The parent a record is read through is the parent rule's.
    for (table, parent) in [
        ("StatusPageAnnouncement", "statusPages"),
        ("IncidentInternalNote", "incident"),
        ("MonitorOwnerTeam", "monitor"),
    ] {
        assert!(relation(table, parent).is_err(), "{table}.{parent}");
    }
    assert_eq!(relation("Incident", "monitors")?.2, "Monitors");
    Ok(())
}

#[test]
fn what_is_named_only_by_who_may_read_its_table_is_read_as_one() {
    for name in CREDENTIAL_SETTINGS
        .into_iter()
        .chain(NAMED_ONLY_BY_TABLE_READERS)
    {
        assert!(
            find_table(name)
                .is_some_and(|table| !is_read_per_record(table) && is_named_only_when_read(table)),
            "{name}"
        );
    }
}

const PROJECT: &str = "4a000000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "4a000000-0000-4000-8000-000000000002";
const SOMEONE: &str = "4b000000-0000-4000-8000-000000000001";
const SECRET_LABEL: &str = "4c000000-0000-4000-8000-000000000001";
const OPEN: &str = "4d000000-0000-4000-8000-000000000001";
const BLOCKED: &str = "4d000000-0000-4000-8000-000000000002";
const ELSEWHERE: &str = "4d000000-0000-4000-8000-000000000003";
const SMTP: &str = "4e000000-0000-4000-8000-000000000001";

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// Somebody holding `permissions` in the project.
fn holding(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(SOMEONE, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Three monitors - one carrying a label, one of another project - and a mail server.
fn service() -> TestResult<PgService> {
    let executor = InMemoryPgExecutor::new();
    for (monitor, project) in [
        (OPEN, PROJECT),
        (BLOCKED, PROJECT),
        (ELSEWHERE, OTHER_PROJECT),
    ] {
        executor.seed_row(
            "Monitor",
            row(json!({ "_id": monitor, "projectId": project, "name": monitor })),
        );
    }
    executor.seed_m2m(
        "MonitorLabel",
        Uuid::parse_str(BLOCKED)?,
        Uuid::parse_str(SECRET_LABEL)?,
    );
    executor.seed_row(
        "ProjectSMTPConfig",
        row(json!({ "_id": SMTP, "projectId": PROJECT, "name": "Mail" })),
    );
    Ok(PgService::new(
        Arc::new(executor),
        PgServiceConfig::default(),
    ))
}

/// What a create of `table` naming `data` is answered for `props`.
async fn names(table: &str, data: Value, props: &InteractionProps) -> TestResult<Option<DbError>> {
    let table = find_table(table).ok_or("no such table")?;
    let (service, data) = (service()?, row(data));
    Ok(service
        .check_named_records_of(table, &data, props)
        .await
        .err())
}

#[tokio::test]
async fn someone_who_reads_no_monitors_is_held_to_the_project_and_to_their_blocks() -> TestResult {
    let incident =
        |monitor: &str| json!({ "projectId": PROJECT, "monitors": [{ "_id": monitor }] });
    let refused = |monitor: &str| {
        Some(DbError::BadData(refusal_message(
            Some("incident"),
            &[format!("Monitors \"{monitor}\"")],
        )))
    };
    // An incident responder names the monitors an incident affects, and reads none of them.
    let responder = holding(vec![UserPermission::allow("IncidentMember")]);
    assert_eq!(names("Incident", incident(OPEN), &responder).await?, None);
    assert_eq!(
        names("Incident", incident(BLOCKED), &responder).await?,
        None
    );
    // A block with a label on reading monitors takes away those that carry it, and one with
    // none, every monitor.
    let block = |labels: &[&str]| {
        holding(vec![
            UserPermission::allow("IncidentMember"),
            UserPermission::block("ReadProjectMonitor").with_labels(labels.iter().copied()),
        ])
    };
    let blocked = block(&[SECRET_LABEL]);
    assert_eq!(names("Incident", incident(OPEN), &blocked).await?, None);
    assert_eq!(
        names("Incident", incident(ELSEWHERE), &blocked).await?,
        refused(ELSEWHERE)
    );
    assert_eq!(
        names("Incident", incident(BLOCKED), &blocked).await?,
        refused(BLOCKED)
    );
    assert_eq!(
        names("Incident", incident(OPEN), &block(&[])).await?,
        refused(OPEN)
    );
    Ok(())
}

#[tokio::test]
async fn no_workflow_step_names_a_setting_that_holds_credentials() -> TestResult {
    let page = json!({ "projectId": PROJECT, "smtpConfigId": SMTP });
    let admin = holding(vec![UserPermission::allow("ProjectAdmin")]);
    assert_eq!(names("StatusPage", page.clone(), &admin).await?, None);
    let mut step = admin;
    step.user_type = UserType::Workflow;
    step.user_id = None;
    assert_eq!(
        names("StatusPage", page.clone(), &step).await?,
        Some(DbError::NotAuthorized(
            "Workflow steps cannot set SMTP Config: a setting that holds credentials is chosen only by a person who may read SMTP Configs. Ask someone who may read them to make this change.".to_string()
        ))
    );
    // OneUptime's own writes are not asked.
    assert_eq!(
        names("StatusPage", page, &InteractionProps::root()).await?,
        None
    );
    Ok(())
}
