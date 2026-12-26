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
//!   as by a relation (Node's `ReadPermission.getLabelledReferences`).
//! - A block with labels on a part's own permission is weighed by the labels of the record it is
//!   read through (Node's `ReadPermission.addLabelBlockToQuery`), on a read, a count, a change
//!   and a delete.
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
use uuid::Uuid;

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
    a_refused_write_names_the_block_of_it(service).await?;
    a_parts_change_keeps_to_the_records_whose_parent_the_caller_may_change(service).await?;
    seed_parts_of_other_records(service).await?;
    an_update_gives_a_record_only_parents_its_editor_reads(service).await?;
    a_record_of_no_parent_is_the_whole_projects(service).await?;
    a_change_of_labels_keeps_to_its_editors_permission(service).await?;
    a_row_is_weighed_by_the_records_its_plain_ids_name(service).await?;
    the_ids_a_caller_reaches_are_those_their_list_finds(service).await?;
    a_row_of_a_list_is_moved_only_by_who_may_change_it(service, audit).await?;
    a_read_across_projects_keeps_to_what_each_project_lets_through(service).await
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
