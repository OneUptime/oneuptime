//! oneuptime backup, against the fake server and against PostgreSQL.

use std::fs;
use std::path::Path;

use ou_ops::backup::{run, BackupArgs};
use ou_ops::runner::Finished;
use tempfile::TempDir;

use crate::common::{Terminal, TestResult};
use crate::world::{context, failed, ok, Process, World};

const NAME: &str = "db-2026-12-12T1200Z-v18.7.0.backup";
/// What a dump leaves out while OneUptime runs.
const WITHOUT_QUEUE: &str = "--exclude-table-data=public.ou_jobs --exclude-table-data=public.ou_job_dead_letters --exclude-table-data=public.ou_job_list_items --exclude-table-data=public.ou_cron_leases --exclude-table-data=public.ou_incoming_request_lists --exclude-table-data=public.ou_incoming_requests --exclude-table-data=public.ou_kept_values --exclude-table-data=public.ou_kept_members --exclude-table-data=public.ou_copied_values --exclude-table-data=public.ou_waiting_telemetry --exclude-table-data=public.ou_stored_telemetry --exclude-table-data=public.ou_workflow_schedules --exclude-table-data=public.ou_emails_to_all_users_readers ";

pub fn install(config: &str) -> Result<TempDir, std::io::Error> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.env"), config)?;
    Ok(folder)
}

pub fn args(folder: &Path) -> BackupArgs {
    BackupArgs {
        folder: folder.to_path_buf(),
        ..BackupArgs::default()
    }
}

pub async fn backup(args: &BackupArgs, world: &World, process: &[(&str, &str)]) -> (i32, Terminal) {
    let mut terminal = Terminal::default();
    let context = context(world, process);
    let code = run(args, &context, &mut terminal.console()).await;
    (code, terminal)
}

#[tokio::test]
async fn it_dumps_as_backup_sh_dumps() -> TestResult {
    let folder = install("DATABASE_PASSWORD=pw\n")?;
    let world = World::with(&[]);
    let (code, terminal) = backup(&args(folder.path()), &world, &[]).await;
    let backups = folder.path().join("Backups");
    assert_eq!(code, 0);
    assert_eq!(
        terminal.said(),
        format!(
            "Starting backup....\nBackup completed successfully: {}\nReminder: back up config.env (especially ENCRYPTION_SECRET) separately. Without ENCRYPTION_SECRET, encrypted secrets in PostgreSQL cannot be decrypted after a restore.\nconfig.env has no ONEUPTIME_SECRET of its own, so OneUptime was not told about this backup. npm start sets one.\n",
            backups.join(NAME).display()
        )
    );
    assert!(world.seen.borrow().contains(&format!(
        "docker run --net=host --rm -e PGPASSWORD --volume={}:/var/lib/postgresql/data postgres:15 /usr/bin/pg_dump --format=custom {WITHOUT_QUEUE}--dbname=postgresql://postgres@localhost:5400/oneuptimedb --file=/var/lib/postgresql/data/{NAME}.partial",
        backups.display()
    )));
    assert!(backups.join(NAME).is_file());
    Ok(())
}

/// #17692: what waits in the queue has run by the time a backup is restored, and would run again.
/// With OneUptime stopped, as for a move to another server, it has not, and goes along.
#[tokio::test]
async fn what_waits_in_the_queue_is_in_a_backup_only_when_oneuptime_is_stopped() -> TestResult {
    for (running, is_left_out) in [
        (ok("app\npostgres\nclickhouse\n"), true),
        (ok("postgres\nclickhouse\n"), false),
        (failed(1, "no configuration file provided"), false),
    ] {
        let folder = install("DATABASE_PASSWORD=pw\n")?;
        let world = World::with(&[("ps --services", running)]);
        let (code, terminal) = backup(&args(folder.path()), &world, &[]).await;
        assert_eq!(code, 0, "{}", terminal.said());
        assert_eq!(world.ran("/usr/bin/pg_dump"), 1);
        assert_eq!(world.ran(WITHOUT_QUEUE), usize::from(is_left_out));
        assert_eq!(world.ran("--exclude-table-data"), usize::from(is_left_out));
    }
    Ok(())
}

#[tokio::test]
async fn it_keeps_the_days_config_env_says() -> TestResult {
    let folder = install("BACKUP_KEEP_DAYS=7\nDATABASE_BACKUP_DIRECTORY=kept\n")?;
    let kept = folder.path().join("kept");
    fs::create_dir_all(kept.join("clickhouse-2026-11-01T0000Z-v18.6.0"))?;
    for name in [
        "db-2026-11-01T0000Z-v18.6.0.backup",
        "db-2026-12-10T0000Z-v18.7.0.backup",
        "before-restore-2026-11-01T0000Z-v1.backup",
        "db-2026-11-02T0000Z-v1.backup.partial",
    ] {
        fs::write(kept.join(name), "x")?;
    }
    let old = fs::File::options()
        .write(true)
        .open(kept.join("db-2026-11-02T0000Z-v1.backup.partial"))?;
    old.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
    let (code, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!(code, 0);
    let said = terminal.said();
    assert!(said.contains("Deleted db-2026-11-01T0000Z-v18.6.0.backup: from more than BACKUP_KEEP_DAYS (7) days before this backup.\nDeleted clickhouse-2026-11-01T0000Z-v18.6.0, its ClickHouse export.\nDeleted db-2026-11-02T0000Z-v1.backup.partial: from more than BACKUP_KEEP_DAYS (7) days before this backup.\n"), "{said}");
    assert_eq!(
        ou_ops::dumps::names_in(&kept),
        vec![
            "before-restore-2026-11-01T0000Z-v1.backup",
            "db-2026-12-10T0000Z-v18.7.0.backup",
            NAME
        ]
    );
    for (days, line) in [("0", ""), ("x", "No backup was deleted: BACKUP_KEEP_DAYS is \"x\" in config.env, not a number of days (BACKUP_KEEP_DAYS=14 keeps two weeks).")] {
        let folder = install(&format!("BACKUP_KEEP_DAYS={days}\n"))?;
        fs::create_dir_all(folder.path().join("Backups"))?;
        fs::write(folder.path().join("Backups/db-2020-01-01T0000Z-v1.backup"), "x")?;
        let (_, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
        assert!(terminal.said().contains(line));
        assert!(folder.path().join("Backups/db-2020-01-01T0000Z-v1.backup").is_file());
    }
    Ok(())
}

/// #19240: ClickHouse keeps a `File(...)` backup in its own volume, where nothing but this
/// deletes it.
#[tokio::test]
async fn a_deleted_dump_takes_its_native_clickhouse_backup_with_it() -> TestResult {
    let records = [
        (
            "2026-11-01T0000Z-v18.6.0",
            "engine=File\ndestination=File('clickhouse-2026-11-01T0000Z-v18.6.0/')\n",
        ),
        ("2026-11-02T0000Z-v18.6.0", "engine=S3\n"),
        (
            "2026-11-03T0000Z-v18.6.0",
            "engine=Disk\ndestination=Disk('backups', 'a')\n",
        ),
        (
            "2026-11-04T0000Z-v18.6.0",
            "engine=File\ndestination=File('../a')\n",
        ),
        // Made less than BACKUP_KEEP_DAYS days ago: kept, with its native backup.
        (
            "2026-12-10T0000Z-v18.7.0",
            "engine=File\ndestination=File('clickhouse-2026-12-10T0000Z-v18.7.0/')\n",
        ),
    ];
    let path = "/var/lib/clickhouse/backups/clickhouse-2026-11-01T0000Z-v18.6.0";
    let its = "its native ClickHouse backup, File('clickhouse-2026-11-01T0000Z-v18.6.0/')";
    let not_running = "service \"clickhouse\" is not running";
    for (world, url, said_of_it, warned, removals) in [
        (World::with(&[]), None, format!("Deleted {its}."), "", 1),
        (
            World::with(&[("exec -T clickhouse rm", failed(1, not_running))]),
            None,
            format!("Could not delete {its}: delete it with docker compose exec clickhouse rm -rf {path}"),
            not_running,
            1,
        ),
        (
            World::with(&[]),
            Some("http://127.0.0.1:1".to_string()),
            format!("Its native ClickHouse backup, File('clickhouse-2026-11-01T0000Z-v18.6.0/'), was not deleted: ClickHouse is asked at a URL (--clickhouse-url), and only the server it runs on can delete it. Delete {path} there."),
            "",
            0,
        ),
    ] {
        let folder = install("")?;
        let backups = folder.path().join("Backups");
        for (name, record) in records {
            let export = backups.join(format!("clickhouse-{name}"));
            fs::create_dir_all(&export)?;
            fs::write(export.join("native-backup.txt"), record)?;
            fs::write(backups.join(format!("db-{name}.backup")), "x")?;
        }
        let given = BackupArgs {
            clickhouse_url: url,
            ..args(folder.path())
        };
        let (code, terminal) = backup(&given, &world, &[]).await;
        assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
        let said = terminal.said();
        assert!(
            said.contains(&format!("Deleted db-2026-11-01T0000Z-v18.6.0.backup: from more than BACKUP_KEEP_DAYS (14) days before this backup.\n{said_of_it}\nDeleted clickhouse-2026-11-01T0000Z-v18.6.0, its ClickHouse export.\n")),
            "{said}"
        );
        assert_eq!(said.matches("native ClickHouse backup").count(), 1, "{said}");
        assert_eq!(terminal.warned().trim_end(), warned);
        let removed: Vec<String> = world
            .seen
            .borrow()
            .iter()
            .filter(|shown| shown.contains("clickhouse rm "))
            .cloned()
            .collect();
        assert_eq!(
            removed,
            vec![format!("docker compose exec -T clickhouse rm -rf -- {path}"); removals]
        );
        assert_eq!(
            ou_ops::dumps::names_in(&backups),
            vec![
                "clickhouse-2026-12-10T0000Z-v18.7.0",
                "db-2026-12-10T0000Z-v18.7.0.backup",
                NAME
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn it_says_why_a_backup_failed() -> TestResult {
    let cases: [(&[(&str, Finished)], &str); 3] = [
        (&[("pg_dump", failed(2, "pg_dump: error: connection refused"))], "Backup failed: pg_dump exited with 2. Check the DATABASE_BACKUP_* settings in config.env, that OneUptime's PostgreSQL is running, and that your user can run docker.\n"),
        (&[("pg_dump", ok(""))], "Backup failed: pg_dump exited with 0."),
        (&[("df -Pk", ok("Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 1000 999 1 99% /\n"))], "Backup refused: "),
    ];
    for (overrides, line) in cases {
        let folder = install("")?;
        fs::create_dir_all(folder.path().join("Backups"))?;
        fs::write(
            folder
                .path()
                .join("Backups/db-2026-12-11T0000Z-v18.7.0.backup"),
            vec![b'x'; 10_000],
        )?;
        let (code, terminal) = backup(&args(folder.path()), &World::with(overrides), &[]).await;
        assert_eq!(code, 1);
        assert!(terminal.said().contains(line), "{}", terminal.said());
    }
    let folder = install("")?;
    fs::create_dir_all(folder.path().join("Backups").join(NAME))?;
    let (code, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!(code, 1);
    assert!(terminal.said().contains(&format!(
        "Backup failed: pg_dump finished, but {NAME}.partial could not be renamed to {NAME}."
    )));
    let folder = install("DATABASE_BACKUP_DIRECTORY=config.env/Backups\n")?;
    let (code, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!(code, 1);
    assert!(terminal.warned().starts_with("Backup failed: "));
    Ok(())
}

#[tokio::test]
async fn it_never_runs_beside_another_backup() -> TestResult {
    let folder = install("")?;
    fs::write(folder.path().join("backup.sh"), "#!/bin/bash\n")?;
    let held = fs::File::open(folder.path().join("backup.sh"))?;
    held.lock()?;
    let (code, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!((code, terminal.said().as_str()), (1, "Backup not started: another backup of this OneUptime is running. Run it again once that one has finished.\n"));
    held.unlock()?;
    let (code, _) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!(code, 0);
    Ok(())
}

#[tokio::test]
async fn a_scheduled_backup_waits_for_postgresql_and_logs() -> TestResult {
    let folder = install("")?;
    let log = folder.path().join("Backups/backup.log");
    fs::create_dir_all(folder.path().join("Backups"))?;
    fs::write(&log, vec![b'x'; 1_048_577])?;
    let world = World::with(&[("--command=SELECT 1", failed(2, "no answer"))]);
    let scheduled = BackupArgs {
        scheduled: true,
        ..args(folder.path())
    };
    let (code, terminal) = backup(&scheduled, &world, &[]).await;
    assert_eq!((code, terminal.said().as_str()), (0, ""));
    let logged = fs::read_to_string(&log)?;
    assert!(logged.starts_with("\n2026-12-12T12:00:00Z The backup npm start scheduled (BACKUP_SCHEDULE in config.env):\nStarting backup....\nPostgreSQL has not answered for ten minutes. Backing up anyway, to say what fails.\n"), "{logged}");
    assert_eq!(world.ran("--command=SELECT 1"), 41);
    assert_eq!(world.ran("pg_database_size"), 1);
    assert!(folder.path().join("Backups/backup.log.1").is_file());
    let (code, terminal) = backup(
        &scheduled,
        &World::with(&[]),
        &[("ONEUPTIME_BACKUP_LOGGED", "1")],
    )
    .await;
    assert_eq!(code, 0);
    assert!(terminal.said().starts_with("Starting backup....\n"));
    fs::remove_file(&log)?;
    fs::create_dir(&log)?;
    let (code, terminal) = backup(&scheduled, &World::with(&[]), &[]).await;
    assert_eq!(code, 0);
    assert!(terminal.said().starts_with("Starting backup....\n"));
    Ok(())
}

#[tokio::test]
async fn it_exports_clickhouse_and_copies_offsite_and_native_backups() -> TestResult {
    let offsite_dir = tempfile::tempdir()?;
    let folder = install(&format!(
        "BACKUP_OFFSITE_DESTINATION={}\n",
        offsite_dir.path().display()
    ))?;
    let with = BackupArgs {
        with_clickhouse: true,
        ..args(folder.path())
    };
    let world = World::with(&[]);
    let (code, terminal) = backup(&with, &world, &[]).await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    let said = terminal.said();
    assert!(
        said.contains("ClickHouse backup completed successfully: "),
        "{said}"
    );
    assert!(said.contains("Copied off this server: "), "{said}");
    assert!(offsite_dir.path().join(NAME).is_file());
    assert!(offsite_dir
        .path()
        .join("clickhouse-2026-12-12T1200Z-v18.7.0/Monitor.ddl")
        .is_file());
    let export = folder
        .path()
        .join("Backups/clickhouse-2026-12-12T1200Z-v18.7.0");
    assert_eq!(
        ou_ops::dumps::names_in(&export),
        vec!["Log.ddl", "Log.native", "Monitor.ddl", "Monitor.native"]
    );
    assert!(world.seen.borrow().iter().any(|shown| shown == "docker compose exec -T -e CLICKHOUSE_PASSWORD clickhouse clickhouse-client --host=127.0.0.1 --user=default --query=SELECT * FROM `oneuptime`.`Monitor` FORMAT Native"));
    // Native ClickHouse backup error cases + invalid database/URL
    let cases: [(&str, Process<'_>, &str); 4] = [
        ("", &[("CLICKHOUSE_NATIVE_BACKUP", "true")], "CLICKHOUSE_BACKUP_DESTINATION is empty"),
        ("", &[("BACKUP_CLICKHOUSE", "true"), ("CLICKHOUSE_BACKUP_DESTINATION", "BadEngine('x')")], "destination is not one BACKUP DATABASE takes"),
        ("", &[("BACKUP_CLICKHOUSE", "true"), ("CLICKHOUSE_DATABASE", "bad-name")], "ClickHouse backup failed: CLICKHOUSE_DATABASE is \"bad-name\" in config.env, and backup.sh takes a name of letters, digits and _ only."),
        ("http://[bad", &[("BACKUP_CLICKHOUSE", "true")], "ClickHouse backup failed: --clickhouse-url http://[bad is not a URL."),
    ];
    for (url, process, line) in cases {
        let folder = install("")?;
        let given = BackupArgs {
            clickhouse_url: Some(url.to_string()).filter(|url| !url.is_empty()),
            ..args(folder.path())
        };
        let (code, terminal) = backup(&given, &World::with(&[]), process).await;
        assert_eq!(code, 1);
        assert!(
            format!("{}{}", terminal.said(), terminal.warned()).contains(line),
            "{}{}",
            terminal.said(),
            terminal.warned()
        );
    }
    // Native ClickHouse backup happy path via File(...)
    let folder = install("")?;
    let native = BackupArgs {
        clickhouse_native_backup: Some("File('clickhouse-{BACKUP}/')".to_string()),
        ..args(folder.path())
    };
    let native_world = World::with(&[
        ("sum(bytes_on_disk)", ok("1000\n")),
        ("system.disks", ok("1000000\n")),
        (
            "BACKUP DATABASE",
            ok("11111111-2222-3333-4444-555555555555\tCREATING_BACKUP\n"),
        ),
        ("system.backups", ok("BACKUP_CREATED\t\n")),
    ]);
    let (code, terminal) = backup(&native, &native_world, &[]).await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    assert!(terminal
        .said()
        .contains("ClickHouse native backup completed successfully (File)."));
    let record = fs::read_to_string(
        folder
            .path()
            .join("Backups/clickhouse-2026-12-12T1200Z-v18.7.0/native-backup.txt"),
    )?;
    assert!(record.contains("destination=File('clickhouse-2026-12-12T1200Z-v18.7.0/')\n"));

    let (code, terminal) = backup(
        &with,
        &World::with(&[("system.tables", failed(1, "down"))]),
        &[],
    )
    .await;
    assert_eq!(code, 1);
    assert!(terminal
        .said()
        .contains("ClickHouse backup failed: could not list tables in database oneuptime."));
    Ok(())
}

#[tokio::test]
async fn it_checks_that_the_dump_restores() -> TestResult {
    let folder =
        install("BACKUP_VERIFY=weekly\nONEUPTIME_SECRET=key\nONEUPTIME_HTTP_PORT=127.0.0.1:1\n")?;
    let world = World::with(&[]);
    let (code, terminal) = backup(&args(folder.path()), &world, &[]).await;
    assert_eq!(code, 0, "{}", terminal.said());
    let said = terminal.said();
    assert!(said.contains(&format!("Restore check passed: {NAME} restored in 0 s, with 2 projects. The scratch PostgreSQL is removed.\nOneUptime did not answer at http://127.0.0.1:1 (ECONNREFUSED)")), "{said}");
    assert_eq!(
        fs::read_to_string(folder.path().join("Backups/.restore-checked"))?,
        format!("{}\n", crate::world::noon().timestamp())
    );
    let (_, again) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert!(!again.said().contains("Restore check"));
    let (code, terminal) = backup(
        &BackupArgs {
            verify: true,
            ..args(folder.path())
        },
        &World::with(&[("pg_restore", failed(1, "bad"))]),
        &[],
    )
    .await;
    assert_eq!(code, 1);
    assert!(terminal
        .said()
        .contains("Restore check failed: pg_restore stopped with 1"));
    let folder = install("BACKUP_VERIFY=sometimes\n")?;
    let (code, terminal) = backup(&args(folder.path()), &World::with(&[]), &[]).await;
    assert_eq!(code, 0);
    assert!(terminal.said().contains("No weekly restore check: BACKUP_VERIFY is \"sometimes\" in config.env, which is neither weekly nor empty.\n"));
    Ok(())
}
