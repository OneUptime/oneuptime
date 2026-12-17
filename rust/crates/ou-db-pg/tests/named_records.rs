//! The records a write names are records its caller may read (Node's `RelationListPermission`):
//! which lists and fields that holds, swept over every model as Node's
//! `RelationListReadCoverage` swept them, and the callers no signed-in person is. The Dashboard's
//! own requests are in `ou-model-hooks`' `permissions` tests.

use ou_db_pg::named_records::{
    is_named_only_when_read, is_read_per_record, named_relations, CREDENTIAL_SETTINGS,
    NAMED_ONLY_BY_TABLE_READERS,
};
use ou_db_pg::{
    find_column, find_table, parent_access_rule, parent_list_rule, refusal_message, DbError,
    InMemoryPgExecutor, InteractionProps, PgRow, PgService, PgServiceConfig, PlanType,
    UserPermission, UserTenantAccessPermission, UserType,
};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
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
const NAMED_AS_A_WHOLE_TABLE: [&str; 44] = [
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
    // A person's other ways to be reached, and their two-factor methods, are theirs too.
    "UserTotpAuth",
    "UserWebAuthn",
];

/// Every list (`true`) or field of `table` a write may name records in, but the parent it is read
/// through and the tenant: its name, and the table of its records.
fn writable(table: &'static PgTableDescriptor, lists: bool) -> Vec<(&'static str, &'static str)> {
    let parents = [
        parent_access_rule(table).map(|rule| rule.parent_relation),
        parent_list_rule(table).map(|rule| rule.parent_relation),
    ];
    table
        .relations()
        .iter()
        .filter(|relation| (relation.relation_type == "many-to-many") == lists)
        .filter(|relation| {
            !parents
                .iter()
                .flatten()
                .any(|parent| parent == relation.property_name)
        })
        .filter(|relation| {
            let key = relation
                .join_column
                .and_then(|column| find_column(table, column))
                .filter(|column| Some(column.name) != table.tenant_column);
            (lists || key.is_some())
                && (!relation.create_permissions().is_empty()
                    || !relation.update_permissions().is_empty()
                    || key.is_some_and(|column| {
                        !column.create_permissions().is_empty()
                            || !column.update_permissions().is_empty()
                    }))
        })
        .map(|relation| (relation.property_name, relation.target_table))
        .collect()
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
    let fields = named_without_a_read(false);
    let known = BTreeSet::from(NAMED_AS_A_WHOLE_TABLE);
    assert_eq!(
        fields.difference(&known).collect::<Vec<_>>(),
        Vec::<&&str>::new(),
        "a write may name these without a read of them: weigh each"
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
    let asked = service()?.check_named_records_of(table, &row(data), props);
    Ok(asked.await.err())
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
