//! Going back to an older release: what `oneuptime rollback` looks at before
//! it changes anything (#18707). The migrations are judged by the tables that
//! hold `npm run rollback` too (#18703).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use axum::Router;
use ou_ops::migration_sql::why_it_breaks;
use ou_ops::rollback::{run as run_rollback, RollbackArgs};
use ou_ops::rollback_check::{check_going_back, ReleaseAt, WAITING_RUNS_SQL};
use ou_ops::runner::{Command, Finished, Runner};
use serde::Deserialize;

use crate::common::{closed_port, oneuptime_that_answers, serve, Terminal, TestResult};
use crate::world::{context, failed, ok, World};

const NODE_MIGRATIONS_FOLDER: &str =
    "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/";
const OWN_MIGRATIONS_FOLDER: &str = "rust/crates/ou-db-pg/migrations/";
const NODE_MIGRATIONS_FILE: &str = "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(file: &str) -> std::io::Result<String> {
    fs::read_to_string(repository().join(file))
}

#[derive(Deserialize)]
struct Judged {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    sql: String,
    version: String,
    why: Option<String>,
}

#[test]
fn a_migration_in_sql_is_judged_as_the_npm_script_judges_it() -> TestResult {
    let judged: Judged =
        serde_json::from_str(&read("Tests/Ops/Fixtures/SqlMigrationsJudged.json")?)?;
    assert!(judged.cases.len() > 10);
    for case in judged.cases {
        assert_eq!(
            why_it_breaks(&case.sql, &case.version),
            case.why,
            "{}",
            case.name
        );
    }
    Ok(())
}

/// The major version of this release.
fn major() -> Result<u64, std::num::ParseIntError> {
    env!("CARGO_PKG_VERSION_MAJOR").parse()
}

/// Why the release before cannot run on the database that the migration `source` leaves. Every
/// release of the major version before ours may be updated straight to this one, so it is asked
/// for the first of them.
fn breaks_the_release_before(source: &str) -> Result<Option<String>, std::num::ParseIntError> {
    Ok(why_it_breaks(source, &format!("{}.0.0", major()? - 1)))
}

/// During an update, and after a rollback, the release before runs on the database that the
/// migrations of this one leave (#18343).
#[test]
fn no_migration_takes_away_what_the_release_before_uses() -> TestResult {
    let (mut read, mut refused) = (0, Vec::new());
    for file in fs::read_dir(repository().join(OWN_MIGRATIONS_FOLDER))? {
        let file = file?;
        let why = breaks_the_release_before(&fs::read_to_string(file.path())?)?;
        refused.extend(why.map(|why| format!("{}: {why}", file.file_name().to_string_lossy())));
        read += 1;
    }
    assert!(read > 50, "only {read} migrations were found");
    assert!(
        refused.is_empty(),
        "the release before cannot run on the database that these leave: {refused:#?}. Keep what \
         it uses, and let a later major version drop it. What no release has used since {}.0.0 \
         may go when the file says so: -- contract: unused since X.Y.Z. Docs/migrations/README.md, \
         \"The release before keeps working\", says what to do for each kind of change.",
        major()? - 1
    );
    Ok(())
}

#[test]
fn what_the_release_before_uses_goes_only_with_a_marker_that_is_old_enough() -> TestResult {
    let (before, ours) = (major()? - 1, major()?);
    let drops = r#"ALTER TABLE "Monitor" DROP COLUMN "color";"#;
    let marked = |since: String| format!("-- contract: unused since {since}\n{drops}");
    let is_older = |since: String| {
        let why = "it drops what OneUptime has not used since";
        Some(format!("{why} {since}, and {before}.0.0 is older"))
    };
    let says = |why: &str| Some(why.to_string());
    let cases = [
        (
            r#"ALTER TABLE "Monitor" ADD "color" text;"#.to_string(),
            None,
        ),
        (
            drops.to_string(),
            says(r#"it drops the column "color" of "Monitor""#),
        ),
        (
            r#"DROP TABLE "Monitor";"#.to_string(),
            says(r#"it drops the table "Monitor""#),
        ),
        (
            r#"ALTER TABLE "Monitor" RENAME COLUMN "color" TO "shade";"#.to_string(),
            says(r#"it renames the column "color" of "Monitor" to "shade""#),
        ),
        (
            r#"ALTER TABLE "Monitor" RENAME TO "Check";"#.to_string(),
            says(r#"it renames the table "Monitor" to "Check""#),
        ),
        (
            r#"ALTER TABLE "Monitor" ALTER COLUMN "order" TYPE bigint;"#.to_string(),
            says(r#"it changes the type of the column "order" of "Monitor" to bigint"#),
        ),
        (marked(format!("{}.7.0", before - 1)), None),
        (marked(format!("{before}.0.0")), None),
        (
            marked(format!("{before}.0.1")),
            is_older(format!("{before}.0.1")),
        ),
        (
            marked(format!("{ours}.0.0")),
            is_older(format!("{ours}.0.0")),
        ),
        // No release is named.
        (
            format!("-- contract: unused since {before}.0\n{drops}"),
            says(r#"it drops the column "color" of "Monitor""#),
        ),
    ];
    for (source, why) in cases {
        assert_eq!(breaks_the_release_before(&source)?, why, "{source}");
    }
    Ok(())
}

#[derive(Deserialize)]
struct Breaking {
    file: String,
    why: String,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    brought: Vec<String>,
    breaking: Vec<Breaking>,
}

/// git, as a checkout of today's release sees it: HEAD is this repository, and
/// the tag of a release from before 18.8 has the files of its migrations.
struct Checkout {
    releases: Vec<Release>,
    /// The migrations of the releases before 18.8, by the names a database has them under.
    listed: Vec<String>,
    /// The files of those that are not named like it: name to file.
    named_otherwise: BTreeMap<String, String>,
}

impl Checkout {
    fn read() -> Result<Self, Box<dyn std::error::Error>> {
        #[derive(Deserialize)]
        struct Table {
            releases: Vec<Release>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Record {
            files_named_otherwise: BTreeMap<String, String>,
        }
        let table: Table =
            serde_json::from_str(&read("Tests/Ops/Fixtures/MigrationsOfOlderReleases.json")?)?;
        let record: Record = serde_json::from_str(&read(
            "rust/crates/ou-db-pg/baseline/typeorm_migrations_take_away.json",
        )?)?;
        Ok(Self {
            releases: table.releases,
            listed: read(NODE_MIGRATIONS_FILE)?
                .lines()
                .filter_map(|line| Some(line.split_once('\t')?.1.trim().to_string()))
                .collect(),
            named_otherwise: record
                .files_named_otherwise
                .into_iter()
                .map(|(file, name)| (name, file))
                .collect(),
        })
    }

    fn file_of(&self, name: &str) -> String {
        self.named_otherwise.get(name).cloned().unwrap_or_else(|| {
            let (name, timestamp) = name.split_at(name.len() - 13);
            format!("{timestamp}-{name}.ts")
        })
    }

    /// The files of a release: what no later one brought, and what it brought itself.
    fn files_at(&self, version: &str) -> HashSet<String> {
        let at = self
            .releases
            .iter()
            .position(|release| release.version == version)
            .unwrap_or_default();
        let brought = |releases: &[Release]| -> HashSet<String> {
            releases
                .iter()
                .flat_map(|release| release.brought.iter().cloned())
                .collect()
        };
        let later = brought(&self.releases[at + 1..]);
        self.listed
            .iter()
            .map(|name| self.file_of(name))
            .chain(brought(&self.releases[..=at]))
            .filter(|file| !later.contains(file))
            .collect()
    }

    fn answer(&self, args: &[&str]) -> Option<String> {
        let lines = |folder: &str, files: Vec<String>| {
            files
                .iter()
                .map(|file| format!("{folder}{file}\n"))
                .collect::<String>()
        };
        match args {
            ["ls-tree", "--name-only", "HEAD", "--", folder] => {
                Some(fs::read_dir(repository().join(folder)).map_or_else(
                    |_| String::new(),
                    |files| {
                        let files = files
                            .filter_map(Result::ok)
                            .map(|file| file.file_name().to_string_lossy().into_owned());
                        lines(folder, files.collect())
                    },
                ))
            }
            ["ls-tree", "--name-only", tag, "--", NODE_MIGRATIONS_FOLDER] => Some(lines(
                NODE_MIGRATIONS_FOLDER,
                self.files_at(tag).into_iter().collect(),
            )),
            ["show", what] => read(what.strip_prefix("HEAD:")?).ok(),
            _ => None,
        }
    }
}

impl Runner for Checkout {
    fn run(&self, command: &Command) -> Finished {
        let args: Vec<&str> = command.args.iter().map(String::as_str).collect();
        self.answer(&args)
            .map_or_else(|| failed(128, "not here"), |said| ok(&said))
    }
}

/// Only a migration that takes away what an older release uses stops going
/// back to it, by its name: from 17.3.0 on, none does.
#[test]
fn it_goes_back_to_every_release_that_runs_on_the_database() -> TestResult {
    let checkout = Checkout::read()?;
    let own = fs::read_dir(repository().join(OWN_MIGRATIONS_FOLDER))?
        .filter_map(Result::ok)
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .filter(|file| {
            let (timestamp, name) = file.split_once('-').unwrap_or_default();
            let name = name.trim_end_matches(".sql");
            !checkout.listed.contains(&format!("{name}{timestamp}"))
        })
        .count();
    // The last one is the first release of this server: it has no tag of the older kind.
    let older = checkout.releases.len() - 1;
    assert!(older > 10 && own > 30);
    for release in &checkout.releases[..older] {
        let since = check_going_back(
            &checkout,
            &repository(),
            ReleaseAt {
                version: "18.9.0",
                git_ref: "HEAD",
            },
            ReleaseAt {
                version: &release.version,
                git_ref: &release.version,
            },
        )?;
        let has = checkout.files_at(&release.version);
        let missing = checkout
            .listed
            .iter()
            .filter(|name| !has.contains(&checkout.file_of(name)))
            .count();
        assert_eq!(since.count, own + missing, "{}", release.version);
        assert_eq!(since.unread, Vec::<String>::new(), "{}", release.version);
        let breaking: Vec<(String, String)> = release
            .breaking
            .iter()
            .map(|migration| (migration.file.clone(), migration.why.clone()))
            .collect();
        assert_eq!(since.breaking, breaking, "{}", release.version);
    }
    Ok(())
}

/// 18.7.4 to 18.7.6 ran a migration that the finished list lacks.
#[test]
fn a_migration_the_finished_list_lacks_is_known_too() -> TestResult {
    let at = |version| ReleaseAt {
        version,
        git_ref: version,
    };
    let since = check_going_back(
        &Checkout::read()?,
        &repository(),
        at("18.7.4"),
        at("18.7.0"),
    )?;
    let nothing = (Vec::new(), Vec::<String>::new());
    assert_eq!((since.breaking, since.unread), nothing);
    assert_eq!(since.count, 1);
    Ok(())
}

/// The runs that wait are read as `npm run rollback` reads them.
#[test]
fn the_runs_that_wait_are_read_as_the_npm_script_reads_them() -> TestResult {
    let script = read("Scripts/Install/WaitingRuns.js")?
        .replace("${MARK}", "oneuptime-waiting-run:")
        .replace("${NAMED_AT_MOST}", "10");
    assert!(script.contains(WAITING_RUNS_SQL));
    Ok(())
}

/// An install of 18.9.0, with what git and Docker say of it.
struct Install {
    folder: tempfile::TempDir,
}

impl Install {
    fn with(settings: &str) -> Result<Self, std::io::Error> {
        let folder = tempfile::tempdir()?;
        let install = Self { folder };
        install.write("config.env", &format!("HOST=example.com\nAPP_TAG=18.9.0\nDATABASE_NAME=oneuptimedb\nDATABASE_USERNAME=postgres\nDATABASE_PASSWORD=x\nENCRYPTION_SECRET=y\n{settings}"))?;
        Ok(install)
    }

    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn write(&self, file: &str, contents: &str) -> Result<(), std::io::Error> {
        let file = self.path().join(file);
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(file, contents)
    }

    /// 18.9.0 runs, whose own migration `sql` came after `target`; `git` and
    /// Docker say `more` first.
    /// 17.2.0 has not dropped the columns that every later release did without.
    fn world(target: &str, sql: &str, more: &[(&str, Finished)]) -> World {
        let mut files = format!("{NODE_MIGRATIONS_FOLDER}1809100000000-First.ts\n");
        if target != "17.2.0" {
            files.push_str(NODE_MIGRATIONS_FOLDER);
            files.push_str("1809187480000-DropDeletedByUserColumns.ts\n");
        }
        let tag = |what: &str| what.replace("TARGET", target);
        let mut world = World::with(more);
        world.overrides.extend([
            (
                "docker inspect".to_string(),
                ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.9.0\"]}}]\n"),
            ),
            (
                tag("ls-tree --name-only TARGET -- packages/"),
                ok(&files),
            ),
            (
                format!("show 18.9.0:{NODE_MIGRATIONS_FILE}"),
                ok("1809100000000\tFirst1809100000000\n1809187480000\tDropDeletedByUserColumns1809187480000\n"),
            ),
            (
                "ls-tree --name-only 18.9.0 -- rust/".to_string(),
                ok(&format!("{OWN_MIGRATIONS_FOLDER}1809400000000-Own.sql\n")),
            ),
            (
                format!("show 18.9.0:{OWN_MIGRATIONS_FOLDER}1809400000000-Own.sql"),
                ok(sql),
            ),
        ]);
        world
    }

    async fn go_back(&self, world: &dyn Runner, args: RollbackArgs) -> (i32, String) {
        let mut terminal = Terminal::default();
        let args = RollbackArgs {
            folder: self.path().to_path_buf(),
            ..args
        };
        let code = run_rollback(&args, &context(world, &[]), &mut terminal.console()).await;
        (code, terminal.said())
    }
}

fn to(version: &str) -> RollbackArgs {
    RollbackArgs {
        to: Some(version.to_string()),
        ..RollbackArgs::default()
    }
}

fn on(backup: &str) -> RollbackArgs {
    RollbackArgs {
        restore: Some(backup.to_string()),
        yes: true,
        ..RollbackArgs::default()
    }
}

/// That nothing was restored, checked out, pulled or started.
fn nothing_changed(world: &World, install: &Install) -> TestResult {
    for command in [
        "git checkout",
        "pg_dump",
        "pg_restore",
        "docker compose stop",
        "docker compose pull",
        "docker compose up",
    ] {
        assert_eq!(world.ran(command), 0, "{command}");
    }
    let config = fs::read_to_string(install.path().join("config.env"))?;
    assert!(config.contains("APP_TAG=18.9.0"), "{config}");
    Ok(())
}

#[tokio::test]
async fn a_release_the_database_no_longer_fits_is_not_gone_back_to() -> TestResult {
    let install = Install::with("")?;
    for backup in [
        "db-2026-12-01T0215Z-v17.2.0.backup",
        "db-2026-12-02T0215Z-v17.2.0.backup",
        "db-2026-12-03T0215Z-v18.9.0.backup",
    ] {
        install.write(&format!("Backups/{backup}"), "PGDMP")?;
    }
    let world = Install::world(
        "17.2.0",
        "ALTER TABLE \"Monitor\" DROP COLUMN \"color\";",
        &[],
    );
    let (code, said) = install.go_back(&world, to("17.2.0")).await;
    assert_eq!(code, 1, "{said}");
    for line in [
        "✗ Going back to 17.2.0 would leave it on a database it cannot use, so nothing was changed.",
        "These 2 schema migrations since 17.2.0, which the database has, break it:",
        "DropDeletedByUserColumns1809187480000: it drops the column \"deletedByUserId\" of \"AcmeCertificate\" and of 562 other tables",
        "1809400000000-Own.sql: it drops the column \"color\" of \"Monitor\"",
        "Go back with db-2026-12-02T0215Z-v17.2.0.backup, the newest backup 17.2.0 made, instead.",
        "       oneuptime rollback --restore db-2026-12-02T0215Z-v17.2.0.backup",
        "Or stay on 18.9.0.",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    nothing_changed(&world, &install)
}

#[tokio::test]
async fn a_migration_nobody_could_read_is_not_said_to_break_the_release() -> TestResult {
    let install = Install::with("")?;
    let unread = format!("show 18.9.0:{OWN_MIGRATIONS_FOLDER}1809400000000-Own.sql");
    let world = Install::world("18.7.0", "", &[(&unread, failed(128, "gone"))]);
    let (code, said) = install.go_back(&world, to("18.7.0")).await;
    assert_eq!(code, 1, "{said}");
    for line in [
        "✗ Whether 18.7.0 can use the database as 18.9.0 left it is not known, so nothing was changed.",
        "1809400000000-Own.sql",
        "Backups holds no backup 18.7.0 made.",
        "       oneuptime rollback --to 18.7.0 --restore <that backup>",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    assert!(!said.contains("breaks it") && !said.contains("cannot use"));
    nothing_changed(&world, &install)
}

/// A backup takes the database's place only once the release that made it is
/// known to be there, to run on this PostgreSQL's data, and to be checked out.
#[tokio::test]
async fn nothing_is_restored_before_the_release_is_known_to_start() -> TestResult {
    let backup = "db-2026-12-01T0215Z-v17.2.0.backup";
    let older = "✗ 17.2.0 is older than the releases oneuptime rollback can go back to";
    for (settings, more, why) in [
        (
            "",
            ("refs/tags/", failed(1, "")),
            "✗ This checkout has no release 17.2.0 (git tag --list lists the ones it has), so nothing was changed.",
        ),
        ("", ("cat-file -e", failed(128, "")), older),
        (
            "POSTGRES_VERSION=17\nPOSTGRES_VOLUME=postgres-17\n",
            ("show 17.2.0:docker-compose.base.yml", ok("image: postgres:15\n")),
            "✗ 17.2.0 runs PostgreSQL 15 on the postgres volume, not PostgreSQL 17 on postgres-17",
        ),
        (
            "IMAGE_REGISTRY=https://registry.example.com\n",
            ("no such command", ok("")),
            "✗ IMAGE_REGISTRY in config.env is https://registry.example.com.",
        ),
        (
            "",
            ("status --porcelain", ok(" M docker-compose.yml\n")),
            "✗ Files changed in this folder by hand",
        ),
        (
            "",
            (
                "read-tree --dry-run",
                failed(128, "error: Untracked working tree file 'a.yml' would be overwritten by merge.\n"),
            ),
            "✗ git cannot check out 17.2.0, so nothing was restored or changed: error: Untracked working tree file 'a.yml' would be overwritten by merge.",
        ),
    ] {
        let install = Install::with(settings)?;
        install.write(&format!("Backups/{backup}"), "PGDMP")?;
        let world = Install::world("17.2.0", "", &[more]);
        let (code, said) = install.go_back(&world, on(backup)).await;
        assert_eq!(code, 1, "{said}");
        assert!(said.contains(why), "{why}: {said}");
        nothing_changed(&world, &install)?;
    }
    Ok(())
}

/// Going back on the database as it is: the runs the older release never
/// wakes are named first, and the end waits until it answers.
#[tokio::test]
async fn it_names_the_runs_that_wait_and_ends_when_the_release_answers() -> TestResult {
    let install = Install::with(&format!(
        "ONEUPTIME_HTTP_PORT={}\n",
        oneuptime_that_answers().await?
    ))?;
    let runs = "oneuptime-waiting-run:{\"workflow\":\"Ask\\nfirst\",\"project\":\"Example\",\"dueAt\":\"2026-12-13 08:00\",\"all\":2}\noneuptime-waiting-run:{\"workflow\":null,\"project\":null,\"dueAt\":null,\"all\":2}\n";
    let world = Install::world(
        "18.7.0",
        "ALTER TABLE \"Monitor\" ADD \"color\" text;",
        &[("\"workflowStatus\" = 'Waiting'", ok(runs))],
    );
    let (code, said) = install.go_back(&world, to("18.7.0")).await;
    assert_eq!(code, 0, "{said}");
    let lines = [
        "✓ Going back leaves the database as 18.9.0 left it",
        "! 2 workflow runs wait in a Sleep step or for an approval, and OneUptime 18.7.0 cannot go on with such a run",
        "    Ask first (project Example), due 2026-12-13 08:00 UTC\n    a workflow without a name\n",
        "✓ Going back from 18.9.0 to 18.7.0.",
        "! Not checked here: what 18.7.0's own npm start checks of this server and config.env, such as memory, ports and secrets. Run npm start once",
        "✓ OneUptime is up: every part of it answers",
        "✓ Rolled back OneUptime from 18.9.0 to 18.7.0.",
    ];
    let mut rest = said.as_str();
    for line in lines {
        let (_, after) = rest
            .split_once(line)
            .ok_or_else(|| format!("{line}: {said}"))?;
        rest = after;
    }
    let state = |file: &str| fs::read_to_string(install.path().join(".oneuptime").join(file));
    assert_eq!(state("running-version")?, "18.7.0\n");
    // A second rollback knows by it whose migrations the database has.
    assert_eq!(state("previous-version")?, "18.9.0\n");
    Ok(())
}

/// An update whose release did not start is undone first: back to the release that ran until
/// then, which serves still, or was stopped for it (#20827).
#[tokio::test]
async fn an_update_whose_release_did_not_start_is_undone() -> TestResult {
    let updated = |settings: &str| -> Result<Install, std::io::Error> {
        let install = Install::with(settings)?;
        install.write("package.json", "{\n  \"version\": \"18.9.0\"\n}\n")?;
        install.write(".oneuptime/running-version", "18.7.0\n")?;
        install.write(".oneuptime/previous-version", "17.2.0\n")?;
        Ok(install)
    };
    let world = |running: &str| {
        let container = format!(
            "[{{\"State\":{{\"Running\":true}},\"Config\":{{\"Env\":[\"APP_VERSION={running}\"]}}}}]\n"
        );
        let mut world = Install::world(
            "18.7.0",
            "ALTER TABLE \"Monitor\" ADD \"color\" text;",
            &[
                ("docker inspect", ok(&container)),
                (
                    "\"workflowStatus\" = 'Waiting'",
                    ok("oneuptime-waiting-run:{\"workflow\":\"Ask\",\"project\":\"Example\",\"dueAt\":\"2026-12-13 08:00\",\"all\":1}\n"),
                ),
            ],
        );
        // The files are 18.9.0's, so git has them at HEAD.
        for (part, _) in &mut world.overrides {
            *part = part.replace("18.9.0", "HEAD");
        }
        world
    };

    for running in ["18.7.0", "18.9.0"] {
        let port = oneuptime_that_answers().await?;
        let install = updated(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
        let world = world(running);
        let (code, said) = install.go_back(&world, RollbackArgs::default()).await;
        assert_eq!(code, 0, "{running}: {said}");
        for line in [
            "✓ Going back leaves the database as 18.9.0 left it, with what was written since: none of the 1 schema migrations since 18.7.0",
            "✓ Going back from 18.9.0 to 18.7.0.",
        ] {
            assert!(said.contains(line), "{running}: {line}: {said}");
        }
        // Runs that wait are 18.7.0's own, and it goes on with them, unless 18.9.0 ran.
        assert_eq!(said.contains("Sleep step"), running == "18.9.0", "{said}");
        let state = |file: &str| fs::read_to_string(install.path().join(".oneuptime").join(file));
        assert_eq!(state("running-version")?, "18.7.0\n");
        assert_eq!(state("previous-version")?, "18.9.0\n");
    }

    for (named, says) in [
        (
            "18.9.0",
            "✗ 18.9.0's files are here already, and OneUptime 18.7.0 runs: oneuptime update --to 18.9.0 starts 18.9.0. Nothing was changed.",
        ),
        ("18.10.0", "✗ 18.10.0 is newer than 18.9.0, whose files are here,"),
    ] {
        let install = updated("")?;
        let world = world("18.7.0");
        let (code, said) = install.go_back(&world, to(named)).await;
        assert_eq!(code, 1, "{said}");
        assert!(said.contains(says), "{said}");
        nothing_changed(&world, &install)?;
    }
    Ok(())
}

/// With a backup: the checks, then the restore, then the checkout; the
/// migrations since go with the database, so nothing is said of them.
#[tokio::test]
async fn a_backup_is_restored_once_everything_else_is_known() -> TestResult {
    let backup = "db-2026-12-01T0215Z-v17.2.0.backup";
    let install = Install::with(&format!(
        "ONEUPTIME_HTTP_PORT={}\n",
        oneuptime_that_answers().await?
    ))?;
    install.write(&format!("Backups/{backup}"), "PGDMP")?;
    let world = Install::world("17.2.0", "DROP TABLE \"Monitor\";", &[]);
    let (code, said) = install.go_back(&world, on(backup)).await;
    assert_eq!(code, 0, "{said}");
    assert!(!said.contains("schema migration"), "{said}");
    let seen = world.seen.borrow();
    let at = |part: &str| seen.iter().position(|shown| shown.contains(part));
    let order: Vec<Option<usize>> = [
        "refs/tags/17.2.0^{commit}",
        "read-tree --dry-run",
        "pg_restore",
        "git checkout 17.2.0",
        "docker compose pull",
        "docker compose up --remove-orphans",
    ]
    .iter()
    .map(|part| at(part))
    .collect();
    assert!(order.iter().all(Option::is_some), "{order:?}: {seen:#?}");
    assert!(order.is_sorted(), "{order:?}: {seen:#?}");
    Ok(())
}

/// What is left to do, once the backup is the database and a later step fails.
#[tokio::test]
async fn it_says_how_to_start_on_the_backup_when_a_later_step_fails() -> TestResult {
    let backup = "db-2026-12-01T0215Z-v17.2.0.backup";
    for (fails, steps) in [
        (
            "git checkout",
            "git checkout 17.2.0, set APP_TAG=17.2.0 in config.env, then sh Scripts/Install/WithConfig.sh docker compose up",
        ),
        (
            "docker compose pull",
            "To start 17.2.0 on it: sh Scripts/Install/WithConfig.sh docker compose up",
        ),
    ] {
        let install = Install::with("")?;
        install.write(&format!("Backups/{backup}"), "PGDMP")?;
        let world = Install::world("17.2.0", "", &[(fails, failed(1, "not now"))]);
        let (code, said) = install.go_back(&world, on(backup)).await;
        assert_eq!(code, 1, "{said}");
        assert!(
            said.contains(&format!("The database is the backup {backup} now, and OneUptime is stopped.")),
            "{said}"
        );
        assert!(said.contains(steps), "{steps}: {said}");
        assert_eq!(world.ran("compose up --remove-orphans"), 0);
    }

    // A checkout that takes the settings with it.
    let install = Install::with("")?;
    install.write(&format!("Backups/{backup}"), "PGDMP")?;
    let world = CheckoutThatRemoves {
        file: install.path().join("config.env"),
        world: Install::world("17.2.0", "", &[]),
    };
    let (code, said) = install.go_back(&world, on(backup)).await;
    assert_eq!(code, 1, "{said}");
    for line in [
        "Could not read config.env: ",
        "To start 17.2.0 on it: set APP_TAG=17.2.0 in config.env, then sh Scripts/Install/WithConfig.sh docker compose up",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    assert_eq!(world.world.ran("compose up --remove-orphans"), 0);
    Ok(())
}

struct CheckoutThatRemoves {
    file: PathBuf,
    world: World,
}

impl Runner for CheckoutThatRemoves {
    fn run(&self, command: &Command) -> Finished {
        if command.shown().contains("git checkout") {
            let _ = fs::remove_file(&self.file);
        }
        self.world.run(command)
    }
}

/// The end of a rollback and of an update: a OneUptime that does not answer is
/// no success, and what it says of itself is said.
#[tokio::test]
async fn it_fails_when_the_release_does_not_answer() -> TestResult {
    let not_ready = Router::new().fallback(|| async {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "{\"error\":\"PostgreSQL does not answer.\"}",
        )
    });
    for (port, why) in [
        (
            serve(not_ready).await?.to_string(),
            "(HTTP 503: PostgreSQL does not answer)",
        ),
        (
            format!("127.0.0.1:{}", closed_port().await?),
            "(connection refused)",
        ),
    ] {
        let install = Install::with(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
        let world = Install::world("18.7.0", "", &[]);
        let (code, said) = install.go_back(&world, to("18.7.0")).await;
        assert_eq!(code, 1, "{said}");
        assert_eq!(world.ran("docker compose up"), 1);
        assert!(
            said.contains("✗ The app does not answer at http://127.0.0.1:"),
            "{said}"
        );
        assert!(said.contains(why), "{why}: {said}");
        assert!(said.contains("Run oneuptime doctor to see why"), "{said}");
        assert!(!said.contains("Rolled back"), "{said}");
    }
    Ok(())
}
