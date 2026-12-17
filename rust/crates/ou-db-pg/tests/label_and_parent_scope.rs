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
//! - A change of a part keeps to the records whose parent the caller may change: the parent's
//!   update grants limited to labels or to owned records, and blocks with labels on updating it
//!   (Node's `BasePermission.addParentAccessToQuery`). A delete weighs no grant of the parent's.

use ou_db_pg::create_scope::PendingRecord;
use ou_db_pg::{
    DbError, InMemoryPgExecutor, InteractionProps, ListChange, ListChanges, PermissionScope,
    PgExecutor, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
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

fn service(executor: Arc<dyn PgExecutor>) -> PgService {
    PgService::new(executor, PgServiceConfig::default())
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

async fn scenario(service: &PgService) -> TestResult {
    seed(service).await?;
    creates_are_held_to_their_labels(service).await?;
    a_record_not_saved_yet_carries_the_labels_it_is_created_with(service).await?;
    parts_are_created_under_parents_their_creator_reads(service).await?;
    a_block_with_labels_on_a_parts_permission_follows_its_record(service).await?;
    a_parts_change_keeps_to_the_records_whose_parent_the_caller_may_change(service).await?;
    seed_parts_of_other_records(service).await?;
    an_update_gives_a_record_only_parents_its_editor_reads(service).await?;
    a_record_of_no_parent_is_the_whole_projects(service).await?;
    a_change_of_labels_keeps_to_its_editors_permission(service).await?;
    a_row_is_weighed_by_the_records_its_plain_ids_name(service).await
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

#[tokio::test]
async fn parts_and_labelled_records_are_held_to_nodes_label_and_parent_rules_in_memory(
) -> TestResult {
    scenario(&service(Arc::new(InMemoryPgExecutor::new()))).await
}

#[tokio::test]
async fn parts_and_labelled_records_are_held_to_nodes_label_and_parent_rules_on_postgres(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    scenario(&service(Arc::new(SqlxPgExecutor::new(pool, None)))).await
}
