//! A restore, start to end, as `Backup:RunBackups` runs it (`RestoreRunner.ts`), on a real
//! PostgreSQL: the backup's data restored into a database beside the live one, then switched in
//! its place under OneUptime's own pool; the telemetry set aside and the backup's restored; whose
//! backup settings stay; and every way one stops, with the live data put back as it was.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/fake_valkey.rs"]
mod fake_valkey;
#[path = "support/logged.rs"]
mod logged;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use backups::{
    add_master_admin, add_project, destination_at, projects, Fallible, Installation, Run,
    TestResult, TELEMETRY,
};
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use fake_clickhouse::status;
use futures::stream::{self, StreamExt};
use logged::Logged;
use ou_base_api::{ACCESS_CHANGES_CHANNEL, PERMISSION_MARK_KEYS_START};
use ou_cache::testing::each_server_cache;
use ou_cache::{ServerCache, ValkeyCacheBackend};
use ou_db_pg::password_file::follow_password_file;
use ou_ee::backup_postgres::{suffixed_database_name, PostgresDatabases};
use ou_ee::postgres_tools::{list_archive, restore_archive, PostgresToolEnvironment};
use ou_ee::restore_runner::{clear_cached_permissions, RestoreState};
use ou_testkit::{or_skip, TestPgRole};
use postgres_tools::{database_of, PostgresTools};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Databases beside the live one that a restore made, or set aside: named after it, which a
/// long name's suffix cuts short.
async fn databases_beside(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let live = database_of(pool);
    sqlx::query_scalar(
        "SELECT datname::text FROM pg_database
         WHERE starts_with(datname, $1) AND datname <> $2 ORDER BY 1",
    )
    .bind(live.chars().take(24).collect::<String>())
    .bind(&live)
    .fetch_all(pool)
    .await
}

/// What another database holds once nothing is connected to it: the data of a backup, and what
/// `then` makes there.
async fn data_of_a_backup(
    pool: PgPool,
    projects: &[&str],
    setting: Option<Value>,
    then: &str,
) -> Fallible<String> {
    // Made by this release: with each of its migrations.
    ou_db_pg::run_release_migrations(&pool).await?;
    for project in projects {
        add_project(&pool, project).await?;
    }
    if let Some(config) = setting {
        sqlx::query(
            r#"INSERT INTO "BackupSetting" (_id, version, "destinationType", config, secrets,
                   "retentionInDays", frequency)
               VALUES ($1, 1, 's3-compatible', $2, 'theirs', 7, 'weekly')"#,
        )
        .bind(Uuid::new_v4())
        .bind(config)
        .execute(&pool)
        .await?;
    }
    // As a backup the Node.js server made: without the job queue's tables.
    sqlx::query("DROP TABLE IF EXISTS ou_jobs")
        .execute(&pool)
        .await?;
    if !then.is_empty() {
        sqlx::raw_sql(AssertSqlSafe(then)).execute(&pool).await?;
    }
    let name = database_of(&pool);
    pool.close().await;
    Ok(name)
}

#[tokio::test]
async fn a_restore_puts_the_backups_data_in_place_and_a_backup_is_taken_first() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let admin = add_master_admin(&pool, "admin@acme.test").await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;
    assert_eq!(backup.status, "succeeded", "{backup:?}");
    // The backup's data is another installation's, which backs up somewhere else.
    let theirs = json!({ "bucket": "theirs", "endpoint": "https://minio.other.test" });
    let held = data_of_a_backup(backup_pool, &["Shop", "Blog"], Some(theirs), "").await?;
    acme.tools.every_dump_holds(&held);
    // What changed since the backup, which the restore replaces.
    add_project(&pool, "Made after the backup").await?;
    acme.clickhouse.set_rows(TELEMETRY, "LogItemV3", 999);
    acme.clickhouse.take_statements();
    let signed_in = format!("user-{admin}");
    let kept_for = Duration::from_secs(600);
    let cache = acme.store.cache().ok_or("a cache")?;
    cache.set(&signed_in, "{}".to_string(), kept_for).await?;
    let mut told = cache.subscribe(ACCESS_CHANGES_CHANNEL).await?;

    let id = acme
        .queue(
            "restore",
            true,
            Some(backup.id),
            Some(json!({ "takeBackupFirst": true })),
        )
        .await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "createdByUserId" = $2 WHERE _id = $1"#)
        .bind(id)
        .bind(admin)
        .execute(&pool)
        .await?;
    acme.run_next().await?;

    // OneUptime's own pool reads the restored data now.
    assert_eq!(projects(&pool).await?, vec!["Blog", "Shop"]);
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let steps: Vec<String> = run.steps().into_iter().map(|(key, _)| key).collect();
    assert_eq!(
        steps,
        vec![
            "check-backup",
            "back-up-current-data",
            "restore-postgres",
            "restore-clickhouse",
            "switch-over",
            "upgrade-restored-data",
            "clean-up"
        ]
    );
    assert!(run.steps().iter().all(|(_, status)| status == "succeeded"));
    assert_eq!(
        run.says("restore-postgres"),
        "2 projects, 0 users, 0 monitors, 0 status pages"
    );
    assert_eq!(run.name, backup.name);
    assert_eq!(run.restored_backup_run_id, Some(backup.id));
    // Nobody in the restored data is who started it.
    let creator: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "createdByUserId" FROM "BackupRun" WHERE _id = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(creator, None);

    // The telemetry is the backup's, its views with it, and nothing is left beside it.
    let tables = acme.clickhouse.tables(TELEMETRY);
    assert_eq!(tables.get("LogItemV3"), Some(&Some(100)));
    assert_eq!(tables.get("LogItemV3ByMinute"), Some(&None));
    assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);
    let statements = acme.clickhouse.take_statements();
    let restores: Vec<&String> = statements
        .iter()
        .filter(|statement| statement.starts_with("RESTORE"))
        .collect();
    assert!(
        restores[0].contains(&format!(
            "RESTORE DATABASE `{TELEMETRY}` AS `{TELEMETRY}_restore_check_"
        )) && restores[0].contains("structure_only = 1"),
        "{restores:?}"
    );
    assert!(statements
        .iter()
        .any(|statement| statement.starts_with("DROP VIEW IF EXISTS")));
    // Brought up to this release: the tables the backup had no table for.
    assert!(tables.len() > 50, "{}", tables.len());
    let upgraded = run.says("upgrade-restored-data");
    for said in [
        "PostgreSQL was up to date.",
        "Cleared 1 cached permission.",
        "Kept this installation's own backup settings: its backups go on to ",
        "ClickHouse's tables and views are up to date.",
    ] {
        assert!(upgraded.contains(said), "{upgraded}");
    }
    assert_eq!(cache.get(&signed_in).await?, None);
    // Every server is told to ask again who may do what.
    let told = tokio::time::timeout(Duration::from_secs(5), told.recv()).await?;
    let told: Value = serde_json::from_str(&told.ok_or("nothing told")?)?;
    assert_eq!(told["change"], json!({ "kind": "AllAccessChanged" }));

    let queue: Option<String> = sqlx::query_scalar("SELECT to_regclass('public.ou_jobs')::text")
        .fetch_one(&pool)
        .await?;
    assert_eq!(queue.as_deref(), Some("ou_jobs"));

    // This installation's backup settings stay, not the other one's.
    assert_eq!(
        acme.setting("config").await?,
        destination_at(&acme.storage.endpoint)
    );
    assert_eq!(acme.setting("frequency").await?, json!("daily"));
    assert_eq!(acme.setting("retentionInDays").await?, json!(30));
    // The databases it made are gone, and both backups are listed in the restored data: the
    // one it restored, and the one it took first.
    assert!(databases_beside(&pool).await?.is_empty());
    let safety = run.safety_backup_run_id.ok_or("a backup was taken first")?;
    let safety = acme.run(safety).await?;
    assert_eq!(
        (safety.trigger.as_str(), safety.status.as_str()),
        ("before-restore", "succeeded")
    );
    assert_eq!(acme.run(backup.id).await?.status, "succeeded");
    Ok(())
}

/// A backup and a restore that start after PostgreSQL's password was rotated in its file
/// (#17484): OneUptime's own connections and the tools log in with the new one.
#[tokio::test]
async fn a_backup_and_a_restore_log_in_with_the_password_the_file_holds_by_then() -> TestResult {
    let role = or_skip!(TestPgRole::create("the-first-password").await?);
    let (db, _) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("password");
    std::fs::write(&file, "the-first-password")?;
    let options: PgConnectOptions = db.url().parse()?;
    let options = options.username(role.name()).password("the-first-password");
    let pool = PgPoolOptions::new().connect_with(options).await?;
    let acme = Installation::new_with(
        &pool,
        &[("DATABASE_PASSWORD_FILE", &file.to_string_lossy())],
    )
    .await?;
    follow_password_file(acme.env(), vec![pool.clone()], |_| ());
    acme.set_up_backups(false).await?;

    role.rotate("the-second-password").await?;
    std::fs::write(&file, "the-second-password")?;
    let logged_in = async {
        while projects(&pool).await.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), logged_in).await?;

    let backup = acme.back_up(false).await?;
    assert_eq!(backup.status, "succeeded", "{backup:?}");
    let held = data_of_a_backup(backup_pool, &["Shop"], None, "").await?;
    acme.tools.every_dump_holds(&held);
    let id = acme
        .queue("restore", false, Some(backup.id), Some(json!({})))
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(projects(&pool).await?, vec!["Shop"]);
    // pg_dump's, then pg_restore's.
    assert_eq!(
        acme.tools.passwords()?,
        "the-second-password\nthe-second-password\n"
    );
    drop_kept(&pool).await
}

/// A server backs up, and restores, a database larger than the room on its disk (#18506): the dump
/// goes from pg_dump to the storage, and from there to pg_restore, and is never a file here.
#[tokio::test]
async fn a_dump_is_never_a_file_on_this_server() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(false).await?;
    let held = data_of_a_backup(backup_pool, &["Shop"], None, "").await?;
    acme.tools.every_dump_holds(&held);
    for (kind, restored) in [("drill", None), ("restore", Some(backup.id))] {
        let id = acme.queue(kind, false, restored, None).await?;
        acme.run_next().await?;
        let run = acme.run(id).await?;
        assert_eq!(run.status, "succeeded", "{run:?}");
    }
    // pg_dump's; and pg_restore's for the check of the backup, the drill and the restore.
    let archives = acme.tools.archives()?;
    assert_eq!(archives.lines().count(), 4, "{archives}");
    assert!(
        archives.lines().all(|archive| archive.starts_with("pipe:")),
        "{archives}"
    );
    drop_kept(&pool).await
}

#[tokio::test]
async fn postgresql_alone_is_restored_and_the_data_it_replaced_is_kept_without_a_backup_of_it(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(false).await?;
    // The backup was made here: its settings name this destination, with the key it had then.
    let mut then = destination_at(&acme.storage.endpoint);
    then["accessKeyId"] = json!("AKIATHEN");
    then["authentication"] = json!("sas");
    // Made before the last migrations this release has: the restore applies the one it lacks.
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        Some(then),
        "DELETE FROM migrations WHERE name = 'AddPostmortemMentionedByUserIds1809352000000'",
    )
    .await?;
    acme.tools.every_dump_holds(&held);

    let id = acme
        .queue("restore", false, Some(backup.id), Some(json!({})))
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(projects(&pool).await?, vec!["Old shop"]);
    assert_eq!(
        run.says("back-up-current-data"),
        "Skipped by the master admin who started the restore."
    );
    assert_eq!(
        run.says("restore-clickhouse"),
        "ClickHouse is not restored."
    );
    // The schedule it had then, with the credentials of now.
    assert_eq!(acme.setting("frequency").await?, json!("weekly"));
    assert_eq!(
        acme.setting("config").await?,
        destination_at(&acme.storage.endpoint)
    );
    assert_ne!(acme.setting("secrets").await?, json!("theirs"));
    assert!(
        run.says("upgrade-restored-data")
            .starts_with("Applied 1 schema migration to PostgreSQL."),
        "{run:?}"
    );
    assert!(
        run.says("upgrade-restored-data")
            .contains("Kept the backup settings restored with the backup, with this installation's credentials, which just read the backup"),
        "{run:?}"
    );
    // Nothing of what it replaced was backed up: it stays, and the run says where.
    let kept = databases_beside(&pool).await?;
    assert_eq!(kept.len(), 1);
    assert!(kept[0].contains("_before_restore_"), "{kept:?}");
    assert!(
        run.says("clean-up")
            .starts_with("Kept the data from before the restore, as no backup of it was taken: "),
        "{run:?}"
    );
    let state = run.runner_state.ok_or("a state")?;
    assert_eq!(state["keptDatabases"], json!(kept));
    assert_eq!(state["postgresSwitched"], json!(true));
    // With a backup taken first, what it replaced goes once that backup is made.
    let id = acme
        .queue(
            "restore",
            false,
            Some(backup.id),
            Some(json!({ "takeBackupFirst": true })),
        )
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(databases_beside(&pool).await?, kept);
    sqlx::raw_sql(AssertSqlSafe(format!("DROP DATABASE \"{}\"", kept[0])))
        .execute(&pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn clickhouse_alone_is_restored_and_postgresql_is_left_as_it_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;
    acme.clickhouse.set_rows(TELEMETRY, "LogItemV3", 999);
    let id = acme.queue("restore", true, Some(backup.id), None).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "includesPostgres" = false WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    // A worker that boots meanwhile makes the telemetry database again, empty: it goes.
    acme.clickhouse.make_again_after_rename(TELEMETRY, &[]);
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(run.says("restore-postgres"), "PostgreSQL is not restored.");
    assert_eq!(
        run.says("switch-over"),
        "Only ClickHouse was restored: nothing to switch."
    );
    assert_eq!(projects(&pool).await?, vec!["Shop"]);
    assert_eq!(
        acme.clickhouse.tables(TELEMETRY).get("LogItemV3"),
        Some(&Some(100))
    );
    // What it replaced stays, with no views to write into it twice.
    let aside = acme.clickhouse.databases().pop().ok_or("a database")?;
    assert!(aside.starts_with("oneuptime_before_restore_"), "{aside}");
    assert_eq!(
        acme.clickhouse.tables(&aside).get("LogItemV3"),
        Some(&Some(999))
    );
    assert!(!acme
        .clickhouse
        .tables(&aside)
        .contains_key("LogItemV3ByMinute"));
    // With a backup taken first, what it replaced goes once that backup is made.
    let id = acme
        .queue(
            "restore",
            true,
            Some(backup.id),
            Some(json!({ "takeBackupFirst": true })),
        )
        .await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "includesPostgres" = false WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    // A view that ClickHouse refuses does not hold the restore up, which says which one, and why.
    let refused = "Code: 47. DB::Exception: Missing columns: 'spanKind'. (UNKNOWN_IDENTIFIER)";
    acme.clickhouse.fail("CREATE MATERIALIZED VIEW", 1, refused);
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    let (_, undone) = said
        .split_once("ClickHouse's tables and views are up to date, except for this: ")
        .ok_or_else(|| said.clone())?;
    assert!(undone.starts_with("creating the view "), "{said}");
    assert!(undone.contains(&format!(" failed: {refused}.")), "{said}");
    assert_eq!(
        acme.clickhouse.databases(),
        vec![TELEMETRY.to_string(), aside]
    );
    Ok(())
}

#[tokio::test]
async fn a_restore_that_fails_puts_back_what_it_changed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;
    let folder = format!("oneuptime/{}/", backup.name.clone().unwrap_or_default());
    let restore = || async {
        let id = acme.queue("restore", true, Some(backup.id), None).await?;
        acme.run_next().await?;
        let run = acme.run(id).await?;
        assert_eq!(run.status, "failed", "{run:?}");
        // Nothing OneUptime uses changed, whatever stopped it.
        assert_eq!(projects(&pool).await?, vec!["Shop"]);
        assert!(databases_beside(&pool).await?.is_empty());
        assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);
        assert_eq!(
            acme.clickhouse.tables(TELEMETRY).get("LogItemV3"),
            Some(&Some(100))
        );
        Ok::<_, Box<dyn std::error::Error>>(run)
    };

    // The dump changed at the destination since it was written, and restores all the same: the
    // database it was restored into goes, as the checksum of what was read is not the dump's.
    let dump = acme
        .storage
        .read(&format!("{folder}postgres.dump"))
        .ok_or("a dump")?;
    let mut changed = dump.clone();
    changed[5..].fill(b'x');
    acme.storage
        .write(&format!("{folder}postgres.dump"), changed);
    let run = restore().await?;
    assert_eq!(
        run.error(),
        "The PostgreSQL dump at the destination does not match the checksum it was written with: it changed, or was damaged, after the backup."
    );
    assert_eq!(acme.tools.restored_into().len(), 1);
    let told = acme.mailbox.take();
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0].subject,
        "A restore of your OneUptime instance failed"
    );
    assert_eq!(
        told[0].vars["detail1Text"],
        json!("A restore started from the Admin Dashboard")
    );
    // It is none any more: pg_restore says so.
    acme.storage
        .write(&format!("{folder}postgres.dump"), vec![b'x'; dump.len()]);
    let run = restore().await?;
    assert_eq!(
        run.error(),
        "pg_restore: error: input file does not appear to be a valid archive."
    );
    acme.storage.write(&format!("{folder}postgres.dump"), dump);

    // pg_restore fails, the telemetry does not restore, and something makes the telemetry
    // database again while it does.
    acme.tools.every_dump_holds("no such database");
    let run = restore().await?;
    assert!(run.error().contains("does not exist"), "{}", run.error());
    acme.tools.every_dump_holds("template0");
    acme.clickhouse
        .fail("RENAME DATABASE `oneuptime`", 1, "Code: 1. No");
    restore().await?;
    acme.clickhouse
        .script(vec![vec![status("RESTORED", "", 1, 1)]]);
    acme.clickhouse.script(vec![vec![status(
        "RESTORE_FAILED",
        "Code: 2. Broken",
        0,
        0,
    )]]);
    let run = restore().await?;
    assert!(
        run.error()
            .ends_with("ClickHouse's data from before the restore was put back."),
        "{}",
        run.error()
    );
    // ClickHouse will not start reading the backup: what it said, and what to change.
    acme.clickhouse
        .fail("RESTORE", 1, "Code: 597. DB::Exception: BACKUP_NOT_FOUND");
    let run = restore().await?;
    assert!(
        run.error()
            .contains("ClickHouse found no backup at this place in the storage."),
        "{}",
        run.error()
    );
    // A worker that boots meanwhile makes the telemetry database again, with a table in it.
    acme.clickhouse
        .make_again_after_rename(TELEMETRY, &[("LogItemV3", Some(1))]);
    let run = restore().await?;
    assert!(
        run.error().starts_with(
            "ClickHouse's oneuptime database was created again while the restore ran."
        ),
        "{}",
        run.error()
    );

    // What was set aside cannot be put back: the run says so, for whoever checks by hand.
    acme.clickhouse
        .script(vec![vec![status("RESTORED", "", 1, 1)]]);
    acme.clickhouse.script(vec![vec![status(
        "RESTORE_FAILED",
        "Code: 2. Broken",
        0,
        0,
    )]]);
    acme.clickhouse.fail(
        "RENAME DATABASE `oneuptime_before_restore_",
        1,
        "Code: 1. No",
    );
    let id = acme.queue("restore", true, Some(backup.id), None).await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "failed");
    assert!(
        run.error().contains(" Putting the data back failed too: ")
            && run.error().ends_with(" Check the databases by hand."),
        "{}",
        run.error()
    );
    drop_kept(&pool).await
}

/// Drops the databases a restore kept beside the live one.
async fn drop_kept(pool: &PgPool) -> TestResult {
    for database in databases_beside(pool).await? {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP DATABASE \"{database}\" WITH (FORCE)"
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Restores PostgreSQL from the backup whose data is `held`, nothing backed up first: the run.
async fn restore_postgres(acme: &Installation, backup: Uuid, held: &str) -> Fallible<Run> {
    acme.tools.every_dump_holds(held);
    let id = acme
        .queue("restore", false, Some(backup), Some(json!({})))
        .await?;
    acme.run_next().await?;
    Ok(acme.run(id).await?)
}

/// What a backup's PostgreSQL says of `backup` itself, as its data was read while it ran, with
/// this installation's credentials in the backup settings.
async fn rows_read_while_it_ran(acme: &Installation, backup: &Run) -> Fallible<String> {
    let secrets = acme.setting("secrets").await?;
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    Ok(format!(
        r#"UPDATE "BackupSetting" SET secrets = '{}';
           INSERT INTO "BackupRun" (_id, version, kind, trigger, status, name, location,
               "destinationType", "destinationFingerprint", "includesPostgres", "startedAt",
               "heartbeatAt", steps)
           VALUES ('{}', 1, 'backup', 'manual', 'running', '{}', '{}', 's3-compatible', '{}', true,
               NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 hour',
               '[{{"key": "back-up-postgres", "status": "running"}}]');"#,
        secrets.as_str().unwrap_or_default(),
        backup.id,
        text(&backup.name),
        text(&backup.location),
        text(&backup.destination_fingerprint),
    ))
}

/// The restored data was read while its own backup ran, and says so. When the restore stops
/// after the switch, that is no backup to clean up after (#18505).
#[tokio::test]
async fn a_restore_that_stops_after_the_switch_keeps_the_backup_it_restored() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    let files = acme.storage.keys();
    // Something of the backup's stands where this release's job queue goes: the restore ends
    // right after the switch, before it reads the list of backups.
    let then = format!(
        "{} CREATE VIEW ou_jobs AS SELECT 1 AS id;",
        rows_read_while_it_ran(&acme, &backup).await?
    );
    let here = destination_at(&acme.storage.endpoint);
    let held = data_of_a_backup(backup_pool, &["Old shop"], Some(here), &then).await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "failed", "{run:?}");
    assert_eq!(projects(&pool).await?, vec!["Old shop"]);
    // The restored data knows that its backup is finished by now.
    let listed = acme.run(backup.id).await?;
    assert_eq!(listed.status, "succeeded", "{listed:?}");
    assert_eq!(listed.manifest, backup.manifest);
    assert_eq!((listed.error, listed.steps), (None, None));

    // The server stopped at the switch, before it could write that, and starts again.
    sqlx::query(
        r#"UPDATE "BackupRun" SET status = 'running', manifest = NULL,
               "startedAt" = NOW() - INTERVAL '1 hour', "heartbeatAt" = NOW() - INTERVAL '1 hour'
           WHERE _id = $1"#,
    )
    .bind(backup.id)
    .execute(&pool)
    .await?;
    acme.tick().await?;
    let listed = acme.run(backup.id).await?;
    assert_eq!(listed.status, "succeeded", "{listed:?}");
    assert_eq!(listed.manifest, backup.manifest);
    assert_eq!(acme.storage.keys(), files);
    drop_kept(&pool).await
}

/// The backup taken before a restore is the way back. A restore that stops after the switch lists
/// it too, though the restored data is older than that backup.
#[tokio::test]
async fn a_restore_that_stops_after_the_switch_lists_the_backup_taken_before_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    // The restore ends right after the switch, as above.
    let then = format!(
        "{} CREATE VIEW ou_jobs AS SELECT 1 AS id;",
        rows_read_while_it_ran(&acme, &backup).await?
    );
    let here = destination_at(&acme.storage.endpoint);
    let held = data_of_a_backup(backup_pool, &["Old shop"], Some(here), &then).await?;
    acme.tools.every_dump_holds(&held);
    let first = json!({ "takeBackupFirst": true });
    let id = acme
        .queue("restore", false, Some(backup.id), Some(first))
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "failed", "{run:?}");
    assert_eq!(projects(&pool).await?, vec!["Old shop"]);
    let taken_first = run.safety_backup_run_id.ok_or("a backup was taken first")?;
    let listed = acme.run(taken_first).await?;
    assert_eq!(
        (listed.trigger.as_str(), listed.status.as_str()),
        ("before-restore", "succeeded")
    );

    // The server stopped before it could list it, and starts again. When the storage does not
    // answer then, the backup stays out of the list, and the log says how to find it.
    let is_after = "OneUptime stopped after the restored PostgreSQL was switched in; ";
    for is_answered in [false, true] {
        sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
            .bind(taken_first)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"UPDATE "BackupRun" SET status = 'running', "heartbeatAt" = NOW() - INTERVAL '1 hour'
               WHERE _id = $1"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        if !is_answered {
            acme.storage.refuse("GET ?", 1, 403, "AccessDenied");
        }
        let (logged, guard) = Logged::start();
        acme.tick().await?;
        drop(guard);
        let unlisted = logged.with("could not be refreshed after a restore that stopped: ");
        assert_eq!(unlisted.len(), usize::from(!is_answered), "{unlisted:?}");
        assert!(unlisted
            .iter()
            .all(|line| line.ends_with(" Use Find backups.")));
        let run = acme.run(id).await?;
        assert!(run.error().starts_with(is_after), "{}", run.error());
        let listed = acme.run(taken_first).await;
        let is_listed = listed.is_ok_and(|backup| backup.status == "succeeded");
        assert_eq!(is_listed, is_answered);
    }
    drop_kept(&pool).await
}

/// The backup taken before a restore holds that restore's row, which was running then. Once it
/// is restored itself, that row is neither a failure nor one to clean up after.
#[tokio::test]
async fn going_back_to_the_backup_before_a_restore_is_no_failure_of_that_restore() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    let backup = acme.back_up(false).await?;
    let (running, queued) = (Uuid::new_v4(), Uuid::new_v4());
    let then = format!(
        r#"{} INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "startedAt",
                  "heartbeatAt", "runnerState", steps)
              VALUES ('{running}', 1, 'restore', 'manual', 'running', NOW() - INTERVAL '1 hour',
                  NOW() - INTERVAL '1 hour', '{{"takeBackupFirst": true}}',
                  '[{{"key": "back-up-current-data", "status": "running"}}]'),
                  ('{queued}', 1, 'restore', 'manual', 'queued', NULL, NULL, NULL, NULL);
              INSERT INTO "User" (_id, version, email, "isMasterAdmin", slug, "isEmailVerified")
              VALUES (gen_random_uuid(), 1, 'admin@acme.test', true, 'admin', true);"#,
        rows_read_while_it_ran(&acme, &backup).await?
    );
    let here = destination_at(&acme.storage.endpoint);
    let held = data_of_a_backup(backup_pool, &["Old shop"], Some(here), &then).await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    for id in [running, queued] {
        let ended = acme.run(id).await?;
        assert_eq!(ended.status, "cancelled", "{ended:?}");
        assert_eq!(
            ended.error(),
            "The data was restored from a backup that was made before this ended, so how it ended is not known here."
        );
        assert!(ended.finished_at.is_some() && ended.steps.is_none());
    }
    assert_eq!(acme.run(backup.id).await?.status, "succeeded");
    // Nothing starts or is cleaned up after, and nobody is told of a failure.
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    assert!(acme.mailbox.take().is_empty());
    drop_kept(&pool).await
}

/// A storage that does not answer when the list of backups is read, at the end of a restore,
/// leaves the restored backup where it is, and in the list (#18505).
#[tokio::test]
async fn a_restored_backup_is_kept_when_the_list_of_backups_cannot_be_read() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    let files = acme.storage.keys();
    let then = rows_read_while_it_ran(&acme, &backup).await?;
    let here = destination_at(&acme.storage.endpoint);
    let held = data_of_a_backup(backup_pool, &["Old shop"], Some(here), &then).await?;
    acme.storage.refuse("GET ?", 1, 403, "AccessDenied");
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    assert!(
        said.contains("The list of backups could not be refreshed: "),
        "{said}"
    );
    acme.tick().await?;
    assert_eq!(acme.run(backup.id).await?.status, "succeeded");
    assert_eq!(acme.storage.keys(), files);
    drop_kept(&pool).await
}

/// Restored data that takes no row of its backup, nor the end of a restore that it says is
/// running, holds no restore up: it is said in the log.
#[tokio::test]
async fn a_restore_goes_on_when_the_restored_data_takes_no_row_of_its_backup() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        None,
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "heartbeatAt")
               VALUES (gen_random_uuid(), 1, 'restore', 'manual', 'running', NOW());
           CREATE FUNCTION refuse_backups() RETURNS trigger LANGUAGE plpgsql
               AS $$ BEGIN RAISE EXCEPTION 'these backups are read-only'; END $$;
           CREATE TRIGGER refuse_backups BEFORE INSERT OR UPDATE ON "BackupRun"
               FOR EACH ROW WHEN (NEW.kind = 'backup' OR NEW.status = 'cancelled')
               EXECUTE FUNCTION refuse_backups();"#,
    )
    .await?;
    let (logged, _guard) = Logged::start();
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(projects(&pool).await?, vec!["Old shop"]);
    for untold in [
        "the restored data could not be told that its backup is finished",
        "the restored data could not be told that the restore it says is running has ended",
    ] {
        assert_eq!(logged.with(untold).len(), 1, "{untold}");
    }
    drop_kept(&pool).await
}

/// What the servers keep for a while holds no restore up: the data is in its place where they
/// cannot be told to ask again who may do what, and where nothing is kept.
#[tokio::test]
async fn a_restore_goes_on_when_the_servers_cannot_be_told_of_it() -> TestResult {
    // A Valkey that holds no permissions, and takes no message for the servers.
    let url = fake_valkey::start_with(
        2,
        fake_valkey::Info::Answered,
        fake_valkey::Later::Silent,
        &[("SCAN", "*2\r\n$1\r\n0\r\n*0\r\n")],
    )
    .await?;
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let caches: [Option<Arc<dyn ServerCache>>; 2] = [Some(Arc::new(valkey)), None];
    for cache in caches {
        let has_one = cache.is_some();
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_backup_db, backup_pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let acme = Installation::new_on(&pool, cache, &[]).await?;
        acme.set_up_backups(false).await?;
        let backup = acme.back_up(false).await?;
        let held = data_of_a_backup(backup_pool, &["Old shop"], None, "").await?;
        let (logged, _guard) = Logged::start();
        let run = restore_postgres(&acme, backup.id, &held).await?;
        assert_eq!(run.status, "succeeded", "{run:?}");
        assert_eq!(projects(&pool).await?, vec!["Old shop"]);
        let said = run.says("upgrade-restored-data");
        let cleared = said.contains("Cleared 0 cached permissions.");
        assert_eq!(cleared, has_one, "{said}");
        let untold = logged.with("The servers could not be told of the restored data;");
        assert_eq!(untold.len(), usize::from(has_one), "{untold:?}");
        drop_kept(&pool).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_restore_whose_data_cannot_be_brought_up_to_this_release_turns_off_backups_elsewhere(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    // Something of the backup's stands where this release's job queue goes; its settings back
    // up to another installation's destination.
    let theirs = json!({ "bucket": "theirs", "endpoint": "https://minio.other.test" });
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        Some(theirs),
        "CREATE VIEW ou_jobs AS SELECT 1 AS id",
    )
    .await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "failed", "{run:?}");
    // Switched in: what is live is the backup's data, which never backs up into the other
    // installation's storage.
    assert_eq!(projects(&pool).await?, vec!["Old shop"]);
    assert!(
        run.error().contains(
            "Scheduled backups are off: the restored backup settings back up to minio.other.test/theirs/"
        ),
        "{}",
        run.error()
    );
    assert_eq!(acme.setting("isEnabled").await?, json!(false));
    drop_kept(&pool).await
}

#[tokio::test]
async fn backup_settings_the_restored_data_has_no_table_for_are_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        None,
        r#"DROP TABLE "BackupSetting" CASCADE"#,
    )
    .await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    assert!(
        said.contains("Could not keep this installation's own backup settings: ")
            && said.contains("The restored backup settings could not be read ("),
        "{said}"
    );
    drop_kept(&pool).await
}

#[tokio::test]
async fn restored_backup_settings_that_cannot_be_written_are_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    let theirs = json!({ "bucket": "theirs", "endpoint": "https://minio.other.test" });
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        Some(theirs),
        r#"CREATE FUNCTION refuse_settings() RETURNS trigger LANGUAGE plpgsql
               AS $$ BEGIN RAISE EXCEPTION 'these settings are read-only'; END $$;
           CREATE TRIGGER refuse_settings BEFORE INSERT OR UPDATE ON "BackupSetting"
               FOR EACH ROW EXECUTE FUNCTION refuse_settings();"#,
    )
    .await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    assert!(
        said.contains("Could not keep this installation's own backup settings: ")
            && said.contains("and scheduled backups could not be turned off ("),
        "{said}"
    );
    drop_kept(&pool).await
}

#[tokio::test]
async fn backup_settings_the_restored_data_takes_none_of_are_to_be_set_up_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let backup = acme.back_up(false).await?;
    // The backup holds no settings, and its data takes none.
    let held = data_of_a_backup(
        backup_pool,
        &["Old shop"],
        None,
        r#"CREATE FUNCTION refuse_settings() RETURNS trigger LANGUAGE plpgsql
               AS $$ BEGIN RAISE EXCEPTION 'these settings are read-only'; END $$;
           CREATE TRIGGER refuse_settings BEFORE INSERT OR UPDATE ON "BackupSetting"
               FOR EACH ROW EXECUTE FUNCTION refuse_settings();"#,
    )
    .await?;
    let run = restore_postgres(&acme, backup.id, &held).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    assert!(
        said.contains("Could not keep this installation's own backup settings: ")
            && said.contains("Set them up again in Settings > Backups."),
        "{said}"
    );
    drop_kept(&pool).await
}

#[tokio::test]
async fn settings_changed_while_a_restore_runs_keep_the_backups_own_credentials() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let backup = acme.back_up(true).await?;
    // The backup was made here: its settings name this destination.
    let here = destination_at(&acme.storage.endpoint);
    let held = data_of_a_backup(backup_pool, &["Old shop"], Some(here.clone()), "").await?;
    acme.tools.every_dump_holds(&held);
    // ClickHouse restores for a while; the list of backups cannot be read after.
    acme.clickhouse
        .script(vec![vec![status("RESTORED", "", 1, 1)]]);
    let mut restoring = vec![vec![status("RESTORING", "", 0, 0)]; 25];
    restoring.push(vec![status("RESTORED", "", 1, 1)]);
    acme.clickhouse.script(restoring);
    acme.storage.refuse("GET ?", 1, 403, "AccessDenied");
    let id = acme
        .queue("restore", true, Some(backup.id), Some(json!({})))
        .await?;
    acme.tick().await?;
    // A master admin points the backups at another bucket meanwhile.
    let mut is_restoring = false;
    for _ in 0..200 {
        is_restoring = acme
            .run(id)
            .await?
            .steps()
            .contains(&("restore-clickhouse".to_string(), "running".to_string()));
        if is_restoring {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_restoring, "ClickHouse was restored");
    let mut elsewhere = here.clone();
    elsewhere["bucket"] = json!("another-bucket");
    sqlx::query(r#"UPDATE "BackupSetting" SET config = $1"#)
        .bind(elsewhere)
        .execute(&pool)
        .await?;
    acme.scheduler.wait_for_current_run().await;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("upgrade-restored-data");
    assert!(
        said.contains("with the credentials it was made with: it was made at this installation's destination, ")
            && said.contains("which this installation's own settings no longer named at the switch-over.")
            && said.contains("The list of backups could not be refreshed: "),
        "{said}"
    );
    assert_eq!(acme.setting("config").await?, here);
    drop_kept(&pool).await
}

#[tokio::test]
async fn a_restore_is_refused_for_what_the_preview_found() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let held = data_of_a_backup(backup_pool, &["Old shop"], None, "").await?;
    acme.tools.every_dump_holds(&held);
    let restore = |of: Option<Uuid>, state: Value| {
        let acme = &acme;
        async move {
            let id = acme.queue("restore", true, of, Some(state)).await?;
            acme.run_next().await?;
            Ok::<_, Box<dyn std::error::Error>>(acme.run(id).await?)
        }
    };
    let run = restore(None, json!({})).await?;
    assert_eq!(run.error(), "The backup to restore no longer exists.");

    // Made with another ENCRYPTION_SECRET: only once the master admin has said so (#12874).
    let backup = acme.back_up(true).await?;
    let key = format!(
        "oneuptime/{}/manifest.json",
        backup.name.clone().unwrap_or_default()
    );
    let mut manifest: Value =
        serde_json::from_slice(&acme.storage.read(&key).ok_or("a manifest")?)?;
    manifest["encryptionCheck"] = json!(ou_crypto::encrypt(
        "oneuptime-backup-encryption-check",
        "another secret"
    ));
    manifest["oneuptimeVersion"] = json!("1.0.0");
    acme.storage.write(&key, serde_json::to_vec(&manifest)?);
    let run = restore(Some(backup.id), json!({})).await?;
    assert!(
        run.error()
            .starts_with("This backup was made with another ENCRYPTION_SECRET.")
            && run.error().ends_with(
                "The restore was not acknowledged for it: start it again from the Backups page."
            ),
        "{}",
        run.error()
    );
    let run = restore(
        Some(backup.id),
        json!({ "acknowledgedWarnings": ["encryption-secret-differs"], "takeBackupFirst": true }),
    )
    .await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert!(
        run.says("check-backup")
            .contains("OneUptime 1.0.0 made this backup. The restore brings its data up to "),
        "{run:?}"
    );

    // Its files are gone.
    acme.storage.remove(&key);
    let run = restore(Some(backup.id), json!({})).await?;
    assert!(run.error().starts_with("The backup's manifest is not at "));
    // With no settings left, it cannot even be read.
    sqlx::query(r#"DELETE FROM "BackupSetting""#)
        .execute(&pool)
        .await?;
    let run = restore(Some(backup.id), json!({})).await?;
    assert_eq!(
        run.error(),
        "Backups are not set up: set the destination the backup is at in Settings > Backups."
    );
    Ok(())
}

#[tokio::test]
async fn a_restore_stops_when_the_backup_before_it_fails_or_a_master_admin_cancels() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(false).await?;
    let first = json!({ "takeBackupFirst": true });
    let queue = || acme.queue("restore", false, Some(backup.id), Some(first.clone()));

    acme.storage.refuse("PUT ", 1, 403, "AccessDenied");
    let id = queue().await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert!(
        run.error()
            .starts_with("The backup of the current data failed, so nothing was restored: "),
        "{}",
        run.error()
    );

    // Cancelled while the backup before it is made, and while the dump is restored.
    for (tool, script) in [
        ("pg_dump", "[ \"$1\" = \"--version\" ] && echo \"pg_dump (PostgreSQL) 18.1\" && exit 0\nexec sleep 60\n"),
        ("pg_restore", "[ \"$1\" = \"--version\" ] && echo \"pg_restore (PostgreSQL) 18.1\" && exit 0\n[ \"$1\" = \"--list\" ] && echo \"1; TABLE\" && exit 0\nexec sleep 60\n"),
    ] {
        acme.tools.write(tool, script)?;
        let id = if tool == "pg_dump" {
            queue().await?
        } else {
            acme.tools.write("pg_dump", "[ \"$1\" = \"--version\" ] && echo \"pg_dump (PostgreSQL) 18.1\" && exit 0\nprintf PGDMP\n")?;
            acme.queue("restore", false, Some(backup.id), None).await?
        };
        acme.tick().await?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sqlx::query(r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW() WHERE _id = $1"#)
            .bind(id)
            .execute(&pool)
            .await?;
        acme.scheduler.wait_for_current_run().await;
        let run = acme.run(id).await?;
        assert_eq!(run.status, "cancelled", "{run:?}");
        assert_eq!(run.error(), "The restore was cancelled. Nothing was changed.");
        assert!(databases_beside(&pool).await?.is_empty());
        assert_eq!(projects(&pool).await?, vec!["Shop"]);
    }
    assert!(acme.mailbox.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_restore_whose_worker_stopped_is_undone_by_the_next_tick() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let live = database_of(&pool);
    let stopped = |state: RestoreState, fingerprint: Option<String>| {
        let (acme, pool) = (&acme, &pool);
        async move {
            let id = acme
                .queue("restore", true, None, Some(json!(state)))
                .await?;
            sqlx::query(
                r#"UPDATE "BackupRun" SET status = 'running', "startedAt" = $2, "heartbeatAt" = $2,
                       "destinationFingerprint" = $3 WHERE _id = $1"#,
            )
            .bind(id)
            .bind(Utc::now() - ChronoDuration::minutes(5))
            .bind(fingerprint)
            .execute(pool)
            .await?;
            acme.tick().await?;
            Ok::<_, Box<dyn std::error::Error>>(acme.run(id).await?)
        }
    };
    // PostgreSQL restored beside the live one, and the telemetry set aside: both go back.
    let beside = format!("{live}_restore_0a1b2c3d");
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE \"{beside}\"")))
        .execute(&pool)
        .await?;
    let aside = "oneuptime_before_restore_0a1b2c3d";
    acme.clickhouse.set_rows(aside, "LogItemV3", 999);
    let run = stopped(
        RestoreState {
            postgres_restore_database: Some(beside),
            clickhouse_set_aside_database: Some(aside.to_string()),
            ..RestoreState::default()
        },
        None,
    )
    .await?;
    assert_eq!(run.status, "failed");
    assert_eq!(
        run.error(),
        "OneUptime stopped while the restore ran (it may have been restarted). Nothing was changed. ClickHouse's data from before the restore was put back."
    );
    assert!(databases_beside(&pool).await?.is_empty());
    assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);
    assert_eq!(
        acme.clickhouse.tables(TELEMETRY).get("LogItemV3"),
        Some(&Some(999))
    );
    // Set aside, says its state, but not any more: there is nothing to put back.
    let run = stopped(
        RestoreState {
            clickhouse_set_aside_database: Some(aside.to_string()),
            ..RestoreState::default()
        },
        None,
    )
    .await?;
    assert!(run.error().ends_with("Nothing was changed."));
    // It cannot be undone now: the row says what is left to do by hand.
    acme.clickhouse
        .fail("SELECT count()", 1, "Code: 210. Connection refused");
    let run = stopped(
        RestoreState {
            clickhouse_set_aside_database: Some(aside.to_string()),
            ..RestoreState::default()
        },
        None,
    )
    .await?;
    assert!(
        run.error()
            .starts_with("OneUptime stopped while this ran, and cleaning up after it failed: "),
        "{}",
        run.error()
    );

    // After the switch, what is live is the backup's data. Its backup settings back up to the
    // other installation's destination: they are turned off.
    let switched = RestoreState {
        postgres_switched: true,
        ..RestoreState::default()
    };
    let here = acme.back_up(true).await?.destination_fingerprint;
    let run = stopped(switched.clone(), here.clone()).await?;
    let restarted = "OneUptime stopped after the restored PostgreSQL was switched in; the rest of the restore did not run. Restart OneUptime so it brings the restored data up to this version.";
    assert_eq!(run.error(), restarted);
    assert_eq!(acme.setting("isEnabled").await?, json!(true));
    let run = stopped(switched.clone(), Some("another".to_string())).await?;
    assert!(
        run.error().starts_with(restarted)
            && run.error().contains(
                "Scheduled backups are off: the restored backup settings back up to 127.0.0.1:"
            ),
        "{}",
        run.error()
    );
    assert_eq!(acme.setting("isEnabled").await?, json!(false));
    let settled = RestoreState {
        backup_settings_settled: true,
        ..switched
    };
    let run = stopped(settled, Some("another".to_string())).await?;
    assert_eq!(run.error(), restarted);
    Ok(())
}

/// Wherever the server keeps them: in Valkey, or in its own memory where there is none (#17587).
/// The marks they count under go with them, and are not counted.
#[tokio::test]
async fn the_cached_permissions_go_and_everything_else_in_the_cache_stays() -> TestResult {
    let kept_for = Duration::from_secs(60);
    let namespace = format!("ou-test-restore-{}:", Uuid::new_v4());
    for cache in each_server_cache().await? {
        let user = Uuid::new_v4();
        let cached = [
            format!("{namespace}user-{user}"),
            format!("{namespace}project-permissions-{user}:{}", Uuid::new_v4()),
        ];
        let marks = [("user", user), ("project", Uuid::new_v4())]
            .map(|(of, id)| format!("{namespace}{PERMISSION_MARK_KEYS_START}{of}-{id}"));
        let kept = [
            format!("{namespace}user-{user}-sessions"),
            format!("{namespace}user-not-an-id"),
            format!("{namespace}queue"),
        ];
        for key in cached.iter().chain(&marks).chain(&kept) {
            cache.set(key, "{}".to_string(), kept_for).await?;
        }
        assert_eq!(
            clear_cached_permissions(cache.as_ref(), &namespace).await,
            Ok("Cleared 2 cached permissions.".to_string())
        );
        let gone = [&cached[..], &marks[..]].map(|keys| (keys, None));
        for (keys, value) in gone.into_iter().chain([(&kept[..], Some("{}"))]) {
            for key in keys {
                assert_eq!(cache.get(key).await?.as_deref(), value, "{key}");
            }
        }
        cache.set(&cached[0], "{}".to_string(), kept_for).await?;
        assert_eq!(
            clear_cached_permissions(cache.as_ref(), &namespace).await,
            Ok("Cleared 1 cached permission.".to_string())
        );
        for key in &kept {
            cache.delete(key).await?;
        }
    }
    // A Valkey that refuses the scan: the restore says so.
    let url =
        fake_valkey::start(2, fake_valkey::Info::Answered, fake_valkey::Later::Silent).await?;
    let refusing = ValkeyCacheBackend::connect(&url).await?;
    assert!(clear_cached_permissions(&refusing, &namespace)
        .await
        .is_err());
    Ok(())
}

async fn exists(pool: &PgPool, database: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
        .bind(database)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn databases_are_made_from_the_next_maintenance_database_when_the_first_is_not_there(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let databases = PostgresDatabases::of(&pool)
        .with_maintenance_databases(["oneuptime_no_such_maintenance_database", "postgres"]);
    let made = suffixed_database_name(databases.live(), "_made");
    databases.create(&made, "UTF8").await?;
    assert!(exists(&pool, &made).await?);
    databases.drop(&made).await?;
    assert!(!exists(&pool, &made).await?);
    Ok(())
}

#[tokio::test]
async fn a_switch_that_fails_half_way_keeps_the_live_database_as_it_was() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_project(&pool, "Shop").await?;
    let databases = PostgresDatabases::of(&pool);
    let live = databases.live().to_string();
    let aside = suffixed_database_name(&live, "_aside");
    let kept = |said: Result<(), String>| {
        let said = said.err().unwrap_or_default();
        assert!(
            said.starts_with("Could not switch to the restored database: ")
                && said.ends_with(". The current database was kept."),
            "{said}"
        );
    };

    // The restored database is gone once the live one is renamed aside: it gets its name back.
    kept(
        databases
            .switch_over(&suffixed_database_name(&live, "_gone"), &aside)
            .await,
    );
    assert!(!exists(&pool, &aside).await?);

    // Another database has the name the live one would be renamed to: nothing is renamed.
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE \"{aside}\"")))
        .execute(&pool)
        .await?;
    kept(
        databases
            .switch_over(&suffixed_database_name(&live, "_restored"), &aside)
            .await,
    );

    // The live database takes connections again, under its name, with its data.
    let database: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, live);
    assert_eq!(projects(&pool).await?, vec!["Shop"]);
    databases.drop(&aside).await?;
    Ok(())
}

#[tokio::test]
async fn pg_restore_test_tools_reject_missing_or_corrupted_archives() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let tools = PostgresTools::new(&pool, 0.0).await?;
    let (_, bin_dir) = tools.setting();
    let pg_restore = Path::new(&bin_dir).join("pg_restore");
    let pg_cfg = ou_config::DatastoreConfig::from_env(&ou_config::EnvSource::from_pairs([
        ("DATABASE_HOST", "127.0.0.1"),
        ("DATABASE_PORT", "5432"),
        ("DATABASE_USERNAME", "postgres"),
        ("DATABASE_PASSWORD", ""),
        ("DATABASE_NAME", &database_of(&pool)),
    ]))
    .postgres;
    let env = PostgresToolEnvironment::new(&pg_cfg)?;
    let archive = |holds: &'static str| stream::iter([Ok(Bytes::from(holds))]).boxed();
    for (holds, said) in [
        ("", "input file is too short"),
        (
            "not-a-pg-custom-archive",
            "does not appear to be a valid archive",
        ),
    ] {
        let listed = list_archive(&pg_restore, archive(holds), &env).await;
        assert!(
            listed.as_ref().is_err_and(|err| err.contains(said)),
            "expected {said} on --list, got {listed:?}"
        );
        let read = AtomicU64::new(0);
        let restored =
            restore_archive(&pg_restore, archive(holds), "unused_target", &env, &read).await;
        assert!(
            restored.as_ref().is_err_and(|err| err.contains(said)),
            "expected {said} on restore, got {restored:?}"
        );
    }
    assert!(
        tools.restored_into().is_empty(),
        "corrupted archive must never trigger database restore"
    );
    Ok(())
}
