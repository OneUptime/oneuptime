//! What `oneuptime update` knows of the migrations a release runs, and the
//! backup it takes before them (#18706). `npm run update` answers the same
//! table: `Tests/Ops/PreUpgradeBackup.test.js`.

use std::fs;
use std::path::Path;
use std::time::Duration;

use ou_ops::install::Install;
use ou_ops::release_migrations::{
    node_migrations_of, pending_migration_count, release_migrations_of, ReleaseMigrations,
};
use ou_ops::runner::Finished;
use ou_ops::update::{run as run_update, UpdateArgs};
use ou_ops::update_parity::{
    facts_of_psql_output, read_facts_sql, take_pre_upgrade_backup, PreUpgradeOutcome,
    PRE_UPGRADE_MARK as MARK,
};
use serde_json::{json, Value};

use crate::common::{oneuptime_that_answers, Terminal, TestResult};
use crate::world::{context, failed, ok, World};

const LIST: &str = "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv";
const CLASSES: &str = "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts";
const FOLDER: &str = "rust/crates/ou-db-pg/migrations";
const BACKUP: &str = "00000000-0000-4000-8000-000000000001";
const MINUTE: i64 = 60_000;
const NOW: i64 = 1_797_000_000_000;

fn repository() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn strings(value: &Value) -> Option<Vec<String>> {
    let words = |entry: &Value| entry.as_str().map(str::to_string);
    value.as_array()?.iter().map(words).collect()
}

/// A folder's or a file's lines, as git shows them, or no such path.
fn shown(lines: Option<Vec<String>>) -> Finished {
    match lines {
        Some(lines) => ok(&(lines.join("\n") + "\n")),
        None => failed(128, "fatal: path does not exist"),
    }
}

/// What git shows of the release at `at`, in this order: its finished list,
/// its classes, and the folder of the server's own.
fn release_at(at: &str, release: &Value) -> Vec<(String, Finished)> {
    let files = strings(&release["files"])
        .map(|files| files.iter().map(|f| format!("{FOLDER}/{f}")).collect());
    let classes = strings(&release["typescript"])
        .map(|classes| vec![format!("export default [\n{}];", classes.join(","))]);
    vec![
        (
            format!("show {at}:{LIST}"),
            shown(strings(&release["list"])),
        ),
        (format!("show {at}:{CLASSES}"), shown(classes)),
        (
            format!("ls-tree --name-only {at} -- {FOLDER}/"),
            shown(files),
        ),
        (format!("show {at}:Common/"), shown(None)),
    ]
}

fn run_line(row: &Value) -> String {
    format!("{MARK}run:{row}\n")
}

/// What psql prints of the database and the backup before it.
fn facts_of(database: &Value, backup: &Value) -> String {
    let mut said = format!("{MARK}now:{NOW}\n{MARK}setting:{{\"isEnabled\":true}}\n");
    if let Some(applied) = database["applied"].as_array() {
        let applied: Vec<String> = applied.iter().map(Value::to_string).collect();
        said.push_str(&format!(
            "{MARK}applied:{}\n{MARK}newest:{}\n",
            applied.join(","),
            database["newest"].as_str().unwrap_or_default()
        ));
    }
    if let Some(own) = database["ownMinutesAgo"].as_object() {
        let names: Vec<&str> = own.keys().map(String::as_str).collect();
        let last = own.values().filter_map(Value::as_i64).min().unwrap_or(0);
        said.push_str(&format!(
            "{MARK}own-applied:{}\n{MARK}own-applied-at:{}\n",
            names.join(","),
            NOW - last * MINUTE
        ));
    }
    let ago = |name: &str| backup[name].as_i64().map(|minutes| NOW - minutes * MINUTE);
    if let (Some(started), Some(finished)) = (ago("startedMinutesAgo"), ago("finishedMinutesAgo")) {
        said.push_str(&run_line(&json!({
            "id": "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b", "status": "succeeded",
            "createdAtMs": started - MINUTE, "startedAtMs": started, "finishedAtMs": finished,
            "lastMigration": backup["lastMigration"], "nowMs": NOW,
        })));
    }
    said
}

/// PostgreSQL as the update asks it, with a worker that takes the backup queued.
fn database_with(facts: String) -> Vec<(String, Finished)> {
    let taken = run_line(&json!({
        "id": BACKUP, "status": "succeeded", "createdAtMs": NOW, "startedAtMs": NOW,
        "finishedAtMs": NOW + 45_000, "nowMs": NOW + 45_000,
    }));
    vec![
        ("has_own_migrations".to_string(), ok(&facts)),
        (
            "INSERT INTO \"BackupRun\"".to_string(),
            ok(&format!("{MARK}queued:{BACKUP}\n")),
        ),
        ("otherActivityAtMs".to_string(), ok(&taken)),
    ]
}

fn world_of(answers: &[(String, Finished)]) -> World {
    let answers: Vec<(&str, Finished)> = answers
        .iter()
        .map(|(part, finished)| (part.as_str(), finished.clone()))
        .collect();
    World::with(&answers)
}

#[test]
fn the_update_backs_up_first_as_the_table_says() -> TestResult {
    let table: Value = serde_json::from_str(&fs::read_to_string(
        repository().join("Tests/Ops/Fixtures/MigrationsBeforeAnUpdate.json"),
    )?)?;
    let asked: Vec<String> = read_facts_sql().split('\n').map(str::to_string).collect();
    assert_eq!(Some(asked), strings(&table["questions"]));

    let cases = table["cases"].as_array().ok_or("the table has no cases")?;
    assert!(cases.len() > 15);
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.env"), "HOST=example.com\n")?;
    let install = Install::load(folder.path(), Default::default());
    for case in cases {
        let facts = facts_of(&case["database"], &case["backup"]);
        let read = facts_of_psql_output(&facts);
        let mut answers = release_at("v18.9.0", &case["release"]);
        answers.extend(database_with(facts));
        let world = world_of(&answers);
        let release = release_migrations_of(&world, folder.path(), Some("v18.9.0"));
        let pending =
            pending_migration_count(release.as_ref(), read.applied.as_deref(), &read.own_applied);
        let mut terminal = Terminal::default();
        let outcome = take_pre_upgrade_backup(
            &install,
            &world,
            &|_: Duration| {},
            release.as_ref(),
            false,
            "18.9.0",
            "oneuptime update",
            &mut terminal.console(),
        );
        let named = match outcome {
            PreUpgradeOutcome::NotNeeded => "not-needed".to_string(),
            PreUpgradeOutcome::AlreadyTaken { .. } => "already-taken".to_string(),
            PreUpgradeOutcome::Taken { .. } => "taken".to_string(),
            other => format!("{other:?}"),
        };
        assert_eq!(
            (json!(named), json!(pending)),
            (case["outcome"].clone(), case["pending"].clone()),
            "{}",
            case["name"]
        );
    }
    Ok(())
}

/// The names of the migrations the server lists as its own.
fn registered() -> Vec<String> {
    include_str!("../../../ou-db-pg/src/release.rs")
        .split("name: \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next().map(str::to_string))
        .collect()
}

#[test]
fn it_sees_every_migration_the_server_runs() -> TestResult {
    let release = release_migrations_of(&World::default(), &repository(), None)
        .ok_or("this release's migrations could not be read")?;
    assert_eq!(release.own, registered());
    assert!(release.own.len() > 20);
    let list = fs::read_to_string(repository().join(LIST))?;
    assert_eq!(release.node.len(), list.lines().count());
    Ok(())
}

#[test]
fn a_list_of_classes_is_read_without_its_comments() {
    let classes = "import { AddFoo1700000000000 } from \"./1700000000000-AddFoo\";\n\
        export default [\n  InitialMigration,\n  // AddDropped1700000000001, taken out\n  \
        /* AddOther1700000000002 */\n  AddFoo1700000000000,\n  AddBar1700000000003,\n];\n";
    let foo_and_bar = vec![
        (1_700_000_000_000, "AddFoo1700000000000".to_string()),
        (1_700_000_000_003, "AddBar1700000000003".to_string()),
    ];
    assert_eq!(node_migrations_of(classes), Some(foo_and_bar));
    assert_eq!(node_migrations_of("export const x = 1; /* not ended"), None);
    assert_eq!(node_migrations_of(""), None);
    // What was not read is not known.
    let one = ReleaseMigrations {
        node: vec![1],
        own: Vec::new(),
    };
    assert_eq!(pending_migration_count(None, Some(&[1]), &[]), None);
    assert_eq!(pending_migration_count(Some(&one), None, &[]), None);
}

/// `oneuptime update` of a checkout at this very release, with the Enterprise
/// Edition's backups on, to a release with `more` files in the folder of
/// migrations: what it said, and what it ran.
async fn updated_from_this_release(
    more: &[&str],
) -> Result<(String, Vec<String>), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    fs::write(
        folder.path().join("config.env"),
        format!(
            "HOST=example.com\nIS_ENTERPRISE_EDITION=true\nAPP_TAG=enterprise-release\nDATABASE_PASSWORD=made-up\nONEUPTIME_HTTP_PORT={}\nONEUPTIME_SKIP_PREFLIGHT=true\n",
            oneuptime_that_answers().await?
        ),
    )?;
    let list = fs::read_to_string(repository().join(LIST))?;
    let applied: Vec<&str> = list
        .lines()
        .filter_map(|line| line.split('\t').next())
        .collect();
    let mut files: Vec<String> = Vec::new();
    for file in fs::read_dir(repository().join(FOLDER))? {
        files.push(file?.file_name().to_string_lossy().into_owned());
    }
    files.extend(more.iter().map(|file| file.to_string()));
    let release = json!({ "list": list.lines().collect::<Vec<_>>(), "files": files });
    let facts = format!(
        "{MARK}now:{NOW}\n{MARK}applied:{}\n{MARK}newest:Last\n{MARK}own-applied:{}\n\
         {MARK}own-applied-at:{}\n{MARK}setting:{{\"isEnabled\":true}}\n",
        applied.join(","),
        registered().join(","),
        NOW - 600 * MINUTE
    );
    let mut answers = release_at("@{u}", &release);
    answers.extend(database_with(facts));
    answers.push((
        "show @{u}:package.json".to_string(),
        ok("{\"version\":\"18.9.0\"}"),
    ));
    answers.push((
        "in-container doctor".to_string(),
        ok("oneuptime-doctor-answer:{\"status\":200,\"json\":{\"areScheduledBackupsOn\":true}}\n"),
    ));
    let world = world_of(&answers);
    let mut terminal = Terminal::default();
    let args = UpdateArgs {
        folder: folder.path().to_path_buf(),
        ..UpdateArgs::default()
    };
    let code = run_update(&args, &context(&world, &[]), &mut terminal.console()).await;
    assert_eq!(code, 0, "{}{}", terminal.said(), terminal.warned());
    let seen = world.seen.borrow().clone();
    Ok((terminal.said(), seen))
}

#[tokio::test]
async fn a_release_with_one_migration_more_is_backed_up_before_it_comes() -> TestResult {
    let (said, seen) = updated_from_this_release(&["1900000000000-AddSomething.sql"]).await?;
    assert!(
        said.contains("Backing up PostgreSQL before the 1 schema migration(s) of the new release"),
        "{said}"
    );
    assert!(said.contains(&format!(
        "Backed up PostgreSQL before this update in 45 s: backup {BACKUP}"
    )));
    let at = |part: &str| seen.iter().rposition(|command| command.contains(part));
    let (asked, moved) = (at("oneuptime-pre-upgrade-backup"), at("merge --ff-only"));
    assert!(asked.is_some() && asked < moved, "{seen:#?}");

    let (said, _) = updated_from_this_release(&[]).await?;
    assert!(said.contains("no schema migration to run, so no backup is needed before this update"));
    assert!(!said.contains("Backing up"));
    Ok(())
}
