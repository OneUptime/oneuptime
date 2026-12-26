//! `HardDelete:DeleteTelemetryOfDeletedProjects`: nothing ClickHouse and the blob store keep of a
//! deleted project is left, and everything of the others is (#18676).

use crate::common::{deps, run_job, unreachable_clickhouse, AnyError, TestResult};
use bytes::Bytes;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseBaseline, ClickHouseClient, ObjectKind};
use ou_db_pg::testing::fresh_pool;
use ou_schema_ir::find_ch_table;
use ou_telemetry_jobs::deleted_projects::{
    tables_with_a_project, CleanupOptions, TelemetryOfDeletedProjects,
    DELETE_TELEMETRY_OF_DELETED_PROJECTS,
};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

const DELETED: Uuid = Uuid::from_u128(0x018b_0c3a_0000_4000_8000_0000_0000_0001);
const KEPT: Uuid = Uuid::from_u128(0x018b_0c3a_0000_4000_8000_0000_0000_0002);

/// Two tables whose rows lie in a partition for each day.
const LOGS: &str = "LogItemV3";
const MONITOR_LOGS: &str = "MonitorLogV4";

/// Looks in `tables`, for every deleted project and again right after it.
fn at_once(tables: &[&'static str]) -> CleanupOptions {
    CleanupOptions {
        tables: tables.to_vec(),
        left_alone: Duration::ZERO,
        looked_for_again: Duration::ZERO,
        ..CleanupOptions::default()
    }
}

async fn add_projects(pool: &PgPool) -> Result<(), sqlx::Error> {
    for (id, name) in [(DELETED, "acme"), (KEPT, "globex")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn delete_project(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(DELETED)
        .execute(pool)
        .await?;
    Ok(())
}

/// The projects written down as deleted, and whether nothing was found of them.
async fn written_down(pool: &PgPool) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "project_id", "empty_at" IS NOT NULL FROM "ou_deleted_projects" ORDER BY 1"#,
    )
    .fetch_all(pool)
    .await
}

/// Writes a row of each of `projects` into `table`, with every date it is sorted into partitions
/// and kept by `days` from today.
async fn write_rows(
    ch: &ClickHouseClient,
    table: &str,
    projects: &[&str],
    days: i64,
) -> TestResult {
    let schema = find_ch_table(table).ok_or("the schema has no such table")?;
    let dated = [
        schema.partition_key,
        schema.ttl_expression.unwrap_or_default(),
    ]
    .join(" ");
    let words: Vec<&str> = dated.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let dates: Vec<&str> = schema
        .columns()
        .iter()
        .map(|column| column.key)
        .filter(|key| words.contains(key))
        .collect();
    let values = vec![format!("now() + INTERVAL {days} DAY"); dates.len()];
    ch.execute(&format!(
        "INSERT INTO {}.{table}Local (projectId, {}) SELECT arrayJoin([{}]), {}",
        ch.database(),
        dates.join(", "),
        projects
            .iter()
            .map(|project| format!("'{project}'"))
            .collect::<Vec<_>>()
            .join(", "),
        values.join(", "),
    ))
    .await?;
    Ok(())
}

/// How many rows `table` has of each project.
async fn rows_by_project(
    ch: &ClickHouseClient,
    table: &str,
) -> Result<Vec<(String, u64)>, AnyError> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT projectId AS project, toUInt32(count()) AS held FROM {}.{table} \
             GROUP BY project ORDER BY project",
            ch.database()
        ))
        .await?;
    rows.iter()
        .map(|row| {
            let project = row["project"].as_str().ok_or("a row has no project")?;
            let held = row["held"].as_u64().ok_or("a row has no count")?;
            Ok((project.to_string(), held))
        })
        .collect()
}

fn counts(expected: &[(Uuid, u64)]) -> Vec<(String, u64)> {
    expected
        .iter()
        .map(|(project, rows)| (project.to_string(), *rows))
        .collect()
}

/// Runs the job as `options` say, and answers how many rows it deleted and what it says it did.
async fn clean_up(
    pool: &PgPool,
    ch: &ClickHouseClient,
    options: CleanupOptions,
) -> Result<(u64, String), AnyError> {
    let job = TelemetryOfDeletedProjects::new(deps(pool).with_clickhouse(ch.clone()))
        .with_options(options);
    let done = run_job(
        &job,
        DELETE_TELEMETRY_OF_DELETED_PROJECTS,
        JobDeadline::none(),
    )
    .await??;
    let said = done
        .summary
        .strip_prefix("HardDelete:DeleteTelemetryOfDeletedProjects: ")
        .ok_or("the summary does not name the job")?;
    Ok((done.records_processed, said.to_string()))
}

/// Every table the release creates is looked in. One that belongs to no project goes into this
/// list by its name, with the reason.
#[test]
fn the_job_looks_in_every_table_with_rows_of_a_project() -> TestResult {
    let looked_in = tables_with_a_project();
    let mut others = Vec::new();
    let mut stored = Vec::new();
    for object in ClickHouseBaseline::embedded()?.objects() {
        if object.kind() != ObjectKind::Table {
            continue;
        }
        let Some(table) = object.name().strip_suffix("Local") else {
            continue;
        };
        let has_a_project = object
            .columns()
            .iter()
            .any(|column| column.eq_ignore_ascii_case("projectId"));
        if has_a_project && looked_in.contains(&table) {
            stored.push(table);
        } else {
            others.push(table);
        }
    }
    assert_eq!(others, Vec::<&str>::new());
    stored.sort_unstable();
    assert_eq!(looked_in, stored);
    Ok(())
}

#[tokio::test]
async fn nothing_of_a_deleted_project_is_left_in_any_table() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = tables_with_a_project();
    let (_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    add_projects(&pool).await?;
    let nobody = Uuid::nil();
    // What belongs to no project, or to one without an ID, is nobody's to delete.
    let projects = [DELETED, KEPT, nobody].map(|project| project.to_string());
    let [deleted, kept, nobody] = projects.each_ref().map(String::as_str);
    for table in &tables {
        write_rows(&ch, table, &[deleted, kept, nobody, ""], 2).await?;
    }
    delete_project(&pool).await?;
    sqlx::query(r#"INSERT INTO "ou_deleted_projects" ("project_id") VALUES ($1)"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

    let (rows, said) = clean_up(&pool, &ch, at_once(&tables)).await?;

    assert_eq!(rows, u64::try_from(tables.len())?, "{said}");
    assert!(said.starts_with("looked for 1 deleted project(s): deleted 1 row(s) of AuditLogV2, "));
    for table in &tables {
        let left = rows_by_project(&ch, table).await?;
        let others = [("", 1), (nobody, 1), (kept, 1)];
        assert_eq!(
            left,
            others.map(|(project, rows)| (project.to_string(), rows)),
            "{table}"
        );
    }
    Ok(())
}

/// Both ways of a deletion, over two days: where little of others lies beside the rows, and
/// where more does than a deletion may write anew.
#[tokio::test]
async fn what_comes_after_the_deletion_goes_with_the_next_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = [LOGS, MONITOR_LOGS];
    let (_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    add_projects(&pool).await?;
    let (deleted, kept) = (DELETED.to_string(), KEPT.to_string());
    for table in tables {
        for days in [2, 3] {
            write_rows(&ch, table, &[&deleted, &kept], days).await?;
        }
    }

    // A project that is there is not looked for.
    let (rows, said) = clean_up(&pool, &ch, at_once(&tables)).await?;
    assert_eq!((rows, said.as_str()), (0, "no deleted project to look for"));

    delete_project(&pool).await?;
    for written_anew in [u64::MAX, 0] {
        let run = format!("up to {written_anew} bytes written anew");
        let options = CleanupOptions {
            written_anew,
            ..at_once(&tables)
        };
        let (rows, said) = clean_up(&pool, &ch, options).await?;
        assert_eq!(rows, 4, "{run}: {said}");
        assert_eq!(
            said,
            "looked for 1 deleted project(s): deleted 2 row(s) of LogItemV3, 2 row(s) of MonitorLogV4"
        );
        for table in tables {
            let left = rows_by_project(&ch, table).await?;
            assert_eq!(left, counts(&[(KEPT, 2)]), "{run}: {table}");
        }
        assert_eq!(written_down(&pool).await?, [(DELETED, false)], "{run}");
        // What a server had not stored yet arrives.
        for table in tables {
            for days in [2, 3] {
                write_rows(&ch, table, &[&deleted], days).await?;
            }
        }
    }
    let changes: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT toUInt32(countIf(command LIKE '%_row_exists%')) AS marked, \
             toUInt32(countIf(command NOT LIKE '%_row_exists%')) AS written_anew \
             FROM system.mutations WHERE database = '{}'",
            ch.database()
        ))
        .await?;
    assert_eq!(changes, [json!({ "marked": 4, "written_anew": 4 })]);

    // Once nothing is found, the project is looked for again after a while only.
    clean_up(&pool, &ch, at_once(&tables)).await?;
    let (rows, said) = clean_up(&pool, &ch, at_once(&tables)).await?;
    assert_eq!(rows, 0);
    assert_eq!(
        said,
        "looked for 1 deleted project(s): there was nothing to delete; nothing is left of 1"
    );
    assert_eq!(written_down(&pool).await?, [(DELETED, true)]);
    let later = CleanupOptions {
        looked_for_again: CleanupOptions::default().looked_for_again,
        ..at_once(&tables)
    };
    let (_, said) = clean_up(&pool, &ch, later).await?;
    assert_eq!(said, "no deleted project to look for");
    Ok(())
}

#[tokio::test]
async fn a_project_that_is_there_keeps_its_telemetry_whatever_is_written_down() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[LOGS]).await?);
    add_projects(&pool).await?;
    let (deleted, kept) = (DELETED.to_string(), KEPT.to_string());
    write_rows(&ch, LOGS, &[&deleted, &kept], 2).await?;
    // A backup of the projects was put back beside what was written down since.
    delete_project(&pool).await?;
    sqlx::query(r#"INSERT INTO "ou_deleted_projects" ("project_id") VALUES ($1)"#)
        .bind(KEPT)
        .execute(&pool)
        .await?;

    let (rows, said) = clean_up(&pool, &ch, at_once(&[LOGS])).await?;

    assert_eq!(rows, 1, "{said}");
    assert_eq!(rows_by_project(&ch, LOGS).await?, counts(&[(KEPT, 1)]));
    assert_eq!(written_down(&pool).await?, [(DELETED, false)]);
    Ok(())
}

#[tokio::test]
async fn a_run_that_did_not_come_through_is_gone_on_with() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = [LOGS, MONITOR_LOGS];
    let (_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    add_projects(&pool).await?;
    let (deleted, kept) = (DELETED.to_string(), KEPT.to_string());
    for table in tables {
        write_rows(&ch, table, &[&deleted, &kept], 2).await?;
    }
    delete_project(&pool).await?;

    // ClickHouse does not answer: the run says so, and the project stays written down.
    let failed = clean_up(&pool, &unreachable_clickhouse()?, at_once(&tables)).await;
    let failed = failed.err().ok_or("the run did not fail")?.to_string();
    assert!(failed.contains("ClickHouse did not answer"), "{failed}");
    assert_eq!(written_down(&pool).await?, [(DELETED, false)]);

    // The run's time is up before it is through.
    let no_time = CleanupOptions {
        run_budget: Duration::ZERO,
        ..at_once(&tables)
    };
    let (rows, said) = clean_up(&pool, &ch, no_time).await?;
    assert_eq!(rows, 0);
    assert_eq!(
        said,
        "looked for 1 deleted project(s): the time was up, the next run goes on with the rest"
    );
    assert_eq!(written_down(&pool).await?, [(DELETED, false)]);

    // ClickHouse does not come to the deletion of the logs. The other table is not held up.
    let logs = format!("{}.{LOGS}Local", ch.database());
    ch.execute(&format!("SYSTEM STOP MERGES {logs}")).await?;
    let options = CleanupOptions {
        partition_wait: Duration::from_millis(500),
        ..at_once(&tables)
    };
    let job = TelemetryOfDeletedProjects::new(deps(&pool).with_clickhouse(ch.clone()))
        .with_options(options);
    let spec = find_job_spec(DELETE_TELEMETRY_OF_DELETED_PROJECTS, false)
        .ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    let done = job.execute(spec, &ctx).await?;
    assert_eq!(done.records_processed, 1, "{}", done.summary);
    let told = ctx.report.into_failure().ok_or("the run told no failure")?;
    let told = told.to_string();
    assert!(told.contains("1 of 2 tables failed"), "{told}");
    assert!(
        told.contains("ClickHouse is not through with 1 change(s)"),
        "{told}"
    );
    assert_eq!(
        rows_by_project(&ch, MONITOR_LOGS).await?,
        counts(&[(KEPT, 1)])
    );
    assert_eq!(written_down(&pool).await?, [(DELETED, false)]);

    // The next run waits for what it was asked before, and asks for nothing twice.
    ch.execute(&format!("SYSTEM START MERGES {logs}")).await?;
    let (rows, _) = clean_up(&pool, &ch, at_once(&tables)).await?;
    assert_eq!(rows, 0);
    assert_eq!(rows_by_project(&ch, LOGS).await?, counts(&[(KEPT, 1)]));
    clean_up(&pool, &ch, at_once(&tables)).await?;
    assert_eq!(written_down(&pool).await?, [(DELETED, true)]);
    Ok(())
}

/// Its files lie in the blob store; no table is looked in here, so ClickHouse is not asked.
#[tokio::test]
async fn the_files_of_a_deleted_project_go_with_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    add_projects(&pool).await?;
    let blobs = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let files = |project: Uuid| {
        [
            format!("session-replay/{project}/session-1/tab-1/0"),
            format!("session-replay/{project}/session-2/tab-1/0"),
            format!("source-maps/{project}/service/1.0.0/main.js.map"),
        ]
    };
    for key in files(DELETED).iter().chain(&files(KEPT)) {
        blobs.put(key, Bytes::from_static(b"file")).await?;
    }
    delete_project(&pool).await?;

    let stores = deps(&pool)
        .with_clickhouse(unreachable_clickhouse()?)
        .with_blob_store(blobs.clone());
    let job = TelemetryOfDeletedProjects::new(stores).with_options(at_once(&[]));
    let run = || {
        run_job(
            &job,
            DELETE_TELEMETRY_OF_DELETED_PROJECTS,
            JobDeadline::none(),
        )
    };
    let said = run().await??.summary;
    assert!(
        said.ends_with("looked for 1 deleted project(s): deleted 3 file(s)"),
        "{said}"
    );
    let mut left: Vec<String> = Vec::new();
    for prefix in ["session-replay", "source-maps"] {
        let kept = blobs.list_prefix(prefix).await?;
        left.extend(kept.into_iter().map(|file| file.key));
    }
    left.sort();
    assert_eq!(left, files(KEPT));
    let said = run().await??.summary;
    assert!(said.ends_with("nothing is left of 1"), "{said}");
    Ok(())
}

/// When the job looks for a project, shown without a table to look in.
#[tokio::test]
async fn a_project_is_looked_for_from_half_a_day_until_30_days_after_its_deletion() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    add_projects(&pool).await?;
    delete_project(&pool).await?;
    let nowhere = unreachable_clickhouse()?;
    let usual = || CleanupOptions {
        tables: Vec::new(),
        ..CleanupOptions::default()
    };
    let deleted_since = |time: &'static str| {
        sqlx::query(
            r#"UPDATE "ou_deleted_projects" SET "deleted_at" = now() - $1::interval, "empty_at" = "empty_at" - interval '6 hours'"#,
        )
        .bind(time)
        .execute(&pool)
    };
    let no_project = "no deleted project to look for";
    let nothing_left = "looked for 1 deleted project(s): there was nothing to delete";

    // Until then its telemetry is there for a backup of PostgreSQL that is put back.
    deleted_since("11 hours 55 minutes").await?;
    assert_eq!(clean_up(&pool, &nowhere, usual()).await?.1, no_project);
    deleted_since("12 hours").await?;
    let (_, said) = clean_up(&pool, &nowhere, usual()).await?;
    assert_eq!(said, format!("{nothing_left}; nothing is left of 1"));
    assert_eq!(written_down(&pool).await?, [(DELETED, true)]);
    assert_eq!(clean_up(&pool, &nowhere, usual()).await?.1, no_project);

    // Every six hours again, and for the last time after 30 days.
    for (since, still) in [("29 days", vec![(DELETED, true)]), ("30 days", Vec::new())] {
        deleted_since(since).await?;
        assert_eq!(clean_up(&pool, &nowhere, usual()).await?.1, nothing_left);
        assert_eq!(written_down(&pool).await?, still, "{since}");
    }
    Ok(())
}

#[tokio::test]
async fn postgresql_writes_down_which_projects_were_deleted() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    add_projects(&pool).await?;

    // Not one that is only marked as deleted, and not one whose delete was taken back.
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(DELETED)
        .execute(&pool)
        .await?;
    let mut transaction = pool.begin().await?;
    sqlx::query(r#"DELETE FROM "Project""#)
        .execute(&mut *transaction)
        .await?;
    transaction.rollback().await?;
    assert!(written_down(&pool).await?.is_empty());

    // Also one that goes with its reseller.
    let reseller = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" ("_id", "version", "name", "description", "username", "password", "resellerId", "enableTelemetryFeatures")
           VALUES ($1, 1, 'Reseller', 'Sells it', 'reseller', 'not-a-password', 'reseller-1', true)"#,
    )
    .bind(reseller)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = $2 WHERE "_id" = $1"#)
        .bind(DELETED)
        .bind(reseller)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "Reseller" WHERE "_id" = $1"#)
        .bind(reseller)
        .execute(&pool)
        .await?;
    assert_eq!(written_down(&pool).await?, [(DELETED, false)]);

    // One that was put back and is deleted again is looked for anew.
    sqlx::query(r#"UPDATE "ou_deleted_projects" SET "deleted_at" = now() - interval '40 days', "empty_at" = now()"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'acme', 'acme')"#)
        .bind(DELETED)
        .execute(&pool)
        .await?;
    delete_project(&pool).await?;
    let anew: bool = sqlx::query_scalar(
        r#"SELECT "deleted_at" > now() - interval '1 hour' AND "empty_at" IS NULL FROM "ou_deleted_projects""#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(anew);
    Ok(())
}
