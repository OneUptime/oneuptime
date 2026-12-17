//! A record's parts - an incident's notes, its owners - and records carrying labels, read and
//! written through `PgService` as Node's permission layer held them: over the in-memory
//! executor, and over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! - A create is held to the labels its create permission is limited to, and to the blocks with
//!   labels on it (Node's `CreateScopePermission.checkCreateScope`): a labelled model's own
//!   labels, a part's by the record it is read through.
//! - A part is created only under a parent its creator may read (Node's
//!   `CreatePermission.checkParentIds`).
//! - A block with labels on a part's own permission is weighed by the labels of the record it is
//!   read through (Node's `ReadPermission.addLabelBlockToQuery`), on a read, a count, a change
//!   and a delete.
//! - A change of a part keeps to the records whose parent the caller may change: the parent's
//!   update grants limited to labels or to owned records, and blocks with labels on updating it
//!   (Node's `BasePermission.addParentAccessToQuery`). A delete weighs no grant of the parent's.

use ou_db_pg::{
    DbError, InMemoryPgExecutor, InteractionProps, PermissionScope, PgExecutor, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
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
    for (label, name) in [(PAYMENTS, "Payments"), (SEARCH, "Search")] {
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

async fn scenario(service: &PgService) -> TestResult {
    seed(service).await?;
    creates_are_held_to_their_labels(service).await?;
    parts_are_created_under_parents_their_creator_reads(service).await?;
    a_block_with_labels_on_a_parts_permission_follows_its_record(service).await?;
    a_parts_change_keeps_to_the_records_whose_parent_the_caller_may_change(service).await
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
