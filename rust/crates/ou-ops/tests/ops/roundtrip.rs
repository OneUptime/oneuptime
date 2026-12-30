//! oneuptime backup and oneuptime restore against PostgreSQL and ClickHouse
//! themselves, with PostgreSQL's tools from OU_TEST_PG_TOOLS. Each test
//! uses only the databases it creates, and drops them.

use std::fs;
use std::path::Path;

use ou_ops::backup::BackupArgs;
use ou_ops::restore::RestoreArgs;
use ou_ops::runner::{Command, Runner, SystemRunner};
use ou_testkit::{execute_admin, TestClickHouseDatabase, TestPgDatabase};

use crate::common::{Terminal, TestResult};
use crate::world::{context, pg_tools, World};

/// What psql says of `sql` on `url`.
fn psql(tools: &Path, url: &str, sql: &str) -> String {
    let said = SystemRunner.run(&Command::new(
        &tools.join("psql").display().to_string(),
        ["--no-psqlrc", "-At", "-c", sql, url],
    ));
    said.stdout.trim().to_string()
}

#[tokio::test]
async fn a_backup_restores_with_its_data() -> TestResult {
    let Some(tools) = pg_tools()? else {
        return Ok(());
    };
    let (Some(db), Some(ch)) = (
        TestPgDatabase::create_empty().await?,
        TestClickHouseDatabase::reserve()?,
    ) else {
        return Ok(());
    };
    let admin = reqwest::Url::parse(db.admin_url())?;
    let ch_url = std::env::var("OU_TEST_CLICKHOUSE_URL")?;
    let d = ch.database().to_string();
    let server = ch.server();
    execute_admin(
        db.url(),
        "CREATE TABLE \"Project\" (id int); INSERT INTO \"Project\" VALUES (1), (2); \
         CREATE TABLE ou_jobs (id int); INSERT INTO ou_jobs VALUES (1)",
    )
    .await?;
    for statement in [
        format!("CREATE DATABASE `{d}`"),
        format!("CREATE TABLE `{d}`.`Monitor` (id UInt64) ENGINE = MergeTree ORDER BY id"),
        format!("CREATE TABLE `{d}`.`Totals` (n UInt64) ENGINE = SummingMergeTree ORDER BY n"),
        format!("CREATE MATERIALIZED VIEW `{d}`.`MonitorView` TO `{d}`.`Totals` AS SELECT id AS n FROM `{d}`.`Monitor`"),
        format!("INSERT INTO `{d}`.`Monitor` VALUES (1), (2)"),
    ] {
        server.execute(&statement).await?;
    }
    let folder = tempfile::tempdir()?;
    let mut config = format!(
        "DATABASE_PASSWORD={}\nDATABASE_NAME={}\nCLICKHOUSE_DATABASE={d}\n",
        admin.password().unwrap_or_default(),
        db.name()
    );
    for kind in ["BACKUP", "RESTORE"] {
        config.push_str(&format!("DATABASE_{kind}_HOST={}\nDATABASE_{kind}_PORT={}\nDATABASE_{kind}_NAME={}\nDATABASE_{kind}_USERNAME={}\n", admin.host_str().unwrap_or_default(), admin.port().unwrap_or(5432), db.name(), admin.username()));
    }
    fs::write(folder.path().join("config.env"), config)?;
    let world = World::real(&[]);
    let backup_args = BackupArgs {
        folder: folder.path().to_path_buf(),
        with_clickhouse: true,
        postgres_tools: Some(tools.clone()),
        clickhouse_url: Some(ch_url.clone()),
        ..BackupArgs::default()
    };
    let mut terminal = Terminal::default();
    let code =
        ou_ops::backup::run(&backup_args, &context(&world, &[]), &mut terminal.console()).await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    assert!(
        terminal
            .said()
            .contains("ClickHouse backup completed successfully: ")
            && terminal.said().contains("(2 tables, each once;"),
        "{}",
        terminal.said()
    );
    execute_admin(
        db.url(),
        "DELETE FROM \"Project\"; INSERT INTO \"Project\" VALUES (3)",
    )
    .await?;
    server
        .execute(&format!("INSERT INTO `{d}`.`Monitor` VALUES (3)"))
        .await?;
    let restore_args = RestoreArgs {
        folder: folder.path().to_path_buf(),
        with_clickhouse: true,
        postgres_tools: Some(tools.clone()),
        clickhouse_url: Some(ch_url),
        ..RestoreArgs::default()
    };
    let mut terminal = Terminal::default();
    let code = ou_ops::restore::run(
        &restore_args,
        &context(&world, &[("DATABASE_RESTORE_ASSUME_YES", "1")]),
        &mut terminal.console(),
    )
    .await;
    let projects = psql(
        &tools,
        db.url(),
        "SELECT string_agg(id::text, ',' ORDER BY id) FROM \"Project\"",
    );
    // The queue is there, without the job that waited (#17692).
    let waiting = psql(&tools, db.url(), "SELECT count(*) FROM ou_jobs");
    let monitors = server
        .execute(&format!("SELECT count() FROM `{d}`.`Monitor`"))
        .await?;
    let old = format!("{}_old_20261212120000", db.name());
    let kept = psql(
        &tools,
        db.url(),
        &format!("SELECT count(*) FROM pg_database WHERE datname = '{old}'"),
    );
    for name in [old, format!("{}_restore_20261212120000", db.name())] {
        execute_admin(
            db.admin_url(),
            &format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
        )
        .await?;
    }
    for name in [
        format!("{d}_old_20261212120000"),
        format!("{d}_restore_20261212120000"),
    ] {
        server
            .execute(&format!("DROP DATABASE IF EXISTS `{name}` SYNC"))
            .await?;
    }
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    assert_eq!(
        (
            projects.as_str(),
            waiting.as_str(),
            monitors.trim(),
            kept.as_str()
        ),
        ("1,2", "0", "2", "1")
    );
    assert!(terminal.said().contains("Restored 2 tables into "));
    Ok(())
}
