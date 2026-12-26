//! The pieces backup and restore share: dumps, Compose, the install, the
//! report to OneUptime and the restore check.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_ops::compose::{compose, compose_file_of, words};
use ou_ops::dumps::*;
use ou_ops::install::{Context, Install};
use ou_ops::postgres::{postgres_image, PgTools};
use ou_ops::report::{describe_answer, outcome_of, tell, Ran};
use ou_ops::settings::{Environment, Settings};
use ou_ops::verify::{human_seconds, is_due, mark_passed, verify_dump, MARK};
use serde_json::json;

use crate::common::{serve, Terminal, TestResult};
use crate::world::{context, failed, noon, ok, World};

fn env_of(config: &str) -> Environment {
    Environment::new(Settings::parse(config), HashMap::new())
}

#[test]
fn dumps_are_named_and_dated_as_backup_sh_names_them() {
    let dated = dated_name("db-2026-12-12T0930Z-v18.7.0+b_1.backup");
    assert_eq!(
        dated.map(|dated| (dated.prefix, dated.stamp, dated.day, dated.version)),
        Some((
            "db".to_string(),
            "2026-12-12T0930".to_string(),
            "12".to_string(),
            "18.7.0+b_1".to_string()
        ))
    );
    assert_eq!(
        dated_name("before-restore-2026-12-12T0930Z-vunknown.backup").map(|dated| dated.prefix),
        Some("before-restore".to_string())
    );
    for bad in [
        "db-2026-12-12T0930Z-v.backup",
        "db-2026-12-12T0930Z-v-x.backup",
        "db-2026-12-12X0930Z-v1.backup",
        "db-2026-1a-12T0930Z-v1.backup",
        "db-2026-12-12T0930Z-v1",
        "x-2026-12-12T0930Z-v1.backup",
        "db-2026-12-12T0930-v1.backup",
        "db-2026-12-12T09300Z-v1.backup",
        "db-2026-12-12T0930Z-v1 2.backup",
    ] {
        assert!(dated_name(bad).is_none(), "{bad}");
    }
    assert_eq!(day_name("db-07.backup"), Some("07".to_string()));
    assert!(
        day_name("db-32.backup").is_none()
            && day_name("db-00.backup").is_none()
            && day_name("db-7.backup").is_none()
            && day_name("db-+7.backup").is_none()
            && day_name("dx-07.backup").is_none()
    );
    assert_eq!(
        dump_name("2026-12-12T0930", "", "db"),
        "db-2026-12-12T0930Z-vunknown.backup"
    );
    assert_eq!(stamp_of(noon()), "2026-12-12T1200");
    assert!(
        is_named_by_backup("db-07.backup")
            && is_named_by_backup("db-2026-12-12T0930Z-v1.backup")
            && !is_named_by_backup("before-restore-2026-12-12T0930Z-v1.backup")
    );
    assert_eq!(
        (
            day_of_month("db-2026-12-03T0930Z-v1.backup"),
            day_of_month("db-09.backup"),
            day_of_month("x")
        ),
        (Some("03".to_string()), Some("09".to_string()), None)
    );
    assert_eq!(
        (
            clickhouse_folder("db-2026-12-03T0930Z-v1.backup"),
            clickhouse_folder("other")
        ),
        (
            "clickhouse-2026-12-03T0930Z-v1".to_string(),
            "clickhouse-other".to_string()
        )
    );
    assert_eq!(
        (
            version_of("db-2026-12-03T0930Z-v1.2.backup"),
            version_of("db-2026-12-03T0930Z-vunknown.backup")
        ),
        (Some("1.2".to_string()), None)
    );
    assert_eq!(
        (
            release_of("18.7.0-rc1"),
            release_of("18"),
            release_of("18.x"),
            release_of("1234567890.1")
        ),
        (Some("18.7.0".to_string()), None, None, None)
    );
    assert!(
        version_is_newer("18.10.0", "18.9.9")
            && version_is_newer("18.7.1", "18.7")
            && !version_is_newer("18.7", "18.7.0")
            && !version_is_newer("18.6.0", "18.7.0")
            && !version_is_newer("x", "1.0")
    );
    assert_eq!(
        (
            days_from_civil(1970, 1, 1),
            days_from_civil(2000, 2, 29),
            days_from_civil(-1, 12, 31)
        ),
        (0, 11_016, -719_529)
    );
    assert_eq!(
        (
            day_of("1970-01-02T0000"),
            minutes_of("1970-01-02T0130"),
            day_of("x")
        ),
        (1, 1530, days_from_civil(0, 0, 0))
    );
    assert_eq!(
        [
            0,
            1023,
            1024,
            1536,
            1_048_576,
            1_073_741_824,
            1_099_511_627_776,
            2_251_799_813_685_248
        ]
        .map(human_size),
        [
            "0 bytes",
            "1023 bytes",
            "1.0 KB",
            "1.5 KB",
            "1.0 MB",
            "1.0 GB",
            "1.0 TB",
            "2048.0 TB"
        ]
    );
    assert_eq!(
        [-1, 0, 1, 59, 60, 61, 2879, 2880].map(human_age),
        [
            "dated later than now: check this server's clock",
            "less than a minute old",
            "1 minute old",
            "59 minutes old",
            "1 hour old",
            "1 hour old",
            "47 hours old",
            "2 days old"
        ]
    );
    assert_eq!(
        clean_version(&format!("18.7.0 rc/1{}", "9".repeat(40))).len(),
        40
    );
    assert_eq!(
        (
            package_version("{\n  \"name\": \"x\",\n  \"version\" : \"18.7.0\",\n"),
            package_version("{ \"version\": \"1\" }"),
            package_version("\"version\": \"open")
        ),
        (Some("18.7.0".to_string()), None, None)
    );
}

#[test]
fn folders_of_dumps_are_listed_newest_first_and_described() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    for name in [
        "db-2026-12-10T0000Z-v1.backup",
        "db-2026-12-11T0000Z-v2.backup",
        "db-05.backup",
        "db-empty.backup",
        "db-a b.backup",
        "notes.txt",
    ] {
        fs::write(
            path.join(name),
            if name.contains("empty") { "" } else { "dump" },
        )?;
    }
    fs::create_dir(path.join("db-dir.backup"))?;
    let legacy = fs::File::options()
        .write(true)
        .open(path.join("db-05.backup"))?;
    legacy.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
    assert_eq!(
        newest_first(path),
        vec![
            "db-2026-12-11T0000Z-v2.backup",
            "db-2026-12-10T0000Z-v1.backup",
            "db-05.backup"
        ]
    );
    assert_eq!(made_at(path, "db-05.backup"), "1970-01-01T0000");
    assert_eq!(
        describe(path, "db-2026-12-11T0000Z-v2.backup", noon()),
        "2026-12-11 00:00 UTC, 36 hours old, 4 bytes, made by OneUptime 2"
    );
    assert_eq!(describe(path, "db-05.backup", noon()), "1970-01-01 00:00 UTC, 20799 days old, 4 bytes, its name does not say which OneUptime made it");
    assert!(names_in(&path.join("gone")).is_empty());
    Ok(())
}

#[test]
fn room_is_what_the_last_dump_needs_and_what_a_schedule_keeps_free() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    let df = |free_kb: u64| {
        World::with(&[("df -Pk", ok(&format!("Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/x 1000000 0 {free_kb} 0% /\n")))])
    };
    assert_eq!(
        disk_space(&World::with(&[("df", failed(1, ""))]), path),
        None
    );
    assert_eq!(disk_space(&df(5), path), Some((1_024_000_000, 5120)));
    assert_eq!(reserve_bytes(&df(5), path), 102_400_000);
    assert_eq!(reserve_bytes(&World::with(&[("df", ok(""))]), path), 0);
    assert!(have_room(&World::with(&[("df", ok(""))]), path, 0, None).is_ok());
    let first = have_room(&df(1), path, 0, Some(5000))
        .err()
        .unwrap_or_default();
    assert_eq!(first, format!("{} has 1.0 KB free, and the database is 4.9 KB, which its first dump could need, and a scheduled backup leaves 0 bytes free on the disk besides, so that it never fills the disk the database lives on. Once npm run backup has made a dump here, scheduled backups go by its size instead.", path.display()));
    let none = have_room(&df(1), path, 2048, None)
        .err()
        .unwrap_or_default();
    assert!(none.ends_with("has 1.0 KB free, and a scheduled backup leaves 2.0 KB free on the disk besides its dump, so that it never fills the disk the database lives on."));
    fs::write(path.join("db-2026-12-11T0000Z-v2.backup"), vec![b'x'; 5000])?;
    let unscheduled = have_room(&df(1), path, 0, None).err().unwrap_or_default();
    assert!(unscheduled.ends_with("has 1.0 KB free, and the last dump, db-2026-12-11T0000Z-v2.backup, is 4.9 KB, so the next one needs about 5.9 KB: its size and a fifth more, so that it does not fill the disk."));
    let scheduled = have_room(&df(1), path, 2048, None)
        .err()
        .unwrap_or_default();
    assert!(scheduled.ends_with("a scheduled backup leaves 2.0 KB free on the disk besides, so that it never fills the disk the database lives on."));
    assert!(have_room(&df(100), path, 0, None).is_ok());
    Ok(())
}

#[test]
fn pruning_says_what_it_could_not_delete() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    let locked = path.join("locked");
    fs::create_dir_all(locked.join("clickhouse-2026-11-01T0000Z-v1/tables"))?;
    fs::write(
        locked.join("clickhouse-2026-11-01T0000Z-v1/tables/a.ddl"),
        "x",
    )?;
    fs::write(locked.join("db-2026-11-01T0000Z-v1.backup"), "x")?;
    fs::create_dir_all(locked.join("clickhouse-2026-11-01T0000Z-v1.partial"))?;
    fs::write(locked.join("db-2026-12-12T1200Z-v1.backup"), "x")?;
    fs::set_permissions(
        locked.join("clickhouse-2026-11-01T0000Z-v1/tables"),
        fs::Permissions::from_mode(0o500),
    )?;
    let mut terminal = Terminal::default();
    prune(
        &locked,
        7,
        "db-2026-12-12T1200Z-v1.backup",
        &|_, _| {},
        &mut terminal.console(),
    );
    fs::set_permissions(
        locked.join("clickhouse-2026-11-01T0000Z-v1/tables"),
        fs::Permissions::from_mode(0o700),
    )?;
    assert_eq!(terminal.said(), "Deleted db-2026-11-01T0000Z-v1.backup: from more than BACKUP_KEEP_DAYS (7) days before this backup.\nCould not delete clickhouse-2026-11-01T0000Z-v1, its ClickHouse export.\n");
    assert!(!locked
        .join("clickhouse-2026-11-01T0000Z-v1.partial")
        .exists());
    fs::write(locked.join("db-2026-11-02T0000Z-v1.backup"), "x")?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500))?;
    let mut terminal = Terminal::default();
    prune(
        &locked,
        7,
        "db-2026-12-12T1200Z-v1.backup",
        &|_, _| {},
        &mut terminal.console(),
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700))?;
    assert_eq!(terminal.said(), "Could not delete db-2026-11-02T0000Z-v1.backup, from more than BACKUP_KEEP_DAYS (7) days before this backup.\n");
    Ok(())
}

#[test]
fn compose_reads_the_files_with_config_sh_names() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    let of = |config: &str| compose_file_of(&env_of(config), path);
    assert_eq!(of(""), None);
    assert_eq!(
        of("COMPOSE_FILE=  \nONEUPTIME_COMPOSE_OVERLAY=none\n"),
        None
    );
    assert_eq!(
        of("ONEUPTIME_COMPOSE_OVERLAY=low-ram\n").as_deref(),
        Some("docker-compose.yml:docker-compose.low-ram.yml")
    );
    assert_eq!(
        of("ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=a.yml:./docker-compose.yml:b.yml\n")
            .as_deref(),
        Some("a.yml:./docker-compose.yml:docker-compose.low-ram.yml:b.yml")
    );
    assert_eq!(
        of("ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=a.yml\n").as_deref(),
        Some("a.yml:docker-compose.low-ram.yml")
    );
    assert_eq!(
        of("ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=x\\docker-compose.low-ram.yml\n")
            .as_deref(),
        Some("x\\docker-compose.low-ram.yml")
    );
    fs::write(path.join("docker-compose.override.yml"), "")?;
    assert_eq!(
        of("COMPOSE_FILE=a.yml;b.yml\nCOMPOSE_PATH_SEPARATOR=;\n").as_deref(),
        Some("a.yml;b.yml;docker-compose.override.yml")
    );
    assert_eq!(
        of("COMPOSE_FILE=a.yml:compose.override.yml\n").as_deref(),
        Some("a.yml:compose.override.yml")
    );
    let command = compose(
        path,
        &env_of(
            "ONEUPTIME_COMPOSE_OVERLAY=low-ram
X=1
",
        ),
        &words(&["ps"]),
    );
    assert_eq!(command.shown(), "docker compose ps");
    assert!(command.env.contains(&(
        "COMPOSE_FILE".to_string(),
        "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml".to_string()
    )));
    assert!(
        command.env.contains(&("X".to_string(), "1".to_string()))
            && command.cwd.as_deref() == Some(path)
    );
    Ok(())
}

#[test]
fn the_install_is_read_as_with_config_sh_exports_it() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    fs::write(path.join("config.env"), "DATABASE_PASSWORD=pw\nDATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}\nDATABASE_RESTORE_PASSWORD=own\n")?;
    let install = Install::load(
        path,
        HashMap::from([("DATABASE_PUBLISHED_PORT".to_string(), "5500".to_string())]),
    );
    assert_eq!(
        (
            install.password("DATABASE_BACKUP_PASSWORD"),
            install.password("DATABASE_RESTORE_PASSWORD"),
            install.password("NONE")
        ),
        ("pw".to_string(), "own".to_string(), "pw".to_string())
    );
    let target = install.target("BACKUP", "localhost");
    assert_eq!(
        (target.url(), target.url_of("x")),
        (
            "postgresql://postgres@localhost:5500/oneuptimedb".to_string(),
            "postgresql://postgres@localhost:5500/x".to_string()
        )
    );
    assert_eq!(install.directory(""), path.join("Backups"));
    assert_eq!(install.directory("./b/c"), path.join("b/c"));
    assert_eq!(install.directory("b"), path.join("b"));
    assert_eq!(
        install.directory("/srv/b"),
        std::path::PathBuf::from("/srv/b")
    );
    assert_eq!(install.directory("/Backups"), path.join("Backups"));
    assert_eq!(
        Install::load(&path.join("gone"), HashMap::new())
            .env
            .get("DATABASE_PASSWORD"),
        None
    );
    let mut install_without = Install::load(path, HashMap::new());
    assert_eq!(
        install_without.installed_version(&World::with(&[])),
        "18.7.0"
    );
    assert_eq!(
        install_without.installed_version(&World::with(&[("docker inspect", failed(1, ""))])),
        ""
    );
    fs::write(
        path.join("package.json"),
        "{\n  \"version\": \"18.6.0\"\n}\n",
    )?;
    install_without.folder = path.to_path_buf();
    assert_eq!(
        install_without.installed_version(&World::with(&[("docker inspect", ok("[]\n"))])),
        "18.6.0"
    );
    let world = World::with(&[]);
    let shown = format!("{:?}", context(&world, &[]));
    assert!(shown.starts_with("Context { now: "));
    let here = Context::of_this_server();
    assert!(here.process.contains_key("PATH") || here.process.is_empty());
    assert_eq!(
        postgres_image(&env_of("IMAGE_REGISTRY=r.io\nPOSTGRES_VERSION=17\n")),
        "r.io/postgres:17"
    );
    assert_eq!(
        PgTools::of(&env_of(""), Some(path)),
        PgTools::Local {
            folder: path.to_path_buf()
        }
    );
    Ok(())
}

#[tokio::test]
async fn oneuptime_is_told_how_the_backup_went() -> TestResult {
    let ran = Ran {
        status: 0,
        size: Some(10),
        clickhouse: "ok".into(),
        offsite: "skipped".into(),
        verified: "ok".into(),
        verify_seconds: Some(3),
        verify_weekly: true,
        ..Ran::default()
    };
    assert_eq!(
        outcome_of(&ran),
        json!({"succeeded": true, "sizeInBytes": 10, "clickhouse": "ok", "offsite": "skipped", "verified": "ok", "verifySeconds": 3, "verifyWeekly": true})
    );
    let refused = Ran {
        status: 1,
        refused: true,
        clickhouse: "skipped".into(),
        offsite: "skipped".into(),
        ..Ran::default()
    };
    assert_eq!(
        outcome_of(&refused),
        json!({"succeeded": false, "sizeInBytes": null, "clickhouse": "skipped", "refused": "no-room", "offsite": "skipped"})
    );
    let unchecked = Ran {
        verified: "unchecked".into(),
        verify_seconds: Some(3),
        ..ran.clone()
    };
    assert!(outcome_of(&unchecked).get("verifySeconds").is_none());
    let answered = |status: u16| {
        Ok(ou_ops::http::Answer {
            status,
            body: String::new(),
            json: None,
        })
    };
    let line = |outcome: serde_json::Value, status: u16| {
        describe_answer(&answered(status), &outcome, "http://x").1
    };
    let base = json!({"succeeded": true});
    for (outcome, said) in [
        (
            json!({"succeeded": false, "refused": "no-room"}),
            "for lack of disk space",
        ),
        (json!({"succeeded": false}), "that this backup failed:"),
        (
            json!({"succeeded": true, "clickhouse": "failed"}),
            "the ClickHouse part of this backup failed",
        ),
        (
            json!({"succeeded": true, "verified": "failed"}),
            "does not restore",
        ),
        (
            json!({"succeeded": true, "offsite": "failed"}),
            "copying it off the server failed",
        ),
        (
            json!({"succeeded": true, "verified": "unchecked"}),
            "its restore check could not run",
        ),
        (
            json!({"succeeded": true, "verified": "ok"}),
            "and that it restores",
        ),
        (
            json!({"succeeded": true, "offsite": "clickhouse-not-copied"}),
            "stays where ClickHouse wrote it",
        ),
        (base.clone(), "shows when the last one finished"),
    ] {
        assert!(line(outcome, 200).contains(said), "{said}");
    }
    assert!(line(base.clone(), 404).starts_with("This OneUptime does not record backups yet"));
    assert_eq!(line(base.clone(), 401), "OneUptime did not accept ONEUPTIME_SECRET from config.env (HTTP 401), so it was not told about this backup. Run npm run doctor to see why.");
    assert_eq!(
        line(base.clone(), 502),
        "OneUptime could not record this backup (HTTP 502). Run npm run doctor to see why."
    );
    let router = Router::new().route(
        "/api/admin/health/backup-run",
        post(|headers: axum::http::HeaderMap, body: String| async move {
            let keyed = headers
                .get(ou_http_kit::cluster_key::CLUSTER_KEY_HEADER)
                .and_then(|value| value.to_str().ok())
                == Some("key%20one");
            let host = headers
                .get("host")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string();
            match (
                keyed,
                host.starts_with("localhost:"),
                body.contains("\"succeeded\":true"),
            ) {
                (true, true, true) => StatusCode::OK,
                _ => StatusCode::BAD_REQUEST,
            }
        }),
    );
    let address = serve(router).await?;
    let env = env_of(&format!(
        "ONEUPTIME_SECRET=key one\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\n",
        address.port()
    ));
    assert_eq!(tell(&env, &ran).await, "OneUptime was told about this backup, and that it restores: Server Setup in the Admin Dashboard shows when it was checked.");
    assert!(tell(
        &env_of(&format!(
            "ONEUPTIME_SECRET={}\n",
            crate::common::placeholder()
        )),
        &ran
    )
    .await
    .starts_with("config.env has no ONEUPTIME_SECRET of its own"));
    assert!(
        tell(&env_of("ONEUPTIME_SECRET=k\nONEUPTIME_HTTP_PORT=x\n"), &ran)
            .await
            .contains("at http://localhost (")
    );
    Ok(())
}

#[test]
fn the_restore_check_runs_in_a_scratch_postgresql() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    assert!(is_due(path, 0));
    mark_passed(path, 1000);
    assert_eq!(fs::read_to_string(path.join(MARK))?, "1000\n");
    assert!(!is_due(path, 1000 + 561_599) && is_due(path, 1000 + 561_600));
    assert_eq!(
        (human_seconds(59), human_seconds(60), human_seconds(61)),
        ("59 s".to_string(), "1 min".to_string(), "2 min".to_string())
    );
    fs::write(path.join("db.backup"), "dump")?;
    let docker = PgTools::of(&env_of(""), None);
    let check = |world: &World, config: &str, size: Option<u64>| {
        let mut terminal = Terminal::default();
        let checked = verify_dump(
            &context(world, &[]),
            &env_of(config),
            &docker,
            path,
            "db.backup",
            size,
            &mut terminal.console(),
        );
        (checked.outcome, terminal.said())
    };
    let world = World::with(&[("rm --force", failed(1, ""))]);
    let (outcome, said) = check(&world, "IMAGE_REGISTRY=r.io\n", None);
    assert_eq!(outcome, "ok");
    assert!(said.starts_with("The scratch PostgreSQL leftover1 could not be removed. Remove it with: docker rm --force --volumes leftover1\nChecking that db.backup restores"), "{said}");
    assert!(world.seen.borrow().iter().any(|shown| shown.starts_with("docker run --detach --rm --network=none --name=oneuptime-restore-check-20261212120000-") && shown.ends_with(&format!(" --label=oneuptime.restore-check={} -e POSTGRES_HOST_AUTH_METHOD=trust --volume={}:/backups:ro r.io/postgres:15", path.display(), path.display()))));
    for (overrides, config, said) in [
        (vec![("--detach", failed(125, "no image"))], "", "Restore check not run: Docker did not start a scratch PostgreSQL (postgres:15)."),
        (vec![("pg_isready", failed(2, ""))], "BACKUP_VERIFY_READY_SECONDS=2\n", "Restore check not run: the scratch PostgreSQL did not start within 2 seconds."),
        (vec![("df -Pk", ok("x\n"))], "", "Restore check not run: the free disk space of the scratch PostgreSQL could not be read."),
        (vec![("df -Pk", ok("F\n/dev/x 1000 0 1 0% /\n"))], "", "Restore check not run: the disk Docker keeps the scratch PostgreSQL on has 1.0 KB free, and restoring this backup needs about 48 bytes"),
        (vec![("createdb", failed(1, ""))], "", "Restore check not run: the scratch PostgreSQL did not create a database to restore into."),
        (vec![("count(*)", ok("ERROR"))], "", "Restore check failed: db.backup restored, but it holds no projects table to read"),
        (vec![("count(*)", ok("1\n"))], "", "with 1 project. The scratch"),
    ] {
        let world = World::with(&overrides);
        let (outcome, text) = check(&world, config, None);
        assert!(text.contains(said), "{said}: {text}");
        assert!(outcome == "unchecked" || said.starts_with("Restore check failed") == (outcome == "failed"));
    }
    let local = PgTools::of(&env_of(""), Some(path));
    let mut terminal = Terminal::default();
    let checked = verify_dump(
        &context(&World::with(&[]), &[]),
        &env_of(""),
        &local,
        path,
        "db.backup",
        Some(1),
        &mut terminal.console(),
    );
    assert_eq!(checked.outcome, "unchecked");
    Ok(())
}
