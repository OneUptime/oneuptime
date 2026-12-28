//! Whether an older release of OneUptime runs on the database a newer one
//! left (`Scripts/Install/RollbackCheck.js`): the schema migrations since it,
//! read with git before `oneuptime rollback` changes anything.
//!
//! Going back runs no migration backwards. The older release works as long as
//! no migration since it dropped, renamed or retyped what it still uses. What
//! the migrations of the releases before 18.8 take away stands in a record
//! beside their list (#18703); the server's own are SQL, read here
//! (`migration_sql`). `Tests/Ops/Fixtures/MigrationsOfOlderReleases.json` and
//! `SqlMigrationsJudged.json` hold both programs to the same answers.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::console::{Console, OK, STOP, WARN};
use crate::dumps::{dated_name, names_in};
use crate::install::Install;
use crate::migration_sql::why_it_breaks;
use crate::release_migrations::{
    git_shows, migrations_of, node_migrations_of, timestamp_of, OWN_MIGRATIONS_FOLDER,
};
use crate::rollback::ROLLING_BACK_URL;
use crate::runner::Runner;
use crate::settings::Settings;
use crate::update::{parse_version, SemVer};
use crate::update_parity::run_compose_psql;
use crate::upgrade_postgres::{major_of, uses_bundled_postgres};

/// The migrations of the releases before 18.8, and what they take away.
const NODE_MIGRATIONS: &str = include_str!("../../ou-db-pg/baseline/typeorm_migrations.tsv");
const TAKE_AWAY: &str = include_str!("../../ou-db-pg/baseline/typeorm_migrations_take_away.json");

/// Where a release from before 18.8 has its migrations, a class each.
const NODE_MIGRATIONS_FOLDER: &str =
    "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations";

/// How many of the migrations in the way are named, at most.
const NAMED_AT_MOST: usize = 5;

/// The first release whose server is this one.
pub(crate) const FIRST_RUST_RELEASE: SemVer = SemVer {
    major: 18,
    minor: 8,
    patch: 0,
};

/// What the answer to [`WAITING_RUNS_SQL`] starts with, a line a run.
const WAITING_RUN_MARK: &str = "oneuptime-waiting-run:";

/// The workflow runs that wait, the ten due first, and how many there are.
pub const WAITING_RUNS_SQL: &str = "SELECT 'oneuptime-waiting-run:' || json_build_object('workflow', w.\"name\", 'project', p.\"name\", 'dueAt', to_char(r.\"resumeAt\" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), 'all', count(*) OVER ())::text FROM \"WorkflowLog\" r LEFT JOIN \"Workflow\" w ON w.\"_id\" = r.\"workflowId\" LEFT JOIN \"Project\" p ON p.\"_id\" = r.\"projectId\" WHERE r.\"workflowStatus\" = 'Waiting' AND r.\"deletedAt\" IS NULL ORDER BY r.\"resumeAt\", r.\"_id\" LIMIT 10;";

/// `typeorm_migrations_take_away.json`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    files_named_otherwise: BTreeMap<String, String>,
    also_ran: Vec<String>,
    take_away: BTreeMap<String, String>,
}

/// What the migrations of the releases before 18.8 are called and take away.
struct NodeMigrations {
    names: HashSet<String>,
    record: Record,
}

impl NodeMigrations {
    fn read() -> Self {
        let record: Record = serde_json::from_str(TAKE_AWAY).unwrap_or_default();
        let names = node_migrations_of(NODE_MIGRATIONS)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, name)| name)
            .chain(record.also_ran.iter().cloned())
            .collect();
        Self { names, record }
    }

    /// The name a database records a migration's file under:
    /// `<timestamp>-<Name>.ts` is `<Name><timestamp>`. `None` for another file.
    fn recorded_name_of(&self, file: &str) -> Option<String> {
        let (timestamp, name) = file.strip_suffix(".ts")?.split_once('-')?;
        timestamp_of(timestamp)?;
        Some(
            self.record
                .files_named_otherwise
                .get(file)
                .cloned()
                .unwrap_or_else(|| format!("{name}{timestamp}")),
        )
    }
}

/// A schema migration of a release: the name a database records it under, and
/// the file git has it in, `None` where a release only lists it.
struct Migration {
    name: String,
    file: Option<String>,
}

/// The schema migrations of the release at `git_ref`; `None` when git cannot
/// list them.
fn migrations_at(
    runner: &dyn Runner,
    folder: &Path,
    git_ref: &str,
    node: &NodeMigrations,
) -> Option<Vec<Migration>> {
    let listed = git_shows(
        runner,
        folder,
        &[
            "ls-tree",
            "--name-only",
            git_ref,
            "--",
            &format!("{NODE_MIGRATIONS_FOLDER}/"),
        ],
    )
    .unwrap_or_default();
    let files: Vec<Migration> = listed
        .lines()
        .filter_map(|line| {
            let file = line.trim();
            Some(Migration {
                name: node.recorded_name_of(file.rsplit('/').next()?)?,
                file: Some(file.to_string()),
            })
        })
        .collect();
    if !files.is_empty() {
        return Some(files);
    }
    let (listed, own) = migrations_of(runner, folder, Some(git_ref))?;
    let listed = listed
        .into_iter()
        .map(|(_, name)| Migration { name, file: None });
    let own = own.into_iter().map(|(timestamp, name)| Migration {
        name: format!("{name}{timestamp}"),
        file: Some(format!("{OWN_MIGRATIONS_FOLDER}/{timestamp}-{name}.sql")),
    });
    Some(listed.chain(own).collect())
}

/// A release: its version, and what git reads it by.
#[derive(Debug, Clone, Copy)]
pub struct ReleaseAt<'a> {
    /// `18.7.0`.
    pub version: &'a str,
    /// Its tag, or `HEAD`.
    pub git_ref: &'a str,
}

/// The schema migrations since an older release.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Since {
    /// How many there are.
    pub count: usize,
    /// Those that take away what the older release uses, and what they do.
    pub breaking: Vec<(String, String)>,
    /// Those that nobody could read.
    pub unread: Vec<String>,
}

/// `checkGoingBack`: whether `to` runs on the schema that the migrations of
/// `from` leave. An error says why git could not tell which they are.
pub fn check_going_back(
    runner: &dyn Runner,
    folder: &Path,
    from: ReleaseAt<'_>,
    to: ReleaseAt<'_>,
) -> Result<Since, String> {
    let node = NodeMigrations::read();
    let read = |release: ReleaseAt<'_>| {
        migrations_at(runner, folder, release.git_ref, &node).ok_or_else(|| {
            format!(
                "git could not list the schema migrations of {}",
                release.version
            )
        })
    };
    let newer = read(from)?;
    let known: HashSet<String> = read(to)?
        .into_iter()
        .map(|migration| migration.name)
        .collect();
    let mut since = Since::default();
    for migration in newer {
        if known.contains(&migration.name) {
            continue;
        }
        since.count += 1;
        let named = migration
            .file
            .as_deref()
            .and_then(|file| file.rsplit('/').next())
            .unwrap_or(&migration.name)
            .to_string();
        if node.names.contains(&migration.name) {
            if let Some(takes_away) = node.record.take_away.get(&migration.name) {
                since.breaking.push((named, format!("it {takes_away}")));
            }
            continue;
        }
        let source = migration
            .file
            .as_deref()
            .filter(|file| file.ends_with(".sql"))
            .and_then(|file| {
                git_shows(
                    runner,
                    folder,
                    &["show", &format!("{}:{file}", from.git_ref)],
                )
            });
        match source.map(|source| why_it_breaks(&source, to.version)) {
            None => since.unread.push(named),
            Some(Some(why)) => since.breaking.push((named, why)),
            Some(None) => {}
        }
    }
    Ok(since)
}

/// `postgresGoingBackRefusal` (#12893): a release from before
/// `POSTGRES_VERSION` runs PostgreSQL 15 on the postgres volume, whatever
/// config.env says. What stops going back to `target`, or `None`: also when
/// git cannot read its compose file, which says nothing either way.
pub fn postgres_refusal(
    runner: &dyn Runner,
    folder: &Path,
    settings: &Settings,
    target: ReleaseAt<'_>,
) -> Option<String> {
    let or = |name: &str, default: &str| {
        let value = settings.trimmed(name);
        if value.is_empty() {
            default.to_string()
        } else {
            value
        }
    };
    let version = or("POSTGRES_VERSION", "15");
    let volume = or("POSTGRES_VOLUME", "postgres");
    if !uses_bundled_postgres(settings) || (major_of(&version) == Some(15) && volume == "postgres")
    {
        return None;
    }
    let shown = git_shows(
        runner,
        folder,
        &[
            "show",
            &format!("{}:docker-compose.base.yml", target.git_ref),
        ],
    )?;
    if shown.contains("POSTGRES_VERSION") {
        return None;
    }
    let target = target.version;
    Some(if volume == "postgres" {
        format!("{target} runs PostgreSQL 15, which does not start on this install's PostgreSQL {version} data, so nothing was changed.")
    } else {
        format!("{target} runs PostgreSQL 15 on the postgres volume, not PostgreSQL {version} on {volume}, where the upgrade of PostgreSQL moved this install's data: it would start on the data as it was before the move, or on none, so nothing was changed.")
    })
}

/// `newestBackupBy`: the newest backup `version` made, as `--restore` takes
/// it, and the folder it was looked for in.
fn newest_backup_by(install: &Install, version: &str) -> (Option<String>, String) {
    let shown = |path: &Path| {
        path.strip_prefix(&install.folder)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    // backup.sh's, and those restore.sh saved before it replaced the database.
    let made_by = |folder: &Path| {
        names_in(folder)
            .into_iter()
            .filter_map(|name| Some((dated_name(&name)?, name)))
            .filter(|(dated, _)| dated.version == version)
            .max_by(|a, b| a.0.stamp.cmp(&b.0.stamp).then_with(|| b.1.cmp(&a.1)))
            .map(|(_, name)| name)
    };
    let folder = |setting: &str| install.directory(&install.env.or(setting, "./Backups"));
    let restored_from = folder("DATABASE_RESTORE_DIRECTORY");
    let written_to = folder("DATABASE_BACKUP_DIRECTORY");
    let backup = made_by(&restored_from).or_else(|| {
        (written_to != restored_from)
            .then(|| made_by(&written_to))
            .flatten()
            .map(|name| shown(&written_to.join(name)))
    });
    (backup, shown(&restored_from))
}

/// The migrations in the way under the line that says what is with them:
/// `one` for one, `more` for several.
fn say_named(one: &str, more: &str, names: &[String], console: &mut Console<'_>) {
    if names.is_empty() {
        return;
    }
    console.say(&format!(
        "    {}",
        if names.len() == 1 { one } else { more }
    ));
    for name in names.iter().take(NAMED_AT_MOST) {
        console.say(&format!("      {name}"));
    }
    if names.len() > NAMED_AT_MOST {
        console.say(&format!("      and {} more.", names.len() - NAMED_AT_MOST));
    }
}

/// `refusalLines`: the migrations in the way of going back to `target`, and
/// how to go back on a backup instead.
fn say_refusal(
    install: &Install,
    from: &str,
    target: &str,
    since: &Since,
    console: &mut Console<'_>,
) {
    let breaking: Vec<String> = since
        .breaking
        .iter()
        .map(|(file, why)| format!("{file}: {why}"))
        .collect();
    say_named(
        &format!("This schema migration since {target}, which the database has, breaks it:"),
        &format!(
            "These {} schema migrations since {target}, which the database has, break it:",
            breaking.len()
        ),
        &breaking,
        console,
    );
    say_named(
        &format!("This schema migration since {target}, which the database has, could not be read, so whether {target} works on what it left is not known:"),
        &format!("These {} schema migrations since {target}, which the database has, could not be read, so whether {target} works on what they left is not known:", since.unread.len()),
        &since.unread,
        console,
    );
    let (backup, folder) = newest_backup_by(install, target);
    match backup {
        Some(backup) => {
            console.say(&format!("    Go back with {backup}, the newest backup {target} made, instead. It takes the database's place, so what was written since that backup is lost:"));
            console.say(&format!("       oneuptime rollback --restore {backup}"));
        }
        None => {
            console.say(&format!("    {folder} holds no backup {target} made. Go back with the one you took before upgrading from {target} instead. It takes the database's place, so what was written since that backup is lost:"));
            console.say(&format!(
                "       oneuptime rollback --to {target} --restore <that backup>"
            ));
        }
    }
    console.say(&format!(
        "    Or stay on {from}. How to roll back: {ROLLING_BACK_URL}"
    ));
}

/// Going back without a backup: whether `target` can use the database as
/// `newest`, the newest release that ran on it, left it. Says what it found;
/// `false` stops the rollback.
pub fn can_use_the_database(
    install: &Install,
    runner: &dyn Runner,
    from: &str,
    newest: ReleaseAt<'_>,
    target: ReleaseAt<'_>,
    console: &mut Console<'_>,
) -> bool {
    let to = target.version;
    let left_by = newest.version;
    let since = match check_going_back(runner, &install.folder, newest, target) {
        Ok(since) => since,
        Err(reason) => {
            console.say(&format!("  {WARN} Going back does not undo {from}'s database migrations, and whether {to} runs on them could not be checked ({reason}): if OneUptime does not start, restore the backup you took before upgrading to {from}. How to roll back: {ROLLING_BACK_URL}"));
            return true;
        }
    };
    if since.breaking.is_empty() && since.unread.is_empty() {
        console.say(&if since.count == 0 {
            format!("  {OK} No schema migration came after {to}: going back leaves the database as it is, with what was written since.")
        } else {
            format!("  {OK} Going back leaves the database as {left_by} left it, with what was written since: none of the {} schema migrations since {to} removes or changes what {to} uses.", since.count)
        });
        return true;
    }
    console.say(&if since.breaking.is_empty() {
        format!("  {STOP} Whether {to} can use the database as {left_by} left it is not known, so nothing was changed.")
    } else {
        format!("  {STOP} Going back to {to} would leave it on a database it cannot use, so nothing was changed.")
    });
    say_refusal(install, from, to, &since, console);
    false
}

/// A workflow run that waits.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WaitingRun {
    workflow: Option<String>,
    project: Option<String>,
    due_at: Option<String>,
    all: u64,
}

/// A name people gave, on one line and not too long.
fn one_line(name: Option<&str>) -> String {
    let text: String = name
        .unwrap_or_default()
        .chars()
        .map(|sign| if sign.is_control() { ' ' } else { sign })
        .collect();
    let text: String = text.trim().chars().take(100).collect();
    if text.is_empty() {
        "a workflow without a name".to_string()
    } else {
        text
    }
}

/// `WaitingRuns.js`: the releases before 18.8 never wake a workflow run that
/// waits in a Sleep step or for an approval, so going back to one names those
/// that do. It stops nothing.
pub fn say_waiting_runs(
    install: &Install,
    runner: &dyn Runner,
    from: &str,
    target: &str,
    console: &mut Console<'_>,
) {
    let is_rust = |version: &str| parse_version(version).is_some_and(|v| v >= FIRST_RUST_RELEASE);
    if !is_rust(from) || is_rust(target) {
        return;
    }
    let end = "ten minutes after it is due it ends with \"Error\", without its remaining steps";
    let said = match run_compose_psql(install, runner, WAITING_RUNS_SQL) {
        Ok(said) => said,
        Err(error) => {
            console.say(&format!("  {WARN} Which workflow runs wait in a Sleep step or for an approval could not be read ({error}). OneUptime {target} cannot go on with such a run: {end}. How to roll back: {ROLLING_BACK_URL}"));
            return;
        }
    };
    let runs: Vec<WaitingRun> = said
        .lines()
        .filter_map(|line| line.trim().strip_prefix(WAITING_RUN_MARK))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let Some(all) = runs.first().map(|run| run.all) else {
        return;
    };
    console.say(&if all == 1 {
        format!("  {WARN} A workflow run waits in a Sleep step or for an approval, and OneUptime {target} cannot go on with it: {end}. Run the workflow again by hand once {target} runs:")
    } else {
        format!("  {WARN} {all} workflow runs wait in a Sleep step or for an approval, and OneUptime {target} cannot go on with such a run: {end}. Run their workflows again by hand once {target} runs:")
    });
    for run in &runs {
        let project = run
            .project
            .as_deref()
            .map(|project| format!(" (project {})", one_line(Some(project))))
            .unwrap_or_default();
        let due = run
            .due_at
            .as_deref()
            .map(|due| format!(", due {due} UTC"))
            .unwrap_or_default();
        console.say(&format!(
            "    {}{project}{due}",
            one_line(run.workflow.as_deref())
        ));
    }
    let more = all.saturating_sub(runs.len() as u64);
    if more > 0 {
        console.say(&format!("    and {more} more: each project's Workflows > Runs lists its own with the status Waiting."));
    }
}
