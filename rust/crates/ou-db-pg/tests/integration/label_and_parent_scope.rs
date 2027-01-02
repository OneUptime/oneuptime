//! A record's parts - an incident's notes, its owners - and records carrying labels, read and
//! written through `PgService` as Node's permission layer held them: over the in-memory
//! executor, and over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! - A create is held to the labels its create permission is limited to, and to the blocks with
//!   labels on it (Node's `CreateScopePermission.checkCreateScope`): a labelled model's own
//!   labels, a part's by the record it is read through.
//! - A part is created only under a parent its creator may read, and moved only to one its
//!   editor may read; one of no parent is the whole project's, and takes a read of the parents
//!   that reaches the whole project (Node's `CreatePermission.checkParentPermission` and
//!   `UpdatePermission.checkParentPermission`).
//! - A change of the labels a record carries leaves it within its editor's permission to change
//!   it (Node's `UpdateScopePermission`).
//! - A row of a model without labels is weighed by every labelled record it names, by a plain id
//!   as by a relation (Node's `ReadPermission.getLabelledReferences`), and by those of the record
//!   without labels that it belongs to: a security case's notes by the case's incident.
//! - A block with labels on a part's own permission is weighed by the labels of the record it is
//!   read through (Node's `ReadPermission.addLabelBlockToQuery`), on a read, a count, a change
//!   and a delete.
//! - A filter by owners finds a record by the owner rows that a list of these shows its caller.
//! - A change or a delete that a block of one of the caller's teams takes away is refused with
//!   that block, whether it takes every record away or the ones carrying a label.
//! - A change of a part keeps to the records whose parent the caller may change: the parent's
//!   update grants limited to labels or to owned records, and blocks with labels on updating it
//!   (Node's `BasePermission.addParentAccessToQuery`). A delete weighs no grant of the parent's.
//! - A row of a list is moved only by who may change it; the rows that step aside are the move's
//!   own, and each row given another number is in the audit log (Node's `ContiguousOrder.move`).
//! - A read across projects asks only the projects its filter names, holds each project's rows
//!   to that project's columns, and is refused when no project lets it through (Node's
//!   `TenantPermission.addTenantScopeToQuery`).

use ou_db_pg::create_scope::PendingRecord;
use ou_db_pg::hooks::UpdateBy;
use ou_db_pg::{
    DatabaseRequestType, DbError, InMemoryPgExecutor, InteractionProps, ListChange, ListChanges,
    PermissionScope, PgExecutor, PgRow, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, permission_display_title, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::unique_names::until_waiting;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "2a000000-0000-4000-8000-000000000001";
const READER: &str = "2b000000-0000-4000-8000-000000000001";
const TEAM: &str = "2c000000-0000-4000-8000-000000000001";
const OTHER_TEAM: &str = "2c000000-0000-4000-8000-000000000002";
const PAYMENTS: &str = "2d000000-0000-4000-8000-000000000001";
const SEARCH: &str = "2d000000-0000-4000-8000-000000000002";
/// "Ledger".
const OTHER_LABEL: &str = "2d000000-0000-4000-8000-000000000005";
const STATE: &str = "2d000000-0000-4000-8000-000000000003";
const SEVERITY: &str = "2d000000-0000-4000-8000-000000000004";
/// Labelled Payments.
const ON_PAYMENTS: &str = "2e000000-0000-4000-8000-000000000001";
/// Labelled Search.
const ON_SEARCH: &str = "2e000000-0000-4000-8000-000000000002";
/// Labelled Search, owned by the reader's team.
const TEAMS_OWN: &str = "2e000000-0000-4000-8000-000000000003";
const NOTE_ON_PAYMENTS: &str = "2f000000-0000-4000-8000-000000000001";
const NOTE_ON_SEARCH: &str = "2f000000-0000-4000-8000-000000000002";
const NOTE_ON_TEAMS_OWN: &str = "2f000000-0000-4000-8000-000000000003";
/// Status pages: labelled Payments, and two labelled Search.
const PAGE: &str = "31000000-0000-4000-8000-000000000001";
const SEARCH_PAGE: &str = "31000000-0000-4000-8000-000000000002";
const OTHER_SEARCH_PAGE: &str = "31000000-0000-4000-8000-000000000003";
/// An announcement on the Payments page and the first Search page.
const ON_BOTH_PAGES: &str = "32000000-0000-4000-8000-000000000001";
/// Workflows, labelled Payments and Search.
const PAYMENTS_WORKFLOW: &str = "33000000-0000-4000-8000-000000000001";
const SEARCH_WORKFLOW: &str = "33000000-0000-4000-8000-000000000002";
/// A variable of each workflow, and one of none.
const PAYMENTS_VARIABLE: &str = "34000000-0000-4000-8000-000000000001";
const SEARCH_VARIABLE: &str = "34000000-0000-4000-8000-000000000002";
const GLOBAL_VARIABLE: &str = "34000000-0000-4000-8000-000000000003";
/// A monitor group labelled Payments.
const PAYMENTS_GROUP: &str = "35000000-0000-4000-8000-000000000001";
/// Inventory of the incident on Payments, of the one on Search, and of nothing.
const SEARCH_GROUP: &str = "37000000-0000-4000-8000-000000000001";
const PAGE_RESOURCE: &str = "38000000-0000-4000-8000-000000000001";
/// Two more resources of the Payments page, and two of the first Search page.
const SECOND_PAGE_RESOURCE: &str = "38000000-0000-4000-8000-000000000002";
const SEARCH_RESOURCE: &str = "38000000-0000-4000-8000-000000000003";
const SECOND_SEARCH_RESOURCE: &str = "38000000-0000-4000-8000-000000000004";
/// Another project, its incident (of no label) and what the incident needs.
const OTHER_PROJECT: &str = "39000000-0000-4000-8000-000000000001";
const OTHER_STATE: &str = "39000000-0000-4000-8000-000000000002";
const OTHER_SEVERITY: &str = "39000000-0000-4000-8000-000000000003";
const IN_OTHER_PROJECT: &str = "39000000-0000-4000-8000-000000000004";
const PAYMENTS_ITEM: &str = "36000000-0000-4000-8000-000000000001";
const SEARCH_ITEM: &str = "36000000-0000-4000-8000-000000000002";
const PLAIN_ITEM: &str = "36000000-0000-4000-8000-000000000003";
/// An incident that carries no label, and what a security case needs.
const ON_NO_LABEL: &str = "3b000000-0000-4000-8000-000000000001";
const CASE_PRIORITY: &str = "3b000000-0000-4000-8000-000000000002";
const CASE_STATUS: &str = "3b000000-0000-4000-8000-000000000003";
/// A security connection: of a kind that carries no labels.
const EDGE: &str = "3b000000-0000-4000-8000-000000000004";
const DEVICE_SERVICE: &str = "3b000000-0000-4000-8000-000000000005";
const DEVICE: &str = "3b000000-0000-4000-8000-000000000006";
const ITEM_OF_THE_DEVICE: &str = "3b000000-0000-4000-8000-000000000007";
const APP_ON_THE_DEVICE: &str = "3b000000-0000-4000-8000-000000000008";

/// What the record that a row of [`FOLLOWING`] belongs to is about: a record carrying Payments, one
/// carrying Search, none, and one that carries no label. `OF_NONE` belongs to no record at all.
const OF_PAYMENTS: usize = 1;
const OF_SEARCH: usize = 2;
const ABOUT_NONE: usize = 3;
const OF_NO_LABEL: usize = 4;
const OF_NONE: usize = 5;

/// Models without labels whose rows belong to a record without labels of its own - a table, a
/// security case, a block of one, a run of a runbook - with the permission that reads them and the
/// rows [`seed_what_follows_a_record`] makes of each.
const FOLLOWING: &[(&str, &str, &[usize])] = &[
    (
        "DataIssueReport",
        "ReadDataAsset",
        &[OF_PAYMENTS, OF_SEARCH, OF_NO_LABEL],
    ),
    (
        "SecurityCaseNote",
        "ReadSecurityCaseNote",
        &[OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL],
    ),
    (
        "SecurityBlock",
        "ReadSecurityBlock",
        &[OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL, OF_NONE],
    ),
    (
        "SecurityBlockEnforcement",
        "ReadSecurityBlock",
        &[OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL, OF_NONE],
    ),
    (
        "RunnerJob",
        "ReadRunbookExecution",
        &[OF_PAYMENTS, OF_SEARCH, OF_NO_LABEL, OF_NONE],
    ),
];

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(id)
}

/// A grant of `permission` given by the reader's team.
fn grant(permission: &str) -> UserPermission {
    UserPermission::allow(permission).with_team(TEAM, Some("SRE"))
}

/// `grant`, limited to the Payments label.
fn on_payments(permission: &str) -> UserPermission {
    grant(permission).with_labels([PAYMENTS])
}

/// A block of `permission` on the Payments label, by the reader's team.
fn blocked_on_payments(permission: &str) -> UserPermission {
    UserPermission::block(permission)
        .with_labels([PAYMENTS])
        .with_team(TEAM, Some("SRE"))
}

/// The reader, holding `permissions` in the project.
fn reader(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(READER, Some(PROJECT));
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

/// What every reader below reads: incidents and their notes, over the whole project.
fn reading() -> Vec<UserPermission> {
    vec![
        grant("ReadProjectIncident"),
        grant("ReadIncidentInternalNote"),
    ]
}

fn with(mut first: Vec<UserPermission>, second: Vec<UserPermission>) -> Vec<UserPermission> {
    first.extend(second);
    first
}

/// The service over `executor`, its audit log kept in `audit`.
fn service(executor: Arc<dyn PgExecutor>, audit: &Arc<RecordingAuditEmitter>) -> PgService {
    let config = PgServiceConfig {
        audit_emitter: Some(audit.clone()),
        ..PgServiceConfig::default()
    };
    PgService::new(executor, config)
}

/// The project, its labels and teams, and three incidents with a note each, as OneUptime
/// writes them.
async fn seed(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            service
                .create(table(name)?, row(data), &root, Vec::new())
                .await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    create(
        "Project",
        json!({ "_id": PROJECT, "name": "Acme", "slug": "acme" }),
    )
    .await?;
    create(
        "User",
        json!({ "_id": READER, "email": "reader@example.com", "slug": "reader" }),
    )
    .await?;
    for (team, name) in [(TEAM, "SRE"), (OTHER_TEAM, "Support")] {
        let data = json!({ "_id": team, "projectId": PROJECT, "name": name, "slug": name });
        create("Team", data).await?;
    }
    let member = json!({
        "projectId": PROJECT, "teamId": TEAM, "userId": READER, "hasAcceptedInvitation": true,
    });
    create("TeamMember", member).await?;
    for (label, name) in [
        (PAYMENTS, "Payments"),
        (SEARCH, "Search"),
        (OTHER_LABEL, "Ledger"),
    ] {
        let data = json!({ "_id": label, "projectId": PROJECT, "name": name, "slug": name, "color": "#000000" });
        create("Label", data).await?;
    }
    let state = json!({ "_id": STATE, "projectId": PROJECT, "name": "Created", "slug": "created", "color": "#ff0000", "order": 1 });
    create("IncidentState", state).await?;
    let severity = json!({ "_id": SEVERITY, "projectId": PROJECT, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 });
    create("IncidentSeverity", severity).await?;
    for (incident, label, note) in [
        (ON_PAYMENTS, PAYMENTS, NOTE_ON_PAYMENTS),
        (ON_SEARCH, SEARCH, NOTE_ON_SEARCH),
        (TEAMS_OWN, SEARCH, NOTE_ON_TEAMS_OWN),
    ] {
        let data = json!({
            "_id": incident, "projectId": PROJECT, "title": "Checkout is down",
            "currentIncidentStateId": STATE, "incidentSeverityId": SEVERITY, "labels": [label],
        });
        create("Incident", data).await?;
        let data =
            json!({ "_id": note, "projectId": PROJECT, "incidentId": incident, "note": "Looking" });
        create("IncidentInternalNote", data).await?;
    }
    let owners = json!({ "projectId": PROJECT, "incidentId": TEAMS_OWN, "teamId": TEAM });
    create("IncidentOwnerTeam", owners).await?;
    Ok(())
}

/// A note on `incident`, created as `props`.
async fn add_note(
    service: &PgService,
    incident: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let notes = table("IncidentInternalNote").map_err(DbError::BadData)?;
    let data = row(json!({ "projectId": PROJECT, "incidentId": incident, "note": "Added" }));
    service
        .create(notes, data, props, Vec::new())
        .await
        .map(|_| ())
}

/// The ids of the notes `props` reads, sorted.
async fn notes_read(
    service: &PgService,
    props: &InteractionProps,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let query = row(json!({ "note": "Looking" }));
    let found = service
        .find_by(
            table("IncidentInternalNote")?,
            query,
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let mut ids: Vec<String> = found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    Ok(ids)
}

/// How many rows `props`' change of the note `id` wrote.
async fn change_note(
    service: &PgService,
    id: &str,
    props: &InteractionProps,
) -> Result<u64, Box<dyn std::error::Error>> {
    let notes = table("IncidentInternalNote")?;
    let data = row(json!({ "note": format!("Changed {id}") }));
    Ok(service
        .update_one_by_id(notes, uuid(id)?, data, None, props)
        .await?)
}

/// How many rows `props`' delete of the note `id` removed.
async fn delete_note(
    service: &PgService,
    id: &str,
    props: &InteractionProps,
) -> Result<u64, Box<dyn std::error::Error>> {
    let notes = table("IncidentInternalNote")?;
    Ok(service
        .delete_one_by_id(notes, uuid(id)?, false, props)
        .await?)
}

/// Records read through status pages and workflows, a group with labels, and inventory naming
/// resources of any kind.
async fn seed_parts_of_other_records(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            service
                .create(table(name)?, row(data), &root, Vec::new())
                .await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    for (page, label) in [
        (PAGE, PAYMENTS),
        (SEARCH_PAGE, SEARCH),
        (OTHER_SEARCH_PAGE, SEARCH),
    ] {
        let data = json!({ "_id": page, "projectId": PROJECT, "name": "Status", "slug": page, "labels": [label] });
        create("StatusPage", data).await?;
    }
    let data = json!({
        "_id": ON_BOTH_PAGES, "projectId": PROJECT, "title": "Maintenance tonight",
        "description": "From 22:00", "showAnnouncementAt": "2026-01-01T00:00:00.000Z",
        "statusPages": [PAGE, SEARCH_PAGE],
    });
    create("StatusPageAnnouncement", data).await?;
    for (workflow, label) in [(PAYMENTS_WORKFLOW, PAYMENTS), (SEARCH_WORKFLOW, SEARCH)] {
        let data = json!({ "_id": workflow, "projectId": PROJECT, "name": "Nightly", "slug": workflow, "labels": [label] });
        create("Workflow", data).await?;
    }
    for (variable, workflow) in [
        (PAYMENTS_VARIABLE, Some(PAYMENTS_WORKFLOW)),
        (SEARCH_VARIABLE, Some(SEARCH_WORKFLOW)),
        (GLOBAL_VARIABLE, None),
    ] {
        let data = json!({ "_id": variable, "projectId": PROJECT, "workflowId": workflow, "name": "HOST", "content": "db-1" });
        create("WorkflowVariable", data).await?;
    }
    for (group, label) in [(PAYMENTS_GROUP, PAYMENTS), (SEARCH_GROUP, SEARCH)] {
        let data = json!({ "_id": group, "projectId": PROJECT, "name": "Card", "slug": group, "labels": [label] });
        create("MonitorGroup", data).await?;
    }
    let data = json!({ "_id": PAGE_RESOURCE, "projectId": PROJECT, "statusPageId": PAGE, "displayName": "Cards", "order": 1 });
    create("StatusPageResource", data).await?;
    for (item, resource) in [
        (PAYMENTS_ITEM, Some(ON_PAYMENTS)),
        (SEARCH_ITEM, Some(ON_SEARCH)),
        (PLAIN_ITEM, None),
    ] {
        let data = json!({ "_id": item, "projectId": PROJECT, "entityType": "service", "entityKey": item, "resourceId": resource });
        create("InventoryItem", data).await?;
    }
    Ok(())
}

async fn scenario(service: &PgService, audit: &RecordingAuditEmitter) -> TestResult {
    seed(service).await?;
    creates_are_held_to_their_labels(service).await?;
    a_record_not_saved_yet_carries_the_labels_it_is_created_with(service).await?;
    parts_are_created_under_parents_their_creator_reads(service).await?;
    a_block_with_labels_on_a_parts_permission_follows_its_record(service).await?;
    a_filter_by_owners_finds_the_owners_that_a_list_of_them_shows(service).await?;
    a_refused_write_names_the_block_of_it(service).await?;
    a_parts_change_keeps_to_the_records_whose_parent_the_caller_may_change(service).await?;
    seed_parts_of_other_records(service).await?;
    an_update_gives_a_record_only_parents_its_editor_reads(service).await?;
    a_record_of_no_parent_is_the_whole_projects(service).await?;
    a_change_of_labels_keeps_to_its_editors_permission(service).await?;
    a_row_is_weighed_by_the_records_its_plain_ids_name(service).await?;
    seed_what_follows_a_record(service).await?;
    a_record_follows_the_unlabelled_one_it_belongs_to(service).await?;
    a_note_of_a_security_case_is_written_by_the_labels_of_its_incident(service).await?;
    a_change_keeps_a_record_to_the_labels_of_what_it_follows(service).await?;
    the_ids_a_caller_reaches_are_those_their_list_finds(service).await?;
    a_row_of_a_list_is_moved_only_by_who_may_change_it(service, audit).await?;
    who_changes_some_on_call_puts_only_that_in_order(service).await?;
    a_read_across_projects_keeps_to_what_each_project_lets_through(service).await?;
    a_managed_device_is_about_no_labelled_record(service).await
}

async fn creates_are_held_to_their_labels(service: &PgService) -> TestResult {
    // A note is created only on an incident carrying a label the create is limited to.
    let limited = reader(with(
        reading(),
        vec![on_payments("CreateIncidentInternalNote")],
    ));
    add_note(service, ON_PAYMENTS, &limited).await?;
    assert_eq!(
        add_note(service, ON_SEARCH, &limited).await,
        Err(DbError::NotAuthorized(
            "Your access lets you create Incident Internal Notes only for records with one of these labels: Payments."
                .to_string()
        ))
    );
    // Beside a create scoped to Owned, an incident the reader's team owns is reached too.
    let beside = reader(with(
        reading(),
        vec![
            on_payments("CreateIncidentInternalNote"),
            grant("CreateIncidentInternalNote").with_scope(PermissionScope::Owned),
        ],
    ));
    add_note(service, TEAMS_OWN, &beside).await?;
    assert_eq!(
        add_note(service, ON_SEARCH, &beside).await,
        Err(DbError::NotAuthorized(
            "Your access lets you create Incident Internal Notes only for records with one of these labels: Payments, or for the Incidents you or your teams own."
                .to_string()
        ))
    );
    // A block with labels on the create refuses a note on an incident carrying one of them.
    let blocked = reader(with(
        reading(),
        vec![
            grant("CreateIncidentInternalNote"),
            blocked_on_payments("CreateIncidentInternalNote"),
        ],
    ));
    add_note(service, ON_SEARCH, &blocked).await?;
    assert_eq!(
        add_note(service, ON_PAYMENTS, &blocked).await,
        Err(DbError::NotAuthorized(
            "You are not authorized to create this Incident Internal Note because Create Incident Internal Note is in the \"SRE\" team's permission block list for the label \"Payments\"."
                .to_string()
        ))
    );
    // A model carrying labels of its own carries one of them itself.
    let groups = table("MonitorGroup")?;
    let creator = reader(vec![on_payments("CreateMonitorGroup")]);
    let group = |label: Option<&str>| {
        let mut data = json!({ "projectId": PROJECT, "name": "Card payments" });
        if let Some(label) = label {
            data["labels"] = json!([{ "_id": label }]);
        }
        row(data)
    };
    service
        .create(groups, group(Some(PAYMENTS)), &creator, Vec::new())
        .await?;
    let refused = DbError::NotAuthorized(
        "Your access lets you create Monitor Groups only with one of these labels: Payments. Add one of them and try again."
            .to_string(),
    );
    for labels in [Some(SEARCH), None] {
        let said = service
            .create(groups, group(labels), &creator, Vec::new())
            .await
            .map(|_| ());
        assert_eq!(said, Err(refused.clone()), "{labels:?}");
    }
    Ok(())
}

/// The owners picked in an incident's create form are asked about before the incident is saved:
/// it carries the labels it is created with.
async fn a_record_not_saved_yet_carries_the_labels_it_is_created_with(
    service: &PgService,
) -> TestResult {
    let owners = table("IncidentOwnerTeam")?;
    let incident = Uuid::new_v4();
    let owner = row(json!({ "projectId": PROJECT, "incidentId": incident, "teamId": TEAM }));
    let created_with = |label: &str| {
        Ok::<_, uuid::Error>(PendingRecord {
            table_name: "Incident",
            id: incident,
            label_ids: vec![uuid(label)?],
            owned_by_creator: true,
        })
    };
    let limited = reader(vec![on_payments("CreateIncidentOwnerTeam")]);
    service
        .check_create_scope_of(owners, &owner, &limited, Some(&created_with(PAYMENTS)?))
        .await?;
    assert_eq!(
        service
            .check_create_scope_of(owners, &owner, &limited, Some(&created_with(SEARCH)?))
            .await,
        Err(DbError::NotAuthorized(
            "Your access lets you create Incident Team Owners only for records with one of these labels: Payments."
                .to_string()
        ))
    );
    let blocked = reader(vec![
        grant("CreateIncidentOwnerTeam"),
        blocked_on_payments("CreateIncidentOwnerTeam"),
    ]);
    service
        .check_create_scope_of(owners, &owner, &blocked, Some(&created_with(SEARCH)?))
        .await?;
    assert_eq!(
        service
            .check_create_scope_of(owners, &owner, &blocked, Some(&created_with(PAYMENTS)?))
            .await,
        Err(DbError::NotAuthorized(
            "You are not authorized to create this Incident Team Owner because Create Incident Team Owner is in the \"SRE\" team's permission block list for the label \"Payments\"."
                .to_string()
        ))
    );
    Ok(())
}

async fn parts_are_created_under_parents_their_creator_reads(service: &PgService) -> TestResult {
    // A note goes only on an incident its creator may read: one they may not reads as one that
    // does not exist.
    let creator = reader(vec![
        on_payments("ReadProjectIncident"),
        grant("ReadIncidentInternalNote"),
        grant("CreateIncidentInternalNote"),
    ]);
    add_note(service, ON_PAYMENTS, &creator).await?;
    assert_eq!(
        add_note(service, ON_SEARCH, &creator).await,
        Err(DbError::BadData(format!(
            "This incident internal note references records that are not in this project: Incident \"{ON_SEARCH}\". Please pick values from this project and try again."
        )))
    );
    Ok(())
}

async fn a_block_with_labels_on_a_parts_permission_follows_its_record(
    service: &PgService,
) -> TestResult {
    let everything = || {
        vec![
            grant("ReadProjectIncident"),
            grant("ReadIncidentInternalNote"),
            grant("EditIncidentInternalNote"),
            grant("DeleteIncidentInternalNote"),
        ]
    };
    // Reading the notes: a block on reading them leaves out those of the incidents carrying
    // its label, in a read and in a count.
    let reading_blocked = reader(with(
        everything(),
        vec![blocked_on_payments("ReadIncidentInternalNote")],
    ));
    assert_eq!(
        notes_read(service, &reading_blocked).await?,
        [NOTE_ON_SEARCH, NOTE_ON_TEAMS_OWN]
    );
    let count = service
        .count_by(
            table("IncidentInternalNote")?,
            row(json!({ "note": "Looking" })),
            None,
            &reading_blocked,
            false,
        )
        .await?;
    assert_eq!(count.count, 2);
    let unblocked = reader(everything());
    assert_eq!(notes_read(service, &unblocked).await?.len(), 3);

    // A block on changing them, and one on deleting them.
    let changing_blocked = reader(with(
        everything(),
        vec![blocked_on_payments("EditIncidentInternalNote")],
    ));
    assert_eq!(
        change_note(service, NOTE_ON_PAYMENTS, &changing_blocked).await?,
        0
    );
    assert_eq!(
        change_note(service, NOTE_ON_SEARCH, &changing_blocked).await?,
        1
    );
    let deleting_blocked = reader(with(
        everything(),
        vec![blocked_on_payments("DeleteIncidentInternalNote")],
    ));
    assert_eq!(
        delete_note(service, NOTE_ON_PAYMENTS, &deleting_blocked).await?,
        0
    );
    let notes = table("IncidentInternalNote")?;
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let payments_note = service
        .find_one_deletable_by_id(notes, uuid(NOTE_ON_PAYMENTS)?, &select, &deleting_blocked)
        .await?;
    assert_eq!(payments_note, None);
    Ok(())
}

/// Somebody who reads every incident may read the owners of some only. Which team owns the others
/// a filter tells them no more than the list of owners does: such an incident has none, for them.
async fn a_filter_by_owners_finds_the_owners_that_a_list_of_them_shows(
    service: &PgService,
) -> TestResult {
    let owned = |how: Value| {
        let mut owners = row(json!({ "_type": "OwnedBy" }));
        owners.extend(row(how));
        json!({ "owners": owners })
    };
    let by_team = || owned(json!({ "teamIds": [TEAM] }));
    let by_another = || owned(json!({ "match": "NoneOf", "teamIds": [TEAM] }));
    let by_anybody = || owned(json!({ "match": "AnyOwner" }));
    let by_nobody = || owned(json!({ "match": "NoOwner" }));
    let ids = |rows: Vec<PgRow>| {
        let id = |row: &PgRow| row.get("_id").and_then(Value::as_str).map(str::to_string);
        rows.iter().filter_map(id).collect::<Vec<_>>()
    };
    let select = row(json!({ "_id": true }));
    // Of the three incidents the last, which carries Search, is the team's.
    let everywhere = grant("ReadIncidentOwnerTeam");
    let owned_only = || grant("ReadIncidentOwnerTeam").with_scope(PermissionScope::Owned);
    let on_search = || grant("ReadIncidentOwnerTeam").with_labels([SEARCH]);
    let blocked_on_search = UserPermission::block("ReadIncidentOwnerTeam")
        .with_labels([SEARCH])
        .with_team(TEAM, Some("SRE"));
    for (held, is_shown) in [
        (vec![everywhere.clone()], true),
        (vec![on_search()], true),
        (vec![owned_only()], true),
        (vec![on_payments("ReadIncidentOwnerTeam")], false),
        (vec![everywhere, blocked_on_search], false),
    ] {
        let name = format!("{held:?}");
        let theirs = reader(with(
            vec![
                grant("ReadProjectIncident"),
                grant("EditProjectIncident"),
                grant("ReadIncidentOwnerUser"),
            ],
            held,
        ));
        let read = |kind: &'static str, query: Value| {
            let (theirs, select) = (&theirs, &select);
            async move {
                let found = service
                    .find_by(
                        table(kind)?,
                        row(query.clone()),
                        Some(select),
                        None,
                        0,
                        100,
                        theirs,
                        false,
                    )
                    .await?;
                let counted = service
                    .count_by(table(kind)?, row(query), None, theirs, false)
                    .await?;
                assert_eq!(counted.count, found.rows.len() as u64);
                Ok::<_, Box<dyn std::error::Error>>(ids(found.rows))
            }
        };
        let (owner_rows, of_team) = (usize::from(is_shown), [TEAMS_OWN]);
        assert_eq!(
            read("IncidentOwnerTeam", json!({})).await?.len(),
            owner_rows
        );
        for (asked, is_found) in [
            (by_team(), is_shown),
            (by_anybody(), is_shown),
            (by_another(), !is_shown),
            (by_nobody(), !is_shown),
        ] {
            let found = read("Incident", asked.clone()).await?;
            let is_there = of_team.iter().all(|id| found.contains(&(*id).to_string()));
            assert_eq!(is_there, is_found, "{name}: {asked} found {found:?}");
        }
        // Nor does a change tell it, by how many incidents it reached.
        let note = row(json!({ "rootCause": "A full disk" }));
        let change = UpdateBy::new(row(by_team()), note, theirs.clone());
        let changed = service.update_by(table("Incident")?, change).await?;
        assert_eq!(changed, owner_rows as u64, "{name}");
    }
    Ok(())
}

/// Whoever may read a record, and not change or delete it for a block of their team's, is told
/// the block: of the permission itself, of reading the record, and of a label it carries - its
/// own, or that of the incident a note is on.
async fn a_refused_write_names_the_block_of_it(service: &PgService) -> TestResult {
    let (edit, delete) = (DatabaseRequestType::Update, DatabaseRequestType::Delete);
    let everything = [
        "ReadProjectIncident",
        "EditProjectIncident",
        "DeleteProjectIncident",
        "ReadIncidentInternalNote",
        "EditIncidentInternalNote",
        "DeleteIncidentInternalNote",
    ];
    let but_for = |block: UserPermission| {
        let mut held: Vec<UserPermission> = everything.into_iter().map(grant).collect();
        held.push(block);
        reader(held)
    };
    let block = |permission: &str| UserPermission::block(permission).with_team(TEAM, Some("SRE"));
    let (incident, note) = (
        ("Incident", ON_PAYMENTS, json!({ "title": "Renamed" })),
        (
            "IncidentInternalNote",
            NOTE_ON_PAYMENTS,
            json!({ "note": "Rewritten" }),
        ),
    );
    for ((name, id, change), op, permission, read) in [
        (
            &incident,
            edit,
            "EditProjectIncident",
            "ReadProjectIncident",
        ),
        (
            &incident,
            delete,
            "DeleteProjectIncident",
            "ReadProjectIncident",
        ),
        (
            &note,
            edit,
            "EditIncidentInternalNote",
            "ReadIncidentInternalNote",
        ),
        (
            &note,
            delete,
            "DeleteIncidentInternalNote",
            "ReadIncidentInternalNote",
        ),
    ] {
        let (model, id) = (table(name)?, uuid(id)?);
        let write = |props: InteractionProps| async move {
            match op {
                DatabaseRequestType::Delete => {
                    service.delete_one_by_id(model, id, false, &props).await
                }
                _ => {
                    let change = row(change.clone());
                    service
                        .update_one_by_id(model, id, change, None, &props)
                        .await
                }
            }
        };
        let (verb, singular) = (op.verb(), model.singular_name);
        let title = permission_display_title(permission);
        let list = "is in the \"SRE\" team's permission block list";
        let refused = |why: String| Err(DbError::NotAuthorized(why));
        assert_eq!(
            write(but_for(block(permission))).await,
            refused(format!(
                "You are not authorized to {verb} {singular} because {title} {list}."
            ))
        );
        let reading = permission_display_title(read);
        assert_eq!(
            write(but_for(block(read))).await,
            refused(format!(
                "You are not authorized to {verb} {singular} because you may not read it: {reading} {list}."
            ))
        );
        // A block for a label leaves the record out of what is written, and is told of it when
        // the record is asked about by its id.
        let on_the_label = but_for(blocked_on_payments(permission));
        assert_eq!(write(on_the_label.clone()).await, Ok(0));
        assert_eq!(
            service
                .get_unwritten_by_id_error(model, id, &on_the_label, op)
                .await,
            DbError::NotAuthorized(format!(
                "You are not authorized to {verb} this {singular} because {title} {list} for the label \"Payments\"."
            ))
        );
    }
    Ok(())
}

async fn a_parts_change_keeps_to_the_records_whose_parent_the_caller_may_change(
    service: &PgService,
) -> TestResult {
    let notes = vec![
        grant("ReadProjectIncident"),
        grant("ReadIncidentInternalNote"),
        grant("EditIncidentInternalNote"),
        grant("DeleteIncidentInternalNote"),
    ];
    // Their change of an incident limited to a label keeps a note's change to its incidents.
    let limited = reader(with(
        notes.clone(),
        vec![on_payments("EditProjectIncident")],
    ));
    assert_eq!(change_note(service, NOTE_ON_PAYMENTS, &limited).await?, 1);
    assert_eq!(change_note(service, NOTE_ON_SEARCH, &limited).await?, 0);
    // A block with labels on changing the incident does too.
    let blocked = reader(with(
        notes.clone(),
        vec![
            grant("EditProjectIncident"),
            blocked_on_payments("EditProjectIncident"),
        ],
    ));
    assert_eq!(change_note(service, NOTE_ON_PAYMENTS, &blocked).await?, 0);
    assert_eq!(change_note(service, NOTE_ON_SEARCH, &blocked).await?, 1);
    // Limited to the incidents their team owns: the notes of those.
    let owned = reader(with(
        notes.clone(),
        vec![grant("EditProjectIncident").with_scope(PermissionScope::Owned)],
    ));
    assert_eq!(change_note(service, NOTE_ON_TEAMS_OWN, &owned).await?, 1);
    assert_eq!(change_note(service, NOTE_ON_SEARCH, &owned).await?, 0);
    // No permission to change the incident at all: the notes' own permission decides.
    let notes_only = reader(notes.clone());
    assert_eq!(change_note(service, NOTE_ON_SEARCH, &notes_only).await?, 1);
    // A delete weighs no grant of the incident's.
    assert_eq!(delete_note(service, NOTE_ON_SEARCH, &limited).await?, 1);
    Ok(())
}

/// The refusal of a parent its reader may not read: the one a parent that does not exist gets.
fn unreadable(part: &str, field: &str, id: &str) -> DbError {
    DbError::BadData(format!(
        "This {part} references records that are not in this project: {field} \"{id}\". Please pick values from this project and try again."
    ))
}

/// An editor who reads the Payments status pages alone, and edits announcements.
async fn an_update_gives_a_record_only_parents_its_editor_reads(service: &PgService) -> TestResult {
    let announcements = table("StatusPageAnnouncement")?;
    let editor = reader(vec![
        on_payments("ReadProjectStatusPage"),
        grant("ReadStatusPageAnnouncement"),
        grant("EditStatusPageAnnouncement"),
    ]);
    let id = uuid(ON_BOTH_PAGES)?;
    let change = |data: Value| {
        let editor = &editor;
        async move {
            service
                .update_one_by_id(announcements, id, row(data), None, editor)
                .await
        }
    };
    // The pages it is on already stay, the one its editor may not read among them: the form saves
    // the whole list again.
    let data = json!({ "title": "Tonight", "statusPages": [PAGE, SEARCH_PAGE] });
    assert_eq!(change(data).await?, 1);
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let select = row(json!({ "title": true, "statusPages": { "_id": true } }));
    let saved = service
        .find_one_by_id(announcements, id, Some(&select), &root)
        .await?
        .ok_or("the announcement")?;
    assert_eq!(saved["title"], json!("Tonight"));
    let mut pages: Vec<&str> = saved["statusPages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| page.get("_id").and_then(Value::as_str))
        .collect();
    pages.sort_unstable();
    assert_eq!(pages, [PAGE, SEARCH_PAGE]);
    // Another one is added only when its editor may read it, whole or by entry.
    let refused = unreadable(
        "status page announcement",
        "Status Pages",
        OTHER_SEARCH_PAGE,
    );
    let data = json!({ "statusPages": [PAGE, SEARCH_PAGE, OTHER_SEARCH_PAGE] });
    assert_eq!(change(data).await, Err(refused.clone()));
    // And it is named with what else of the update is not in the project, whether its editor may
    // not read it or it is not there.
    let (no_page, no_monitor) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    for page in [OTHER_SEARCH_PAGE, no_page.as_str()] {
        let data = json!({ "statusPages": [PAGE, page], "monitors": [no_monitor] });
        let both = format!("Status Pages \"{page}\", Monitors \"{no_monitor}\"");
        let refused = format!("This status page announcement references records that are not in this project: {both}. Please pick values from this project and try again.");
        assert_eq!(change(data).await, Err(DbError::BadData(refused)));
    }
    let by_entry = |add: &[&str], remove: &[&str]| {
        let ids = |ids: &[&str]| ids.iter().map(|id| uuid(id)).collect::<Result<Vec<_>, _>>();
        let change = ListChange {
            add: ids(add)?,
            remove: ids(remove)?,
        };
        Ok::<_, uuid::Error>(ListChanges::from([("statusPages".to_string(), change)]))
    };
    let changed = |changes: ListChanges| {
        let editor = &editor;
        async move {
            service
                .update_one_by_id(announcements, id, Map::new(), Some(changes), editor)
                .await
        }
    };
    assert_eq!(
        changed(by_entry(&[OTHER_SEARCH_PAGE], &[])?).await,
        Err(refused)
    );
    assert_eq!(changed(by_entry(&[], &[SEARCH_PAGE])?).await?, 1);
    // Taken off its last page it is the whole project's, which this editor's read does not reach.
    let of_the_project = DbError::NotAuthorized(
        "A Status Page Announcement you change must belong to a Status Page you can read: your access to Status Pages covers only some of them."
            .to_string(),
    );
    assert_eq!(
        changed(by_entry(&[], &[PAGE])?).await,
        Err(of_the_project.clone())
    );
    assert_eq!(
        change(json!({ "statusPages": [] })).await,
        Err(of_the_project)
    );
    // One whose read reaches every page adds any of them.
    let everywhere = reader(vec![
        grant("ReadProjectStatusPage"),
        grant("ReadStatusPageAnnouncement"),
        grant("EditStatusPageAnnouncement"),
    ]);
    let data = row(json!({ "statusPages": [PAGE, OTHER_SEARCH_PAGE] }));
    let written = service
        .update_one_by_id(announcements, id, data, None, &everywhere)
        .await?;
    assert_eq!(written, 1);
    Ok(())
}

/// A workflow variable of no workflow is every workflow's.
async fn a_record_of_no_parent_is_the_whole_projects(service: &PgService) -> TestResult {
    let variables = table("WorkflowVariable")?;
    let variable = |workflow: Option<&str>| {
        let mut data = json!({ "projectId": PROJECT, "name": "PORT", "content": "5432" });
        if let Some(workflow) = workflow {
            data["workflowId"] = json!(workflow);
        }
        row(data)
    };
    let change = |id: &'static str, props: InteractionProps| async move {
        let data = row(json!({ "content": "5433" }));
        service
            .update_one_by_id(variables, uuid(id)?, data, None, &props)
            .await
            .map_err(Box::<dyn std::error::Error>::from)
    };
    // A creator who reads only the Payments workflows makes variables of those.
    let limited = reader(vec![
        on_payments("ReadWorkflow"),
        grant("ReadWorkflowVariable"),
        grant("CreateWorkflowVariable"),
        grant("EditWorkflowVariable"),
    ]);
    service
        .create(
            variables,
            variable(Some(PAYMENTS_WORKFLOW)),
            &limited,
            Vec::new(),
        )
        .await?;
    let said = service
        .create(
            variables,
            variable(Some(SEARCH_WORKFLOW)),
            &limited,
            Vec::new(),
        )
        .await
        .map(|_| ());
    assert_eq!(
        said,
        Err(unreadable("workflow variable", "Workflow", SEARCH_WORKFLOW))
    );
    let said = service
        .create(variables, variable(None), &limited, Vec::new())
        .await
        .map(|_| ());
    assert_eq!(
        said,
        Err(DbError::NotAuthorized(
            "A Workflow Variable you create must belong to a Workflow you can read: your access to Workflows covers only some of them."
                .to_string()
        ))
    );
    // Asked without creating, the answer is the same.
    let asked = service
        .check_caller_may_create(variables, variable(None), &limited)
        .await;
    assert_eq!(asked, said);
    assert_eq!(change(GLOBAL_VARIABLE, limited).await?, 0);
    let everywhere = reader(vec![
        grant("ReadWorkflow"),
        grant("ReadWorkflowVariable"),
        grant("CreateWorkflowVariable"),
    ]);
    service
        .create(variables, variable(None), &everywhere, Vec::new())
        .await?;
    // A block with labels takes away only the variables of the workflows carrying them: on
    // reading the workflows, and on changing them.
    for blocked in ["ReadWorkflow", "EditWorkflow"] {
        let props = reader(vec![
            grant("ReadWorkflow"),
            grant("EditWorkflow"),
            grant("ReadWorkflowVariable"),
            grant("EditWorkflowVariable"),
            blocked_on_payments(blocked),
        ]);
        for (id, written) in [
            (PAYMENTS_VARIABLE, 0),
            (SEARCH_VARIABLE, 1),
            (GLOBAL_VARIABLE, 1),
        ] {
            assert_eq!(change(id, props.clone()).await?, written, "{blocked}: {id}");
        }
    }
    Ok(())
}

/// What a change of labels leaves a record carrying is held to its editor's permission.
async fn a_change_of_labels_keeps_to_its_editors_permission(service: &PgService) -> TestResult {
    let groups = table("MonitorGroup")?;
    let id = uuid(PAYMENTS_GROUP)?;
    let change = |labels: Value, props: InteractionProps| async move {
        service
            .update_one_by_id(groups, id, row(json!({ "labels": labels })), None, &props)
            .await
    };
    let limited = || {
        reader(vec![
            grant("ReadMonitorGroup"),
            on_payments("EditMonitorGroup"),
        ])
    };
    let refused = DbError::NotAuthorized(
        "Your access lets you change Monitor Groups only with one of these labels: Payments. Keep one of them and try again."
            .to_string(),
    );
    assert_eq!(
        change(json!([SEARCH]), limited()).await,
        Err(refused.clone())
    );
    assert_eq!(change(json!([]), limited()).await, Err(refused.clone()));
    let taken_off = ListChanges::from([(
        "labels".to_string(),
        ListChange {
            add: Vec::new(),
            remove: vec![uuid(PAYMENTS)?],
        },
    )]);
    let said = service
        .update_one_by_id(groups, id, Map::new(), Some(taken_off), &limited())
        .await;
    assert_eq!(said, Err(refused));
    let renamed = service
        .update_one_by_id(
            groups,
            id,
            row(json!({ "name": "Cards" })),
            None,
            &limited(),
        )
        .await?;
    assert_eq!(renamed, 1);
    assert_eq!(change(json!([PAYMENTS, SEARCH]), limited()).await?, 1);
    // A block with labels: the change adds none of them.
    let blocked = reader(vec![
        grant("ReadMonitorGroup"),
        grant("EditMonitorGroup"),
        UserPermission::block("EditMonitorGroup")
            .with_labels([OTHER_LABEL])
            .with_team(TEAM, Some("SRE")),
    ]);
    assert_eq!(
        change(json!([PAYMENTS, OTHER_LABEL]), blocked.clone()).await,
        Err(DbError::NotAuthorized(
            "You are not authorized to change this Monitor Group because Edit Monitor Group is in the \"SRE\" team's permission block list for the label \"Ledger\"."
                .to_string()
        ))
    );
    assert_eq!(change(json!([PAYMENTS]), blocked).await?, 1);

    // A part carries the labels of the records it names: taken off its Payments page, an
    // announcement carries the other page's.
    let announcements = table("StatusPageAnnouncement")?;
    let editor = reader(vec![
        grant("ReadProjectStatusPage"),
        grant("ReadStatusPageAnnouncement"),
        on_payments("EditStatusPageAnnouncement"),
    ]);
    let put_on = |pages: &[&str]| {
        let (editor, data) = (&editor, row(json!({ "statusPages": pages })));
        async move {
            service
                .update_one_by_id(announcements, uuid(ON_BOTH_PAGES)?, data, None, editor)
                .await
                .map_err(Box::<dyn std::error::Error>::from)
        }
    };
    assert_eq!(put_on(&[PAGE, SEARCH_PAGE]).await?, 1);
    let said = put_on(&[SEARCH_PAGE])
        .await
        .map_err(|error| error.to_string());
    assert_eq!(
        said,
        Err("Your access lets you change Status Page Announcements only for records with one of these labels: Payments.".to_string())
    );
    // On no page at all it is about no label, as a read takes it.
    assert_eq!(put_on(&[]).await?, 1);
    // And of a record it named none of before: a page's resource is given a group.
    let resources = table("StatusPageResource")?;
    let placer = reader(vec![
        grant("ReadProjectStatusPage"),
        grant("ReadStatusPageResource"),
        grant("EditStatusPageResource"),
        UserPermission::block("EditStatusPageResource")
            .with_labels([SEARCH])
            .with_team(TEAM, Some("SRE")),
    ]);
    let give = |group: &str| {
        let (placer, data) = (&placer, row(json!({ "monitorGroupId": group })));
        async move {
            let id = uuid(PAGE_RESOURCE).map_err(|error| DbError::BadData(error.to_string()))?;
            service
                .update_one_by_id(resources, id, data, None, placer)
                .await
        }
    };
    assert_eq!(
        give(SEARCH_GROUP).await,
        Err(DbError::NotAuthorized(
            "You are not authorized to change this Status Page Resource because Edit Status Page Resource is in the \"SRE\" team's permission block list for the label \"Search\"."
                .to_string()
        ))
    );
    assert_eq!(give(PAYMENTS_GROUP).await?, 1);
    // Beside a permission scoped to Owned: a group its editor's team owns carries none of them.
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let owner = json!({ "projectId": PROJECT, "monitorGroupId": PAYMENTS_GROUP, "teamId": TEAM });
    service
        .create(
            table("MonitorGroupOwnerTeam")?,
            row(owner),
            &root,
            Vec::new(),
        )
        .await?;
    let beside = reader(vec![
        grant("ReadMonitorGroup"),
        on_payments("EditMonitorGroup"),
        grant("EditMonitorGroup").with_scope(PermissionScope::Owned),
    ]);
    assert_eq!(change(json!([SEARCH]), beside).await?, 1);
    Ok(())
}

/// An inventory item names its resource by an id that may be of any kind.
async fn a_row_is_weighed_by_the_records_its_plain_ids_name(service: &PgService) -> TestResult {
    let items = table("InventoryItem")?;
    let read = |props: InteractionProps| async move {
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        let found = service
            .find_by(
                items,
                Map::new(),
                Some(&select),
                None,
                0,
                100,
                &props,
                false,
            )
            .await?;
        let mut ids: Vec<String> = found
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
            .collect();
        ids.sort();
        Ok::<_, DbError>(ids)
    };
    let limited = reader(vec![on_payments("ReadTelemetryService")]);
    assert_eq!(read(limited).await?, [PAYMENTS_ITEM, PLAIN_ITEM]);
    let blocked = reader(vec![
        grant("ReadTelemetryService"),
        blocked_on_payments("ReadTelemetryService"),
    ]);
    assert_eq!(read(blocked).await?, [SEARCH_ITEM, PLAIN_ITEM]);
    // And on a create: the resource it names carries one of the labels.
    let dismissals = table("RecommendationDismissal")?;
    let creator = reader(vec![on_payments("CreateRecommendationDismissal")]);
    let dismissal = |resource: &str| {
        row(json!({
            "projectId": PROJECT,
            "recommendationType": "monitor",
            "recommendationId": "add-a-monitor",
            "resourceType": "Incident",
            "resourceId": resource,
        }))
    };
    service
        .create(dismissals, dismissal(ON_PAYMENTS), &creator, Vec::new())
        .await?;
    let said = service
        .create(dismissals, dismissal(ON_SEARCH), &creator, Vec::new())
        .await
        .map(|_| ());
    assert_eq!(
        said,
        Err(DbError::NotAuthorized(
            "Your access lets you create Recommendation Dismissals only for records with one of these labels: Payments."
                .to_string()
        ))
    );
    Ok(())
}

/// The id of the row of `model` whose record is `about` one of the kinds [`FOLLOWING`] names.
fn following(model: &str, about: usize) -> String {
    let all = [
        "DataStore",
        "DataAsset",
        "Runbook",
        "RunbookExecution",
        "SecurityCase",
    ]
    .into_iter()
    .chain(FOLLOWING.iter().map(|(name, _, _)| *name));
    let kind = all.take_while(|name| *name != model).count();
    format!("3a{kind:06x}-0000-4000-8000-{about:012x}")
}

/// A row of every model of [`FOLLOWING`] for each kind of record the one it belongs to is about.
async fn seed_what_follows_a_record(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            service
                .create(table(name)?, row(data), &root, Vec::new())
                .await
                .map_err(|error| format!("{name}: {error}"))?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    let data = json!({
        "_id": ON_NO_LABEL, "projectId": PROJECT, "title": "Checkout is slow",
        "currentIncidentStateId": STATE, "incidentSeverityId": SEVERITY,
    });
    create("Incident", data).await?;

    // Tables, each of a data store, and a report about each.
    for (about, labels) in [
        (OF_PAYMENTS, json!([PAYMENTS])),
        (OF_SEARCH, json!([SEARCH])),
        (OF_NO_LABEL, json!([])),
    ] {
        let store = following("DataStore", about);
        let asset = following("DataAsset", about);
        let data = json!({
            "_id": store, "projectId": PROJECT, "name": "Orders", "kind": "PostgreSQL",
            "storeKey": store, "labels": labels,
        });
        create("DataStore", data).await?;
        let data = json!({
            "_id": asset, "projectId": PROJECT, "dataStoreId": store, "name": "orders",
            "assetKey": asset,
        });
        create("DataAsset", data).await?;
        let data = json!({
            "_id": following("DataIssueReport", about), "projectId": PROJECT, "dataAssetId": asset,
            "note": "The totals are wrong",
        });
        create("DataIssueReport", data).await?;
        // Runs of runbooks, and the job each gives a runner.
        let runbook = following("Runbook", about);
        let execution = following("RunbookExecution", about);
        let data = json!({ "_id": runbook, "projectId": PROJECT, "name": "Restart", "slug": runbook, "labels": labels });
        create("Runbook", data).await?;
        let data = json!({
            "_id": execution, "projectId": PROJECT, "runbookId": runbook,
            "runbookNameSnapshot": "Restart", "status": "Running",
        });
        create("RunbookExecution", data).await?;
    }
    for (about, execution) in [
        (
            OF_PAYMENTS,
            Some(following("RunbookExecution", OF_PAYMENTS)),
        ),
        (OF_SEARCH, Some(following("RunbookExecution", OF_SEARCH))),
        (
            OF_NO_LABEL,
            Some(following("RunbookExecution", OF_NO_LABEL)),
        ),
        (OF_NONE, None),
    ] {
        let data = json!({
            "_id": following("RunnerJob", about), "projectId": PROJECT, "runbookExecutionId": execution,
            "script": "systemctl restart checkout", "status": "Queued", "stepId": "restart",
            "stepType": "Bash", "timeoutInMs": 60_000, "claimDeadlineAt": "2030-01-01T00:00:00.000Z",
        });
        create("RunnerJob", data).await?;
    }

    // Security cases, each of an incident or of none, with a note, and a block each with what
    // enforces it.
    let data = json!({ "_id": CASE_PRIORITY, "projectId": PROJECT, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 });
    create("SecurityCasePriority", data).await?;
    let data = json!({ "_id": CASE_STATUS, "projectId": PROJECT, "name": "Open", "slug": "open", "color": "#ff0000", "order": 1 });
    create("SecurityCaseStatus", data).await?;
    for (about, incident) in [
        (OF_PAYMENTS, Some(ON_PAYMENTS)),
        (OF_SEARCH, Some(ON_SEARCH)),
        (ABOUT_NONE, None),
        (OF_NO_LABEL, Some(ON_NO_LABEL)),
    ] {
        let case = following("SecurityCase", about);
        let data = json!({
            "_id": case, "projectId": PROJECT, "title": "Sign-ins from a new country",
            "securityCasePriorityId": CASE_PRIORITY, "securityCaseStatusId": CASE_STATUS,
            "incidentId": incident,
        });
        create("SecurityCase", data).await?;
        let data = json!({
            "_id": following("SecurityCaseNote", about), "projectId": PROJECT,
            "securityCaseId": case, "note": "Looking",
        });
        create("SecurityCaseNote", data).await?;
    }
    let data = json!({
        "_id": EDGE, "projectId": PROJECT, "name": "Cloudflare", "provider": "cloudflare",
        "secrets": "{}",
    });
    create("SecurityEventConnection", data).await?;
    for about in [OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL, OF_NONE] {
        let case = (about != OF_NONE).then(|| following("SecurityCase", about));
        let block = following("SecurityBlock", about);
        let data = json!({
            "_id": block, "projectId": PROJECT, "securityCaseId": case, "indicatorType": "IP",
            "value": format!("203.0.113.{about}"),
        });
        create("SecurityBlock", data).await?;
        let data = json!({
            "_id": following("SecurityBlockEnforcement", about), "projectId": PROJECT,
            "securityBlockId": block, "destinationKey": format!("Cloudflare:{EDGE}"),
            "destinationName": "Cloudflare", "provider": "Cloudflare", "connectionId": EDGE,
        });
        create("SecurityBlockEnforcement", data).await?;
    }
    Ok(())
}

/// The ids of the rows of `model` that `props` reads: in a list, and as many in a count.
async fn ids_listed(
    service: &PgService,
    model: &str,
    props: &InteractionProps,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let found = service
        .find_by(
            table(model)?,
            Map::new(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let counted = service
        .count_by(table(model)?, Map::new(), None, props, false)
        .await?;
    assert_eq!(counted.count, u64::try_from(found.rows.len())?, "{model}");
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// Which rows of `model` `props` reads, by what the record each belongs to is about.
async fn read_of_what_follows(
    service: &PgService,
    model: &str,
    props: &InteractionProps,
) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
    let ids = ids_listed(service, model, props).await?;
    let about = [OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL, OF_NONE];
    let read: Vec<usize> = about
        .into_iter()
        .filter(|about| ids.contains(&following(model, *about)))
        .collect();
    assert_eq!(read.len(), ids.len(), "{model}: {ids:?}");
    Ok(read)
}

/// A record without labels that belongs to one without labels either carries what that one's
/// records carry: a report about a table is read by the labels of the table's data store, and a
/// note of a security case by those of the case's incident. One that is about no labelled record
/// at all stays the whole project's.
async fn a_record_follows_the_unlabelled_one_it_belongs_to(service: &PgService) -> TestResult {
    for (model, read, made) in FOLLOWING {
        // The cases themselves are read whole: only the permission on the part is limited.
        let held = |on_the_part: Vec<UserPermission>| {
            reader(with(vec![grant("ReadSecurityCase")], on_the_part))
        };
        let but = |left_out: &[usize]| -> Vec<usize> {
            made.iter()
                .copied()
                .filter(|about| !left_out.contains(about))
                .collect()
        };
        let whole = held(vec![grant(read)]);
        assert_eq!(
            read_of_what_follows(service, model, &whole).await?,
            *made,
            "{model}"
        );
        // A grant limited to a label reaches what carries it, and what is about no labelled record.
        let limited = held(vec![on_payments(read)]);
        assert_eq!(
            read_of_what_follows(service, model, &limited).await?,
            but(&[OF_SEARCH, OF_NO_LABEL]),
            "{model} read for a label"
        );
        // A block for a label takes away what carries it, and nothing else.
        let blocked = held(vec![grant(read), blocked_on_payments(read)]);
        assert_eq!(
            read_of_what_follows(service, model, &blocked).await?,
            but(&[OF_PAYMENTS]),
            "{model} blocked for a label"
        );
    }
    // The same of a role that reads every kind of record: here the case a note is on is weighed
    // by the same block.
    for (model, role) in [
        ("DataIssueReport", "Viewer"),
        ("SecurityCaseNote", "SecurityViewer"),
        ("SecurityBlock", "SecurityViewer"),
    ] {
        let made = FOLLOWING
            .iter()
            .find(|(name, _, _)| *name == model)
            .map_or(&[][..], |(_, _, made)| made);
        let blocked = reader(vec![grant(role), blocked_on_payments(role)]);
        let left: Vec<usize> = made
            .iter()
            .copied()
            .filter(|about| *about != OF_PAYMENTS)
            .collect();
        assert_eq!(
            read_of_what_follows(service, model, &blocked).await?,
            left,
            "{model} under a block on {role}"
        );
    }
    Ok(())
}

/// A managed device is about no labelled record: the inventory item that the import makes for it, or
/// finds, names the device itself, which carries no labels. So a role limited to a label lists the
/// device and its apps, as whatever belongs to the whole project, and a block for one leaves them.
async fn a_managed_device_is_about_no_labelled_record(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    for (name, data) in [
        (
            "DeviceManagementConnection",
            json!({
                "_id": DEVICE_SERVICE, "projectId": PROJECT, "name": "Tills", "provider": "Esper",
                "secrets": "{}",
            }),
        ),
        (
            "InventoryItem",
            json!({
                "_id": ITEM_OF_THE_DEVICE, "projectId": PROJECT, "entityType": "host",
                "entityKey": "till-1", "source": "inventory", "displayName": "till-1",
                "resourceType": "ManagedDevice", "resourceId": DEVICE,
            }),
        ),
        (
            "ManagedDevice",
            json!({
                "_id": DEVICE, "projectId": PROJECT, "connectionId": DEVICE_SERVICE,
                "providerDeviceId": "till-1", "inventoryItemId": ITEM_OF_THE_DEVICE,
            }),
        ),
        (
            "ManagedDeviceApp",
            json!({
                "_id": APP_ON_THE_DEVICE, "projectId": PROJECT, "connectionId": DEVICE_SERVICE,
                "managedDeviceId": DEVICE, "packageName": "io.acme.till",
            }),
        ),
    ] {
        service
            .create(table(name)?, row(data), &root, Vec::new())
            .await
            .map_err(|error| format!("{name}: {error}"))?;
    }
    for role in ["Viewer", "ProjectMember", "InventoryViewer"] {
        for held in [
            vec![on_payments(role)],
            vec![grant(role), blocked_on_payments(role)],
        ] {
            let props = reader(held.clone());
            for (model, id) in [
                ("ManagedDevice", DEVICE),
                ("ManagedDeviceApp", APP_ON_THE_DEVICE),
            ] {
                let listed = ids_listed(service, model, &props).await?;
                assert_eq!(listed, [id], "{model} read with {held:?}");
            }
        }
    }
    Ok(())
}

/// A note of a security case is changed, deleted and created by the labels of the case's incident,
/// as an incident's notes are by the incident's.
async fn a_note_of_a_security_case_is_written_by_the_labels_of_its_incident(
    service: &PgService,
) -> TestResult {
    let notes = table("SecurityCaseNote")?;
    let held = |more: Vec<UserPermission>| {
        reader(with(
            vec![grant("ReadSecurityCase"), grant("ReadSecurityCaseNote")],
            more,
        ))
    };
    let change = |about: usize, props: InteractionProps| async move {
        let data = row(json!({ "note": "Rewritten" }));
        let id = uuid(&following("SecurityCaseNote", about))?;
        Ok::<_, Box<dyn std::error::Error>>(
            service
                .update_one_by_id(notes, id, data, None, &props)
                .await?,
        )
    };
    let every = [OF_PAYMENTS, OF_SEARCH, ABOUT_NONE, OF_NO_LABEL];
    let limited = held(vec![on_payments("EditSecurityCaseNote")]);
    let blocked = held(vec![
        grant("EditSecurityCaseNote"),
        blocked_on_payments("EditSecurityCaseNote"),
    ]);
    for about in every {
        let of_limited = u64::from([OF_PAYMENTS, ABOUT_NONE].contains(&about));
        assert_eq!(change(about, limited.clone()).await?, of_limited, "{about}");
        let of_blocked = u64::from(about != OF_PAYMENTS);
        assert_eq!(change(about, blocked.clone()).await?, of_blocked, "{about}");
    }

    // Whoever may read a note and not delete it is told the block that keeps them from it.
    let blocked = held(vec![
        grant("DeleteSecurityCaseNote"),
        blocked_on_payments("DeleteSecurityCaseNote"),
    ]);
    let of_payments = uuid(&following("SecurityCaseNote", OF_PAYMENTS))?;
    let deleted = service
        .delete_one_by_id(notes, of_payments, false, &blocked)
        .await?;
    assert_eq!(deleted, 0);
    let delete = DatabaseRequestType::Delete;
    assert_eq!(
        service
            .get_unwritten_by_id_error(notes, of_payments, &blocked, delete)
            .await,
        DbError::NotAuthorized(
            "You are not authorized to delete this Security Case Note because Delete Security Case Note is in the \"SRE\" team's permission block list for the label \"Payments\"."
                .to_string()
        )
    );

    let add = |about: usize, props: InteractionProps| async move {
        let case = following("SecurityCase", about);
        let data = json!({ "projectId": PROJECT, "securityCaseId": case, "note": "Added" });
        service
            .create(notes, row(data), &props, Vec::new())
            .await
            .map(|_| ())
    };
    let limited = held(vec![on_payments("CreateSecurityCaseNote")]);
    let blocked = held(vec![
        grant("CreateSecurityCaseNote"),
        blocked_on_payments("CreateSecurityCaseNote"),
    ]);
    let outside = DbError::NotAuthorized(
        "Your access lets you create Security Case Notes only for records with one of these labels: Payments."
            .to_string(),
    );
    let on_the_label = DbError::NotAuthorized(
        "You are not authorized to create this Security Case Note because Create Security Case Note is in the \"SRE\" team's permission block list for the label \"Payments\"."
            .to_string(),
    );
    for about in every {
        let of_limited = match about {
            OF_PAYMENTS | ABOUT_NONE => Ok(()),
            _ => Err(outside.clone()),
        };
        assert_eq!(add(about, limited.clone()).await, of_limited, "{about}");
        let of_blocked = match about {
            OF_PAYMENTS => Err(on_the_label.clone()),
            _ => Ok(()),
        };
        assert_eq!(add(about, blocked.clone()).await, of_blocked, "{about}");
    }
    Ok(())
}

/// A comparison of two tables is given another: what it follows once written is held to its
/// editor's permission, as the labels a record is written with are.
async fn a_change_keeps_a_record_to_the_labels_of_what_it_follows(
    service: &PgService,
) -> TestResult {
    let comparisons = table("DataReconciliation")?;
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let id = Uuid::new_v4();
    let of_search = following("DataAsset", OF_SEARCH);
    let data = json!({
        "_id": id, "projectId": PROJECT, "name": "Orders add up", "sourceDataAssetId": of_search,
        "sourceMeasure": "RowCount", "targetMeasure": "RowCount", "tolerance": 0,
        "toleranceType": "Absolute",
    });
    service
        .create(comparisons, row(data), &root, Vec::new())
        .await?;
    let change = |key: &'static str, about: usize, props: InteractionProps| async move {
        let data = row(json!({ key: following("DataAsset", about) }));
        service
            .update_one_by_id(comparisons, id, data, None, &props)
            .await
    };
    let blocked = reader(vec![
        grant("ReadDataAsset"),
        grant("EditDataAsset"),
        blocked_on_payments("EditDataAsset"),
    ]);
    assert_eq!(
        change("targetDataAssetId", OF_PAYMENTS, blocked.clone()).await,
        Err(DbError::NotAuthorized(
            "You are not authorized to change this Data Reconciliation because Edit Data Asset is in the \"SRE\" team's permission block list for the label \"Payments\"."
                .to_string()
        ))
    );
    let target = "targetDataAssetId";
    assert_eq!(change(target, OF_NO_LABEL, blocked).await, Ok(1));
    let on_search = reader(vec![
        grant("ReadDataAsset"),
        grant("EditDataAsset").with_labels([SEARCH]),
    ]);
    assert_eq!(
        change("sourceDataAssetId", OF_PAYMENTS, on_search.clone()).await,
        Err(DbError::NotAuthorized(
            "Your access lets you change Data Reconciliations only for records with one of these labels: Search."
                .to_string()
        ))
    );
    // It still reads the table on Search.
    assert_eq!(change(target, OF_PAYMENTS, on_search).await, Ok(1));
    Ok(())
}

/// What reads or changes records with a statement of its own asks for the ids that the caller
/// reaches: the same ones that the table's list finds for them, and, for an action with
/// permissions of its own, those that their grants of these reach as well.
async fn the_ids_a_caller_reaches_are_those_their_list_finds(service: &PgService) -> TestResult {
    let items = table("InventoryItem")?;
    let (payments, search, plain) = (uuid(PAYMENTS_ITEM)?, uuid(SEARCH_ITEM)?, uuid(PLAIN_ITEM)?);
    let all = [plain, search, payments];
    let (read, edit) = ("ReadTelemetryService", "EditTelemetryService");

    let everything = reader(vec![grant(read)]);
    assert_eq!(service.ids_read(items, &everything).await?, None);
    assert_eq!(service.ids_read_among(items, &all, &everything).await?, all);
    for (held, found) in [
        (vec![on_payments(read)], [plain, payments]),
        (
            vec![grant(read), blocked_on_payments(read)],
            [plain, search],
        ),
    ] {
        let props = reader(held);
        let mut ids = service.ids_read(items, &props).await?.unwrap_or_default();
        ids.sort_unstable_by(|one, other| other.cmp(one));
        assert_eq!(ids, found);
        assert_eq!(service.ids_read_among(items, &all, &props).await?, found);
    }
    let of_incidents = reader(reading());
    let refused = service.ids_read(items, &of_incidents).await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );

    let none: [Uuid; 0] = [];
    for (held, reached) in [
        (vec![grant(read), grant(edit)], &all[..]),
        (vec![grant(read), on_payments(edit)], &[plain, payments]),
        (vec![on_payments(read), grant(edit)], &[plain, payments]),
        (vec![grant(read)], &none),
        // Who holds no read of them, and only what the action asks for.
        (vec![grant(edit)], &all),
        (vec![on_payments(edit)], &[plain, payments]),
        (
            vec![grant(edit), blocked_on_payments(read)],
            &[plain, search],
        ),
        (vec![grant(edit), UserPermission::block(read)], &none),
    ] {
        let props = reader(held.clone());
        let ids = service.ids_reached_by(items, &all, &props, &[edit]).await?;
        assert_eq!(ids, reached, "{held:?}");
    }
    Ok(())
}

/// The order of the resources of `page`, by id.
async fn resource_orders(
    service: &PgService,
    page: &str,
) -> Result<Vec<(String, i64)>, Box<dyn std::error::Error>> {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let select = row(json!({ "_id": true, "order": true }));
    let found = service
        .find_by(
            table("StatusPageResource")?,
            row(json!({ "statusPageId": page })),
            Some(&select),
            None,
            0,
            100,
            &root,
            false,
        )
        .await?;
    let mut orders: Vec<(String, i64)> = found
        .rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(Value::as_str)?.to_string();
            Some((id, row.get("order").and_then(Value::as_i64)?))
        })
        .collect();
    orders.sort();
    Ok(orders)
}

/// An editor who reads every status page and its resources, but changes the resources of the
/// Payments pages alone: the Search page's resources keep their order, the Payments page's are
/// put in a new one, and each row given another number is in the audit log as changed by them.
async fn a_row_of_a_list_is_moved_only_by_who_may_change_it(
    service: &PgService,
    audit: &RecordingAuditEmitter,
) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let resources = table("StatusPageResource")?;
    for (id, page, order) in [
        (SECOND_PAGE_RESOURCE, PAGE, 2),
        (SEARCH_RESOURCE, SEARCH_PAGE, 1),
        (SECOND_SEARCH_RESOURCE, SEARCH_PAGE, 2),
    ] {
        let data = json!({ "_id": id, "projectId": PROJECT, "statusPageId": page, "displayName": "Search", "order": order });
        service
            .create(resources, row(data), &root, Vec::new())
            .await?;
    }
    let editor = reader(vec![
        grant("ReadProjectStatusPage"),
        grant("ReadStatusPageResource"),
        on_payments("EditStatusPageResource"),
    ]);
    let search_orders = resource_orders(service, SEARCH_PAGE).await?;
    let before = (audit.events().len(), audit.updates().len());
    let refused = service
        .move_in_list(
            resources,
            uuid(SECOND_SEARCH_RESOURCE)?,
            uuid(SEARCH_RESOURCE)?,
            &editor,
        )
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::NotAuthorized(
            "You do not have permission to update this status page resource.".to_string()
        ))
    );
    assert_eq!(resource_orders(service, SEARCH_PAGE).await?, search_orders);
    assert_eq!((audit.events().len(), audit.updates().len()), before);

    let moved = service
        .move_in_list(
            resources,
            uuid(SECOND_PAGE_RESOURCE)?,
            uuid(PAGE_RESOURCE)?,
            &editor,
        )
        .await?;
    assert_eq!(moved.changed_rows.len(), 2);
    assert_eq!(
        resource_orders(service, PAGE).await?,
        vec![
            (PAGE_RESOURCE.to_string(), 2),
            (SECOND_PAGE_RESOURCE.to_string(), 1)
        ]
    );
    // Each row given another number is an update of its number by the editor, from the one it had.
    assert_eq!(audit.events().len(), before.0);
    let mut logged: Vec<(String, Value, Value)> = audit.updates()[before.1..]
        .iter()
        .map(|update| {
            assert_eq!(update.event.operation, "update");
            assert_eq!(update.event.user_id.as_deref(), Some(READER));
            assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
            (
                update.event.record_id.to_ascii_lowercase(),
                Value::Object(update.before.clone()),
                Value::Object(update.after.clone()),
            )
        })
        .collect();
    logged.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        logged,
        vec![
            (
                PAGE_RESOURCE.to_string(),
                json!({ "order": 1 }),
                json!({ "order": 2 })
            ),
            (
                SECOND_PAGE_RESOURCE.to_string(),
                json!({ "order": 2 }),
                json!({ "order": 1 })
            ),
        ]
    );
    Ok(())
}

/// The order on-call pages in - the escalation rules of a policy, the layers of a schedule - is
/// changed by a member limited to a label, or to what they own, for the one policy and schedule
/// they may change. A move of the rest went through for whoever read it. One limited to what
/// they own in their reading too is not told which schedule a layer is of, and a move within
/// theirs numbered the layers of every other schedule.
async fn who_changes_some_on_call_puts_only_that_in_order(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            let created = service.create(table(name)?, row(data), &root, Vec::new());
            Ok::<_, Box<dyn std::error::Error>>(created.await?)
        }
    };
    for (parents, owners, key, rows, name) in [
        (
            "OnCallDutyPolicy",
            "OnCallDutyPolicyOwnerTeam",
            "onCallDutyPolicyId",
            "OnCallDutyPolicyEscalationRule",
            "escalation rule",
        ),
        (
            "OnCallDutyPolicySchedule",
            "OnCallDutyPolicyScheduleOwnerTeam",
            "onCallDutyPolicyScheduleId",
            "OnCallDutyPolicyScheduleLayer",
            "on-call schedule layer",
        ),
    ] {
        // Theirs carries the label and is their team's; the other is neither.
        let [theirs, other] = [(); 2].map(|()| Uuid::new_v4().to_string());
        let mut lists = Vec::new();
        for (parent, label) in [(&theirs, PAYMENTS), (&other, SEARCH)] {
            let data = json!({ "_id": parent, "projectId": PROJECT, "name": "Primary", "slug": parent, "labels": [label] });
            create(parents, data).await?;
            let list = [(); 3].map(|()| Uuid::new_v4());
            for (id, order) in list.iter().zip(1..) {
                let mut data =
                    json!({ "_id": id, "projectId": PROJECT, "name": "Step", "order": order });
                data[key] = json!(parent);
                if rows == "OnCallDutyPolicyScheduleLayer" {
                    data["startsAt"] = json!("2026-01-01T00:00:00.000Z");
                    data["handOffTime"] = json!("2026-01-02T00:00:00.000Z");
                }
                create(rows, data).await?;
            }
            lists.push(list);
        }
        let owner = json!({ "projectId": PROJECT, key: theirs, "teamId": TEAM });
        create(owners, owner).await?;
        let [own, others] = lists[..] else {
            return Err("two lists".into());
        };
        let rows = table(rows)?;
        let orders = async |list: [Uuid; 3]| {
            let mut orders = Vec::new();
            for id in list {
                let found = service.find_one_by_id(rows, id, None, &root).await?;
                orders.push(found.and_then(|row| row.get("order").and_then(Value::as_i64)));
            }
            Ok::<_, DbError>(orders)
        };

        // A grant of what somebody owns leaves their reading of schedules as it is.
        let schedules = rows.table_name == "OnCallDutyPolicyScheduleLayer";
        let member = || grant("OnCallMember");
        let owned = || member().with_scope(PermissionScope::Owned);
        let on_the_label = || member().with_labels([PAYMENTS]);
        for (held, reads_others) in [
            (vec![grant("Viewer"), on_the_label()], true),
            (vec![grant("Viewer"), owned()], true),
            (vec![on_the_label()], false),
            (vec![owned()], schedules),
        ] {
            let mover = reader(held.clone());
            let refusal = match reads_others {
                true => DbError::NotAuthorized(format!(
                    "You do not have permission to update this {name}."
                )),
                false => DbError::NotFound(format!("{} not found.", rows.singular_name)),
            };
            let moved = |id: Uuid, place_of: Uuid| service.move_in_list(rows, id, place_of, &mover);
            let refused = moved(others[2], others[0]).await;
            assert_eq!(refused.err(), Some(refusal), "{held:?}");
            // Nor is a place in the other list one of theirs.
            let mixed = moved(own[2], others[0]).await;
            assert!(matches!(mixed, Err(DbError::BadData(_))), "{held:?}");
            assert_eq!(orders(own).await?, [Some(1), Some(2), Some(3)], "{held:?}");

            let changed = moved(own[2], own[0]).await?.changed_rows.len();
            assert_eq!(changed, 3, "{held:?}");
            assert_eq!(orders(own).await?, [Some(2), Some(3), Some(1)], "{held:?}");
            assert_eq!(
                orders(others).await?,
                [Some(1), Some(2), Some(3)],
                "{held:?}"
            );
            moved(own[2], own[1]).await?;
        }
    }
    Ok(())
}

/// The reader, in two projects: holding `here` in the scene's project and `there` in the other,
/// reading across both.
fn reader_across(here: Vec<UserPermission>, there: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(READER, None::<&str>);
    props.is_multi_tenant_request = true;
    props.current_plan = Some(PlanType::Enterprise);
    for (project, permissions) in [(PROJECT, here), (OTHER_PROJECT, there)] {
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
    }
    props
}

/// A read of incidents across two projects - the scene's, where the reader reads those labelled
/// Payments, and another, where they read every one - as the Dashboard's lists of every
/// project read them.
async fn a_read_across_projects_keeps_to_what_each_project_lets_through(
    service: &PgService,
) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            service
                .create(table(name)?, row(data), &root, Vec::new())
                .await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    create(
        "Project",
        json!({ "_id": OTHER_PROJECT, "name": "Other", "slug": "other" }),
    )
    .await?;
    let state = json!({ "_id": OTHER_STATE, "projectId": OTHER_PROJECT, "name": "Created", "slug": "created", "color": "#ff0000", "order": 1 });
    create("IncidentState", state).await?;
    let severity = json!({ "_id": OTHER_SEVERITY, "projectId": OTHER_PROJECT, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 });
    create("IncidentSeverity", severity).await?;
    let incident = json!({
        "_id": IN_OTHER_PROJECT, "projectId": OTHER_PROJECT, "title": "Checkout is down",
        "currentIncidentStateId": OTHER_STATE, "incidentSeverityId": OTHER_SEVERITY,
    });
    create("Incident", incident).await?;

    let incidents = table("Incident")?;
    let across = reader_across(
        vec![on_payments("ReadProjectIncident")],
        vec![grant("ReadProjectIncident")],
    );
    let titles = |query: Value, props: InteractionProps| async move {
        let select = row(json!({ "_id": true, "title": true }));
        let found = service
            .find_by(
                incidents,
                row(query),
                Some(&select),
                None,
                0,
                100,
                &props,
                false,
            )
            .await?;
        let mut titles: Vec<(String, Option<String>)> = found
            .rows
            .iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                Some((
                    id,
                    row.get("title").and_then(Value::as_str).map(str::to_string),
                ))
            })
            .collect();
        titles.sort();
        Ok::<_, DbError>(titles)
    };
    let titled = |id: &str| (id.to_string(), Some("Checkout is down".to_string()));
    // Each project's rows by its own grants: the other project's title is not held to the
    // scene's labels.
    assert_eq!(
        titles(json!({}), across.clone()).await?,
        vec![titled(ON_PAYMENTS), titled(IN_OTHER_PROJECT)]
    );
    // The projects the filter names, and no other.
    let other_only = json!({ "projectId": { "_type": "Includes", "value": [OTHER_PROJECT] } });
    assert_eq!(
        titles(other_only, across.clone()).await?,
        vec![titled(IN_OTHER_PROJECT)]
    );
    let not_here = json!({ "projectId": { "_type": "NotEqual", "value": OTHER_PROJECT } });
    assert_eq!(
        titles(not_here, across.clone()).await?,
        vec![titled(ON_PAYMENTS)]
    );
    // A read no project lets through is refused, not answered with nothing.
    let reads_labels = || vec![grant("ReadProjectLabel")];
    let refused = titles(json!({}), reader_across(reads_labels(), reads_labels())).await;
    assert!(
        matches!(&refused, Err(DbError::NotAuthorized(why)) if why.contains("ncident")),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn parts_and_labelled_records_are_held_to_nodes_label_and_parent_rules_in_memory(
) -> TestResult {
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(InMemoryPgExecutor::new()), &audit);
    scenario(&service, &audit).await
}

#[tokio::test]
async fn parts_and_labelled_records_are_held_to_nodes_label_and_parent_rules_on_postgres(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(SqlxPgExecutor::new(pool, None)), &audit);
    scenario(&service, &audit).await
}

/// A statement that reads the table itself finds, held to a caller's read, what the list finds.
#[tokio::test]
async fn a_statement_held_to_a_read_finds_what_the_list_finds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), &audit);
    seed(&service).await?;
    seed_parts_of_other_records(&service).await?;
    let items = table("InventoryItem")?;
    let read = "ReadTelemetryService";
    for (held, found) in [
        (vec![on_payments(read)], [PAYMENTS_ITEM, PLAIN_ITEM]),
        (
            vec![grant(read), blocked_on_payments(read)],
            [SEARCH_ITEM, PLAIN_ITEM],
        ),
    ] {
        let condition = service.read_condition(items, &reader(held))?;
        let condition = condition.ok_or("they read every item")?;
        // Between parameters of the statement's own.
        let mut statement: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT i."_id"::text FROM "InventoryItem" i WHERE i."entityType" = "#,
        );
        statement.push_bind("service").push(" AND ");
        condition.push(&mut statement, "i")?;
        statement.push(r#" ORDER BY i."_id" LIMIT "#);
        statement.push_bind(10_i64);
        let ids: Vec<String> = statement.build_query_scalar().fetch_all(&pool).await?;
        assert_eq!(ids, found);
    }
    let everything = reader(vec![grant(read)]);
    assert!(service.read_condition(items, &everything)?.is_none());
    let refused = service.read_condition(items, &reader(reading()));
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );
    Ok(())
}

/// Whether somebody would read a note of an incident is told as their list of notes has it, and is
/// told the same once the incident has no note.
#[tokio::test]
async fn who_would_read_a_note_of_an_incident_is_told_without_the_note() -> TestResult {
    const INCIDENTS: [(&str, &str); 3] = [
        (ON_PAYMENTS, NOTE_ON_PAYMENTS),
        (ON_SEARCH, NOTE_ON_SEARCH),
        (TEAMS_OWN, NOTE_ON_TEAMS_OWN),
    ];
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), &audit);
    seed(&service).await?;
    // For its owners alone, and the reader is none of them.
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(uuid(ON_SEARCH)?)
        .execute(&pool)
        .await?;
    let notes = table("IncidentInternalNote")?;
    let read = "ReadIncidentInternalNote";
    let holding = |held| reader(with(vec![grant("ReadProjectIncident")], held));
    let readers = [
        (InteractionProps::root(), [true, true, true]),
        (holding(vec![grant(read)]), [true, false, true]),
        (holding(vec![on_payments(read)]), [true, false, false]),
        (
            holding(vec![grant(read), blocked_on_payments(read)]),
            [false, false, true],
        ),
        (
            holding(vec![grant(read).with_scope(PermissionScope::Owned)]),
            [false, false, true],
        ),
    ];
    for (props, expected) in &readers {
        let listed = notes_read(&service, props).await?;
        let listed = INCIDENTS.map(|(_, note)| listed.iter().any(|id| id == note));
        assert_eq!(
            &listed, expected,
            "{:?}",
            props.user_tenant_access_permission
        );
    }
    sqlx::query(r#"DELETE FROM "IncidentInternalNote""#)
        .execute(&pool)
        .await?;
    for (props, expected) in &readers {
        for ((incident, _), is_read) in INCIDENTS.iter().zip(expected) {
            let note = json!({ "projectId": PROJECT, "incidentId": incident });
            let would_read = service.would_read(notes, &note, props).await?;
            let held = &props.user_tenant_access_permission;
            assert_eq!(would_read, *is_read, "{incident} {held:?}");
        }
    }
    let note = json!({ "projectId": PROJECT, "incidentId": ON_PAYMENTS });
    let refused = service.would_read(notes, &note, &holding(Vec::new())).await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );
    Ok(())
}

/// More records than one read takes are all found.
#[tokio::test]
async fn every_id_a_caller_reads_is_found_however_many_there_are() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), &audit);
    seed(&service).await?;
    let written = sqlx::query(
        r#"INSERT INTO "InventoryItem" (version, "projectId", "entityType", "entityKey")
           SELECT 1, $1, 'service', 'service-' || n FROM generate_series(1, 20001) n"#,
    )
    .bind(uuid(PROJECT)?)
    .execute(&pool)
    .await?;
    let props = reader(vec![on_payments("ReadTelemetryService")]);
    let ids = service.ids_read(table("InventoryItem")?, &props).await?;
    let ids: HashSet<Uuid> = ids.unwrap_or_default().into_iter().collect();
    assert_eq!((written.rows_affected(), ids.len()), (20_001, 20_001));
    Ok(())
}

/// A change of labels is held to the ones its record carries once it is its turn, and not to those
/// that somebody else was replacing meanwhile.
#[tokio::test]
async fn a_change_of_labels_waits_for_somebody_elses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), &audit);
    seed(&service).await?;
    seed_parts_of_other_records(&service).await?;
    let (groups, id) = (table("MonitorGroup")?, uuid(PAYMENTS_GROUP)?);
    let limited = reader(vec![
        grant("ReadMonitorGroup"),
        on_payments("EditMonitorGroup"),
    ]);
    let whole = row(json!({ "name": "Theirs", "labels": [PAYMENTS] }));
    let added = ListChanges::from([(
        "labels".to_string(),
        ListChange {
            add: vec![uuid(OTHER_LABEL)?],
            remove: Vec::new(),
        },
    )]);
    for (data, changes) in [(whole, None), (Map::new(), Some(added))] {
        sqlx::query(r#"UPDATE "MonitorGroupLabel" SET "labelId" = $2 WHERE "monitorGroupId" = $1"#)
            .bind(id)
            .bind(uuid(PAYMENTS)?)
            .execute(&pool)
            .await?;
        // An administrator takes the group away from whoever may change only what is on Payments.
        let mut theirs = pool.begin().await?;
        for taken_away in [
            r#"UPDATE "MonitorGroup" SET "version" = "version" + 1 WHERE "_id" = $1 AND $2::uuid IS NOT NULL"#,
            r#"UPDATE "MonitorGroupLabel" SET "labelId" = $2 WHERE "monitorGroupId" = $1"#,
        ] {
            sqlx::query(taken_away)
                .bind(id)
                .bind(uuid(SEARCH)?)
                .execute(&mut *theirs)
                .await?;
        }
        let change = service.update_one_by_id(groups, id, data, changes, &limited);
        let let_go = async {
            until_waiting(&pool, 1).await?;
            theirs.commit().await
        };
        let both = async { tokio::join!(change, let_go) };
        let (written, let_go) = tokio::time::timeout(Duration::from_secs(30), both).await?;
        let_go?;
        assert_eq!(written?, 0);
        let now: Vec<(String, Uuid)> = sqlx::query_as(
            r#"SELECT g."name"::text, l."labelId" FROM "MonitorGroup" g
                 JOIN "MonitorGroupLabel" l ON l."monitorGroupId" = g."_id" WHERE g."_id" = $1"#,
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(now, [("Card".to_string(), uuid(SEARCH)?)]);
    }
    Ok(())
}
