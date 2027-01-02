//! How much of a table a list reads, over a real PostgreSQL (`OU_TEST_PG_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`): what it finds, or at most what its project holds, however
//! much the server holds and however often it was asked.
//!
//! PostgreSQL plans a statement that stays prepared for its values five times. From the sixth on
//! it may take a plan for any values, so each list is asked eight times over one connection. What
//! counts are the rows that PostgreSQL read and not the time, which depends on the machine.

use ou_db_pg::record_privacy::{service_narrowing, ServiceRequest};
use ou_db_pg::testing::any_record;
use ou_db_pg::{
    bind_sqlx_params, FindBy, InteractionProps, ParamBinder, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::quote_pg_ident;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x61000000_0000_4000_8000_000000000001);
const CALLER: Uuid = Uuid::from_u128(0x62000000_0000_4000_8000_000000000001);

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// Stores `count` records of `kind` in the project, with what `each` says of the record `n`:
/// columns, and their values in SQL.
async fn store_many(pool: &PgPool, kind: &str, count: i32, each: &[(&str, &str)]) -> TestResult {
    let table = table(kind)?;
    let record = any_record(table, Uuid::new_v4(), PROJECT, |column| !column.nullable);
    let unique = table.columns().iter().filter(|column| {
        let mut unique = table.indexes().iter().filter(|index| index.unique);
        let is_text = matches!(column.sql_type, "uuid" | "varchar");
        let is_unique = column.primary || column.unique;
        is_text
            && record.contains_key(column.name)
            && table.tenant_column != Some(column.name)
            && (is_unique || unique.any(|index| index.columns().contains(&column.name)))
    });
    let mut values: BTreeMap<&str, &str> = unique
        .map(|column| (column.name, "gen_random_uuid()"))
        .collect();
    values.extend(each.iter().copied());
    let columns: BTreeSet<&str> = record
        .keys()
        .map(String::as_str)
        .chain(values.keys().copied())
        .collect();
    let columns: Vec<String> = columns.into_iter().map(quote_pg_ident).collect();
    let values: Vec<String> = values
        .iter()
        .map(|(column, value)| format!("'{column}', {value}"))
        .collect();
    let (table, columns, values) = (quote_pg_ident(kind), columns.join(", "), values.join(", "));
    let sql = format!(
        "INSERT INTO {table} ({columns}) SELECT {columns} FROM generate_series(1, $2) n,
           jsonb_populate_record(NULL::{table}, $1 || jsonb_build_object({values}))"
    );
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(record))
        .bind(count)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// A member of the project, who asks over one connection.
struct Member {
    pool: PgPool,
    service: PgService,
    props: InteractionProps,
}

impl Member {
    /// Once PostgreSQL has counted what the tables hold.
    async fn over(url: &str) -> TestResult<Self> {
        let permissions = ["ProjectMember", "SecurityMember"].map(UserPermission::allow);
        Self::with(url, permissions.to_vec()).await
    }

    /// Somebody with `permissions` instead.
    async fn with(url: &str, permissions: Vec<UserPermission>) -> TestResult<Self> {
        let pool = PgPoolOptions::new().max_connections(1).connect(url).await?;
        sqlx::query("VACUUM ANALYZE").execute(&pool).await?;
        let mut props = InteractionProps::for_user(CALLER.to_string(), Some(PROJECT.to_string()));
        props.current_plan = Some(PlanType::Enterprise);
        props.is_enterprise_edition = true;
        let access = UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        };
        props
            .user_tenant_access_permission
            .insert(PROJECT.to_string(), access);
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        Ok(Self {
            pool,
            service,
            props,
        })
    }

    /// How many rows of `kinds`, or entries of their indexes, PostgreSQL has read so far.
    async fn rows_read(&self, kinds: &[&str]) -> TestResult<i64> {
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(&self.pool)
            .await?;
        let read = sqlx::query_scalar(
            "SELECT ((SELECT sum(seq_tup_read) FROM pg_stat_user_tables WHERE relname = ANY($1))
                   + (SELECT sum(idx_tup_read) FROM pg_stat_user_indexes
                       WHERE relname = ANY($1)))::bigint",
        )
        .bind(kinds)
        .fetch_one(&self.pool)
        .await?;
        Ok(read)
    }

    /// How often PostgreSQL has looked into the tables of labels so far.
    async fn looked_for_labels(&self) -> TestResult<i64> {
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(&self.pool)
            .await?;
        let looked = sqlx::query_scalar(
            "SELECT sum(seq_scan + coalesce(idx_scan, 0))::bigint FROM pg_stat_user_tables
             WHERE relname LIKE '%Label'",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(looked)
    }

    /// Asks eight times for the first ten records of the first of `kinds` that answer `filter`, in
    /// the order `sort`, and how many do, which is `found`. Answers how many rows of `kinds` the
    /// list and the count read each time.
    async fn asks(
        &self,
        kinds: &[&str],
        filter: &Value,
        sort: &Value,
        found: u64,
    ) -> TestResult<Vec<[i64; 2]>> {
        let kind = table(kinds[0])?;
        let mut read = Vec::new();
        for _ in 0..8 {
            let mut list = FindBy::new(row(filter.clone()), self.props.clone());
            list.select = Some(row(json!({ "_id": true })));
            list.sort = Some(row(sort.clone()));
            list.limit = 10;
            let before = self.rows_read(kinds).await?;
            let page = self.service.find_with(kind, list).await?;
            let after_list = self.rows_read(kinds).await?;
            let count = self
                .service
                .count_by(kind, row(filter.clone()), None, &self.props, false)
                .await?;
            let after_count = self.rows_read(kinds).await?;
            assert_eq!(count.count, found, "{kinds:?} by {sort}");
            assert_eq!(page.rows.len() as u64, found.min(10), "{kinds:?} by {sort}");
            read.push([after_list - before, after_count - after_list]);
        }
        Ok(read)
    }
}

/// The page of exceptions asks for all the fingerprints that a chart of them counted, which can be
/// some thousand. PostgreSQL may read the exceptions of the project and look each up in the list,
/// but only as long as it plans for the list: the plan for any values would compare each with one
/// fingerprint after the other, for seconds. That one has to start from the fingerprints.
#[tokio::test]
async fn the_exceptions_of_a_list_of_fingerprints_are_looked_up() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fingerprint = "encode(sha256(n::text::bytea), 'hex')";
    let each = [("fingerprint", fingerprint)];
    store_many(&pool, "TelemetryException", 20_000, &each).await?;
    let asked: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {fingerprint} FROM generate_series(19977, 22976) n"
    )))
    .fetch_all(&pool)
    .await?;
    let member = Member::over(db.url()).await?;
    let filter = json!({ "fingerprint": { "_type": "Includes", "value": asked } });
    let latest = json!({ "lastSeenAt": "DESC" });
    let read = member
        .asks(&["TelemetryException"], &filter, &latest, 24)
        .await?;
    assert!(
        read[6..].iter().flatten().all(|rows| *rows <= 100),
        "{read:?}"
    );
    Ok(())
}

/// A search that finds nothing reads the records of its project, and not those of the whole server
/// in the order of the list. One that finds much ends with the page, in the order that the list
/// has when it opens.
#[tokio::test]
async fn a_search_reads_the_records_of_its_project_alone() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lists = [
        ("Incident", "declaredAt"),
        ("IncidentEpisode", "declaredAt"),
        ("SecurityCase", "lastDetectedAt"),
        ("DataSecurityIssue", "lastDetectedAt"),
    ];
    // The records of six projects lie on the disk in the order of time.
    let project = format!(
        "CASE n % 6 WHEN 0 THEN '{PROJECT}' ELSE '61000000-0000-4000-8000-00000000010' || n % 6 END"
    );
    for (kind, time) in lists {
        let each = [
            ("projectId", project.as_str()),
            ("title", "'Checkout ' || n"),
            (time, "now() - n * interval '1 minute'"),
        ];
        store_many(&pool, kind, 24_000, &each).await?;
    }
    let member = Member::over(db.url()).await?;
    for (kind, time) in lists {
        for (text, found, order, most) in [
            ("nowhere", 0, "title", 4_000),
            ("nowhere", 0, time, 4_000),
            ("checkout", 4_000, time, 100),
        ] {
            let has = json!({ "title": { "_type": "Search", "value": text } });
            let read = member
                .asks(&[kind], &has, &json!({ order: "DESC" }), found)
                .await?;
            let is_held = |[list, count]: &[i64; 2]| *list <= most && *count <= 4_000;
            assert!(
                read.iter().all(is_held),
                "{text} in {kind} by {order}: {read:?}"
            );
        }
    }
    Ok(())
}

/// The records that somebody acknowledged are looked up, and not searched for among all of the
/// project.
#[tokio::test]
async fn what_somebody_acknowledged_is_looked_up() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let somebody = Uuid::from_u128(7);
    let by = format!("CASE WHEN n % 500 = 0 THEN '{somebody}' ELSE gen_random_uuid()::text END");
    let lists = [
        ("Incident", "declaredAt"),
        ("IncidentEpisode", "declaredAt"),
        ("Alert", "createdAt"),
        ("AlertEpisode", "createdAt"),
    ];
    for (kind, time) in lists {
        let each = [
            ("acknowledgedByUserId", by.as_str()),
            (time, "now() - n * interval '1 minute'"),
        ];
        store_many(&pool, kind, 10_000, &each).await?;
    }
    let member = Member::over(db.url()).await?;
    let filter = json!({ "acknowledgedByUserId": { "_type": "Includes", "value": [somebody] } });
    for (kind, time) in lists {
        let latest = json!({ time: "DESC" });
        let read = member.asks(&[kind], &filter, &latest, 20).await?;
        assert!(
            read.iter().flatten().all(|rows| *rows <= 100),
            "{kind}: {read:?}"
        );
    }
    Ok(())
}

/// The runs of the workflows with a name are found by the workflows, of which a project has few.
#[tokio::test]
async fn runs_are_found_by_the_name_of_their_workflow() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let each = [
        ("_id", "md5('Workflow ' || n)::uuid"),
        ("name", "'Workflow ' || n"),
    ];
    store_many(&pool, "Workflow", 200, &each).await?;
    let each = [("workflowId", "md5('Workflow ' || n % 200 + 1)::uuid")];
    store_many(&pool, "WorkflowLog", 20_000, &each).await?;
    let member = Member::over(db.url()).await?;
    for (name, found) in [("nowhere", 0), ("workflow 15", 1_100)] {
        let filter = json!({ "workflow": { "name": { "_type": "Search", "value": name } } });
        let (kinds, latest) = (["WorkflowLog", "Workflow"], json!({ "createdAt": "DESC" }));
        let read = member.asks(&kinds, &filter, &latest, found).await?;
        let most = i64::try_from(found)? + 400;
        assert!(
            read.iter().flatten().all(|rows| *rows <= most),
            "{name}: {read:?}"
        );
    }
    Ok(())
}

/// Whether somebody reads an incident is asked once for all lines of its feed, and not by reading
/// every incident of the server first.
#[tokio::test]
async fn the_feed_of_an_incident_reads_no_other_incident() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let each = [("_id", "md5('Incident ' || n)::uuid")];
    store_many(&pool, "Incident", 20_000, &each).await?;
    let each = [
        ("incidentId", "md5('Incident 7')::uuid"),
        (
            "incidentFeedEventType",
            "CASE n % 10 WHEN 0 THEN 'PublicNote' ELSE 'OnCallNotification' END",
        ),
    ];
    store_many(&pool, "IncidentFeed", 400, &each).await?;
    let incident: Uuid = sqlx::query_scalar("SELECT md5('Incident 7')::uuid")
        .fetch_one(&pool)
        .await?;
    let member = Member::over(db.url()).await?;
    let filter = json!({ "incidentId": incident, "incidentFeedEventType": "PublicNote" });
    let (kinds, latest) = (["IncidentFeed", "Incident"], json!({ "createdAt": "DESC" }));
    let read = member.asks(&kinds, &filter, &latest, 40).await?;
    assert!(read.iter().flatten().all(|rows| *rows <= 500), "{read:?}");
    Ok(())
}

/// The incidents whose monitor has some name are found through a table that holds the monitors of
/// all projects' incidents. Who may not read every incident has those of their own project looked
/// up in it, one by one.
#[tokio::test]
async fn an_incident_is_looked_for_by_the_name_of_its_own_monitors() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let id = ("_id", "md5('record ' || n)::uuid");
    store_many(&pool, "Incident", 60, &[id]).await?;
    let project = format!("CASE WHEN n <= 60 THEN '{PROJECT}'::uuid ELSE gen_random_uuid() END");
    let each = [id, ("projectId", &project), ("name", "'web ' || n")];
    store_many(&pool, "Monitor", 10_000, &each).await?;
    let caller = format!("'{CALLER}'");
    store_many(
        &pool,
        "IncidentOwnerUser",
        3_000,
        &[id, ("userId", &caller)],
    )
    .await?;
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
           SELECT md5('record ' || n)::uuid, md5('record ' || n)::uuid
           FROM generate_series(1, 10000) n"#,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    let member = Member::over(db.url()).await?;
    for (name, found) in [("web", 60), ("nowhere", 0)] {
        let filter = json!({ "monitors": { "name": { "_type": "Search", "value": name } } });
        let (kinds, latest) = (
            ["Incident", "IncidentMonitor", "Monitor"],
            json!({ "declaredAt": "DESC" }),
        );
        let read = member.asks(&kinds, &filter, &latest, found).await?;
        let most = read.iter().flatten().max();
        assert!(most.is_some_and(|rows| *rows <= 600), "{name}: {read:?}");
    }
    Ok(())
}

/// How many rows the steps of `plan` handed on in all, each as often as it ran.
fn rows_handed_on(plan: &Value) -> f64 {
    let number = |name: &str| plan[name].as_f64().unwrap_or_default();
    let below = plan["Plans"].as_array().into_iter().flatten();
    number("Actual Rows") * number("Actual Loops") + below.map(rows_handed_on).sum::<f64>()
}

/// Of the private records of a project a member reads those that they own, which may be very many.
/// A list of these is too long for PostgreSQL's memory at some point, and it would go through all
/// of it again for each private record. So each is looked up by its own owners: in a list of the
/// records, of what is a part of them, and of what names them.
#[tokio::test]
async fn a_private_record_is_looked_up_by_its_own_owners() -> TestResult {
    const MANY: i32 = 6_000;
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (caller, team) = (format!("'{CALLER}'"), format!("'{}'", Uuid::from_u128(8)));
    let (id, incident) = (
        ("_id", "md5('Incident ' || n)::uuid"),
        ("incidentId", "md5('Incident ' || n)::uuid"),
    );
    // The first third is the caller's by name, and the second their team's.
    let of_team = "md5('Incident ' || n + 2000)::uuid";
    store_many(&pool, "Incident", MANY, &[id, ("isPrivate", "true")]).await?;
    let owner = [incident, ("userId", caller.as_str())];
    store_many(&pool, "IncidentOwnerUser", MANY / 3, &owner).await?;
    let owner = [("incidentId", of_team), ("teamId", team.as_str())];
    store_many(&pool, "IncidentOwnerTeam", MANY / 3, &owner).await?;
    let member = [
        ("userId", caller.as_str()),
        ("teamId", team.as_str()),
        ("hasAcceptedInvitation", "true"),
    ];
    store_many(&pool, "TeamMember", 1, &member).await?;
    for part in ["IncidentInternalNote", "EmailLog"] {
        store_many(&pool, part, MANY, &[incident]).await?;
    }

    let member = Member::over(db.url()).await?;
    for setting in ["SET work_mem = '64kB'", "SET hash_mem_multiplier = 1"] {
        sqlx::query(setting).execute(&member.pool).await?;
    }
    for kind in ["Incident", "IncidentInternalNote", "EmailLog"] {
        let mut binder = ParamBinder::new();
        let held = service_narrowing(kind, &member.props, ServiceRequest::Count);
        let held = held
            .iter()
            .map(|condition| condition.compile("t0", &mut binder))
            .collect::<Result<Vec<_>, _>>()?;
        assert!(!held.is_empty(), "{kind}");
        let counted = format!(
            "SELECT t0.\"_id\" FROM {} t0 WHERE {}",
            quote_pg_ident(kind),
            held.join(" AND ")
        );
        let params = binder.into_params();
        let found = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(counted.clone())), &params);
        assert_eq!(found.fetch_all(&member.pool).await?.len(), 4_000, "{kind}");
        let explained = format!("EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) {counted}");
        let plan = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(explained)), &params);
        let plan: Value = plan.fetch_one(&member.pool).await?.try_get(0)?;
        let rows = rows_handed_on(&plan[0]["Plan"]);
        assert!(
            rows <= 10.0 * f64::from(MANY),
            "{kind}: {rows} rows, {plan:#}"
        );
    }
    Ok(())
}

/// An item of the inventory may be a record of any of more than forty kinds, and the labels of a
/// role are those of a few. Each item is looked up in these few, for the search as for the list.
#[tokio::test]
async fn an_item_is_looked_up_among_the_kinds_that_have_the_labels() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let each = [
        ("resourceType", "'Host'"),
        ("resourceId", "md5('Host ' || n % 200)::uuid"),
        ("displayName", "'web ' || n"),
        ("isArchived", "false"),
    ];
    store_many(&pool, "InventoryItem", 2_000, &each).await?;
    let label = Uuid::from_u128(9);
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        r#"INSERT INTO "HostLabel" ("hostId", "labelId")
           SELECT md5('Host ' || n)::uuid, $1 FROM generate_series(0, 49) n"#,
    )
    .bind(label)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    let blocked = UserPermission::block("ProjectMember").with_labels([label]);
    let roles = [
        vec![UserPermission::allow("ProjectMember").with_labels([label])],
        vec![UserPermission::allow("ProjectMember"), blocked],
    ];
    for (permissions, reached) in roles.into_iter().zip([500, 1_500]) {
        let member = Member::with(db.url(), permissions).await?;
        let nowhere = json!({ "displayName": { "_type": "Search", "value": "nowhere" } });
        for (filter, found) in [(nowhere, 0), (json!({}), reached)] {
            let before = member.looked_for_labels().await?;
            let latest = json!({ "lastSeenAt": "DESC" });
            member
                .asks(&["InventoryItem"], &filter, &latest, found)
                .await?;
            let looked = member.looked_for_labels().await? - before;
            // Sixteen questions, each of some 44 kinds.
            assert!(looked <= 1_600, "{filter} of {reached}: {looked}");
        }
    }
    Ok(())
}
