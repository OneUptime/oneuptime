//! `oneuptime upgrade-postgres`, step for step as `npm run upgrade-postgres`
//! (#18707): it waits for the PostgreSQL that the other containers reach, asks
//! the one that runs for its version, says after a failure what was put back
//! and what was not, and names the old data at the end.

use std::fs;
use std::path::Path;

use ou_ops::runner::Finished;
use ou_ops::upgrade_postgres::{run as upgrade_postgres, UpgradePostgresArgs};

use crate::common::{closed_port, oneuptime_that_answers, Terminal, TestResult};
use crate::world::{context, failed, ok, World};

const CONFIG: &str = "POSTGRES_VERSION=15\nDATABASE_PASSWORD=made-up\n";
const DUMP: &str = "Backups/postgres-15-before-17-2026-12-12T1200Z.dump";

fn install(settings: &str) -> Result<tempfile::TempDir, std::io::Error> {
    let folder = tempfile::tempdir()?;
    fs::write(
        folder.path().join("config.env"),
        format!("{CONFIG}{settings}"),
    )?;
    Ok(folder)
}

/// PostgreSQL 15 with seven rows in two tables, and what a test has answer otherwise.
fn postgres_15(otherwise: &[(&str, Finished)]) -> World {
    let compose = r#"{"name":"oneuptime","services":{"postgres":{"image":"postgres:17"}},"volumes":{"postgres":{},"postgres-17":{}}}"#;
    let mut answers = otherwise.to_vec();
    answers.extend([
        ("config --format json", ok(compose)),
        ("docker volume inspect", failed(1, "No such volume")),
        (
            "SHOW server_version",
            ok("15.10 (Debian 15.10-1.pgdg120+1)\n"),
        ),
        ("query_to_xml", ok("public.Monitor|5\npublic.Project|2\n")),
    ]);
    World::with(&answers)
}

async fn upgrade(world: &World, folder: &Path) -> (i32, String) {
    let mut terminal = Terminal::default();
    let args = UpgradePostgresArgs {
        folder: folder.to_path_buf(),
        ..UpgradePostgresArgs::default()
    };
    let code = upgrade_postgres(&args, &context(world, &[]), &mut terminal.console()).await;
    (code, terminal.said())
}

/// The lines of `expected` stand in `said`, in this order.
#[track_caller]
fn assert_said(said: &str, expected: &[&str]) {
    let mut rest = said;
    for line in expected {
        let at = rest.find(line);
        assert!(at.is_some(), "{line}\nis not, or not there, in\n{said}");
        rest = &rest[at.unwrap_or_default() + line.len()..];
    }
}

#[tokio::test]
async fn the_rows_move_and_the_old_volume_is_named_at_the_end() -> TestResult {
    let port = oneuptime_that_answers().await?;
    let folder = install(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
    // The image's own server, which it runs while it makes the new database, is not on the network.
    let world = postgres_15(&[("#4 pg_isready", ok("")), ("#2 pg_isready", failed(2, ""))]);
    let (code, said) = upgrade(&world, folder.path()).await;
    assert_eq!(code, 0, "{said}");

    let dump = folder.path().join(DUMP).display().to_string();
    assert_said(
        &said,
        &[
            "✓ Stopping OneUptime: it is down until PostgreSQL has moved.",
            &format!("✓ Dumping 2 tables with PostgreSQL 15 to {dump}."),
            "✓ Starting PostgreSQL 17 on a new volume, oneuptime_postgres-17. oneuptime_postgres stays as it is.",
            "✓ Restoring the dump into PostgreSQL 17.",
            "✓ PostgreSQL 17 holds every row of the 2 tables. config.env says POSTGRES_VERSION=17 and POSTGRES_VOLUME=postgres-17.",
            "✓ OneUptime is up",
            &format!("! PostgreSQL 15's data stays in the oneuptime_postgres volume, and the dump in {dump}. Once OneUptime works on 17, remove the volume with docker volume rm oneuptime_postgres."),
        ],
    );
    let config = fs::read_to_string(folder.path().join("config.env"))?;
    assert!(config.contains("POSTGRES_VERSION=17\n"), "{config}");
    assert!(config.contains("POSTGRES_VOLUME=postgres-17"), "{config}");

    // Asked where the other containers reach it, until it answered there.
    assert_eq!(world.ran("pg_isready"), 4);
    assert_eq!(world.ran("pg_isready -h 127.0.0.1 -p 5432"), 4);
    let seen = world.seen.borrow();
    let last_asked = seen.iter().rposition(|it| it.contains("pg_isready"));
    let restored = seen.iter().position(|it| it.contains("pg_restore"));
    assert!(last_asked < restored, "{seen:#?}");
    Ok(())
}

/// An override file can name another image than config.env does.
#[tokio::test]
async fn the_postgresql_that_runs_says_its_version_itself() -> TestResult {
    let folder = install("")?;
    let world = postgres_15(&[("SHOW server_version", ok("17.2\n"))]);
    let (code, said) = upgrade(&world, folder.path()).await;
    assert_eq!(code, 1, "{said}");
    assert_said(&said, &["✗ The PostgreSQL that runs is 17.2, not the 15 config.env names, so there is nothing to move. Set POSTGRES_VERSION in config.env to 17. Nothing changed."]);
    assert_eq!(world.ran("pg_dump"), 0);
    assert_eq!(world.ran("docker compose start"), 1);

    let mute = postgres_15(&[
        ("SHOW server_version", failed(2, "server closed")),
        ("docker compose start", failed(1, "no space left")),
    ]);
    let (code, said) = upgrade(&mute, folder.path()).await;
    assert_eq!(code, 1, "{said}");
    assert_said(&said, &["✗ PostgreSQL did not say its version: server closed. Nothing changed, but Docker Compose could not start OneUptime again (no space left): run npm start."]);
    assert_eq!(
        fs::read_to_string(folder.path().join("config.env"))?,
        CONFIG
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_move_says_what_was_put_back_and_what_was_not() -> TestResult {
    let fewer = (
        "#2 query_to_xml",
        ok("public.Monitor|4\npublic.Project|2\n"),
    );
    let differ = "✗ PostgreSQL 17 holds other rows than 15 did, in 1 table: public.Monitor: 5 before, 4 after.";
    let back = "! Putting PostgreSQL 15 back, on oneuptime_postgres.";

    let folder = install("")?;
    let world = postgres_15(std::slice::from_ref(&fewer));
    let (code, said) = upgrade(&world, folder.path()).await;
    assert_eq!(code, 1, "{said}");
    assert_said(
        &said,
        &[
            differ,
            back,
            "✗ Nothing changed: OneUptime runs on PostgreSQL 15 and the oneuptime_postgres volume again, as config.env says. The dump stays in ",
        ],
    );
    assert_eq!(world.ran("docker compose rm --stop --force postgres"), 1);
    assert_eq!(world.ran("docker volume rm oneuptime_postgres-17"), 1);
    assert!(folder.path().join(DUMP).is_file());

    let folder = install("")?;
    let stuck = postgres_15(&[
        fewer,
        ("docker volume rm", failed(1, "volume is in use")),
        ("docker compose start", failed(1, "no space left")),
    ]);
    let (code, said) = upgrade(&stuck, folder.path()).await;
    assert_eq!(code, 1, "{said}");
    assert_said(
        &said,
        &[
            differ,
            back,
            "! The volume oneuptime_postgres-17 could not be removed: volume is in use. Remove it with docker volume rm oneuptime_postgres-17 before you run oneuptime upgrade-postgres again.",
            "✗ Nothing changed in the oneuptime_postgres volume or config.env, but Docker Compose could not start OneUptime again: run npm start.",
        ],
    );
    assert!(!said.contains("OneUptime runs on"), "{said}");
    assert_eq!(
        fs::read_to_string(folder.path().join("config.env"))?,
        CONFIG
    );
    Ok(())
}

/// The data has moved then, so config.env keeps the new version.
#[tokio::test]
async fn a_oneuptime_that_does_not_answer_on_the_new_postgresql_is_said() -> TestResult {
    let port = closed_port().await?;
    let folder = install(&format!("ONEUPTIME_HTTP_PORT=127.0.0.1:{port}\n"))?;
    let (code, said) = upgrade(&postgres_15(&[]), folder.path()).await;
    assert_eq!(code, 1, "{said}");
    assert_said(
        &said,
        &[
            "✓ PostgreSQL 17 holds every row",
            "✗ The app does not answer at ",
            "remove the volume with docker volume rm oneuptime_postgres.",
        ],
    );
    let config = fs::read_to_string(folder.path().join("config.env"))?;
    assert!(config.contains("POSTGRES_VERSION=17\n"), "{config}");
    Ok(())
}
