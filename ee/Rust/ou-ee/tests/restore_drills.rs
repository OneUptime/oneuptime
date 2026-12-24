//! The weekly restore drill (#12907), as `Backup:RunBackups` runs it (`RestoreDrill.ts`): the
//! newest backup restored beside the live data - PostgreSQL in a real scratch database -
//! counted against what the backup held, and dropped again, whatever happens.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use backups::{add_master_admin, add_project, projects, Installation, Run, TestResult, TELEMETRY};
use chrono::{Duration as ChronoDuration, Utc};
use fake_clickhouse::status;
use ou_ee::backup_postgres::suffixed_database_name;
use ou_ee::restore_drill::{compare_restored_counts, describe_size, DrillState};
use postgres_tools::database_of;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::time::Duration;

async fn scratch_databases(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT datname::text FROM pg_database WHERE datname LIKE $1 || '\\_drill\\_%'",
    )
    .bind(database_of(pool).replace('_', "\\_"))
    .fetch_all(pool)
    .await
}

/// Runs a drill, and checks that nothing OneUptime uses was changed and nothing is left.
async fn drill(acme: &Installation) -> Result<Run, Box<dyn std::error::Error>> {
    let before = projects(&acme.pool).await?;
    let id = acme.queue("drill", true, None, None).await?;
    acme.run_next().await?;
    assert_eq!(projects(&acme.pool).await?, before);
    Ok(acme.run(id).await?)
}

fn nothing_is_left(acme: &Installation) {
    assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);
}

#[tokio::test]
async fn the_newest_backup_is_restored_beside_the_live_data_counted_and_dropped() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_backup_db, backup_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;
    // The dump was taken a moment after the projects were counted: one more was made.
    for name in ["Shop", "Blog"] {
        add_project(&backup_pool, name).await?;
    }
    let held = database_of(&backup_pool);
    backup_pool.close().await;
    acme.tools.every_dump_holds(&held);

    let run = drill(&acme).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let steps: Vec<(String, String)> = [
        "check-backup",
        "restore-postgres",
        "restore-clickhouse",
        "clean-up",
    ]
    .iter()
    .map(|key| (key.to_string(), "succeeded".to_string()))
    .collect();
    assert_eq!(run.steps(), steps);
    assert!(run
        .says("check-backup")
        .starts_with("The newest backup, started 20"));
    assert_eq!(
        run.says("restore-postgres"),
        "The restored copy holds 2 projects, 0 users, 0 monitors, 0 status pages. The backup counted 1 project just before pg_dump started: what changed in between."
    );
    assert_eq!(
        run.says("restore-clickhouse"),
        "The restored copy holds 2 tables and 150 rows."
    );
    assert_eq!(run.restored_backup_run_id, Some(backup.id));
    assert_eq!(
        (run.name.clone(), run.location.clone()),
        (backup.name, backup.location)
    );
    let state = run.runner_state.ok_or("a state")?;
    assert!(state["restoreSeconds"].as_u64().is_some(), "{state}");
    assert_eq!(state["couldNotRun"], Value::Null);
    assert!(acme.tools.restored_into()[0].contains("_drill_"));
    assert!(scratch_databases(&pool).await?.is_empty());
    nothing_is_left(&acme);
    Ok(())
}

#[tokio::test]
async fn a_backup_that_does_not_restore_fails_the_drill_and_is_told() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;

    // It restores, but holds none of the projects it counted.
    acme.tools.every_dump_holds("template0");
    let run = drill(&acme).await?;
    assert_eq!(run.status, "failed");
    assert!(
        run.error().starts_with(
            "The PostgreSQL backup restored, but not its data: the backup held 1 project, 1 user,"
        ) && run
            .error()
            .ends_with("Its scratch databases were dropped; nothing OneUptime uses was changed."),
        "{}",
        run.error()
    );
    assert!(run
        .runner_state
        .is_some_and(|state| state["couldNotRun"] == Value::Null));
    let told = acme.mailbox.take();
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0].subject,
        "A restore drill of your OneUptime backups failed"
    );
    // Every failed drill is told: there is one a week at most.
    acme.tools.every_dump_holds("no such database");
    let run = drill(&acme).await?;
    assert!(
        run.error()
            .starts_with("The newest backup did not restore: "),
        "{}",
        run.error()
    );
    assert_eq!(acme.mailbox.take().len(), 1);
    assert!(scratch_databases(&pool).await?.is_empty());

    // Its telemetry does not restore, or comes back with no table.
    let held = full_backup(&acme, &pool).await?;
    acme.clickhouse.script(vec![vec![status(
        "RESTORE_FAILED",
        "Code: 3. Broken",
        0,
        0,
    )]]);
    let run = drill(&acme).await?;
    assert!(
        run.error()
            .starts_with("The newest backup's ClickHouse telemetry did not restore: "),
        "{}",
        run.error()
    );
    acme.clickhouse
        .script(vec![vec![status("RESTORED", "", 0, 0)]]);
    let run = drill(&acme).await?;
    assert!(
        run.error()
            .starts_with("ClickHouse restored the backup, but no table came back."),
        "{}",
        run.error()
    );
    nothing_is_left(&acme);

    // Its dump is gone, and its scratch database cannot be dropped: both are said.
    acme.storage.remove(&format!(
        "oneuptime/{}/postgres.dump",
        held.name.unwrap_or_default()
    ));
    let run = drill(&acme).await?;
    assert!(
        run.error()
            .starts_with("The PostgreSQL dump is not at the destination any more. Nothing OneUptime uses was changed."),
        "{}",
        run.error()
    );
    assert_ne!(run.restored_backup_run_id, Some(backup.id));
    Ok(())
}

/// A backup whose dump holds what it counted.
async fn full_backup(
    acme: &Installation,
    pool: &PgPool,
) -> Result<Run, Box<dyn std::error::Error>> {
    sqlx::query(r#"DELETE FROM "User""#).execute(pool).await?;
    sqlx::query(r#"DELETE FROM "Project""#)
        .execute(pool)
        .await?;
    let backup = acme.back_up(true).await?;
    let Some((_db, empty)) = ou_db_pg::testing::fresh_pool().await? else {
        return Err("a database".into());
    };
    // The template lasts as long as the test.
    let held = format!("{}_held", database_of(pool));
    let name = database_of(&empty);
    empty.close().await;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE DATABASE \"{held}\" TEMPLATE \"{name}\""
    )))
    .execute(pool)
    .await?;
    acme.tools.every_dump_holds(&held);
    Ok(backup)
}

#[tokio::test]
async fn a_drill_with_nothing_to_try_says_it_could_not_run() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let run = drill(&acme).await?;
    assert_eq!(
        run.error(),
        "Backups are not set up. Set a destination in Settings > Backups. Nothing OneUptime uses was changed."
    );
    assert!(run
        .runner_state
        .is_some_and(|state| state["couldNotRun"] == json!(true)));
    acme.set_up_backups(true).await?;
    let run = drill(&acme).await?;
    assert_eq!(
        run.error(),
        "There is no backup at the destination to restore yet. The next drill runs on the schedule. Nothing OneUptime uses was changed."
    );
    assert!(run
        .runner_state
        .is_some_and(|state| state["couldNotRun"] == json!(true)));
    // No scratch database to restore into says nothing of the backup either: PostgreSQL cannot
    // make one where a template database has its name, which nothing drops.
    acme.back_up(true).await?;
    let id = acme.queue("drill", true, None, None).await?;
    let scratch = suffixed_database_name(
        &database_of(&pool),
        &format!("_drill_{}", &id.simple().to_string()[..8]),
    );
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE DATABASE \"{scratch}\" WITH IS_TEMPLATE = true"
    )))
    .execute(&pool)
    .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    // A template outlives the test's database: it goes first.
    for statement in [
        format!("ALTER DATABASE \"{scratch}\" WITH IS_TEMPLATE = false"),
        format!("DROP DATABASE \"{scratch}\""),
    ] {
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&pool)
            .await?;
    }
    assert!(
        run.error().starts_with(&format!(
            "PostgreSQL did not make the scratch database {scratch} to restore into: "
        )) && run
            .error()
            .contains(". The user OneUptime connects as needs CREATEDB. Dropping its scratch databases failed too ("),
        "{}",
        run.error()
    );
    assert!(run
        .runner_state
        .is_some_and(|state| state["couldNotRun"] == json!(true)));
    acme.clickhouse
        .fail("DROP DATABASE", 2, "Code: 497. Not enough privileges");
    let held = full_backup(&acme, &pool).await?;
    let run = drill(&acme).await?;
    assert!(
        run.error()
            .starts_with("ClickHouse did not clear the scratch database oneuptime_drill_"),
        "{}",
        run.error()
    );
    assert!(
        run.error()
            .contains("Dropping its scratch databases failed too ("),
        "{}",
        run.error()
    );
    assert!(run.runner_state.is_some_and(|state| {
        state["couldNotRun"] == json!(true) && state["clickhouseDatabase"].is_string()
    }));
    assert_eq!(held.status, "succeeded");
    drop_held(&pool).await
}

async fn drop_held(pool: &PgPool) -> TestResult {
    let held = format!("{}_held", database_of(pool));
    sqlx::raw_sql(AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{held}\"")))
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_drill_restores_clickhouse_only_where_there_is_room_for_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    full_backup(&acme, &pool).await?;
    for (free, said) in [
        (
            Some(20),
            "Not restored: ClickHouse has 20 bytes free, and restoring this backup beside the live data needs about 23 bytes. PostgreSQL was restored and checked.",
        ),
        (
            None,
            "Not restored: ClickHouse's free disk space could not be read (ClickHouse lists no default disk in system.disks). PostgreSQL was restored and checked.",
        ),
    ] {
        acme.clickhouse.set_free_space(free);
        let run = drill(&acme).await?;
        assert_eq!(run.status, "succeeded", "{run:?}");
        assert_eq!(run.says("restore-clickhouse"), said);
        assert!(run
            .runner_state
            .is_some_and(|state| state["clickhouseNotRestored"] == json!(said)));
    }
    // A backup of PostgreSQL alone.
    acme.back_up(false).await?;
    let run = drill(&acme).await?;
    assert_eq!(
        run.says("restore-clickhouse"),
        "The backup holds no ClickHouse telemetry."
    );
    drop_held(&pool).await
}

#[tokio::test]
async fn a_cancelled_drill_leaves_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.back_up(false).await?;
    acme.tools.write(
        "pg_restore",
        "[ \"$1\" = \"--version\" ] && echo \"pg_restore (PostgreSQL) 18.1\" && exit 0\nexec sleep 60\n",
    )?;
    let id = acme.queue("drill", false, None, None).await?;
    acme.tick().await?;
    while scratch_databases(&pool).await?.is_empty() && acme.scheduler.current_run_id().is_some() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sqlx::query(r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW() WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.scheduler.wait_for_current_run().await;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "cancelled");
    assert_eq!(
        run.error(),
        "The restore drill was cancelled. Its scratch databases were dropped; nothing OneUptime uses was changed."
    );
    assert!(scratch_databases(&pool).await?.is_empty());
    assert!(acme.mailbox.take().is_empty());
    Ok(())
}

/// pg_restore reads the dump as it comes from the storage: how much of it was read is how far it
/// is.
#[tokio::test]
async fn a_long_restore_says_how_far_it_is_as_it_goes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.tools.write(
        "pg_dump",
        r#"
[ "$1" = "--version" ] && echo "pg_dump (PostgreSQL) 18.1" && exit 0
printf PGDMP
head -c 2000000 /dev/zero
"#,
    )?;
    let backup = acme.back_up(false).await?;
    assert_eq!(backup.status, "succeeded", "{backup:?}");
    acme.tools.write(
        "pg_restore",
        r#"
[ "$1" = "--version" ] && echo "pg_restore (PostgreSQL) 18.1" && exit 0
head -c 5 > /dev/null
sleep 1.5
cat > /dev/null
"#,
    )?;
    let id = acme.queue("drill", false, None, None).await?;
    acme.tick().await?;
    let seen = acme.progress_of(id, "restore-postgres").await?;
    assert!(
        seen.iter().any(|progress| progress["doneBytes"]
            .as_u64()
            .is_some_and(|done| (1..2_000_005).contains(&done))
            && progress["totalBytes"] == json!(2_000_005)),
        "{seen:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_drill_whose_worker_stopped_is_cleaned_up_after_by_the_next_tick() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let scratch = format!("{}_drill_0a1b2c3d", database_of(&pool));
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE \"{scratch}\"")))
        .execute(&pool)
        .await?;
    acme.clickhouse
        .set_rows("oneuptime_drill_0a1b2c3d", "LogItemV3", 1);
    for (state, cleaned) in [
        (
            DrillState {
                postgres_database: Some(scratch.clone()),
                clickhouse_database: Some("oneuptime_drill_0a1b2c3d".to_string()),
                ..DrillState::default()
            },
            format!("Its scratch databases were dropped ({scratch}, oneuptime_drill_0a1b2c3d); nothing OneUptime uses was changed."),
        ),
        (
            DrillState::default(),
            "Nothing OneUptime uses was changed.".to_string(),
        ),
    ] {
        let id = acme.queue("drill", true, None, Some(json!(state))).await?;
        sqlx::query(
            r#"UPDATE "BackupRun" SET status = 'running', "startedAt" = $2, "heartbeatAt" = $2
               WHERE _id = $1"#,
        )
        .bind(id)
        .bind(Utc::now() - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;
        acme.tick().await?;
        let run = acme.run(id).await?;
        assert_eq!(run.status, "failed");
        assert_eq!(
            run.error(),
            format!("OneUptime stopped while the restore drill ran (it may have been restarted). {cleaned} The next drill runs on the schedule.")
        );
        // It proves nothing of the backup.
        assert_eq!(run.runner_state, Some(json!({ "couldNotRun": true })));
    }
    assert!(scratch_databases(&pool).await?.is_empty());
    nothing_is_left(&acme);
    Ok(())
}

#[test]
fn sizes_are_said_as_people_say_them() {
    for (bytes, said) in [
        (512, "512 bytes"),
        (12_288, "12 KB"),
        (471_859_200, "450 MB"),
        (13_207_024_435, "12.3 GB"),
    ] {
        assert_eq!(describe_size(bytes), said);
    }
}

#[test]
fn the_counts_of_a_restored_copy_are_compared_with_the_backups() {
    let map = |value: Value| value.as_object().cloned().unwrap_or_default();
    let backup = map(json!({ "projects": 3, "users": 0, "monitors": 1 }));
    assert_eq!(
        compare_restored_counts(
            &map(json!({ "projects": 3, "users": 0, "monitors": 1 })),
            &backup
        ),
        Ok("The restored copy holds 3 projects, 0 users, 1 monitor.".to_string())
    );
    assert_eq!(
        compare_restored_counts(&map(json!({ "projects": 3, "users": 1 })), &backup),
        Err("The PostgreSQL backup restored, but not its data: the backup held 1 monitor. The restored copy holds 3 projects, 1 user.".to_string())
    );
    assert_eq!(
        compare_restored_counts(&map(json!({})), &map(json!({}))),
        Ok("The restored copy holds none of the records OneUptime counts.".to_string())
    );
}
