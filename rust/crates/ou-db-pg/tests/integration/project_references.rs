//! The check that a write names only records of its own project (Node's
//! `ProjectReferencesService`), run by `PgService` on a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//! What Node's `ProjectScopedReferencesEverywhere` and `OwnerAndRuleServicesCheckReferences`
//! tests hold every service to, each refusal in Node's words: a record of another project is
//! answered as one that is not there, a person must be a member, a JSON column is read as its
//! Node service reads it, and an update may keep what its rows hold already.
use async_trait::async_trait;
use ou_db_pg::{
    project_reference_table, unavailable_references, validate_references_belong_to_project,
    CreateBy, DbError, HookContext, InteractionProps, ListChange, ListChanges, ModelHooks,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, ProjectReferenceWrite,
    ProjectScopedReference, ReferenceWriteKind, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::spellings_of_an_id;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The project the caller writes in, and another.
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
/// A member of the project, one invited to it who has not accepted yet, and a member of the
/// other project only.
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const INVITED: &str = "34343434-3434-4434-8434-343434343434";
const OUTSIDER: &str = "35353535-3535-4535-8535-353535353535";
/// Each record of the project, and its like in the other project.
const TEAM: &str = "44444444-4444-4444-8444-444444444444";
const THEIR_TEAM: &str = "45454545-4545-4545-8545-454545454545";
const LABEL: &str = "55555555-5555-4555-8555-555555555555";
const THEIR_LABEL: &str = "56565656-5656-4656-8656-565656565656";
const STATE: &str = "66666666-6666-4666-8666-666666666666";
const THEIR_STATE: &str = "67676767-6767-4767-8767-676767676767";
const SEVERITY: &str = "68686868-6868-4868-8868-686868686868";
const INCIDENT: &str = "77777777-7777-4777-8777-777777777777";
const STATUS_PAGE: &str = "78787878-7878-4878-8878-787878787878";
const THEIR_STATUS_PAGE: &str = "79797979-7979-4979-8979-797979797979";
const ROLE: &str = "7a7a7a7a-7a7a-4a7a-8a7a-7a7a7a7a7a7a";
const THEIR_ROLE: &str = "7b7b7b7b-7b7b-4b7b-8b7b-7b7b7b7b7b7b";
const MONITOR_STATUS: &str = "7c7c7c7c-7c7c-4c7c-8c7c-7c7c7c7c7c7c";
const MONITOR: &str = "7d7d7d7d-7d7d-4d7d-8d7d-7d7d7d7d7d7d";
const GLOBAL_PROBE: &str = "7e7e7e7e-7e7e-4e7e-8e7e-7e7e7e7e7e7e";
const THEIR_PROBE: &str = "7f7f7f7f-7f7f-4f7f-8f7f-7f7f7f7f7f7f";
const COST_VIEW: &str = "80808080-8080-4080-8080-808080808080";
const THEIR_ACCOUNT: &str = "8A8A8A8A-8A8A-4A8A-8A8A-8A8A8A8A8A8A";
/// An id no record has.
const NO_RECORD: &str = "99999999-9999-4999-8999-999999999999";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Node's refusal (`ProjectScopedReferenceValidator.getReferenceRefusalMessage`), word for word.
fn refused(subject: &str, described: &str) -> String {
    format!(
        "This {subject} references records that are not in this project: {described}. Please pick values from this project and try again."
    )
}

/// That `result` is Node's refusal `expected`: a `BadDataException`, a 400.
fn assert_refused<T: std::fmt::Debug>(result: Result<T, DbError>, expected: &str) -> TestResult {
    match result {
        Err(error @ DbError::BadData(_)) => {
            assert_eq!(error.http_status(), 400);
            assert_eq!(error.to_string(), expected);
            Ok(())
        }
        other => Err(format!("expected the refusal {expected:?}, got {other:?}").into()),
    }
}

/// Two projects, their people, teams, labels, states, status pages, roles and probes, an
/// incident and a monitor of the first, and a cost view of it.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{OTHER}', 1, 'Globex', 'globex')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner'), ('{INVITED}', 1, 'invited@example.com', 'invited'), ('{OUTSIDER}', 1, 'outsider@example.com', 'outsider')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre'), ('{THEIR_TEAM}', 1, '{OTHER}', 'Ops', 'ops')"),
        format!("INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{TEAM}', '{OWNER}', true), (gen_random_uuid(), 1, '{PROJECT}', '{TEAM}', '{INVITED}', false), (gen_random_uuid(), 1, '{OTHER}', '{THEIR_TEAM}', '{OUTSIDER}', true)"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{LABEL}', 1, '{PROJECT}', 'Blue', 'blue', '#0000ff'), ('{THEIR_LABEL}', 1, '{OTHER}', 'Red', 'red', '#ff0000')"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Open', 'open', '#ff0000', 1), ('{THEIR_STATE}', 1, '{OTHER}', 'Open', 'globex-open', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'High', 'high', '#ff0000', 1)"),
        format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\") VALUES ('{INCIDENT}', 1, '{PROJECT}', 'Checkout is down', 'checkout-is-down', '{STATE}', '{SEVERITY}')"),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{STATUS_PAGE}', 1, '{PROJECT}', 'Status', 'acme-status'), ('{THEIR_STATUS_PAGE}', 1, '{OTHER}', 'Status', 'globex-status')"),
        format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color) VALUES ('{ROLE}', 1, '{PROJECT}', 'Lead', 'lead', '#000000'), ('{THEIR_ROLE}', 1, '{OTHER}', 'Lead', 'globex-lead', '#000000')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{MONITOR_STATUS}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"),
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") VALUES ('{MONITOR}', 1, '{PROJECT}', 'API', 'api', 'Manual', '{MONITOR_STATUS}')"),
        format!("INSERT INTO \"Probe\" (_id, version, \"projectId\", name, slug, key, \"probeVersion\", \"isGlobalProbe\") VALUES ('{GLOBAL_PROBE}', 1, NULL, 'Everywhere', 'everywhere', 'probe-one', '1.0.0', true), ('{THEIR_PROBE}', 1, '{OTHER}', 'Theirs', 'theirs', 'probe-two', '1.0.0', false)"),
        format!("INSERT INTO \"CloudCostView\" (_id, version, \"projectId\", name) VALUES ('{COST_VIEW}', 1, '{PROJECT}', 'Spend')"),
        format!("INSERT INTO \"CloudAccount\" (_id, version, \"projectId\", name, provider, \"accountId\") VALUES ('{THEIR_ACCOUNT}', 1, '{OTHER}', 'Production', 'aws', '123456789012')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn count(pool: &PgPool, sql: &str) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await?;
    Ok(count)
}

fn service_with(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
}

/// A fresh database, seeded, and a service with no table's hooks.
async fn seeded() -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>>
{
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    Ok(Some((db, pool)))
}

/// A caller holding `permission` in the project.
fn member_with(permission: &str) -> InteractionProps {
    holding(vec![UserPermission::allow(permission)])
}

/// A caller holding `permissions` in the project.
fn holding(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.user_team_ids = vec![TEAM.to_string()];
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

fn project_owner() -> InteractionProps {
    member_with("ProjectOwner")
}

/// OneUptime's own write, made in `project`.
fn server_in(project: &str) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.to_string());
    props
}

fn new_incident(labels: Value) -> PgRow {
    row(json!({
        "title": "Search is slow",
        "currentIncidentStateId": STATE,
        "incidentSeverityId": SEVERITY,
        "labels": labels,
    }))
}

fn list_change(add: &[&str]) -> Result<ListChanges, uuid::Error> {
    let mut changes = ListChanges::new();
    changes.insert(
        "labels".to_string(),
        ListChange {
            add: add
                .iter()
                .map(|id| Uuid::parse_str(id))
                .collect::<Result<_, _>>()?,
            remove: Vec::new(),
        },
    );
    Ok(changes)
}

#[tokio::test]
async fn a_label_of_another_project_is_answered_as_one_that_is_not_there() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let incidents = table("Incident")?;
    let owner = project_owner();

    // Another project's label, a label no project has and an id that is none: one answer.
    for (labels, described) in [
        (json!([THEIR_LABEL]), format!("Labels \"{THEIR_LABEL}\"")),
        (json!([NO_RECORD]), format!("Labels \"{NO_RECORD}\"")),
        // Each refused once, as sent; the project's own label is not named.
        (
            json!([LABEL, {"_id": THEIR_LABEL}, THEIR_LABEL.to_uppercase()]),
            format!("Labels \"{THEIR_LABEL}\""),
        ),
    ] {
        let created = service
            .create(incidents, new_incident(labels), &owner, vec![])
            .await;
        assert_refused(created, &refused("incident", &described))?;
    }
    let written = "SELECT COUNT(*) FROM \"Incident\" WHERE title = 'Search is slow'";
    assert_eq!(count(&pool, written).await?, 0);

    // The project's own label.
    service
        .create(incidents, new_incident(json!([LABEL])), &owner, vec![])
        .await?;
    assert_eq!(count(&pool, written).await?, 1);

    // OneUptime's own write is checked too, in the project the record names: by its column
    // or by the relation over it.
    for project in [
        json!({"projectId": PROJECT}),
        json!({"project": {"_id": PROJECT}}),
    ] {
        let mut data = new_incident(json!([THEIR_LABEL]));
        data.extend(row(project));
        let created = service
            .create(incidents, data, &InteractionProps::root(), vec![])
            .await;
        assert_refused(
            created,
            &refused("incident", &format!("Labels \"{THEIR_LABEL}\"")),
        )?;
    }

    // A write past the hooks is past the check.
    let mut past_hooks = InteractionProps::root();
    past_hooks.ignore_hooks = true;
    let mut data = new_incident(json!([THEIR_LABEL]));
    data.insert("projectId".to_string(), json!(PROJECT));
    service.create(incidents, data, &past_hooks, vec![]).await?;
    assert_eq!(count(&pool, written).await?, 2);
    Ok(())
}

/// The record with the ID `id`, in every shape a write names one in.
fn named_in_every_shape(id: &str) -> Vec<Value> {
    let typed = json!({"_type": "ObjectID", "value": id});
    let shapes = [
        json!(id),
        json!({ "_id": id }),
        json!({ "id": id }),
        json!({"_id": typed, "name": "Blue"}),
        json!({"_id": "", "id": typed}),
        typed,
    ];
    shapes.to_vec()
}

/// One of another project is refused however its ID is written, and one of the project is taken and
/// stored as every other.
#[tokio::test]
async fn an_id_names_the_same_record_however_it_is_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let incidents = table("Incident")?;
    let owner = project_owner();
    let incident = Uuid::parse_str(INCIDENT)?;
    let not_ours = refused("incident", &format!("Labels \"{THEIR_LABEL}\""));
    let not_ours_either = refused(
        "incident",
        &format!("Current Incident State \"{THEIR_STATE}\""),
    );
    let labels = "SELECT \"labelId\"::text FROM \"IncidentLabel\"";
    let (labels_of, states_of) = (spellings_of_an_id(LABEL), spellings_of_an_id(STATE));
    for (theirs, ours) in spellings_of_an_id(THEIR_LABEL).iter().zip(&labels_of) {
        let theirs = named_in_every_shape(theirs).into_iter();
        for (theirs, ours) in theirs.zip(named_in_every_shape(ours)) {
            let created = service
                .create(incidents, new_incident(json!([theirs])), &owner, vec![])
                .await;
            assert_refused(created, &not_ours)?;
            let sent = row(json!({"labels": [theirs]}));
            let updated = service
                .update_one_by_id(incidents, incident, sent, None, &owner)
                .await;
            assert_refused(updated, &not_ours)?;

            let sent = row(json!({"labels": [ours]}));
            let updated = service
                .update_one_by_id(incidents, incident, sent, None, &owner)
                .await?;
            assert_eq!(updated, 1, "{ours}");
            let stored: Vec<String> = sqlx::query_scalar(labels).fetch_all(&pool).await?;
            assert_eq!(stored, [LABEL], "{ours}");
            sqlx::query("DELETE FROM \"IncidentLabel\"")
                .execute(&pool)
                .await?;
        }
    }
    for (theirs, ours) in spellings_of_an_id(THEIR_STATE).iter().zip(&states_of) {
        let theirs = named_in_every_shape(theirs).into_iter();
        for (theirs, ours) in theirs.zip(named_in_every_shape(ours)) {
            // An ID column takes an ID, and the relation over it a record too.
            let is_id = |sent: &Value| sent.is_string() || sent.get("_type").is_some();
            let column = if is_id(&theirs) {
                "currentIncidentStateId"
            } else {
                "currentIncidentState"
            };
            let write = |state: &Value| {
                let mut data = new_incident(json!([]));
                data.remove("currentIncidentStateId");
                data.insert(column.to_string(), state.clone());
                service.create(incidents, data, &owner, vec![])
            };
            assert_refused(write(&theirs).await, &not_ours_either)?;
            let created = write(&ours).await?;
            assert_eq!(
                created.record["currentIncidentStateId"],
                json!(STATE),
                "{ours}"
            );
        }
    }
    Ok(())
}

/// An ID is its text, or its type and its value. One that holds a second ID would be one record to
/// whatever checks the write, and another to the database.
#[tokio::test]
async fn an_id_that_holds_more_than_its_value_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let incidents = table("Incident")?;
    let (owner, root) = (project_owner(), server_in(PROJECT));
    let incident = Uuid::parse_str(INCIDENT)?;
    let holding = |value: &str, key: &str, second: &str| json!({"_type": "ObjectID", "value": value, key: second});
    for (value, second, label, their_label) in [
        (STATE, THEIR_STATE, LABEL, THEIR_LABEL),
        (THEIR_STATE, STATE, THEIR_LABEL, LABEL),
        ("", THEIR_STATE, "", THEIR_LABEL),
    ] {
        for key in ["_id", "id"] {
            for (field, sent, value) in [
                ("currentIncidentStateId", holding(value, key, second), value),
                ("currentIncidentState", holding(value, key, second), value),
                (
                    "currentIncidentState",
                    json!({"_id": holding(value, key, second)}),
                    value,
                ),
                ("labels", json!([holding(label, key, their_label)]), label),
                (
                    "labels",
                    json!([LABEL, {"_id": holding(label, key, their_label)}]),
                    label,
                ),
            ] {
                let expected = format!(
                    "Invalid ID for \"{field}\" in the data: the ObjectID \"{value}\", which holds more than its value. An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\", sent as text or as {{\"_type\": \"ObjectID\", \"value\": \"550e8400-e29b-41d4-a716-446655440000\"}}."
                );
                for caller in [&owner, &root] {
                    let mut data = new_incident(json!([]));
                    if field != "labels" {
                        data.remove("currentIncidentStateId");
                    }
                    data.insert(field.to_string(), sent.clone());
                    let created = service.create(incidents, data, caller, vec![]).await;
                    assert_refused(created, &expected)?;
                    let data = Map::from_iter([(field.to_string(), sent.clone())]);
                    let updated = service
                        .update_one_by_id(incidents, incident, data, None, caller)
                        .await;
                    assert_refused(updated, &expected)?;
                }
            }
        }
    }
    let written = "SELECT (SELECT COUNT(*) FROM \"Incident\" WHERE \"currentIncidentStateId\" <> '66666666-6666-4666-8666-666666666666' OR title = 'Search is slow') + (SELECT COUNT(*) FROM \"IncidentLabel\")";
    assert_eq!(count(&pool, written).await?, 0);
    Ok(())
}

/// Whose schedule, policy, rule and team an on-call time log names is asked however their IDs are
/// written.
#[tokio::test]
async fn an_on_call_time_log_names_only_the_projects_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let logs = table("OnCallDutyPolicyTimeLog")?;
    let (schedule, their_schedule) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, project) in [(schedule, PROJECT), (their_schedule, OTHER)] {
        sqlx::query("INSERT INTO \"OnCallDutyPolicySchedule\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Weekdays', $1::text)")
            .bind(id)
            .bind(Uuid::parse_str(project)?)
            .execute(&pool)
            .await?;
    }
    let owner = project_owner();
    let log = |column: &str, id: &str| {
        row(json!({"userId": OWNER, "startsAt": "2026-12-01T00:00:00Z", column: id}))
    };
    for theirs in spellings_of_an_id(&their_schedule.to_string()) {
        let data = log("onCallDutyPolicyScheduleId", &theirs);
        let created = service.create(logs, data, &owner, vec![]).await;
        let described = format!("On-Call Schedule \"{their_schedule}\"");
        assert_refused(created, &refused("on-call time log", &described))?;
    }
    for theirs in spellings_of_an_id(THEIR_TEAM) {
        let created = service
            .create(logs, log("teamId", &theirs), &owner, vec![])
            .await;
        let described = format!("Team \"{THEIR_TEAM}\"");
        assert_refused(created, &refused("on-call time log", &described))?;
    }
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM \"OnCallDutyPolicyTimeLog\"").await?,
        0
    );
    for ours in spellings_of_an_id(&schedule.to_string()) {
        let data = log("onCallDutyPolicyScheduleId", &ours);
        let created = service.create(logs, data, &owner, vec![]).await?;
        assert_eq!(
            created.record["onCallDutyPolicyScheduleId"],
            json!(schedule)
        );
    }
    Ok(())
}

/// A SCIM connection adds the people it is told of to the teams it names, which are its project's
/// whoever saves it.
#[tokio::test]
async fn a_scim_connection_names_only_the_projects_teams() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let connections = table("ProjectSCIM")?;
    let mut owner = project_owner();
    owner.is_enterprise_edition = true;
    let root = server_in(PROJECT);
    let naming = |team: &Value| {
        row(json!({
            "projectId": PROJECT, "name": Uuid::new_v4(), "bearerToken": Uuid::new_v4(), "teams": [team],
        }))
    };
    let teams = "SELECT \"teamId\"::text FROM \"ProjectScimTeam\"";
    let not_ours = refused("SCIM", &format!("Team \"{THEIR_TEAM}\""));
    for caller in [&owner, &root] {
        let created = service
            .create(connections, naming(&json!(TEAM)), caller, vec![])
            .await?;
        let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no ID")?)?;
        for theirs in spellings_of_an_id(THEIR_TEAM)
            .iter()
            .flat_map(|id| named_in_every_shape(id))
        {
            let created = service
                .create(connections, naming(&theirs), caller, vec![])
                .await;
            assert_refused(created, &not_ours)?;
            let changed = service
                .update_one_by_id(
                    connections,
                    id,
                    row(json!({ "teams": [theirs] })),
                    None,
                    caller,
                )
                .await;
            assert_refused(changed, &not_ours)?;
        }
        let stored: Vec<String> = sqlx::query_scalar(teams).fetch_all(&pool).await?;
        assert_eq!(stored, [TEAM]);
        sqlx::query("DELETE FROM \"ProjectSCIM\"")
            .execute(&pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_caller_who_may_not_write_the_table_is_refused_before_the_check() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let created = service
        .create(
            table("Incident")?,
            new_incident(json!([THEIR_LABEL])),
            &member_with("ReadProjectIncident"),
            vec![],
        )
        .await;
    assert!(
        matches!(created, Err(DbError::NotAuthorized(_))),
        "{created:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_owner_team_and_an_owner_user_are_the_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let owner_teams = table("IncidentOwnerTeam")?;
    let owner_users = table("IncidentOwnerUser")?;
    let owner = project_owner();

    // A team of another project, by its id or by the relation.
    for team in [
        json!({"teamId": THEIR_TEAM}),
        json!({"team": {"_id": THEIR_TEAM}}),
    ] {
        let mut data = row(json!({"incidentId": INCIDENT}));
        data.extend(row(team));
        let created = service.create(owner_teams, data, &owner, vec![]).await;
        assert_refused(
            created,
            &refused("incident team owner", &format!("Team \"{THEIR_TEAM}\"")),
        )?;
    }
    service
        .create(
            owner_teams,
            row(json!({"incidentId": INCIDENT, "teamId": TEAM})),
            &owner,
            vec![],
        )
        .await?;

    // A person who is a member of another project only, or no person at all.
    for user in [OUTSIDER, NO_RECORD] {
        let created = service
            .create(
                owner_users,
                row(json!({"incidentId": INCIDENT, "userId": user})),
                &owner,
                vec![],
            )
            .await;
        assert_refused(
            created,
            &refused("incident user owner", &format!("User \"{user}\"")),
        )?;
    }
    // A member, and one invited who has not accepted yet.
    for user in [OWNER, INVITED] {
        service
            .create(
                owner_users,
                row(json!({"incidentId": INCIDENT, "userId": user})),
                &owner,
                vec![],
            )
            .await?;
    }
    let owners =
        format!("SELECT COUNT(*) FROM \"IncidentOwnerUser\" WHERE \"incidentId\" = '{INCIDENT}'");
    assert_eq!(count(&pool, &owners).await?, 2);
    Ok(())
}

/// Whoever corrects a write hears of every record at once, whichever check it is that refuses
/// it: that of its parent, of what its caller may read, or of the project. One they may not read
/// reads like one of another project and one that is not there.
#[tokio::test]
async fn every_record_that_is_not_in_the_project_is_named_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    // Of the status pages and the monitors, those with the label: none of them has it.
    let reads_labelled = |permission: &str| UserPermission::allow(permission).with_labels([LABEL]);

    let resources = table("StatusPageResource")?;
    let creator = holding(vec![
        UserPermission::allow("CreateStatusPageResource"),
        reads_labelled("ReadProjectStatusPage"),
        reads_labelled("ReadProjectMonitor"),
    ]);
    let no_monitor = Uuid::new_v4().to_string();
    for page in [STATUS_PAGE, THEIR_STATUS_PAGE, NO_RECORD] {
        for monitor in [MONITOR, no_monitor.as_str()] {
            let data = row(json!({
                "statusPageId": page,
                "monitorId": monitor,
                "displayName": "API",
            }));
            let created = service.create(resources, data, &creator, vec![]).await;
            let both = format!("Status Page \"{page}\", Monitor \"{monitor}\"");
            assert_refused(created, &refused("status page resource", &both))?;
        }
    }

    let incidents = table("Incident")?;
    let editor = holding(vec![
        UserPermission::allow("EditProjectIncident"),
        UserPermission::allow("ReadProjectIncident"),
        reads_labelled("ReadProjectMonitor"),
    ]);
    let incident = Uuid::parse_str(INCIDENT)?;
    for monitor in [MONITOR, no_monitor.as_str()] {
        let data = row(json!({"monitors": [monitor], "labels": [THEIR_LABEL]}));
        let updated = service
            .update_one_by_id(incidents, incident, data, None, &editor)
            .await;
        let both = format!("Monitors \"{monitor}\", Labels \"{THEIR_LABEL}\"");
        assert_refused(updated, &refused("incident", &both))?;
    }
    Ok(())
}

#[tokio::test]
async fn an_update_that_swaps_a_valid_id_for_a_foreign_one_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let rules = table("IncidentGroupingRule")?;
    let incidents = table("Incident")?;
    let owner = project_owner();

    // A rule that assigns the project's team and person: swapped for another project's, or
    // for none.
    let data = row(
        json!({"name": "Paged", "defaultAssignToTeamId": TEAM, "defaultAssignToUserId": OWNER}),
    );
    let created = service.create(rules, data, &owner, vec![]).await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    for (column, id_sent, described) in [
        (
            "defaultAssignToTeamId",
            THEIR_TEAM,
            format!("Default Assign To Team \"{THEIR_TEAM}\""),
        ),
        (
            "defaultAssignToTeamId",
            NO_RECORD,
            format!("Default Assign To Team \"{NO_RECORD}\""),
        ),
        (
            "defaultAssignToUserId",
            OUTSIDER,
            format!("Default Assign To User \"{OUTSIDER}\""),
        ),
    ] {
        let mut data = Map::new();
        data.insert(column.to_string(), json!(id_sent));
        let updated = service
            .update_one_by_id(rules, id, data, None, &owner)
            .await;
        assert_refused(updated, &refused("incident grouping rule", &described))?;
    }
    let kept = format!(
        "SELECT COUNT(*) FROM \"IncidentGroupingRule\" WHERE _id = '{id}' AND \"defaultAssignToTeamId\" = '{TEAM}' AND \"defaultAssignToUserId\" = '{OWNER}'"
    );
    assert_eq!(count(&pool, &kept).await?, 1);
    // The team it names already may stay; an update that names no record has nothing to check.
    for data in [
        json!({"defaultAssignToTeamId": TEAM}),
        json!({"name": "Paged again"}),
    ] {
        assert_eq!(
            service
                .update_one_by_id(rules, id, row(data), None, &owner)
                .await?,
            1
        );
    }

    // A list: the project's label and another's, sent whole or added.
    let incident = Uuid::parse_str(INCIDENT)?;
    let updated = service
        .update_one_by_id(
            incidents,
            incident,
            row(json!({"labels": [LABEL, THEIR_LABEL]})),
            None,
            &owner,
        )
        .await;
    assert_refused(
        updated,
        &refused("incident", &format!("Labels \"{THEIR_LABEL}\"")),
    )?;
    let added = service
        .update_one_by_id(
            incidents,
            incident,
            Map::new(),
            Some(list_change(&[THEIR_LABEL])?),
            &owner,
        )
        .await;
    assert_refused(
        added,
        &refused("incident", &format!("Labels \"{THEIR_LABEL}\"")),
    )?;
    assert_eq!(
        service
            .update_one_by_id(
                incidents,
                incident,
                Map::new(),
                Some(list_change(&[LABEL])?),
                &owner
            )
            .await?,
        1
    );

    // A label of another project the incident holds already may stay; a new one may not.
    sqlx::query("INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ($1, $2)")
        .bind(incident)
        .bind(Uuid::parse_str(THEIR_LABEL)?)
        .execute(&pool)
        .await?;
    assert_eq!(
        service
            .update_one_by_id(
                incidents,
                incident,
                row(json!({"labels": [THEIR_LABEL, LABEL]})),
                None,
                &owner
            )
            .await?,
        1
    );
    let updated = service
        .update_one_by_id(
            incidents,
            incident,
            row(json!({"labels": [THEIR_LABEL, NO_RECORD]})),
            None,
            &owner,
        )
        .await;
    assert_refused(
        updated,
        &refused("incident", &format!("Labels \"{NO_RECORD}\"")),
    )?;

    // Held only when every row written holds it.
    let second = Uuid::new_v4();
    sqlx::query("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\") VALUES ($1, 1, $2, 'Login fails', 'login-fails', $3, $4)")
        .bind(second)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(Uuid::parse_str(STATE)?)
        .bind(Uuid::parse_str(SEVERITY)?)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ($1, $2)")
        .bind(second)
        .bind(Uuid::parse_str(LABEL)?)
        .execute(&pool)
        .await?;
    let both = json!({"_id": {"_type": "Includes", "value": [INCIDENT, second.to_string()]}});
    let update_by = UpdateBy::new(row(both), row(json!({"labels": [THEIR_LABEL]})), owner);
    assert_refused(
        service.update_by(incidents, update_by).await,
        &refused("incident", &format!("Labels \"{THEIR_LABEL}\"")),
    )?;
    Ok(())
}

/// An edit form sends every field back. The record a row names may stay once it is gone, by either
/// name of the reference, and no other that is not there is taken (#20395).
#[tokio::test]
async fn the_record_a_row_names_may_stay_once_it_is_gone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let (rule, gone) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO \"LogScrubRule\" (_id, version, \"projectId\", name, \"patternType\", \"serviceId\") VALUES ($1, 1, $2, 'Emails', 'email', $3)")
        .bind(rule)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(gone)
        .execute(&pool)
        .await?;
    let rules = table("LogScrubRule")?;
    let owner = project_owner();
    for sent in [
        json!({ "name": "Addresses", "service": { "_id": gone } }),
        json!({ "name": "Addresses", "serviceId": gone }),
    ] {
        let saved = service
            .update_one_by_id(rules, rule, row(sent), None, &owner)
            .await?;
        assert_eq!(saved, 1);
    }
    let given = row(json!({ "service": { "_id": NO_RECORD } }));
    let refusal = service
        .update_one_by_id(rules, rule, given, None, &owner)
        .await;
    assert_refused(
        refusal,
        &refused("log scrub rule", &format!("Service \"{NO_RECORD}\"")),
    )?;
    let kept: (String, Uuid) =
        sqlx::query_as("SELECT name, \"serviceId\" FROM \"LogScrubRule\" WHERE _id = $1")
            .bind(rule)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, ("Addresses".to_string(), gone));
    Ok(())
}

#[tokio::test]
async fn a_status_page_link_names_the_projects_status_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let links = table("StatusPageHeaderLink")?;
    let link = |status_page: &str| {
        row(
            json!({"statusPageId": status_page, "title": "Docs", "link": "https://example.com/docs", "order": 1}),
        )
    };
    let created = service
        .create(links, link(THEIR_STATUS_PAGE), &project_owner(), vec![])
        .await;
    assert_refused(
        created,
        &refused(
            "status page header link",
            &format!("Status Page \"{THEIR_STATUS_PAGE}\""),
        ),
    )?;
    let ours = service
        .create(links, link(STATUS_PAGE), &project_owner(), vec![])
        .await?;
    let ours = ours.record["_id"].as_str().ok_or("no _id")?.to_string();

    // OneUptime's own update of rows of two projects: each row is held to its own project,
    // keeping what it holds.
    let theirs = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO \"StatusPageHeaderLink\" (_id, version, \"projectId\", \"statusPageId\", title, link, \"order\") VALUES ($1, 1, $2, $3, 'Docs', 'https://example.com/docs', 2)")
        .bind(Uuid::parse_str(&theirs)?)
        .bind(Uuid::parse_str(OTHER)?)
        .bind(Uuid::parse_str(THEIR_STATUS_PAGE)?)
        .execute(&pool)
        .await?;
    let both = json!({"_id": {"_type": "Includes", "value": [ours, theirs]}});
    let update_by = UpdateBy::new(
        row(both),
        row(json!({"statusPageId": STATUS_PAGE})),
        InteractionProps::root(),
    );
    assert_refused(
        service.update_by(links, update_by).await,
        &refused(
            "status page header link",
            &format!("Status Page \"{STATUS_PAGE}\""),
        ),
    )?;
    let update_by = UpdateBy::by_id(
        Uuid::parse_str(&theirs)?,
        row(json!({"statusPageId": THEIR_STATUS_PAGE, "title": "Help"})),
        InteractionProps::root(),
    );
    assert_eq!(service.update_by(links, update_by).await?, 1);
    // Rows the update does not find hold nothing, so it has nothing to refuse.
    let update_by = UpdateBy::by_id(
        Uuid::new_v4(),
        row(json!({"statusPageId": THEIR_STATUS_PAGE})),
        InteractionProps::root(),
    );
    assert_eq!(service.update_by(links, update_by).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_json_column_names_only_the_projects_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let rules = table("IncidentGroupingRule")?;
    let owner = project_owner();
    let assignments = |user: &str, role: &str| json!([{"userId": user, "incidentRoleId": role}]);

    // The same record in two lists: named once for each.
    let data = row(
        json!({"name": "By label", "incidentLabels": [THEIR_LABEL], "monitorLabels": [THEIR_LABEL]}),
    );
    let created = service.create(rules, data, &owner, vec![]).await;
    assert_refused(
        created,
        &refused(
            "incident grouping rule",
            &format!("Incident Labels \"{THEIR_LABEL}\", Monitor Labels \"{THEIR_LABEL}\""),
        ),
    )?;

    let mut data = row(json!({"name": "By service"}));
    data.insert(
        "episodeMemberRoleAssignments".to_string(),
        json!([
            {"userId": OUTSIDER, "incidentRoleId": THEIR_ROLE},
            {"userId": OWNER, "incidentRoleId": ROLE},
        ]),
    );
    let created = service.create(rules, data, &owner, vec![]).await;
    assert_refused(
        created,
        &refused(
            "incident grouping rule",
            &format!(
                "Episode Member Role Assignments (user) \"{OUTSIDER}\", Episode Member Role Assignments (role) \"{THEIR_ROLE}\""
            ),
        ),
    )?;
    let data = row(
        json!({"name": "By service", "episodeMemberRoleAssignments": assignments(OWNER, ROLE)}),
    );
    let created = service.create(rules, data, &owner, vec![]).await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;

    // An update that swaps the role for another project's.
    let updated = service
        .update_one_by_id(
            rules,
            id,
            row(json!({"episodeMemberRoleAssignments": assignments(OWNER, THEIR_ROLE)})),
            None,
            &owner,
        )
        .await;
    assert_refused(
        updated,
        &refused(
            "incident grouping rule",
            &format!("Episode Member Role Assignments (role) \"{THEIR_ROLE}\""),
        ),
    )?;

    // A role the rule holds already may stay.
    let held = Uuid::new_v4();
    sqlx::query("INSERT INTO \"IncidentGroupingRule\" (_id, version, \"projectId\", name, \"episodeMemberRoleAssignments\") VALUES ($1, 1, $2, 'Held', $3)")
        .bind(held)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(assignments(OWNER, THEIR_ROLE))
        .execute(&pool)
        .await?;
    assert_eq!(
        service
            .update_one_by_id(
                rules,
                held,
                row(json!({"episodeMemberRoleAssignments": assignments(OWNER, THEIR_ROLE)})),
                None,
                &owner,
            )
            .await?,
        1
    );

    // A cost group's rules may name an account no record has, but not another project's.
    let groups = table("CloudCostGroup")?;
    let group = |account: &str| {
        row(json!({
            "name": "Production",
            "cloudCostViewId": COST_VIEW,
            "order": 1,
            "rules": [{"conditions": [{"field": "account", "operator": "is", "values": [account]}]}],
        }))
    };
    let created = service
        .create(groups, group(THEIR_ACCOUNT), &owner, vec![])
        .await;
    assert_refused(
        created,
        &refused(
            "cloud cost group",
            &format!("Cloud Account \"{}\"", THEIR_ACCOUNT.to_lowercase()),
        ),
    )?;
    service
        .create(groups, group(NO_RECORD), &owner, vec![])
        .await?;
    Ok(())
}

/// `episodeMemberRoles` of an incident grouping rule is not used any more, and scripts and
/// Terraform configurations still send it: it is taken, kept and held to the project's roles.
#[tokio::test]
async fn a_grouping_rule_still_takes_the_episode_member_roles_that_nothing_uses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let rules = table("IncidentGroupingRule")?;
    let owner = project_owner();

    let refused_role = row(json!({"name": "By service", "episodeMemberRoles": [THEIR_ROLE]}));
    assert_refused(
        service.create(rules, refused_role, &owner, vec![]).await,
        &refused(
            "incident grouping rule",
            &format!("Episode Member Roles \"{THEIR_ROLE}\""),
        ),
    )?;

    let data = row(json!({"name": "By service", "episodeMemberRoles": [ROLE]}));
    let created = service.create(rules, data, &owner, vec![]).await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    let held = "SELECT count(*) FROM \"IncidentGroupingRuleEpisodeMemberRole\"";
    assert_eq!(count(&pool, held).await?, 1);

    // The whole rule sent back, with the field and a change beside it.
    let data = row(json!({"name": "By team", "episodeMemberRoles": [ROLE]}));
    let updated = service
        .update_one_by_id(rules, id, data, None, &owner)
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(count(&pool, held).await?, 1);

    let data = row(json!({"episodeMemberRoles": []}));
    let updated = service
        .update_one_by_id(rules, id, data, None, &owner)
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(count(&pool, held).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_shared_probe_is_anyones_and_a_server_write_may_be_left_unchecked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let monitor_probes = table("MonitorProbe")?;
    let owner = project_owner();
    let created = service
        .create(
            monitor_probes,
            row(json!({"monitorId": MONITOR, "probeId": THEIR_PROBE})),
            &owner,
            vec![],
        )
        .await;
    assert_refused(
        created,
        &refused("monitor probe", &format!("Probe \"{THEIR_PROBE}\"")),
    )?;
    service
        .create(
            monitor_probes,
            row(json!({"monitorId": MONITOR, "probeId": GLOBAL_PROBE})),
            &owner,
            vec![],
        )
        .await?;

    // A feed entry's service leaves OneUptime's own writes in no project unchecked, and checks
    // them in one.
    let feeds = table("IncidentFeed")?;
    let entry = || {
        row(json!({
            "projectId": PROJECT,
            "incidentId": INCIDENT,
            "userId": OUTSIDER,
            "feedInfoInMarkdown": "Acknowledged",
            "incidentFeedEventType": "IncidentCreated",
            "displayColor": "#000000",
        }))
    };
    assert!(
        !project_reference_table("IncidentFeed")
            .ok_or("IncidentFeed")?
            .checks_server_writes
    );
    let unchecked = service
        .create(feeds, entry(), &InteractionProps::root(), vec![])
        .await?;
    let unchecked = Uuid::parse_str(unchecked.record["_id"].as_str().ok_or("no _id")?)?;
    let update_by = UpdateBy::by_id(
        unchecked,
        row(json!({"userId": OUTSIDER, "feedInfoInMarkdown": "Resolved"})),
        InteractionProps::root(),
    );
    assert_eq!(service.update_by(feeds, update_by).await?, 1);
    let created = service
        .create(feeds, entry(), &server_in(PROJECT), vec![])
        .await;
    assert_refused(
        created,
        &refused("incident feed", &format!("User \"{OUTSIDER}\"")),
    )?;
    Ok(())
}

/// An incident's hooks as Node's `IncidentService` may answer them: they check the labels of
/// a create themselves, and claim the current state too, which Node's service never checks
/// itself. What they check before the references refuses one title and takes the labels off
/// another; their `on_before_create` adds a label after the check.
#[derive(Debug)]
struct IncidentHooks;

#[async_trait]
impl ModelHooks for IncidentHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        match create_by.data.get("title").and_then(Value::as_str) {
            Some("Refused first") => Err(DbError::BadData("Not this title.".to_string())),
            Some("No labels") => {
                create_by.data.remove("labels");
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        match update_by.data.get("title").and_then(Value::as_str) {
            Some("Refused first") => Err(DbError::BadData("Not this title.".to_string())),
            _ => Ok(()),
        }
    }

    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<ou_db_pg::OnCreate, DbError> {
        if create_by.data.get("title").and_then(Value::as_str) == Some("Labelled after") {
            create_by
                .data
                .insert("labels".to_string(), json!([THEIR_LABEL]));
        }
        Ok(ou_db_pg::OnCreate::new(create_by))
    }

    fn relations_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        vec!["currentIncidentState"]
    }

    fn lists_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        match write.kind {
            ReferenceWriteKind::Create => vec!["labels"],
            ReferenceWriteKind::Update => Vec::new(),
        }
    }
}

/// Hooks of a table whose Node service checks no references: the check leaves its writes alone.
#[derive(Debug)]
struct LabelHooks;

#[async_trait]
impl ModelHooks for LabelHooks {}

#[tokio::test]
async fn a_tables_hooks_check_first_and_take_over_what_node_leaves_to_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let mut registry = PgHookRegistry::new();
    registry.register("Incident", Arc::new(IncidentHooks))?;
    // A table whose Node service checks nothing, with hooks of its own.
    registry.register("Label", Arc::new(LabelHooks))?;
    let service = service_with(&pool, registry);
    let incidents = table("Incident")?;
    let owner = project_owner();
    let titled = |title: &str, labels: &str| {
        let mut data = new_incident(json!([labels]));
        data.insert("title".to_string(), json!(title));
        data
    };

    // What the hooks check first is checked first.
    let created = service
        .create(
            incidents,
            titled("Refused first", THEIR_LABEL),
            &owner,
            vec![],
        )
        .await;
    assert_eq!(
        created.err(),
        Some(DbError::BadData("Not this title.".to_string()))
    );
    service
        .create(incidents, titled("No labels", THEIR_LABEL), &owner, vec![])
        .await?;
    // A label the hooks add after the check is theirs to answer for.
    service
        .create(incidents, titled("Labelled after", LABEL), &owner, vec![])
        .await?;

    // The labels of a create are the hooks' to check; a current state is not, whatever they say.
    service
        .create(
            incidents,
            titled("Their label", THEIR_LABEL),
            &owner,
            vec![],
        )
        .await?;
    let mut data = titled("Their state", LABEL);
    data.insert("currentIncidentStateId".to_string(), json!(THEIR_STATE));
    let created = service.create(incidents, data, &owner, vec![]).await;
    assert_refused(
        created,
        &refused(
            "incident",
            &format!("Current Incident State \"{THEIR_STATE}\""),
        ),
    )?;

    let renamed = service
        .update_one_by_id(
            table("Label")?,
            Uuid::parse_str(LABEL)?,
            row(json!({"name": "Navy"})),
            None,
            &owner,
        )
        .await?;
    assert_eq!(renamed, 1);

    // The labels of an update are checked: the hooks leave them.
    let incident = Uuid::parse_str(INCIDENT)?;
    let updated = service
        .update_one_by_id(
            incidents,
            incident,
            row(json!({"title": "Refused first", "labels": [THEIR_LABEL]})),
            None,
            &owner,
        )
        .await;
    assert_eq!(
        updated.err(),
        Some(DbError::BadData("Not this title.".to_string()))
    );
    let updated = service
        .update_one_by_id(
            incidents,
            incident,
            row(json!({"labels": [THEIR_LABEL]})),
            None,
            &owner,
        )
        .await;
    assert_refused(
        updated,
        &refused("incident", &format!("Labels \"{THEIR_LABEL}\"")),
    )?;
    Ok(())
}

#[tokio::test]
async fn the_lookups_a_check_makes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let service = service_with(&pool, PgHookRegistry::new());
    let person = |id: &str| ProjectScopedReference::new("User", id, "User");

    // A project whose memberships fill a read: each person not found is asked after alone.
    sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"userId\", \"hasAcceptedInvitation\") SELECT gen_random_uuid(), 1, '{PROJECT}', '{OWNER}', true FROM generate_series(1, 10000)")))
        .execute(&pool)
        .await?;
    let people = [person(OWNER), person(INVITED), person(OUTSIDER)];
    let unavailable = unavailable_references(&service, Some(PROJECT), &people, None).await?;
    assert_eq!(unavailable, vec![person(OUTSIDER)]);

    // An id that is none is no record of the project, whatever it names, and is not looked up.
    let not_ids = [
        ProjectScopedReference::new("Labels", "not-an-id", "Label"),
        person(" "),
    ];
    let unavailable = unavailable_references(&service, Some(PROJECT), &not_ids, None).await?;
    assert_eq!(unavailable, vec![not_ids[0].clone()]);

    // In no project there is nothing to check.
    assert!(
        unavailable_references(&service, None, &[person(OUTSIDER)], None)
            .await?
            .is_empty()
    );
    validate_references_belong_to_project(&service, Some(PROJECT), &[person(OWNER)], None).await?;
    assert_refused(
        validate_references_belong_to_project(&service, Some(PROJECT), &[person(OUTSIDER)], None)
            .await,
        &refused("request", &format!("User \"{OUTSIDER}\"")),
    )?;

    // A table with no project: a record of it is there or not, and one that may dangle is
    // refused only when another project has it.
    let short_link = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO \"ShortLink\" (_id, version, link, \"shortId\") VALUES ($1, 1, 'https://example.com', 'abc')")
        .bind(Uuid::parse_str(&short_link)?)
        .execute(&pool)
        .await?;
    let link = |id: &str| ProjectScopedReference::new("Short Link", id, "ShortLink");
    let dangling = |reference: ProjectScopedReference| ProjectScopedReference {
        must_exist: false,
        ..reference
    };
    let links = [link(&short_link), link(NO_RECORD), dangling(link(TEAM))];
    let unavailable = unavailable_references(&service, Some(PROJECT), &links, None).await?;
    assert_eq!(unavailable, vec![link(NO_RECORD)]);
    let accounts = [
        dangling(ProjectScopedReference::new(
            "Cloud Account",
            NO_RECORD,
            "CloudAccount",
        )),
        dangling(ProjectScopedReference::new(
            "Cloud Account",
            THEIR_ACCOUNT,
            "CloudAccount",
        )),
    ];
    let unavailable = unavailable_references(&service, Some(PROJECT), &accounts, None).await?;
    assert_eq!(unavailable, vec![accounts[1].clone()]);

    // A reference whose table OneUptime does not have cannot be checked.
    let unknown = [ProjectScopedReference::new(
        "Widget",
        NO_RECORD,
        "NoSuchTable",
    )];
    let checked =
        unavailable_references(&service, Some(PROJECT), &unknown, Some("dashboard")).await;
    assert_eq!(
        checked.err(),
        Some(DbError::Failed("Unable to check the Widget this dashboard references because its lookup service is not loaded. Please contact support.".to_string()))
    );
    Ok(())
}
