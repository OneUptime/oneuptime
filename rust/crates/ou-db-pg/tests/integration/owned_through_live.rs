//! Models that take their owners from another, against a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`):
//! a caller whose grants on one are all scoped to Owned, on their team, reads, changes and
//! deletes only its rows under a parent they or that team own, creates one only under such a
//! parent, and moves one only to such a parent - as Node's `OwnedScopePermission` and
//! `CreateScopePermission` hold them. One model of each shape: `MonitorProbe` (a monitor's, owned
//! by a team or by the caller), `SecurityCaseNote` (a security case's, a kind with no owners, so
//! an Owned grant reaches none of its rows), `OnCallDutyPolicyEscalationRule` (an on-call
//! policy's, read through the policy as well) and `MetricPipelineRule` (a service's, whose key a
//! grant to edit it may write).

use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b3000000-0000-4000-8000-000000000001";
const ELSEWHERE: &str = "b3000000-0000-4000-8000-000000000002";
const CALLER: &str = "a3000000-0000-4000-8000-000000000001";
const TEAM: &str = "d3000000-0000-4000-8000-000000000001";
const MONITOR_STATUS: &str = "f3000000-0000-4000-8000-000000000001";
const PROBE: &str = "f3000000-0000-4000-8000-000000000002";
const NEW_PROBE: &str = "f3000000-0000-4000-8000-000000000003";
const CASE_STATUS: &str = "f3000000-0000-4000-8000-000000000004";
const CASE_PRIORITY: &str = "f3000000-0000-4000-8000-000000000005";

// The parents: one the team owns, one the caller owns, one nobody of theirs owns.
const MONITOR_OF_TEAM: &str = "c3000000-0000-4000-8000-000000000001";
const MONITOR_OF_CALLER: &str = "c3000000-0000-4000-8000-000000000002";
const MONITOR_OF_NOBODY: &str = "c3000000-0000-4000-8000-000000000003";
const CASE_A: &str = "c3000000-0000-4000-8000-000000000004";
const CASE_B: &str = "c3000000-0000-4000-8000-000000000005";
const POLICY_OF_TEAM: &str = "c3000000-0000-4000-8000-000000000006";
const POLICY_OF_NOBODY: &str = "c3000000-0000-4000-8000-000000000007";
const SERVICE_OF_TEAM: &str = "c3000000-0000-4000-8000-000000000008";
const SERVICE_OF_NOBODY: &str = "c3000000-0000-4000-8000-000000000009";

// The rows under them.
const PROBE_OF_TEAM: &str = "e3000000-0000-4000-8000-000000000001";
const PROBE_OF_CALLER: &str = "e3000000-0000-4000-8000-000000000002";
const PROBE_OF_NOBODY: &str = "e3000000-0000-4000-8000-000000000003";
const NOTE_A: &str = "e3000000-0000-4000-8000-000000000004";
const NOTE_B: &str = "e3000000-0000-4000-8000-000000000005";
const RULE_OF_TEAM: &str = "e3000000-0000-4000-8000-000000000006";
const RULE_OF_NOBODY: &str = "e3000000-0000-4000-8000-000000000007";
const PIPELINE_OF_TEAM: &str = "e3000000-0000-4000-8000-000000000008";
const PIPELINE_OF_NOBODY: &str = "e3000000-0000-4000-8000-000000000009";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

/// The project and what the models' rows name; the parents and their owners - and two owner
/// rows that own nothing for the caller: one deleted, one of another project's.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{ELSEWHERE}', 1, 'Other', 'other')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{CALLER}', 1, 'caller@example.com', 'caller')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{MONITOR_STATUS}', 1, '{PROJECT}', 'Up', 'up', '#00ff00', 1)"),
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") VALUES ('{MONITOR_OF_TEAM}', 1, '{PROJECT}', 'Team', 'team', 'Manual', '{MONITOR_STATUS}'), ('{MONITOR_OF_CALLER}', 1, '{PROJECT}', 'Caller', 'caller', 'Manual', '{MONITOR_STATUS}'), ('{MONITOR_OF_NOBODY}', 1, '{PROJECT}', 'Nobody', 'nobody', 'Manual', '{MONITOR_STATUS}')"),
        format!("INSERT INTO \"MonitorOwnerTeam\" (_id, version, \"projectId\", \"teamId\", \"monitorId\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{MONITOR_OF_TEAM}')", Uuid::new_v4()),
        format!("INSERT INTO \"MonitorOwnerUser\" (_id, version, \"projectId\", \"userId\", \"monitorId\") VALUES ('{}', 1, '{PROJECT}', '{CALLER}', '{MONITOR_OF_CALLER}')", Uuid::new_v4()),
        format!("INSERT INTO \"MonitorOwnerTeam\" (_id, version, \"projectId\", \"teamId\", \"monitorId\", \"deletedAt\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{MONITOR_OF_NOBODY}', now())", Uuid::new_v4()),
        format!("INSERT INTO \"MonitorOwnerUser\" (_id, version, \"projectId\", \"userId\", \"monitorId\") VALUES ('{}', 1, '{ELSEWHERE}', '{CALLER}', '{MONITOR_OF_NOBODY}')", Uuid::new_v4()),
        format!("INSERT INTO \"Probe\" (_id, version, \"projectId\", key, name, slug, \"probeVersion\") VALUES ('{PROBE}', 1, '{PROJECT}', 'probe-one', 'One', 'one', '1.0.0'), ('{NEW_PROBE}', 1, '{PROJECT}', 'probe-two', 'Two', 'two', '1.0.0')"),
        format!("INSERT INTO \"MonitorProbe\" (_id, version, \"projectId\", \"probeId\", \"monitorId\") VALUES ('{PROBE_OF_TEAM}', 1, '{PROJECT}', '{PROBE}', '{MONITOR_OF_TEAM}'), ('{PROBE_OF_CALLER}', 1, '{PROJECT}', '{PROBE}', '{MONITOR_OF_CALLER}'), ('{PROBE_OF_NOBODY}', 1, '{PROJECT}', '{PROBE}', '{MONITOR_OF_NOBODY}')"),
        format!("INSERT INTO \"SecurityCaseStatus\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{CASE_STATUS}', 1, '{PROJECT}', 'Open', 'open', '#ff0000', 1)"),
        format!("INSERT INTO \"SecurityCasePriority\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{CASE_PRIORITY}', 1, '{PROJECT}', 'High', 'high', '#ff0000', 1)"),
        format!("INSERT INTO \"SecurityCase\" (_id, version, \"projectId\", title, \"securityCaseStatusId\", \"securityCasePriorityId\") VALUES ('{CASE_A}', 1, '{PROJECT}', 'A', '{CASE_STATUS}', '{CASE_PRIORITY}'), ('{CASE_B}', 1, '{PROJECT}', 'B', '{CASE_STATUS}', '{CASE_PRIORITY}')"),
        format!("INSERT INTO \"SecurityCaseNote\" (_id, version, \"projectId\", \"securityCaseId\", note) VALUES ('{NOTE_A}', 1, '{PROJECT}', '{CASE_A}', 'seeded'), ('{NOTE_B}', 1, '{PROJECT}', '{CASE_B}', 'seeded')"),
        format!("INSERT INTO \"OnCallDutyPolicy\" (_id, version, \"projectId\", name, slug) VALUES ('{POLICY_OF_TEAM}', 1, '{PROJECT}', 'Team', 'team'), ('{POLICY_OF_NOBODY}', 1, '{PROJECT}', 'Nobody', 'nobody')"),
        format!("INSERT INTO \"OnCallDutyPolicyOwnerTeam\" (_id, version, \"projectId\", \"teamId\", \"onCallDutyPolicyId\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{POLICY_OF_TEAM}')", Uuid::new_v4()),
        format!("INSERT INTO \"OnCallDutyPolicyEscalationRule\" (_id, version, \"projectId\", \"onCallDutyPolicyId\", name, \"order\") VALUES ('{RULE_OF_TEAM}', 1, '{PROJECT}', '{POLICY_OF_TEAM}', 'seeded', 1), ('{RULE_OF_NOBODY}', 1, '{PROJECT}', '{POLICY_OF_NOBODY}', 'seeded', 1)"),
        format!("INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES ('{SERVICE_OF_TEAM}', 1, '{PROJECT}', 'Team', 'team'), ('{SERVICE_OF_NOBODY}', 1, '{PROJECT}', 'Nobody', 'nobody')"),
        format!("INSERT INTO \"ServiceOwnerTeam\" (_id, version, \"projectId\", \"teamId\", \"serviceId\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{SERVICE_OF_TEAM}')", Uuid::new_v4()),
        format!("INSERT INTO \"MetricPipelineRule\" (_id, version, \"projectId\", name, \"ruleType\", \"serviceId\") VALUES ('{PIPELINE_OF_TEAM}', 1, '{PROJECT}', 'seeded', 'Filter', '{SERVICE_OF_TEAM}'), ('{PIPELINE_OF_NOBODY}', 1, '{PROJECT}', 'seeded', 'Filter', '{SERVICE_OF_NOBODY}')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// The caller: a member of the team, holding every grant on the four models scoped to Owned on
/// it, and the monitors, on-call policies and security cases to read across the project (the
/// probes, the rules and the notes are read through them) by permissions that grant nothing on
/// the models themselves.
fn caller() -> InteractionProps {
    let owned = [
        "ReadMonitorProbe",
        "CreateMonitorProbe",
        "EditMonitorProbe",
        "DeleteMonitorProbe",
        "ReadSecurityCaseNote",
        "CreateSecurityCaseNote",
        "EditSecurityCaseNote",
        "DeleteSecurityCaseNote",
        "ReadProjectOnCallDutyPolicyEscalationRule",
        "CreateProjectOnCallDutyPolicyEscalationRule",
        "EditProjectOnCallDutyPolicyEscalationRule",
        "DeleteProjectOnCallDutyPolicyEscalationRule",
        "ReadProjectMetricPipelineRule",
        "CreateProjectMetricPipelineRule",
        "EditProjectMetricPipelineRule",
        "DeleteProjectMetricPipelineRule",
    ];
    let mut permissions: Vec<UserPermission> = owned
        .iter()
        .map(|&permission| {
            UserPermission::allow(permission)
                .with_scope(PermissionScope::Owned)
                .with_team(TEAM, Some("SRE"))
        })
        .collect();
    permissions.push(UserPermission::allow("ReadProjectMonitor"));
    permissions.push(UserPermission::allow("ReadProjectOnCallDutyPolicy"));
    permissions.push(UserPermission::allow("ReadSecurityCase"));
    let mut props = InteractionProps::for_user(CALLER, Some(PROJECT));
    props.user_team_ids = vec![TEAM.to_string()];
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// One model: its rows the caller's grants reach and those they don't, a column an edit grant
/// may write (with the text it holds before and after), and a create's other columns.
struct Shape {
    table: &'static str,
    key: &'static str,
    reached: &'static [&'static str],
    not_reached: &'static [&'static str],
    change: (&'static str, Value, &'static str, &'static str),
    /// A parent the caller or the team owns, if the kind has owners at all.
    owned_parent: Option<&'static str>,
    other_parent: &'static str,
    create: Value,
    refusal: &'static str,
}

const SHAPES: usize = 4;

fn shapes() -> [Shape; SHAPES] {
    [
        Shape {
            table: "MonitorProbe",
            key: "monitorId",
            reached: &[PROBE_OF_TEAM, PROBE_OF_CALLER],
            not_reached: &[PROBE_OF_NOBODY],
            change: ("isEnabled", json!(false), "true", "false"),
            owned_parent: Some(MONITOR_OF_CALLER),
            other_parent: MONITOR_OF_NOBODY,
            create: json!({"probeId": NEW_PROBE}),
            refusal: "Your access lets you create Monitor Probes only for the Monitors you or your teams own.",
        },
        Shape {
            table: "SecurityCaseNote",
            key: "securityCaseId",
            reached: &[],
            not_reached: &[NOTE_A, NOTE_B],
            change: ("note", json!("changed"), "seeded", "changed"),
            owned_parent: None,
            other_parent: CASE_A,
            create: json!({"note": "new"}),
            refusal: "Your access lets you create Security Case Notes only for the Security Cases you or your teams own.",
        },
        Shape {
            table: "OnCallDutyPolicyEscalationRule",
            key: "onCallDutyPolicyId",
            reached: &[RULE_OF_TEAM],
            not_reached: &[RULE_OF_NOBODY],
            change: ("name", json!("changed"), "seeded", "changed"),
            owned_parent: Some(POLICY_OF_TEAM),
            other_parent: POLICY_OF_NOBODY,
            create: json!({"name": "new", "order": 2}),
            refusal: "Your access lets you create Escalation Rules only for the On-Call Policies you or your teams own.",
        },
        Shape {
            table: "MetricPipelineRule",
            key: "serviceId",
            reached: &[PIPELINE_OF_TEAM],
            not_reached: &[PIPELINE_OF_NOBODY],
            change: ("name", json!("changed"), "seeded", "changed"),
            owned_parent: Some(SERVICE_OF_TEAM),
            other_parent: SERVICE_OF_NOBODY,
            create: json!({"name": "new", "ruleType": "Filter"}),
            refusal: "Your access lets you create Metric Pipeline Rules only for the Services you or your teams own.",
        },
    ]
}

/// The ids of the rows `props` reads of `table`.
async fn read_ids(
    service: &PgService,
    table: &'static PgTableDescriptor,
    props: &InteractionProps,
) -> Result<BTreeSet<String>, DbError> {
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, Map::new(), Some(&select), None, 0, 100, props, false)
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_lowercase)
        .collect())
}

/// What the database holds of row `id`: whether it is not deleted, and `column` as text.
async fn stored(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: &str,
) -> Result<(bool, Option<String>), Box<dyn std::error::Error>> {
    let sql = format!(
        "SELECT t.\"deletedAt\" IS NULL, to_jsonb(t.*) ->> $1 FROM \"{table}\" t WHERE t._id = $2"
    );
    let row: Option<(bool, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(column)
        .bind(Uuid::parse_str(id)?)
        .fetch_optional(pool)
        .await?;
    Ok(row.unwrap_or((false, None)))
}

fn refusal_of<T: std::fmt::Debug>(
    name: &str,
    result: Result<T, DbError>,
) -> Result<String, String> {
    match result {
        Err(DbError::NotAuthorized(message)) => Ok(message),
        other => Err(format!("{name}: {other:?}")),
    }
}

fn naming(shape: &Shape, parent: &str) -> Result<Map<String, Value>, String> {
    let mut data = object(shape.create.clone())?;
    data.insert(shape.key.to_string(), json!(parent));
    Ok(data)
}

#[tokio::test]
async fn an_owned_grant_reads_writes_and_creates_only_under_owned_parents_in_postgres() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let props = caller();

    for shape in shapes() {
        let name = shape.table;
        let models = table(name)?;

        // A read: the rows under what the caller or the team owns, and no other.
        let expected: BTreeSet<String> = shape.reached.iter().map(|id| id.to_string()).collect();
        assert_eq!(
            read_ids(&service, models, &props).await?,
            expected,
            "{name}"
        );

        // A create: under a parent nobody of theirs owns, refused as Node refuses it; under
        // one they own, made.
        let refused = service
            .create(
                models,
                naming(&shape, shape.other_parent)?,
                &props,
                Vec::new(),
            )
            .await;
        assert_eq!(refusal_of(name, refused)?, shape.refusal);
        match shape.owned_parent {
            Some(parent) => {
                let created = service
                    .create(models, naming(&shape, parent)?, &props, Vec::new())
                    .await?;
                let id = created
                    .record
                    .get("_id")
                    .and_then(Value::as_str)
                    .ok_or(name)?;
                assert_eq!(
                    stored(&pool, name, shape.key, id).await?,
                    (true, Some(parent.to_string()))
                );
            }
            None => {
                let refused = service
                    .create(models, naming(&shape, CASE_B)?, &props, Vec::new())
                    .await;
                assert_eq!(refusal_of(name, refused)?, shape.refusal);
            }
        }

        // An update and a delete by id: the rows they don't reach are left as they were.
        let (column, value, before, after) = &shape.change;
        let change = || {
            let mut data = Map::new();
            data.insert(column.to_string(), value.clone());
            data
        };
        for id in shape.not_reached {
            let uuid = Uuid::parse_str(id)?;
            let updated = service
                .update_one_by_id(models, uuid, change(), None, &props)
                .await?;
            assert_eq!(updated, 0, "{name} {id}");
            assert_eq!(
                service
                    .delete_one_by_id(models, uuid, false, &props)
                    .await?,
                0,
                "{name} {id}"
            );
            let kept = (true, Some(before.to_string()));
            assert_eq!(stored(&pool, name, column, id).await?, kept, "{name} {id}");
        }
        for id in shape.reached {
            let uuid = Uuid::parse_str(id)?;
            let updated = service
                .update_one_by_id(models, uuid, change(), None, &props)
                .await?;
            assert_eq!(updated, 1, "{name} {id}");
            let changed = (true, Some(after.to_string()));
            assert_eq!(
                stored(&pool, name, column, id).await?,
                changed,
                "{name} {id}"
            );
        }
        if let Some(id) = shape.reached.first() {
            let uuid = Uuid::parse_str(id)?;
            assert_eq!(
                service
                    .delete_one_by_id(models, uuid, false, &props)
                    .await?,
                1,
                "{name} {id}"
            );
            assert!(!stored(&pool, name, column, id).await?.0, "{name} {id}");
        }
    }

    // A rule of the team's service is not moved to another's: refused as Node refuses it, and
    // left where it was. Kept under the team's service, it is written.
    let pipelines = table("MetricPipelineRule")?;
    let other = PIPELINE_OF_NOBODY;
    let mut pipeline_ids = read_ids(&service, pipelines, &props).await?.into_iter();
    let created = pipeline_ids.next().ok_or("the created rule")?;
    assert!(created.as_str() != other && pipeline_ids.next().is_none());
    let moved = service
        .update_one_by_id(
            pipelines,
            Uuid::parse_str(&created)?,
            object(json!({"serviceId": SERVICE_OF_NOBODY}))?,
            None,
            &props,
        )
        .await;
    assert_eq!(
        refusal_of("MetricPipelineRule", moved)?,
        "Your access lets you change Metric Pipeline Rules only to keep them under the Services you or your teams own."
    );
    let kept = (true, Some(SERVICE_OF_TEAM.to_string()));
    assert_eq!(
        stored(&pool, "MetricPipelineRule", "serviceId", &created).await?,
        kept
    );
    let stays = object(json!({"serviceId": SERVICE_OF_TEAM}))?;
    let written = service
        .update_one_by_id(pipelines, Uuid::parse_str(&created)?, stays, None, &props)
        .await?;
    assert_eq!(written, 1);
    Ok(())
}

/// `who` in the project with `rows`, on the team.
fn holding(who: InteractionProps, rows: Vec<UserPermission>) -> InteractionProps {
    let mut props = who;
    props.user_team_ids = vec![TEAM.to_string()];
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The users who own monitor `id`, as its owner rows hold them.
async fn owners_of_monitor(pool: &PgPool, id: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT "userId"::text FROM "MonitorOwnerUser"
            WHERE "monitorId" = $1::uuid AND "deletedAt" IS NULL ORDER BY 1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// How many monitors are named `name`, deleted or not.
async fn monitors_named(pool: &PgPool, name: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(r#"SELECT count(*) FROM "Monitor" WHERE name = $1"#)
        .bind(name)
        .fetch_one(pool)
        .await
}

/// Whoever creates a record of a kind with owners of its own becomes one of its owners, as Node's
/// `DatabaseService.autoOwnerOnCreate` made them (#14705): a person whose grants to create
/// monitors reach only what they own creates one and reads it at once; a person holding the grant
/// for the whole project owns the monitor they create too (an operational resource); an API key's
/// and OneUptime's own monitors have no owner. A creator who could not be made the owner of what
/// their access lets them create only as its owner leaves no record behind
/// (`makeCreatorOwnerOrUndo`), while a creator who reaches it without owning it keeps theirs.
#[tokio::test]
async fn whoever_creates_a_monitor_becomes_its_owner_in_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    // The creator is a member of the project, as a person who creates in it is: an owner row
    // names only the project's people.
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(TEAM)
    .bind(CALLER)
    .execute(&pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitors = table("Monitor")?;
    let monitor = |name: &str| {
        object(json!({
            "projectId": PROJECT,
            "name": name,
            "monitorType": "Manual",
            "currentMonitorStatusId": MONITOR_STATUS,
        }))
    };
    let id_of = |record: &Map<String, Value>| -> Result<String, String> {
        record
            .get("_id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| format!("no _id in {record:?}"))
    };
    let person = || InteractionProps::for_user(CALLER, Some(PROJECT));
    let owned = holding(
        person(),
        ["CreateProjectMonitor", "ReadProjectMonitor"]
            .iter()
            .map(|&permission| {
                UserPermission::allow(permission)
                    .with_scope(PermissionScope::Owned)
                    .with_team(TEAM, Some("SRE"))
            })
            .collect(),
    );
    let member = holding(person(), vec![UserPermission::allow("ProjectMember")]);

    // Access to what they own only: they own it, and read it at once.
    let created = service
        .create(monitors, monitor("Owned only")?, &owned, Vec::new())
        .await?;
    let id = id_of(&created.record)?;
    assert_eq!(
        owners_of_monitor(&pool, &id).await?,
        vec![CALLER.to_string()]
    );
    let read = service
        .find_one_by_id(monitors, Uuid::parse_str(&id)?, None, &owned)
        .await?;
    assert!(read.is_some(), "the creator reads the monitor they made");

    // Access to every monitor of the project: a monitor is an operational resource, so its
    // creator owns it too.
    let created = service
        .create(monitors, monitor("Project wide")?, &member, Vec::new())
        .await?;
    let id = id_of(&created.record)?;
    assert_eq!(
        owners_of_monitor(&pool, &id).await?,
        vec![CALLER.to_string()]
    );

    // An API key and OneUptime own nothing they make.
    let api_key = holding(
        InteractionProps::for_api_key(
            PROJECT,
            "c3000000-0000-4000-8000-0000000000aa",
            Some("Deploys"),
        ),
        vec![UserPermission::allow("ProjectOwner")],
    );
    for (who, name) in [
        (&api_key, "By an API key"),
        (&InteractionProps::root(), "By OneUptime"),
    ] {
        let created = service
            .create(monitors, monitor(name)?, who, Vec::new())
            .await?;
        let id = id_of(&created.record)?;
        assert!(owners_of_monitor(&pool, &id).await?.is_empty(), "{name}");
    }

    // An owner row that cannot be written.
    for sql in [
        r#"CREATE FUNCTION refuse_owner_rows() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'no owner rows'; END $$"#,
        r#"CREATE TRIGGER refuse_owner_rows BEFORE INSERT ON "MonitorOwnerUser"
           FOR EACH ROW EXECUTE FUNCTION refuse_owner_rows()"#,
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    // Their access needs them to own it: the create is undone, in Node's words.
    let refused = service
        .create(monitors, monitor("Not owned")?, &owned, Vec::new())
        .await;
    match refused {
        Err(DbError::Database(message)) => assert_eq!(
            message,
            "This Monitor was not created: your access lets you create only the Monitors you own, and you could not be made its owner. Please try again."
        ),
        other => return Err(format!("expected the create to be undone, got {other:?}").into()),
    }
    assert_eq!(monitors_named(&pool, "Not owned").await?, 0);
    // Their access reaches it without owning it: the monitor is kept, with no owner.
    let created = service
        .create(monitors, monitor("Kept")?, &member, Vec::new())
        .await?;
    let id = id_of(&created.record)?;
    assert!(owners_of_monitor(&pool, &id).await?.is_empty());
    assert_eq!(monitors_named(&pool, "Kept").await?, 1);
    Ok(())
}
