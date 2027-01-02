//! An owner row counts only for a record of its own project, and a record is read through a
//! relation only by rows of its own project: over the in-memory executor, and over a real
//! PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! No request stores an owner row, or any other row, that names a record of another project. Rows
//! that an earlier release or a repair by hand left behind are still there, so whoever reads them
//! holds them to the project of the record they name.

use ou_db_pg::hooks::{DeleteBy, UpdateBy};
use ou_db_pg::record_privacy::{private_record_columns, PRIVATE_RECORD_KINDS};
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    find_column, leaves_reads_alone, DatabaseRequestType, InMemoryPgExecutor, InteractionProps,
    OwnerTableRegistry, PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, RbacEngine, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
    OPERATIONAL_RESOURCE_WILDCARDS, SCOPE_EXEMPT_PERMISSIONS,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::runs_by_subject::ReadsOfRuns;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x61000000_0000_4000_8000_000000000001);
const ELSEWHERE: Uuid = Uuid::from_u128(0x61000000_0000_4000_8000_000000000002);
const CALLER: Uuid = Uuid::from_u128(0x62000000_0000_4000_8000_000000000001);
const TEAM: Uuid = Uuid::from_u128(0x63000000_0000_4000_8000_000000000001);
const RECORD: Uuid = Uuid::from_u128(0x64000000_0000_4000_8000_000000000001);

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// Where the rows are kept.
enum Rows {
    InMemory(Arc<InMemoryPgExecutor>),
    OnPostgres(PgPool),
}

impl Rows {
    /// A service over them that reads the runs of OneUptime AI as the product does.
    fn service(&self) -> TestResult<PgService> {
        let mut hooks = PgHookRegistry::default();
        hooks.register("AIRun", Arc::new(ReadsOfRuns { column: None }))?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        Ok(match self {
            Self::InMemory(rows) => PgService::new(rows.clone(), config),
            Self::OnPostgres(pool) => {
                PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
            }
        })
    }

    /// Stores a record of `kind` with `fields` and what the database asks for.
    async fn store(&self, kind: &str, project: Uuid, fields: Value) -> TestResult {
        let id = Uuid::new_v4();
        let mut record = any_record(table(kind)?, id, project, |column| !column.nullable);
        record.extend(row(fields));
        match self {
            Self::InMemory(rows) => rows.seed_row(kind, record),
            Self::OnPostgres(pool) => store_record(pool, kind, &record).await?,
        }
        Ok(())
    }

    /// Links two records in the join table `name`.
    async fn link(&self, name: &str, one: (&str, Uuid), other: (&str, Uuid)) -> TestResult {
        match self {
            Self::InMemory(rows) => rows.seed_m2m(name, one.1, other.1),
            Self::OnPostgres(pool) => {
                let link = row(json!({ one.0: one.1, other.0: other.1 }));
                store_record(pool, name, &link).await?;
            }
        }
        Ok(())
    }

    /// Makes the caller and their team owners of the record of `kind`, by rows of `project`.
    async fn own(&self, kind: &str, project: Uuid) -> TestResult {
        let owners = OwnerTableRegistry::get(kind).ok_or_else(|| format!("no owners of {kind}"))?;
        let by_user = json!({ owners.fk_column: RECORD, "userId": CALLER });
        self.store(owners.owner_user_table, project, by_user)
            .await?;
        let by_team = json!({ owners.fk_column: RECORD, "teamId": TEAM });
        self.store(owners.owner_team_table, project, by_team).await
    }
}

/// The caller, holding `permissions` in `project`.
fn caller(project: Uuid, permissions: Vec<UserPermission>) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(CALLER.to_string(), Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_team_ids = vec![TEAM.to_string()];
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A permission that lets its holder do `op` with the records of `table`, and that can be held
/// for the owned ones alone.
fn owned(table: &PgTableDescriptor, op: DatabaseRequestType) -> Option<UserPermission> {
    let for_everybody = [
        "CurrentUser",
        "Public",
        "UnAuthorizedSsoUser",
        "ProjectApiKey",
    ];
    let permission = RbacEngine::table_permissions(table, op)
        .iter()
        .find(|permission| {
            !SCOPE_EXEMPT_PERMISSIONS.contains(permission)
                && !for_everybody.contains(permission)
                && !OPERATIONAL_RESOURCE_WILDCARDS
                    .iter()
                    .any(|(wildcard, _)| wildcard == *permission)
        })?;
    let held = UserPermission::allow(*permission)
        .with_scope(PermissionScope::Owned)
        .with_team(TEAM.to_string(), Some("SRE"));
    Some(held)
}

/// How many records of `table` the filter finds for `props`, which a list and a count agree on.
async fn found(
    service: &PgService,
    table: &'static PgTableDescriptor,
    filter: Value,
    props: &InteractionProps,
) -> TestResult<u64> {
    let select = row(json!({ "_id": true }));
    let page = service
        .find_by(
            table,
            row(filter.clone()),
            Some(&select),
            None,
            0,
            10,
            props,
            false,
        )
        .await?;
    let counted = service
        .count_by(table, row(filter), None, props, false)
        .await?;
    assert_eq!(
        counted.count,
        page.rows.len() as u64,
        "{}",
        table.table_name
    );
    Ok(counted.count)
}

/// How many records of `table` a change and a delete by `props` would reach.
async fn written(
    service: &PgService,
    table: &'static PgTableDescriptor,
    props: &InteractionProps,
) -> TestResult<(usize, usize)> {
    let select = row(json!({ "_id": true }));
    let mut update = UpdateBy::new(Map::new(), Map::new(), props.clone());
    let changed = service
        .find_rows_and_hold_update_to_them(table, &mut update, &select)
        .await?;
    let mut delete = DeleteBy::new(Map::new(), props.clone());
    let deleted = service
        .find_rows_and_hold_delete_to_them(table, &mut delete, &select)
        .await?;
    Ok((changed.len(), deleted.len()))
}

/// Of every kind with owners: the owner rows of another project make the caller no owner of the
/// record, for what they may read and change as for what a filter on the owners finds.
async fn owner_rows_count_in_their_own_project(rows: &Rows) -> TestResult {
    let service = rows.service()?;
    let root = InteractionProps::root();
    let owned_by = |how: Value| {
        let mut filter = row(json!({ "_type": "OwnedBy" }));
        filter.extend(row(how));
        json!({ "owners": filter })
    };
    let mine = json!({ "match": "AnyOf", "userIds": [CALLER], "teamIds": [TEAM] });
    let not_mine = json!({ "match": "NoneOf", "userIds": [CALLER], "teamIds": [TEAM] });
    let (anybodys, nobodys) = (
        json!({ "match": "AnyOwner" }),
        json!({ "match": "NoOwner" }),
    );
    for owners in OwnerTableRegistry::ALL {
        let kind = owners.table_name;
        let table = table(kind)?;
        rows.store(kind, PROJECT, json!({ "_id": RECORD })).await?;
        rows.own(kind, ELSEWHERE).await?;
        let operations = [
            DatabaseRequestType::Read,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        ];
        let held: Vec<UserPermission> = operations
            .into_iter()
            .filter_map(|op| owned(table, op))
            .collect();
        let writes = held.len() == operations.len();
        let limited = caller(PROJECT, held);
        for (is_theirs, count) in [(false, 0), (true, 1)] {
            if is_theirs {
                rows.own(kind, PROJECT).await?;
            }
            // A few kinds are read by everybody who reads any of them.
            let readable = if leaves_reads_alone(kind) { 1 } else { count };
            assert_eq!(
                found(&service, table, json!({}), &limited).await?,
                readable,
                "{kind}"
            );
            if writes {
                let reached = written(&service, table, &limited).await?;
                assert_eq!(reached, (count as usize, count as usize), "{kind}");
            }
            for (how, expected) in [
                (&mine, count),
                (&anybodys, count),
                (&not_mine, 1 - count),
                (&nobodys, 1 - count),
            ] {
                let filter = owned_by(how.clone());
                assert_eq!(
                    found(&service, table, filter, &root).await?,
                    expected,
                    "{kind}: {how}"
                );
            }
        }
    }
    Ok(())
}

/// A record of no project, as the probes and AI agents that OneUptime runs for everybody, is
/// nobody's: a project that owns it would change it for all the others.
async fn a_record_of_no_project_has_no_owners(rows: &Rows) -> TestResult {
    let service = rows.service()?;
    for kind in ["AIAgent", "Probe", "Runner"] {
        rows.store(kind, PROJECT, json!({ "_id": RECORD, "projectId": null }))
            .await?;
        rows.own(kind, PROJECT).await?;
        let owned = json!({ "owners": { "_type": "OwnedBy", "match": "AnyOwner" } });
        let count = found(&service, table(kind)?, owned, &InteractionProps::root()).await?;
        assert_eq!(count, 0, "{kind}");
    }
    Ok(())
}

/// Nor does one let its user read a private record, its parts, or what names it.
async fn private_records_are_their_own_projects(rows: &Rows) -> TestResult {
    let service = rows.service()?;
    let member = json!({ "teamId": TEAM, "userId": CALLER, "hasAcceptedInvitation": true });
    rows.store("TeamMember", PROJECT, member).await?;
    let member = caller(PROJECT, vec![UserPermission::allow("ProjectMember")]);
    let mut read_by_owners = Vec::new();
    for kind in PRIVATE_RECORD_KINDS {
        let private = json!({ "_id": RECORD, "isPrivate": true });
        rows.store(kind.table, PROJECT, private).await?;
        rows.own(kind.table, ELSEWHERE).await?;
        // Each table whose rows are parts of such a record, or name one, and may name no other,
        // with the column that names it.
        let mut narrowed = vec![(table(kind.table)?, "_id")];
        for about in pg_tables() {
            let columns = private_record_columns(about.table_name);
            let own = columns
                .iter()
                .find(|column| column.kind == kind && !column.is_record);
            let is_about_another = columns
                .iter()
                .filter(|column| column.kind != kind)
                .filter_map(|column| find_column(about, column.column))
                .any(|column| !column.nullable);
            if let Some(own) = own.filter(|_| !is_about_another) {
                rows.store(about.table_name, PROJECT, json!({ own.column: RECORD }))
                    .await?;
                narrowed.push((about, own.column));
            }
        }
        // And an AI's run on it that is not somebody's own.
        let started_by = format!("triggeredBy{}Id", kind.table);
        let runs = table("AIRun")?;
        if let Some(column) = find_column(runs, &started_by) {
            let run = json!({ started_by: RECORD, "runType": "CodeFix" });
            rows.store("AIRun", PROJECT, run).await?;
            narrowed.push((runs, column.name));
        }
        let readable = narrowed
            .into_iter()
            .filter(|(table, _)| owned(table, DatabaseRequestType::Read).is_some());
        let mut seen = Vec::new();
        for (table, column) in readable {
            let of_it = json!({ column: RECORD });
            let Ok(before) = found(&service, table, of_it.clone(), &member).await else {
                continue;
            };
            // Its owner tables say who owns it to nobody else either.
            assert_eq!(before, 0, "{}.{column}", table.table_name);
            seen.push((table, of_it));
        }
        rows.own(kind.table, PROJECT).await?;
        for (table, of_it) in seen {
            if found(&service, table, of_it, &member).await? > 0 {
                read_by_owners.push(table.table_name);
            }
        }
    }
    for expected in [
        "Incident",
        "AlertInternalNote",
        "EmailLog",
        "AIRun",
        "AlertEpisode",
    ] {
        // The executor in memory shows nobody a run of OneUptime AI.
        let is_shown = expected != "AIRun" || matches!(rows, Rows::OnPostgres(_));
        assert_eq!(
            read_by_owners.contains(&expected),
            is_shown,
            "{read_by_owners:?}"
        );
    }
    Ok(())
}

/// What a row names of another project is not read through it, neither as its one related record
/// nor in a list, and no filter on the related record finds the row. Its ID alone is the row's own.
async fn relations_stay_in_one_project(rows: &Rows) -> TestResult {
    let service = rows.service()?;
    let (label, others) = (Uuid::from_u128(7), Uuid::from_u128(8));
    for (kind, project, record) in [
        ("User", PROJECT, json!({ "_id": CALLER, "name": "Ada" })),
        ("Team", PROJECT, json!({ "_id": TEAM, "name": "SRE" })),
        (
            "Label",
            PROJECT,
            json!({ "_id": label, "name": "Payments" }),
        ),
        (
            "Probe",
            PROJECT,
            json!({
                "_id": RECORD,
                "name": "Frankfurt",
                "projectId": null,
                "createdByUserId": CALLER
            }),
        ),
        (
            "Monitor",
            PROJECT,
            json!({ "_id": RECORD, "name": "Checkout" }),
        ),
        (
            "Monitor",
            ELSEWHERE,
            json!({ "_id": others, "name": "Search" }),
        ),
        (
            "MonitorProbe",
            ELSEWHERE,
            json!({ "_id": others, "monitorId": others, "probeId": RECORD }),
        ),
        (
            "Alert",
            PROJECT,
            json!({ "_id": RECORD, "monitorId": RECORD }),
        ),
        (
            "Alert",
            ELSEWHERE,
            json!({ "_id": others, "monitorId": RECORD }),
        ),
    ] {
        rows.store(kind, project, record).await?;
    }
    rows.own("Monitor", ELSEWHERE).await?;
    rows.own("Monitor", PROJECT).await?;
    for record in [RECORD, others] {
        for (list, key) in [("MonitorLabel", "monitorId"), ("AlertLabel", "alertId")] {
            rows.link(list, (key, record), ("labelId", label)).await?;
        }
    }

    let owner = |project| caller(project, vec![UserPermission::allow("ProjectOwner")]);
    let mut of_both = owner(PROJECT);
    of_both.tenant_id = None;
    of_both.is_multi_tenant_request = true;
    of_both
        .user_tenant_access_permission
        .extend(owner(ELSEWHERE).user_tenant_access_permission);
    let readers = [
        owner(PROJECT),
        owner(ELSEWHERE),
        of_both,
        InteractionProps::root(),
    ];
    let may_read = |table: &PgTableDescriptor, props: &InteractionProps| {
        !props.is_multi_tenant_request || table.is_multi_tenant_query_allowed
    };

    // The rows, what is read of them, and what that holds: in the project, and elsewhere.
    let (ada, frankfurt) = (json!({ "name": "Ada" }), json!({ "name": "Frankfurt" }));
    let (checkout, sre) = (json!({ "name": "Checkout" }), json!({ "name": "SRE" }));
    let payments = json!([{ "name": "Payments" }]);
    let (one, none) = (Value::Null, json!([]));
    for (kind, relation, here, elsewhere) in [
        ("Alert", "monitor", &checkout, &one),
        ("MonitorOwnerUser", "monitor", &checkout, &one),
        ("MonitorOwnerTeam", "team", &sre, &one),
        ("Alert", "labels", &payments, &none),
        ("Monitor", "labels", &payments, &none),
        // A person is of no project, and a probe that OneUptime runs is everybody's.
        ("MonitorOwnerUser", "user", &ada, &ada),
        ("MonitorProbe", "probe", &one, &frankfurt),
    ] {
        let table = table(kind)?;
        for props in readers.iter().filter(|props| may_read(table, props)) {
            for with_project in [true, false] {
                let select = json!({ "projectId": with_project, relation: { "name": true } });
                let select = Some(row(select));
                let filter = Map::new();
                let found = service
                    .find_by(table, filter, select.as_ref(), None, 0, 10, props, false)
                    .await?;
                assert!(!found.rows.is_empty() || kind == "MonitorProbe", "{kind}");
                for mut read in found.rows {
                    read.remove("_id");
                    let mut related = read.remove(relation).unwrap_or_default();
                    let project = read.remove("projectId");
                    assert!(read.is_empty(), "{kind}.{relation}: {read:?}");
                    assert_eq!(project.is_some(), with_project, "{kind}.{relation}");
                    let records = match &mut related {
                        Value::Array(list) => list.as_mut_slice(),
                        one => std::slice::from_mut(one),
                    };
                    for record in records.iter_mut().filter_map(Value::as_object_mut) {
                        record.remove("_id");
                    }
                    match project.or_else(|| props.tenant_id.clone().map(Value::String)) {
                        Some(project) if project == json!(PROJECT) => {
                            assert_eq!(&related, here, "{kind}.{relation}");
                        }
                        Some(_) => assert_eq!(&related, elsewhere, "{kind}.{relation}"),
                        None => {}
                    }
                }
            }

            // A rule or a grant limited to that one record must not read as one without a limit,
            // and an update that leaves a list as it is must see what the list holds.
            let select = Some(row(json!({ relation: { "_id": true } })));
            let found = service
                .find_by(
                    table,
                    Map::new(),
                    select.as_ref(),
                    None,
                    0,
                    10,
                    props,
                    false,
                )
                .await?;
            for read in &found.rows {
                let told = read.get(relation).and_then(|told| match told {
                    Value::Array(list) => list.first()?.get("_id"),
                    one => one.get("_id"),
                });
                assert!(told.is_some(), "{kind}.{relation}: {read:?}");
            }
        }
    }

    let (checkout, payments) = (json!({ "name": "Checkout" }), json!({ "name": "Payments" }));
    for (kind, filter) in [
        ("Alert", json!({ "monitor": checkout })),
        ("Alert", json!({ "labels": payments })),
        ("Alert", json!({ "monitor": { "labels": payments } })),
        ("MonitorOwnerTeam", json!({ "monitor": checkout })),
        ("MonitorOwnerTeam", json!({ "team": { "name": "SRE" } })),
        ("Monitor", json!({ "labels": payments })),
    ] {
        let table = table(kind)?;
        // Who reads the labels of a monitor is asked by project, which the executor in memory
        // does for a request in one project alone.
        let by_project = filter.pointer("/monitor/labels").is_some();
        let in_one = by_project && matches!(rows, Rows::InMemory(_));
        for (props, count) in readers.iter().zip([1, 0, 1, 1]) {
            if may_read(table, props) && !(in_one && props.is_multi_tenant_request) {
                let counted = found(&service, table, filter.clone(), props).await?;
                assert_eq!(counted, count, "{kind}: {filter}");
            }
        }
    }
    let of_the_probe = json!({ "probe": { "name": "Frankfurt" } });
    let elsewhere = owner(ELSEWHERE);
    let found = found(&service, table("MonitorProbe")?, of_the_probe, &elsewhere).await?;
    assert_eq!(found, 1);

    // Nor does the order of a list tell what it holds: the row is where those are that name none,
    // at the end from A to Z and at the start from Z to A. So is one that names everybody's probe,
    // in the order of who made the probes.
    let (own, zoe) = (Uuid::from_u128(9), Uuid::from_u128(10));
    for (kind, record) in [
        ("Alert", json!({ "_id": own, "monitorId": others })),
        ("User", json!({ "_id": zoe, "name": "Zoe" })),
        ("Probe", json!({ "_id": own, "createdByUserId": zoe })),
        (
            "MonitorProbe",
            json!({ "_id": own, "monitorId": others, "probeId": own }),
        ),
    ] {
        rows.store(kind, ELSEWHERE, record).await?;
    }
    for (direction, order) in [("ASC", [own, others]), ("DESC", [others, own])] {
        for (kind, sort) in [
            ("Alert", json!({ "monitor": { "name": direction } })),
            (
                "MonitorProbe",
                json!({ "probe": { "createdByUser": { "name": direction } } }),
            ),
        ] {
            let (select, sort) = (row(json!({ "_id": true })), row(sort));
            let found = service
                .find_by(
                    table(kind)?,
                    Map::new(),
                    Some(&select),
                    Some(&sort),
                    0,
                    10,
                    &elsewhere,
                    false,
                )
                .await?;
            let found = found.rows.iter().filter_map(|row| row.get("_id"));
            let found: Vec<Value> = found.cloned().collect();
            assert_eq!(found, order.map(|id| json!(id)), "{kind} {direction}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn owner_rows_count_in_their_own_project_in_memory() -> TestResult {
    let rows = || Rows::InMemory(Arc::new(InMemoryPgExecutor::new()));
    owner_rows_count_in_their_own_project(&rows()).await?;
    a_record_of_no_project_has_no_owners(&rows()).await?;
    private_records_are_their_own_projects(&rows()).await
}

#[tokio::test]
async fn owner_rows_count_in_their_own_project_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    owner_rows_count_in_their_own_project(&Rows::OnPostgres(pool)).await
}

#[tokio::test]
async fn a_record_of_no_project_has_no_owners_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    a_record_of_no_project_has_no_owners(&Rows::OnPostgres(pool)).await
}

#[tokio::test]
async fn private_records_are_their_own_projects_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    private_records_are_their_own_projects(&Rows::OnPostgres(pool)).await
}

#[tokio::test]
async fn relations_stay_in_one_project_in_memory() -> TestResult {
    relations_stay_in_one_project(&Rows::InMemory(Arc::new(InMemoryPgExecutor::new()))).await
}

#[tokio::test]
async fn relations_stay_in_one_project_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    relations_stay_in_one_project(&Rows::OnPostgres(pool)).await
}
