//! oneuptime restore, against the fake server.

use std::cell::RefCell;
use std::fs;
use std::path::Path;

use axum::routing::post;
use axum::Router;
use ou_crypto::encrypt;
use ou_ops::encryption_key_check::ENCRYPTION_KEY_CHECK_TEXT;
use ou_ops::restore::{
    end_connections_sql, is_database_name, is_yes, run, run_with_interrupt, suffixed_name,
    RestoreArgs, RestoreInterrupt, CLEAR_PERMISSION_CACHES,
};
use ou_ops::runner::{Command, Finished, Runner};
use tempfile::TempDir;

use crate::common::{serve, Terminal, TestResult};
use crate::world::{context, failed, ok, Overrides, World, DDL};

pub const DUMP: &str = "db-2026-12-12T1100Z-v18.7.0.backup";
const EXPORT: &str = "clickhouse-2026-12-12T1100Z-v18.7.0";

/// An install with a dump and its ClickHouse export.
fn install(config: &str) -> Result<TempDir, std::io::Error> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.env"), config)?;
    let export = folder.path().join("Backups").join(EXPORT);
    fs::create_dir_all(&export)?;
    fs::write(folder.path().join("Backups").join(DUMP), "PGDMP")?;
    let merge_tree = DDL.replace("Monitor", "x");
    for (table, ddl, rows) in [
        ("Monitor", DDL, "rows"),
        ("Empty", merge_tree.as_str(), ""),
        ("SecurityUserVaultV1", merge_tree.as_str(), "rows"),
        ("View", "CREATE MATERIALIZED VIEW oneuptime.View TO oneuptime.Monitor AS SELECT 1", ""),
        ("Dist", "CREATE TABLE oneuptime.Dist (`id` UInt64) ENGINE = Distributed('c', 'oneuptime', 'Monitor')", ""),
        ("bad-name", merge_tree.as_str(), "rows"),
    ] {
        fs::write(export.join(format!("{table}.ddl")), ddl)?;
        fs::write(export.join(format!("{table}.native")), rows)?;
    }
    Ok(folder)
}

fn args(folder: &Path) -> RestoreArgs {
    RestoreArgs {
        folder: folder.to_path_buf(),
        ..RestoreArgs::default()
    }
}

struct Restored {
    code: i32,
    said: String,
    warned: String,
}

async fn restore_with(
    args: &RestoreArgs,
    world: &World,
    process: &[(&str, &str)],
    input: &str,
) -> Restored {
    let mut terminal = Terminal::answering(input);
    let context = context(world, process);
    let code = run(args, &context, &mut terminal.console()).await;
    Restored {
        code,
        said: terminal.said(),
        warned: terminal.warned(),
    }
}

const YES: (&str, &str) = ("DATABASE_RESTORE_ASSUME_YES", "1");

#[test]
fn names_answers_and_statements_are_restore_sh_s() {
    assert!(
        is_database_name("oneuptimedb")
            && is_database_name("_a.b-c")
            && !is_database_name("")
            && !is_database_name("-a")
            && !is_database_name("a b")
    );
    assert!(!is_database_name(&"a".repeat(64)));
    assert_eq!(
        suffixed_name(&"a".repeat(60), "_old_1"),
        format!("{}_old_1", "a".repeat(57))
    );
    assert!(["y", "Y", "yes", "YeS", "yyes", "yesy"]
        .iter()
        .all(|answer| is_yes(answer)));
    assert!(["", "n", "no", "ye", "yess", "y es", "\u{e9}"]
        .iter()
        .all(|answer| !is_yes(answer)));
    assert!(
        end_connections_sql(&["a", "b"]).contains("datname IN ('a', 'b')")
            && end_connections_sql(&["a"])
                .contains("'Connections to a did not close within 30 seconds.'")
    );
    let script =
        fs::read_to_string("../../../Scripts/Install/ClearPermissionCaches.sh").unwrap_or_default();
    let code: String = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && !line.trim().is_empty())
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(CLEAR_PERMISSION_CACHES, code);
}

#[tokio::test]
async fn it_restores_beside_the_live_database_and_switches() -> TestResult {
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let given = RestoreArgs {
        with_clickhouse: true,
        ..args(folder.path())
    };
    let restored = restore_with(&given, &world, &[], "y\n").await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    let said = &restored.said;
    for line in [
        "WARNING: this restore replaces the database oneuptimedb with the backup.\n  Target database : oneuptimedb on host.docker.internal:5400\n",
        "  Chosen          : the newest backup in the folder, as DATABASE_RESTORE_FILENAME is empty\n",
        "\n==> Checking the backup\npg_restore reads it.\n",
        "PostgreSQL at host.docker.internal:5400 answers, and postgres may create databases.\n",
        "\n==> Checking ClickHouse\nClickHouse answers, and ",
        "  - OneUptime stops: its app, ingress, probes and runner. PostgreSQL, Valkey and ClickHouse keep running.\n",
        "  - That takes the place of ClickHouse's oneuptime, which is kept as oneuptime_old_20261212120000, without its materialized views.\n",
        "  - It is brought up to OneUptime 18.7.0, with oneuptime migrate, which makes ClickHouse's Distributed tables and views again.\n",
        "If a step fails, oneuptimedb and ClickHouse's oneuptime stay as they are.\n",
        "Do you want to restore into oneuptimedb? [y/N] OK!\nStarting restore....\n",
        "Stopped app ingress.\n",
        "Left out SecurityUserVaultV1: Security Events' vaults are never restored. OneUptime makes it again, empty.\n",
        "Left out bad-name: restore.sh restores tables named with letters, digits and _ only.\n",
        "Restored 2 tables into oneuptime_restore_20261212120000.\n",
        "ClickHouse's oneuptime is the restored database. The one before is kept as oneuptime_old_20261212120000, without its materialized views.\n",
        "oneuptimedb is the restored database. The one before is kept as oneuptimedb_old_20261212120000.\n",
        "Cleared 3 cached permission sets.\n",
        "Restore Completed: oneuptimedb holds the backup db-2026-12-12T1100Z-v18.7.0.backup.\n",
        "  docker compose exec postgres psql -U postgres -d postgres -c 'DROP DATABASE \"oneuptimedb_old_20261212120000\"'\n",
        "ClickHouse's oneuptime holds the export clickhouse-2026-12-12T1100Z-v18.7.0. Its database from before the restore is kept as oneuptime_old_20261212120000, without its materialized views. Once you are satisfied with the restored data, drop it:\n  docker compose exec clickhouse clickhouse-client --query 'DROP DATABASE `oneuptime_old_20261212120000` SYNC'\n",
    ] {
        assert!(said.contains(line), "missing {line:?} in {said}");
    }
    let seen = world.seen.borrow();
    let pg_restore = seen
        .iter()
        .find(|shown| shown.contains("--no-owner"))
        .cloned()
        .unwrap_or_default();
    assert_eq!(pg_restore, format!("docker run --net=host --rm -e PGPASSWORD --add-host=host.docker.internal:127.0.0.1 --volume={}:/var/lib/postgresql/data postgres:15 /usr/bin/pg_restore --no-owner --no-acl --no-comments --no-publications --no-subscriptions --no-security-labels --exit-on-error --dbname=postgresql://postgres@host.docker.internal:5400/oneuptimedb_restore_20261212120000 /var/lib/postgresql/data/{DUMP}", folder.path().join("Backups").display()));
    assert!(seen.iter().any(|shown| shown == "docker compose run --rm -T -e DATABASE_NAME=oneuptimedb_restore_20261212120000 -e VALKEY_HOST= -e REDIS_HOST= app migrate"));
    assert!(folder
        .path()
        .join("Backups/before-restore-2026-12-12T1200Z-v18.7.0.backup")
        .is_file());
    Ok(())
}

type Case<'a> = (
    &'a str,
    Vec<(&'a str, Finished)>,
    &'a [(&'a str, &'a str)],
    &'a str,
    i32,
);

#[tokio::test]
async fn a_step_that_fails_leaves_the_database_as_it_was() -> TestResult {
    let tiny_df = ok(
        "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 1000 1000 0 100% /\n",
    );
    let cases: Vec<Case<'_>> = vec![
        ("", vec![("--list", failed(1, "pg_restore: error: bad"))], &[], "pg_restore cannot read ", 1),
        ("", vec![("--command=SELECT 1", failed(2, "refused"))], &[], "Could not connect to PostgreSQL at host.docker.internal:5400 as postgres: refused. Check", 1),
        ("", vec![("--command=SELECT 1", failed(2, ""))], &[], "as postgres: no answer.", 1),
        ("", vec![("pg_roles", failed(1, ""))], &[], "Could not read the databases PostgreSQL holds at host.docker.internal:5400.", 1),
        ("", vec![("pg_roles", ok("false|UTF8|0|true|postgres"))], &[], "The database user postgres may not create databases", 1),
        ("", vec![("pg_roles", ok("true|UTF8|0|false|alice"))], &[], "oneuptimedb belongs to alice: set", 1),
        ("", vec![("pg_roles", ok("true|UTF8|0|false|"))], &[], "oneuptimedb belongs to another user: set", 1),
        ("", vec![("pg_roles", ok("true|UTF8|1|true|postgres"))], &[], "A database named oneuptimedb_restore_20261212120000 or oneuptimedb_old_20261212120000 is there already.", 1),
        ("", vec![("compose stop", failed(1, ""))], &[], "docker compose stop did not stop app ingress.", 1),
        ("", vec![("df -Pk", tiny_df.clone())], &[], "Free some space there, or run npm run restore -- --no-safety-backup", 1),
        ("", vec![("pg_dump", failed(1, ""))], &[], "pg_dump did not save the current database (it exited with 1).", 1),
        ("", vec![("CREATE DATABASE \"", failed(1, ""))], &[], "PostgreSQL did not create the database oneuptimedb_restore_20261212120000.", 1),
        ("", vec![("--no-owner", failed(3, "pg_restore: error"))], &[], "pg_restore exited with 3: its error is above.\nThe new database oneuptimedb_restore_20261212120000 was dropped.\noneuptimedb was not changed.\n", 3),
        ("", vec![("--no-owner", failed(1, "")), ("compose start", failed(1, ""))], &[], "Could not start app ingress again: run npm start.\noneuptimedb was not changed.\n", 1),
        ("", vec![("--no-owner", failed(1, "")), ("DROP DATABASE IF EXISTS", failed(1, ""))], &[], "Could not drop the new database oneuptimedb_restore_20261212120000. Drop it yourself: DROP DATABASE \"oneuptimedb_restore_20261212120000\";", 1),
        ("", vec![("app migrate", failed(1, ""))], &[], "oneuptime migrate did not bring the restored database up to this OneUptime: its output above says why.", 1),
        ("", vec![("WITH ALLOW_CONNECTIONS false", failed(1, "")), ("SELECT NOT EXISTS", ok("false"))], &[], "PostgreSQL did not rename the databases: its error is above.", 1),
        ("", vec![("pg_roles", ok("true||0|true|")), ("RENAME TO", failed(1, ""))], &[], "PostgreSQL did not rename oneuptimedb_restore_20261212120000 to oneuptimedb.", 1),
        ("", vec![("up --remove-orphans", failed(4, ""))], &[], "OneUptime did not start on the restored data (exit status 4): the output above says why.\nThe database from before the restore is back as oneuptimedb, and OneUptime was started on it. The restored one is kept as oneuptimedb_restore_20261212120000.", 1),
        ("", vec![("up --remove-orphans", failed(4, "")), ("RENAME TO \"oneuptimedb_restore_20261212120000\"", failed(1, "")), ("SELECT NOT EXISTS", ok("false"))], &[], "The database from before the restore could not be put back: it is kept as oneuptimedb_old_20261212120000, and oneuptimedb is the restored one. Run npm run doctor.", 1),
        ("", vec![("up --remove-orphans", failed(4, "")), ("pg_roles", ok("true||0|true|"))], &[], "oneuptimedb is the restored database: there was none before it. Run npm run doctor to see why OneUptime does not start.", 1),
        ("DATABASE_RESTORE_NAME=bad name\n", vec![], &[], "Restore aborted: DATABASE_RESTORE_NAME is \"bad name\". restore.sh takes a name of letters, digits, _, . and - only, 63 at most. Nothing was changed.", 1),
        ("DATABASE_USERNAME=bad name\n", vec![], &[], "Restore aborted: DATABASE_USERNAME is \"bad name\".", 1),
        ("DATABASE_RESTORE_FILENAME=gone.backup\n", vec![], &[], "Restore failed: backup file not found or empty: ", 1),
        ("DATABASE_RESTORE_DIRECTORY=empty\n", vec![], &[], "Restore failed: there is no backup in ", 1),
    ];
    for (config, overrides, process, line, code) in cases {
        let folder = install(&format!("DATABASE_PASSWORD=pw\n{config}"))?;
        fs::create_dir_all(folder.path().join("empty"))?;
        let mut all = vec![YES];
        all.extend_from_slice(process);
        let restored = restore_with(&args(folder.path()), &World::with(&overrides), &all, "").await;
        assert_eq!(
            restored.code, code,
            "{line}: {}{}",
            restored.said, restored.warned
        );
        assert!(
            restored.warned.contains(line),
            "missing {line:?} in {}",
            restored.warned
        );
    }
    Ok(())
}

#[tokio::test]
async fn clickhouse_is_restored_or_left_as_it_was() -> TestResult {
    let views = "engine = 'MaterializedView' ORDER BY name FORMAT TSVRaw";
    let switched_back = "ClickHouse's oneuptime is back as it was, with its views, and the restored one was dropped.";
    let cases: Vec<(Overrides<'_>, &str, &str)> = vec![
        (vec![("CREATE DATABASE `oneuptime_restore", failed(1, "exists"))], "ClickHouse did not restore the export in ", "The new ClickHouse database oneuptime_restore_20261212120000 was dropped. ClickHouse's oneuptime was not changed."),
        (vec![("CREATE DATABASE `oneuptime_restore", failed(1, "")), ("DROP DATABASE IF EXISTS `oneuptime_restore", failed(1, ""))], "ClickHouse did not restore", "could not be dropped. Drop it yourself: docker compose exec clickhouse clickhouse-client --query 'DROP DATABASE `oneuptime_restore_20261212120000` SYNC'"),
        (vec![("generateUUIDv4", ok("nope"))], "ClickHouse did not restore", "was dropped."),
        (vec![("--query=SELECT generateUUIDv4()", failed(1, ""))], "ClickHouse did not restore", "was dropped."),
        (vec![("<<< CREATE TABLE", failed(1, ""))], "ClickHouse did not restore", "was dropped."),
        (vec![("INSERT INTO", failed(1, ""))], "ClickHouse did not restore", "was dropped."),
        (vec![("RENAME DATABASE `oneuptime` TO", failed(1, ""))], "ClickHouse did not rename the databases: its error is above.", "was dropped."),
        (vec![("RENAME DATABASE `oneuptime` TO", failed(1, "")), ("<<< CREATE MATERIALIZED VIEW IF NOT EXISTS", failed(1, ""))], "ClickHouse did not rename the databases, and did not put its oneuptime back as it was.", "ClickHouse did not switch back: its error is above."),
        (vec![("DROP TABLE IF EXISTS `oneuptime`.`MonitorView`", failed(1, ""))], "ClickHouse did not rename the databases: its error is above.", "was dropped."),
        (vec![(views, failed(1, ""))], "ClickHouse did not rename", "was dropped."),
        (vec![("RENAME DATABASE `oneuptime_restore_20261212120000` TO", failed(1, ""))], "ClickHouse did not rename the databases: its error is above.", "was dropped."),
        (vec![("RENAME DATABASE `oneuptime_restore_20261212120000` TO", failed(1, "")), ("RENAME DATABASE `oneuptime_old_20261212120000` TO", failed(1, ""))], "and did not put its oneuptime back as it was.", "While oneuptime_old_20261212120000 is there"),
        (vec![("app migrate", failed(1, ""))], "oneuptime migrate did not bring", switched_back),
        (vec![("app migrate", failed(1, "")), ("DROP DATABASE IF EXISTS `oneuptime_restore", failed(1, ""))], "oneuptime migrate did not bring", "ClickHouse's oneuptime is back as it was, with its views. The restored one, oneuptime_restore_20261212120000, could not be dropped."),
        (vec![("app migrate", failed(1, "")), ("RENAME DATABASE `oneuptime` TO `oneuptime_restore", failed(1, ""))], "oneuptime migrate did not bring", "ClickHouse did not switch back"),
        (vec![("app migrate", failed(1, "")), ("('oneuptime_old_20261212120000')", ok("x"))], "oneuptime migrate did not bring", "ClickHouse did not switch back"),
        (vec![("app migrate", failed(1, "")), ("('oneuptime_old_20261212120000')", ok("0"))], "oneuptime migrate did not bring", switched_back),
        (vec![("app migrate", failed(1, "")), ("#2 DROP TABLE IF EXISTS `oneuptime`.`MonitorView`", failed(1, ""))], "oneuptime migrate did not bring", "ClickHouse did not switch back"),
        (vec![("up --remove-orphans", failed(1, ""))], "OneUptime did not start on the restored data", "ClickHouse's oneuptime from before the restore is back too, with its views. The restored one is kept as oneuptime_restore_20261212120000."),
        (vec![("up --remove-orphans", failed(1, "")), ("RENAME DATABASE `oneuptime` TO `oneuptime_restore", failed(1, ""))], "OneUptime did not start on the restored data", "ClickHouse did not switch back"),
        (vec![("system.databases", failed(1, ""))], "ClickHouse does not answer. Check that it is running", "ClickHouse's oneuptime was not changed."),
        (vec![("'oneuptime_old_20261212120000')", ok("1"))], "A ClickHouse database named oneuptime_restore_20261212120000 or oneuptime_old_20261212120000 is there already.", "ClickHouse's oneuptime was not changed."),
    ];
    for (overrides, failure, undone) in cases {
        let folder = install("")?;
        let given = RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        };
        let restored = restore_with(&given, &World::with(&overrides), &[YES], "").await;
        assert_eq!(restored.code, 1, "{failure}: {}", restored.said);
        assert!(
            restored.warned.contains(failure) && restored.warned.contains(undone),
            "{failure} / {undone}: {}",
            restored.warned
        );
    }
    let checks: Vec<(&str, RestoreArgs, &str)> = vec![
        ("DATABASE_RESTORE_NAME=other\n", RestoreArgs::default(), "--with-clickhouse restores ClickHouse with the database OneUptime runs on, oneuptimedb, and DATABASE_RESTORE_NAME is other."),
        ("CLICKHOUSE_DATABASE=bad-name\n", RestoreArgs::default(), "CLICKHOUSE_DATABASE is \"bad-name\" in config.env, and restore.sh takes a name of letters, digits and _ only."),
        ("", RestoreArgs { clickhouse_native_restore: Some(String::new()), ..RestoreArgs::default() }, "Nothing says where the native ClickHouse backup"),
        ("CLICKHOUSE_RESTORE_DIRECTORY=nothing\n", RestoreArgs::default(), "There is no ClickHouse export beside the backup: nothing holds none."),
        ("", RestoreArgs { clickhouse_url: Some("http://[bad".into()), ..RestoreArgs::default() }, "--clickhouse-url http://[bad is not a URL."),
    ];
    for (config, given, line) in checks {
        let folder = install(config)?;
        let given = RestoreArgs {
            with_clickhouse: true,
            folder: folder.path().to_path_buf(),
            ..given
        };
        let restored = restore_with(&given, &World::with(&[]), &[YES], "").await;
        assert_eq!(restored.code, 1);
        assert!(
            restored.warned.contains(line) && restored.warned.contains(" was not changed.\n"),
            "{line}: {}",
            restored.warned
        );
    }
    let folder = install("")?;
    let export = folder.path().join("Backups").join(EXPORT);
    fs::remove_dir_all(&export)?;
    fs::create_dir_all(&export)?;
    fs::write(
        export.join("native-backup.txt"),
        "database=oneuptime\ndestination=File('clickhouse-2026-12-12T1100Z-v18.7.0/')\n",
    )?;
    let native_restore_world = World::with(&[
        (
            "RESTORE DATABASE",
            ok("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\tRESTORING\n"),
        ),
        ("system.backups", ok("RESTORED\t\n")),
    ]);
    let restored = restore_with(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &native_restore_world,
        &[YES],
        "",
    )
    .await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    assert!(
        restored.said.contains("Restored File('clickhouse-2026-12-12T1100Z-v18.7.0/') into oneuptime_restore_20261212120000"),
        "{}",
        restored.said
    );
    for name in ["Monitor", "Empty", "bad-name"] {
        fs::write(
            export.join(format!("{name}.ddl")),
            if name == "Empty" {
                "CREATE TABLE x ENGINE = Log"
            } else {
                DDL
            },
        )?;
    }
    fs::remove_file(export.join("Monitor.ddl"))?;
    fs::remove_file(export.join("native-backup.txt"))?;
    let restored = restore_with(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &World::with(&[]),
        &[YES],
        "",
    )
    .await;
    assert!(
        restored
            .said
            .contains(&format!("{} holds no table to restore.", export.display())),
        "{}",
        restored.said
    );
    let folder = install("")?;
    let none = World::with(&[("system.databases WHERE name IN ('oneuptime')", ok("0"))]);
    let restored = restore_with(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &none,
        &[YES],
        "",
    )
    .await;
    assert_eq!(restored.code, 0, "{}", restored.warned);
    assert!(
        restored
            .said
            .contains("  - That is named oneuptime: ClickHouse has no such database now.\n")
            && restored
                .said
                .contains("ClickHouse's oneuptime is the restored database.\n")
            && restored.said.contains(
                "ClickHouse's oneuptime holds the export clickhouse-2026-12-12T1100Z-v18.7.0.\n"
            )
    );
    Ok(())
}

/// #19240: a restore that cannot work ends while OneUptime still runs.
#[tokio::test]
async fn a_native_backup_that_is_not_there_is_seen_before_oneuptime_stops() -> TestResult {
    let native = |folder: &Path, destination: &str| RestoreArgs {
        with_clickhouse: true,
        clickhouse_native_restore: Some(destination.to_string()),
        ..args(folder)
    };
    let looked_for = |path: &str| {
        format!("docker compose exec -T clickhouse test -f {path}/.backup -o -f {path}")
    };
    let folder = install("")?;
    for (destination, why, looked) in [
        ("File('clickhouse-1/')", "There is no native ClickHouse backup at File('clickhouse-1/'): ClickHouse's /var/lib/clickhouse/backups/clickhouse-1 holds none. See what is there with docker compose exec clickhouse ls /var/lib/clickhouse/backups", 1),
        ("Null", "Null is no ClickHouse backup to restore from: a native backup is at S3(...), Disk(...), File(...) or AzureBlobStorage(...), with no semicolons.", 0),
        ("BadEngine('x')", "BadEngine(...) is no ClickHouse backup to restore from: ", 0),
    ] {
        let world = World::with(&[("exec -T clickhouse test", failed(1, ""))]);
        let restored =
            restore_with(&native(folder.path(), destination), &world, &[YES], "").await;
        assert_eq!(restored.code, 1, "{destination}: {}", restored.said);
        assert!(
            restored
                .warned
                .contains(&format!("Restore failed at: Checking ClickHouse.\n{why}"))
                && restored.warned.contains("ClickHouse's oneuptime was not changed."),
            "{destination}: {}",
            restored.warned
        );
        assert_eq!(
            world.ran(&looked_for("/var/lib/clickhouse/backups/clickhouse-1")),
            looked,
            "{destination}"
        );
        assert_eq!(world.ran("compose stop"), 0, "{destination}");
        assert_eq!(world.ran("pg_dump"), 0, "{destination}");
    }

    // One that is there, a folder or an archive, is restored. When ClickHouse cannot, it says why
    // and nothing is changed.
    let archive = native(folder.path(), "File('clickhouse-1.zip')");
    for (end, code, told) in [
        (
            "RESTORED\t\n",
            0,
            vec!["Restored File('clickhouse-1.zip') into oneuptime_restore_20261212120000"],
        ),
        (
            "RESTORE_FAILED\tThe archive is damaged, Stack trace: 0. main\n",
            1,
            vec![
                "The archive is damaged (RESTORE_FAILED)\n",
                "ClickHouse did not restore the native backup File('clickhouse-1.zip'): its error is above.",
                "The new ClickHouse database oneuptime_restore_20261212120000 was dropped. ClickHouse's oneuptime was not changed.",
            ],
        ),
    ] {
        let world = World::with(&[
            (
                "RESTORE DATABASE",
                ok("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\tRESTORING\n"),
            ),
            ("system.backups", ok(end)),
        ]);
        let restored = restore_with(&archive, &world, &[YES], "").await;
        let said = format!("{}{}", restored.said, restored.warned);
        assert_eq!(restored.code, code, "{said}");
        for line in told {
            assert!(said.contains(line), "missing {line:?} in {said}");
        }
        assert_eq!(
            world.ran(&looked_for("/var/lib/clickhouse/backups/clickhouse-1.zip")),
            1
        );
    }

    // At a URL there is no container to look in: ClickHouse itself says what it finds.
    let clickhouse = Router::new().route(
        "/",
        post(|sql: String| async move {
            if sql.contains("_restore_") {
                "0\n"
            } else {
                "1\n"
            }
        }),
    );
    let at_url = RestoreArgs {
        clickhouse_url: Some(format!("http://{}", serve(clickhouse).await?)),
        ..native(folder.path(), "File('clickhouse-1/')")
    };
    let world = World::with(&[("exec -T clickhouse test", failed(1, ""))]);
    let restored = restore_with(&at_url, &world, &[], "no\n").await;
    assert!(
        restored
            .said
            .contains("ClickHouse answers, and its native backup is at File('clickhouse-1/').\n")
            && restored
                .said
                .ends_with("Restore aborted. Nothing was changed.\n"),
        "{}{}",
        restored.said,
        restored.warned
    );
    assert_eq!(world.ran("exec -T clickhouse test"), 0);
    Ok(())
}

#[tokio::test]
async fn the_operator_chooses_what_is_restored_and_how() -> TestResult {
    let folder = install("DATABASE_RESTORE_FILENAME=db-31.backup\nAPP_TAG=enterprise-18.7.0\n")?;
    let backups = folder.path().join("Backups");
    fs::write(backups.join("db-2026-12-12T1130Z-v18.7.0.backup"), "PGDMP")?;
    fs::write(backups.join("db-2026-12-12T1000Z-v18.8.0.backup"), "PGDMP")?;
    let restored = restore_with(&args(folder.path()), &World::with(&[]), &[], "no\n").await;
    assert_eq!((restored.code, restored.said.ends_with("Do you want to restore into oneuptimedb? [y/N] Restore aborted. Nothing was changed.\n")), (1, true));
    assert!(restored.said.contains("  Chosen          : the newest backup in the folder: DATABASE_RESTORE_FILENAME=db-31.backup is the default older releases shipped, not a choice (npm run restore -- db-31.backup restores that one)\n"));
    assert!(restored.warned.is_empty());
    let named = RestoreArgs {
        dump: Some(DUMP.to_string()),
        ..args(folder.path())
    };
    let restored = restore_with(&named, &World::with(&[]), &[], "yes\n").await;
    assert_eq!(restored.code, 0);
    assert!(restored.said.contains("  Chosen          : named on the command line\n  Not the newest  : db-2026-12-12T1130Z-v18.7.0.backup is newer: "));
    let newer = RestoreArgs {
        dump: Some(
            backups
                .join("db-2026-12-12T1000Z-v18.8.0.backup")
                .display()
                .to_string(),
        ),
        ..args(folder.path())
    };
    let restored = restore_with(&newer, &World::with(&[]), &[YES], "").await;
    assert!(restored.warned.contains("OneUptime 18.8.0 made this backup, which is newer than this installation (18.7.0). Update OneUptime first"));
    let older = RestoreArgs {
        dump: Some(DUMP.to_string()),
        ..args(folder.path())
    };
    let restored = restore_with(
        &older,
        &World::with(&[(
            "docker inspect",
            ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.9.0\"]}}]\n"),
        )]),
        &[YES],
        "",
    )
    .await;
    assert!(restored
        .said
        .contains("OneUptime 18.7.0 made it. The restore brings its data up to 18.9.0.\n"));
    let rollback = RestoreArgs {
        rollback: true,
        with_clickhouse: true,
        ..older.clone()
    };
    let world = World::with(&[]);
    let restored = restore_with(&rollback, &world, &[YES], "").await;
    assert_eq!(restored.code, 0, "{}", restored.warned);
    for line in [
        "OneUptime 18.7.0 made it, and goes back on it as it is.\n",
        "  - It keeps the schema of the release that made it: nothing brings it up to OneUptime 18.7.0.\n  - ClickHouse's Distributed tables and views are made again by that release, when it starts.\n",
        "  - OneUptime stays stopped, for the release that made the backup to start on it.\n",
        "OneUptime is stopped. npm run rollback starts 18.7.0 on it next. To start it yourself, check out the tag 18.7.0, set APP_TAG in config.env to enterprise-18.7.0, and run npm start. npm start alone would start 18.7.0 on it, and bring the data up to it.\n",
    ] {
        assert!(restored.said.contains(line), "missing {line:?} in {}", restored.said);
    }
    assert_eq!(
        world.ran("app migrate") + world.ran("up --remove-orphans"),
        0
    );
    let unnamed = RestoreArgs {
        rollback: true,
        dump: Some("db-07.backup".to_string()),
        ..args(folder.path())
    };
    fs::write(backups.join("db-07.backup"), "PGDMP")?;
    let restored = restore_with(
        &unnamed,
        &World::with(&[("docker inspect", failed(1, ""))]),
        &[YES],
        "",
    )
    .await;
    assert!(restored.said.contains("The release that made it goes back on it as it is.\n") && restored.said.contains("nothing brings it up to OneUptime as installed here.") && restored.said.contains("check out the tag <its version>, set APP_TAG in config.env to enterprise-<its version>, and run npm start. npm start alone would start the release installed here on it"));
    let elsewhere = install(
        "DATABASE_RESTORE_NAME=other\nDATABASE_RESTORE_HOST=db.example.com\nVALKEY_HOST=cache\n",
    )?;
    let rollback_other = RestoreArgs {
        rollback: true,
        ..args(elsewhere.path())
    };
    let restored = restore_with(&rollback_other, &World::with(&[]), &[YES], "").await;
    assert!(restored.warned.contains("Restore aborted: --rollback restores the database OneUptime runs on, oneuptimedb, and DATABASE_RESTORE_NAME is other. Nothing was changed."));
    let relative = RestoreArgs {
        dump: Some(format!("{}/Backups/{DUMP}", elsewhere.path().display())),
        no_safety_backup: true,
        ..args(elsewhere.path())
    };
    let restored = restore_with(&relative, &World::with(&[]), &[YES], "").await;
    assert_eq!(restored.code, 0);
    assert!(
        restored
            .said
            .contains("  DROP DATABASE \"other_old_20261212120000\";\n")
            && !restored.said.contains("It is also saved in")
    );
    let owner = install("DATABASE_USERNAME=app\nDATABASE_RESTORE_FILENAME=Backups/db-2026-12-12T1100Z-v18.7.0.backup\n")?;
    let world = World::with(&[
        ("ps --services", ok("postgres\n")),
        ("pg_roles", ok("true|SQL ASCII|0|true|postgres")),
    ]);
    let restored = restore_with(
        &args(owner.path()),
        &world,
        &[YES, ("VALKEY_HOST", "cache.example.com")],
        "",
    )
    .await;
    assert_eq!(restored.code, 0, "{}", restored.warned);
    for line in ["  Chosen          : DATABASE_RESTORE_FILENAME in config.env\n", "OneUptime is not running: nothing to stop.\n", "Valkey is at cache.example.com, not in this Docker Compose, so the cached permissions were not cleared.", "OneUptime was not running: start it with npm start.\n"] {
        assert!(restored.said.contains(line), "missing {line:?} in {}", restored.said);
    }
    assert!(world.seen.borrow().iter().any(|shown| shown.ends_with("--command=CREATE DATABASE \"oneuptimedb_restore_20261212120000\" OWNER \"app\" TEMPLATE template0 ENCODING 'UTF8'")));
    assert!(world
        .seen
        .borrow()
        .iter()
        .any(|shown| shown.contains("--exit-on-error --role=app --dbname=")));
    let restored = restore_with(
        &args(owner.path()),
        &World::with(&[
            ("valkey sh -s", failed(1, "Valkey did not answer PING.")),
            ("pg_roles", ok("true||0|true|")),
        ]),
        &[YES, ("VALKEY_HOST", "valkey")],
        "",
    )
    .await;
    assert!(
        restored
            .said
            .contains("Valkey did not answer, so the cached permissions were not cleared.")
            && restored.said.contains(
                "  - Only then is it named oneuptimedb: there is no such database now.\n"
            )
    );
    // What a new install has: OneUptime itself, and no Valkey.
    let restored = restore_with(
        &args(owner.path()),
        &World::with(&[("valkey sh -s", failed(1, "no such service: valkey"))]),
        &[YES],
        "",
    )
    .await;
    assert!(
        restored
            .said
            .contains("OneUptime runs without Valkey here, so the permissions it cached ended")
            && !restored.said.contains("Valkey did not answer")
            && !restored.warned.contains("no such service"),
        "{}{}",
        restored.said,
        restored.warned
    );
    let restored = restore_with(
        &args(owner.path()),
        &World::with(&[("valkey sh -s", ok(""))]),
        &[YES],
        "",
    )
    .await;
    assert!(restored
        .said
        .contains("Cleared 0 cached permission sets.\n"));
    let restored = restore_with(&args(owner.path()), &World::with(&[]), &[], "").await;
    assert!(restored
        .said
        .ends_with("Restore aborted. Nothing was changed.\n"));
    Ok(())
}

#[tokio::test]
async fn what_is_left_is_said_whatever_fails() -> TestResult {
    let folder = install("APP_TAG=18.7.0\n")?;
    let restored = restore_with(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &World::with(&[("compose stop", failed(1, ""))]),
        &[YES],
        "",
    )
    .await;
    assert!(restored.warned.contains("docker compose stop did not stop app ingress.\nClickHouse's oneuptime was not changed.\noneuptimedb was not changed.\n"), "{}", restored.warned);
    let relative = restore_with(
        &RestoreArgs {
            dump: Some("not/here.backup".into()),
            ..args(folder.path())
        },
        &World::with(&[]),
        &[YES],
        "",
    )
    .await;
    let here = std::path::absolute("not/here.backup")?;
    assert_eq!(
        relative.warned,
        format!(
            "Restore failed: backup file not found or empty: {}\n",
            here.display()
        )
    );
    assert!(relative.said.is_empty());
    let rollback = restore_with(
        &RestoreArgs {
            rollback: true,
            ..args(folder.path())
        },
        &World::with(&[]),
        &[YES],
        "",
    )
    .await;
    assert!(rollback
        .said
        .contains("set APP_TAG in config.env to 18.7.0, and run npm start."));
    let world = World::with(&[
        ("up --remove-orphans", failed(1, "")),
        ("#2 ps --services", ok("postgres\n")),
    ]);
    let restored = restore_with(&args(folder.path()), &world, &[YES], "").await;
    assert!(restored
        .warned
        .contains("The database from before the restore is back as oneuptimedb"));
    assert_eq!(world.ran("compose stop"), 1);
    let restored = restore_with(
        &args(folder.path()),
        &World::with(&[("ps --services", failed(1, ""))]),
        &[YES],
        "",
    )
    .await;
    assert!(restored
        .said
        .contains("OneUptime is not running: nothing to stop.\n"));
    Ok(())
}

/// How a dump's key check is read. pg_restore refuses to run when it is not told where to write.
const KEY_CHECK: &str = "/usr/bin/pg_restore --data-only --file=- --table=InstanceEncryptionKeyCheck --table=EncryptionSecretPendingRehash ";

#[tokio::test]
async fn pre_restore_encryption_secret_check_enforces_matching_and_rotation_keys() -> TestResult {
    let check_old = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-secret");
    let check_new = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "new-secret");
    let single_key_dump = format!(
        "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"rotationKeyCheck\") FROM stdin;\n1\t{check_new}\t\\N\n\\.\n"
    );

    // 1. Matching key succeeds without reminder and prints matching closing line.
    let folder = install("DATABASE_PASSWORD=pw\nENCRYPTION_SECRET=new-secret\n")?;
    let world = World::with(&[(KEY_CHECK, ok(&single_key_dump))]);
    let restored = restore_with(&args(folder.path()), &world, &[YES], "").await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    assert!(restored
        .said
        .contains("ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it."));
    assert!(restored
        .said
        .contains("ENCRYPTION_SECRET in config.env is this backup's key."));
    assert!(!restored
        .said
        .contains("Check that ENCRYPTION_SECRET in config.env is the one"));

    // 2. Wrong key aborts before touching PostgreSQL or stopping services, exiting 3.
    let wrong_folder = install("DATABASE_PASSWORD=pw\nENCRYPTION_SECRET=wrong-secret\n")?;
    let world = World::with(&[(KEY_CHECK, ok(&single_key_dump))]);
    let restored = restore_with(&args(wrong_folder.path()), &world, &[YES], "").await;
    assert_eq!(restored.code, 3, "{}{}", restored.said, restored.warned);
    assert!(restored.said.contains(
        "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env."
    ));
    assert!(restored
        .warned
        .contains("Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with."));
    assert_eq!(world.ran("compose stop"), 0);
    assert_eq!(world.ran("CREATE DATABASE"), 0);

    // 3. ALLOW_ENCRYPTION_SECRET_MISMATCH=true overrides mismatch and restores anyway.
    let world = World::with(&[(KEY_CHECK, ok(&single_key_dump))]);
    let restored = restore_with(
        &args(wrong_folder.path()),
        &world,
        &[YES, ("ALLOW_ENCRYPTION_SECRET_MISMATCH", "true")],
        "",
    )
    .await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    assert!(restored
        .said
        .contains("ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway."));

    // 4. Mid-rotation backup with only one key stops with exit 3 (from check exit 4).
    let rotation_dump = format!(
        "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"rotationKeyCheck\") FROM stdin;\n1\t{check_old}\t{check_new}\n\\.\nCOPY public.\"EncryptionSecretPendingRehash\" (\"_id\") FROM stdin;\nrow1\n\\.\n"
    );
    let one_key_folder = install("DATABASE_PASSWORD=pw\nENCRYPTION_SECRET=new-secret\n")?;
    let world = World::with(&[(KEY_CHECK, ok(&rotation_dump))]);
    let restored = restore_with(&args(one_key_folder.path()), &world, &[YES], "").await;
    assert_eq!(restored.code, 3, "{}{}", restored.said, restored.warned);
    assert!(restored
        .warned
        .contains("this backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold both of its keys."));
    assert_eq!(world.ran("compose stop"), 0);

    // 5. Mid-rotation backup with BOTH keys succeeds and prints pending rehash warning + closing line.
    let both_keys_folder = install(
        "DATABASE_PASSWORD=pw\nENCRYPTION_SECRET=new-secret\nENCRYPTION_SECRET_PREVIOUS=old-secret\n",
    )?;
    let world = World::with(&[(KEY_CHECK, ok(&rotation_dump))]);
    let restored = restore_with(&args(both_keys_folder.path()), &world, &[YES], "").await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    assert!(restored.said.contains(
        "This backup lists 1 password, API key or token not presented since its rotation"
    ));
    assert!(restored.said.contains(
        "ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS in config.env read this backup."
    ));

    // 6. --rollback on a pre-rotation dump ignores ENCRYPTION_SECRET_PREVIOUS and stops with exit 3.
    let pre_rotation_dump = format!(
        "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\") FROM stdin;\n1\t{check_old}\n\\.\n"
    );
    let world = World::with(&[(KEY_CHECK, ok(&pre_rotation_dump))]);
    let restored = restore_with(
        &RestoreArgs {
            rollback: true,
            ..args(both_keys_folder.path())
        },
        &world,
        &[YES],
        "",
    )
    .await;
    assert_eq!(restored.code, 3, "{}{}", restored.said, restored.warned);
    assert!(restored
        .said
        .contains("ENCRYPTION_SECRET_PREVIOUS was not tried."));

    // 7. ENCRYPTION_SECRET_FILE cannot be checked and continues with reminder.
    let file_folder = install("DATABASE_PASSWORD=pw\nENCRYPTION_SECRET_FILE=/run/secrets/enc\n")?;
    let world = World::with(&[(KEY_CHECK, ok(&single_key_dump))]);
    let restored = restore_with(&args(file_folder.path()), &world, &[YES], "").await;
    assert_eq!(restored.code, 0, "{}{}", restored.said, restored.warned);
    assert!(restored
        .said
        .contains("ENCRYPTION_SECRET is read from /run/secrets/enc"));
    assert_eq!(world.ran(KEY_CHECK), 0);
    Ok(())
}

/// Wraps [`World`] and invokes `interrupt.trigger()` when a matching command executes,
/// recording whether the interrupt controller was masked at that point.
struct InterruptingRunner<'a> {
    world: &'a World,
    interrupt: RestoreInterrupt,
    trigger_on: &'static str,
    fail_triggered: bool,
    fired: RefCell<bool>,
    masked_when_fired: RefCell<Option<bool>>,
}

impl Runner for InterruptingRunner<'_> {
    fn run(&self, command: &Command) -> Finished {
        let shown = command.shown();
        let should_fire = !*self.fired.borrow() && shown.contains(self.trigger_on);
        if should_fire {
            *self.fired.borrow_mut() = true;
            *self.masked_when_fired.borrow_mut() = Some(self.interrupt.is_masked());
            self.interrupt.trigger();
            if self.fail_triggered {
                self.world.seen.borrow_mut().push(shown);
                return Finished {
                    status: None,
                    ..Finished::default()
                };
            }
        }
        self.world.run(command)
    }
}

#[tokio::test]
async fn interrupted_restore_undoes_changes_and_exits_130() -> TestResult {
    // 1. Interrupted during pg_restore: drops <db>_restore_<time>, restarts stopped services, exits 130.
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let interrupt = RestoreInterrupt::new();
    let runner = InterruptingRunner {
        world: &world,
        interrupt: interrupt.clone(),
        trigger_on: "--no-owner",
        fail_triggered: true,
        fired: RefCell::new(false),
        masked_when_fired: RefCell::new(None),
    };
    let mut terminal = Terminal::answering("");
    let ctx = context(&runner, &[YES]);
    let code = run_with_interrupt(
        &args(folder.path()),
        &ctx,
        &mut terminal.console(),
        interrupt,
    )
    .await;
    assert_eq!(code, 130, "{}{}", terminal.said(), terminal.warned());
    assert_eq!(*runner.masked_when_fired.borrow(), Some(false));
    assert!(terminal
        .warned()
        .contains("It was stopped before it finished."));
    assert!(terminal
        .warned()
        .contains("The new database oneuptimedb_restore_20261212120000 was dropped."));
    assert!(terminal.warned().contains("oneuptimedb was not changed."));
    assert_eq!(
        world.ran("DROP DATABASE IF EXISTS \"oneuptimedb_restore_20261212120000\""),
        1
    );
    assert_eq!(world.ran("compose start app ingress"), 1);

    // 2. Interrupted during app migrate after ClickHouse switched: switches ClickHouse back, drops PG restore DB, restarts services, exits 130.
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let interrupt = RestoreInterrupt::new();
    let runner = InterruptingRunner {
        world: &world,
        interrupt: interrupt.clone(),
        trigger_on: "app migrate",
        fail_triggered: false,
        fired: RefCell::new(false),
        masked_when_fired: RefCell::new(None),
    };
    let mut terminal = Terminal::answering("");
    let ctx = context(&runner, &[YES]);
    let code = run_with_interrupt(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &ctx,
        &mut terminal.console(),
        interrupt,
    )
    .await;
    assert_eq!(code, 130, "{}{}", terminal.said(), terminal.warned());
    assert_eq!(*runner.masked_when_fired.borrow(), Some(false));
    assert!(terminal
        .warned()
        .contains("It was stopped before it finished."));
    assert!(terminal
        .warned()
        .contains("ClickHouse's oneuptime is back as it was, with its views, and the restored one was dropped."));
    assert!(terminal
        .warned()
        .contains("The new database oneuptimedb_restore_20261212120000 was dropped."));
    assert_eq!(world.ran("compose start app ingress"), 1);
    assert_eq!(world.ran("WITH ALLOW_CONNECTIONS false"), 0);

    // 3. Interrupted during ClickHouse rename switch: masked (`trap '' INT TERM`), switch finishes and restore succeeds.
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let interrupt = RestoreInterrupt::new();
    let runner = InterruptingRunner {
        world: &world,
        interrupt: interrupt.clone(),
        trigger_on: "RENAME DATABASE `oneuptime` TO",
        fail_triggered: false,
        fired: RefCell::new(false),
        masked_when_fired: RefCell::new(None),
    };
    let mut terminal = Terminal::answering("");
    let ctx = context(&runner, &[YES]);
    let code = run_with_interrupt(
        &RestoreArgs {
            with_clickhouse: true,
            ..args(folder.path())
        },
        &ctx,
        &mut terminal.console(),
        interrupt,
    )
    .await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    assert_eq!(*runner.masked_when_fired.borrow(), Some(true));

    // 4. Interrupted during PostgreSQL rename switch: masked (`trap '' INT TERM`), switch finishes and restore succeeds.
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let interrupt = RestoreInterrupt::new();
    let runner = InterruptingRunner {
        world: &world,
        interrupt: interrupt.clone(),
        trigger_on: "WITH ALLOW_CONNECTIONS false",
        fail_triggered: false,
        fired: RefCell::new(false),
        masked_when_fired: RefCell::new(None),
    };
    let mut terminal = Terminal::answering("");
    let ctx = context(&runner, &[YES]);
    let code = run_with_interrupt(
        &args(folder.path()),
        &ctx,
        &mut terminal.console(),
        interrupt,
    )
    .await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    assert_eq!(*runner.masked_when_fired.borrow(), Some(true));
    assert!(terminal.said().contains("Restore Completed:"));
    Ok(())
}
