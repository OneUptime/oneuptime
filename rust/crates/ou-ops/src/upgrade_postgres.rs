//! `oneuptime upgrade-postgres` (`Scripts/Install/UpgradePostgres.js`):
//! moves the bundled PostgreSQL to a newer major version (17, or another one
//! named), on a new Docker volume (`postgres-<version>`). It counts the rows of
//! every table before and after, and only then names the new version and volume
//! in `config.env`. The old volume is never written to: when a step fails, what
//! ran is put back on it, and the command says what it could not put back.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use serde_json::Value;

use crate::compose::compose;
use crate::console::{Console, OK, STOP, WARN};
use crate::dumps::stamp_of;
use crate::files::{not_written_reason_of, rewrite_config};
use crate::install::{Context, Install};
use crate::is_up::is_up;
use crate::runner::{Command, Finished, Input, Output};
use crate::settings::{set_setting, Settings};
use crate::CONFIG_FILE;

const SERVICE: &str = "postgres";
const DEFAULT_VERSION: &str = "15";
const DEFAULT_VOLUME: &str = "postgres";
const READY_TRIES: usize = 150;
const READY_PAUSE_SECONDS: u64 = 2;
const MAX_TABLES_NAMED: usize = 5;

const COUNT_ROWS_QUERY: &str = "SELECT n.nspname || '.' || c.relname || '|' || \
    (xpath('/row/count/text()', query_to_xml(format('SELECT count(*) FROM %I.%I', n.nspname, c.relname), false, true, '')))[1]::text \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind = 'r' AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%' \
    ORDER BY 1";

const RESTORE_FLAGS: [&str; 7] = [
    "--no-owner",
    "--no-acl",
    "--no-comments",
    "--no-publications",
    "--no-subscriptions",
    "--no-security-labels",
    "--exit-on-error",
];

/// `oneuptime upgrade-postgres` CLI options.
#[derive(Debug, Clone, Args)]
pub struct UpgradePostgresArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Target PostgreSQL major version (default: 17).
    #[arg(long, default_value = "17")]
    pub target_version: String,
}

impl Default for UpgradePostgresArgs {
    fn default() -> Self {
        Self {
            folder: PathBuf::from("."),
            target_version: "17".to_string(),
        }
    }
}

/// Validates that `--target-version` is a safe PostgreSQL version/Docker tag
/// (leading ASCII digit, followed only by ASCII alphanumerics, `.`, `-`, or `_`, max 64 chars).
pub fn is_valid_target_version(version: &str) -> bool {
    let trimmed = version.trim();
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_digit()
        && trimmed.len() <= 64
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Extracts the leading major version integer (`"15.10"` -> `Some(15)`).
pub fn major_of(version: &str) -> Option<u32> {
    let digits: String = version
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// Whether `config.env` points OneUptime at the bundled Docker Compose `postgres` service.
pub fn uses_bundled_postgres(settings: &Settings) -> bool {
    let host = {
        let raw = settings.trimmed("DATABASE_HOST");
        if raw.is_empty() {
            SERVICE.to_string()
        } else {
            raw.to_ascii_lowercase()
        }
    };
    if host == SERVICE {
        return true;
    }
    if host == "pgbouncer" {
        let backend = settings.trimmed("PGBOUNCER_BACKEND_HOST");
        return backend.is_empty() || backend.eq_ignore_ascii_case(SERVICE);
    }
    false
}

/// Parses `schema.table|count` output from `COUNT_ROWS_QUERY`.
pub fn row_counts_of(output: &str) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some((table, count_str)) = trimmed.rsplit_once('|') {
            if !table.is_empty() {
                if let Ok(count) = count_str.trim().parse::<u64>() {
                    counts.insert(table.to_string(), count);
                }
            }
        }
    }
    counts
}

/// Computes per-table row count differences between `before` and `after`.
pub fn row_count_differences(
    before: &BTreeMap<String, u64>,
    after: &BTreeMap<String, u64>,
) -> Vec<String> {
    let mut diffs = Vec::new();
    for (table, before_rows) in before {
        match after.get(table) {
            Some(after_rows) if after_rows == before_rows => {}
            Some(after_rows) => {
                diffs.push(format!("{table}: {before_rows} before, {after_rows} after"));
            }
            None => {
                diffs.push(format!("{table}: {before_rows} before, missing after"));
            }
        }
    }
    for table in after.keys() {
        if !before.contains_key(table) {
            diffs.push(format!("{table}: not there before"));
        }
    }
    diffs
}

/// What a command said last, on one line, or why it did not run.
fn error_of(result: &Finished) -> String {
    if let Some(err) = &result.error {
        return err.clone();
    }
    let text = if !result.stderr.trim().is_empty() {
        &result.stderr
    } else {
        &result.stdout
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        format!("it ended with exit code {}", result.code())
    } else {
        lines[lines.len().saturating_sub(3)..].join(" ")
    }
}

/// Which PostgreSQL a command of Docker Compose is about.
#[derive(Clone, Copy)]
enum Which {
    /// The one `config.env` names.
    Old,
    /// The new major version, on its own volume.
    New,
}

/// A move from one major version to another, with all that was found out before it began.
struct Move<'a> {
    context: &'a Context<'a>,
    install: &'a Install,
    contents: String,
    from_version: String,
    to_version: String,
    to_major: u32,
    to_volume: String,
    /// The two volumes as Docker names them.
    old_volume: String,
    new_volume: String,
    user: String,
    database: String,
    dump: PathBuf,
}

impl Move<'_> {
    fn compose_command(&self, args: &[&str], which: Which) -> Command {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        let command = compose(&self.install.folder, &self.install.env, &args);
        match which {
            Which::Old => command,
            Which::New => command
                .env("POSTGRES_VERSION", &self.to_version)
                .env("POSTGRES_VOLUME", &self.to_volume),
        }
    }

    fn compose(&self, args: &[&str], which: Which) -> Finished {
        self.context.runner.run(&self.compose_command(args, which))
    }

    /// `tool` in the PostgreSQL container, on OneUptime's database.
    fn in_postgres<'a>(&'a self, tool: &'a str, args: &[&'a str]) -> Vec<&'a str> {
        let mut all = vec!["exec", "-T", SERVICE, tool];
        all.extend(args);
        all.extend(["-U", self.user.as_str(), "-d", self.database.as_str()]);
        all
    }

    fn psql(&self, sql: &str, which: Which) -> Finished {
        let mut args = self.in_postgres("psql", &["-X", "-v", "ON_ERROR_STOP=1", "-At"]);
        args.extend(["-c", sql]);
        self.compose(&args, which)
    }

    /// Whether PostgreSQL answers on the network, as the other containers ask it, within five
    /// minutes. While the image makes a new database it runs one for itself, which answers on its
    /// socket only and ends again.
    fn postgres_answers(&self, which: Which) -> bool {
        let ask = self.in_postgres("pg_isready", &["-h", "127.0.0.1", "-p", "5432"]);
        for _ in 0..READY_TRIES {
            if self.compose(&ask, which).succeeded() {
                return true;
            }
            (self.context.pause)(Duration::from_secs(READY_PAUSE_SECONDS));
        }
        false
    }

    /// Starts PostgreSQL alone, and waits until it answers.
    fn starts_postgres(&self, which: Which) -> bool {
        self.compose(&["up", "-d", "--no-deps", SERVICE], which)
            .succeeded()
            && self.postgres_answers(which)
    }

    /// Ends a move that has changed nothing yet: OneUptime, which was stopped, starts again.
    fn start_again(&self, why: &str, console: &mut Console<'_>) {
        let started = self.compose(&["start"], Which::Old);
        let now = if started.succeeded() {
            "Nothing changed.".to_string()
        } else {
            format!(
                "Nothing changed, but Docker Compose could not start OneUptime again ({}): run npm start.",
                error_of(&started)
            )
        };
        console.say(&format!("  {STOP} {why} {now}"));
    }

    /// Puts back what ran: removes the new PostgreSQL and its volume, then starts every container
    /// again on the old one, as `config.env` names it. Says what of it did not work.
    fn put_back(&self, why: &str, console: &mut Console<'_>) {
        console.say(&format!("  {STOP} {why}"));
        console.say(&format!(
            "  {WARN} Putting PostgreSQL {} back, on {}.",
            self.from_version, self.old_volume
        ));
        self.compose(&["rm", "--stop", "--force", SERVICE], Which::New);
        let removed = self.context.runner.run(
            &Command::new("docker", ["volume", "rm", &self.new_volume])
                .cwd(self.install.folder.clone()),
        );
        let restarted = self
            .compose(&["up", "-d", "--no-deps", SERVICE], Which::Old)
            .succeeded()
            && self.compose(&["start"], Which::Old).succeeded();
        if !removed.succeeded() {
            console.say(&format!(
                "  {WARN} The volume {0} could not be removed: {1}. Remove it with docker volume rm {0} before you run oneuptime upgrade-postgres again.",
                self.new_volume,
                error_of(&removed)
            ));
        }
        console.say(&if restarted {
            format!(
                "  {STOP} Nothing changed: OneUptime runs on PostgreSQL {} and the {} volume again, as {CONFIG_FILE} says. The dump stays in {}.",
                self.from_version,
                self.old_volume,
                self.dump.display()
            )
        } else {
            format!(
                "  {STOP} Nothing changed in the {} volume or {CONFIG_FILE}, but Docker Compose could not start OneUptime again: run npm start.",
                self.old_volume
            )
        });
    }

    /// Stops OneUptime, counts the rows and writes the dump, by the PostgreSQL that made the data.
    /// Its major version and the rows of each table; `None`, once it has said why, when the move
    /// ends here and OneUptime runs again.
    fn dump_the_old(&self, console: &mut Console<'_>) -> Option<(u32, BTreeMap<String, u64>)> {
        console.say(&format!(
            "  {OK} Stopping OneUptime: it is down until PostgreSQL has moved."
        ));
        let stopped = self.compose(&["stop"], Which::Old);
        if !stopped.succeeded() {
            let why = format!(
                "Docker Compose could not stop OneUptime: {}.",
                error_of(&stopped)
            );
            self.start_again(&why, console);
            return None;
        }
        if !self.starts_postgres(Which::Old) {
            let why = format!(
                "PostgreSQL {} did not start on its own: npm run logs -- postgres says why.",
                self.from_version
            );
            self.start_again(&why, console);
            return None;
        }

        // The data's own version: an override file of the operator's could name another image.
        let asked = self.psql("SHOW server_version", Which::Old);
        let said = asked.stdout.trim();
        let Some(running) = major_of(said).filter(|_| asked.succeeded()) else {
            let why = format!("PostgreSQL did not say its version: {}.", error_of(&asked));
            self.start_again(&why, console);
            return None;
        };
        if running >= self.to_major {
            let why = format!(
                "The PostgreSQL that runs is {said}, not the {} {CONFIG_FILE} names, so there is nothing to move. Set POSTGRES_VERSION in {CONFIG_FILE} to {running}.",
                self.from_version
            );
            self.start_again(&why, console);
            return None;
        }

        let counted = self.psql(COUNT_ROWS_QUERY, Which::Old);
        if !counted.succeeded() {
            let why = format!(
                "The rows of PostgreSQL {running} could not be counted: {}.",
                error_of(&counted)
            );
            self.start_again(&why, console);
            return None;
        }
        let rows = row_counts_of(&counted.stdout);

        console.say(&format!(
            "  {OK} Dumping {} tables with PostgreSQL {running} to {}.",
            rows.len(),
            self.dump.display()
        ));
        let dump = self.in_postgres("pg_dump", &["--format=custom"]);
        let dumped = self.context.runner.run(
            &self
                .compose_command(&dump, Which::Old)
                .stdout(Output::File(self.dump.clone())),
        );
        let is_empty = fs::metadata(&self.dump).map_or(true, |file| file.len() == 0);
        if !dumped.succeeded() || is_empty {
            // Not a dump of anything.
            let _ = fs::remove_file(&self.dump);
            let why = format!(
                "pg_dump could not dump the database: {}. A disk too full for the dump is the usual reason.",
                error_of(&dumped)
            );
            self.start_again(&why, console);
            return None;
        }

        let old_stopped = self.compose(&["stop", SERVICE], Which::Old);
        if !old_stopped.succeeded() {
            let why = format!(
                "PostgreSQL {running} could not be stopped: {}.",
                error_of(&old_stopped)
            );
            self.start_again(&why, console);
            return None;
        }
        Some((running, rows))
    }

    /// Restores the dump into the new major version, on its own volume, and counts the rows
    /// again. `Err` says why what ran has to be put back.
    fn restore_into_the_new(
        &self,
        from_major: u32,
        before: &BTreeMap<String, u64>,
        console: &mut Console<'_>,
    ) -> Result<(), String> {
        let to = &self.to_version;
        console.say(&format!(
            "  {OK} Starting PostgreSQL {to} on a new volume, {}. {} stays as it is.",
            self.new_volume, self.old_volume
        ));
        if !self.starts_postgres(Which::New) {
            return Err(format!("PostgreSQL {to} did not start."));
        }

        console.say(&format!("  {OK} Restoring the dump into PostgreSQL {to}."));
        let restore = self.in_postgres("pg_restore", &RESTORE_FLAGS);
        let restored = self.context.runner.run(
            &self
                .compose_command(&restore, Which::New)
                .stdin(Input::File(self.dump.clone())),
        );
        if !restored.succeeded() {
            return Err(format!(
                "pg_restore could not restore the dump: {}.",
                error_of(&restored)
            ));
        }
        let analyzed = self.psql("ANALYZE", Which::New);
        if !analyzed.succeeded() {
            console.say(&format!(
                "  {WARN} ANALYZE did not finish ({}): PostgreSQL {to} plans queries without statistics until autovacuum has made them.",
                error_of(&analyzed)
            ));
        }

        let counted = self.psql(COUNT_ROWS_QUERY, Which::New);
        if !counted.succeeded() {
            return Err(format!(
                "The rows of PostgreSQL {to} could not be counted: {}.",
                error_of(&counted)
            ));
        }
        let differences = row_count_differences(before, &row_counts_of(&counted.stdout));
        if differences.is_empty() {
            return Ok(());
        }
        let named = &differences[..differences.len().min(MAX_TABLES_NAMED)];
        Err(format!(
            "PostgreSQL {to} holds other rows than {from_major} did, in {} table{}: {}.",
            differences.len(),
            if differences.len() == 1 { "" } else { "s" },
            named.join("; ")
        ))
    }
}

/// The checks before anything changes: the move to make, or the exit code when there is none.
fn planned_move<'a>(
    args: &UpgradePostgresArgs,
    context: &'a Context<'a>,
    install: &'a Install,
    config_path: &Path,
    console: &mut Console<'_>,
) -> Result<Move<'a>, i32> {
    if !config_path.exists() {
        console.say(&format!(
            "  {STOP} There is no {CONFIG_FILE} in this folder, so there is no OneUptime here to move. Run oneuptime upgrade-postgres in the oneuptime folder."
        ));
        return Err(1);
    }
    let contents = match fs::read_to_string(config_path) {
        Ok(raw) => raw,
        Err(err) => {
            console.say(&format!("  {STOP} Could not read {CONFIG_FILE}: {err}"));
            return Err(1);
        }
    };
    let settings = Settings::parse(&contents);
    let from_version = {
        let v = settings.trimmed("POSTGRES_VERSION");
        if v.is_empty() {
            DEFAULT_VERSION.to_string()
        } else {
            v
        }
    };
    let to_version = args.target_version.trim().to_string();
    let Some(to_major) = is_valid_target_version(&to_version)
        .then(|| major_of(&to_version))
        .flatten()
    else {
        console.say(&format!(
            "  {STOP} --target-version {to_version} is not a PostgreSQL major version."
        ));
        return Err(1);
    };
    let from_volume = {
        let v = settings.trimmed("POSTGRES_VOLUME");
        if v.is_empty() {
            DEFAULT_VOLUME.to_string()
        } else {
            v
        }
    };
    let to_volume = format!("{DEFAULT_VOLUME}-{to_major}");
    let user = {
        let u = settings.trimmed("DATABASE_USERNAME");
        if u.is_empty() {
            "postgres".to_string()
        } else {
            u
        }
    };
    let database = {
        let d = settings.trimmed("DATABASE_NAME");
        if d.is_empty() {
            "oneuptimedb".to_string()
        } else {
            d
        }
    };

    if !uses_bundled_postgres(&settings) {
        console.say(&format!(
            "  {STOP} {CONFIG_FILE} points OneUptime at a PostgreSQL of your own (DATABASE_HOST={}), not the one Docker Compose runs. Move yours to PostgreSQL {to_version} the way its provider says. Nothing changed.",
            settings.trimmed("DATABASE_HOST")
        ));
        return Err(1);
    }
    let Some(from_major) = major_of(&from_version) else {
        console.say(&format!(
            "  {STOP} POSTGRES_VERSION in {CONFIG_FILE} is {from_version}, which names no major version of PostgreSQL. Set it to the one your data was made by, such as {DEFAULT_VERSION}, and run oneuptime upgrade-postgres again. Nothing changed."
        ));
        return Err(1);
    };
    if from_major >= to_major {
        console.say(&format!(
            "  {OK} OneUptime's PostgreSQL runs {from_version} (POSTGRES_VERSION in {CONFIG_FILE}), so there is nothing to move."
        ));
        return Err(0);
    }

    let read = ["config", "--format", "json"].map(String::from);
    let rendered = context.runner.run(
        &compose(&install.folder, &install.env, &read)
            .env("POSTGRES_VERSION", &to_version)
            .env("POSTGRES_VOLUME", &to_volume),
    );
    let project: Option<Value> = rendered
        .succeeded()
        .then(|| serde_json::from_str(&rendered.stdout).ok())
        .flatten();
    let Some(project) = project.filter(|p| p.get("volumes").is_some()) else {
        console.say(&format!(
            "  {STOP} Docker Compose could not read this folder's compose files: {}. Nothing changed.",
            error_of(&rendered)
        ));
        return Err(1);
    };
    let project_name = project
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("oneuptime");
    // What Docker calls the volume that the compose files call `key`.
    let volume_name = |key: &str| {
        let named = project
            .get("volumes")
            .and_then(|all| all.get(key)?.get("name")?.as_str());
        named.map_or_else(|| format!("{project_name}_{key}"), str::to_string)
    };
    if project
        .get("volumes")
        .and_then(|all| all.get(&to_volume))
        .is_none()
    {
        console.say(&format!(
            "  {STOP} This release's compose files declare no {to_volume} volume for PostgreSQL {to_version}: run oneuptime update first, then oneuptime upgrade-postgres. Nothing changed."
        ));
        return Err(1);
    }
    let old_volume = volume_name(&from_volume);
    let new_volume = volume_name(&to_volume);

    if context
        .runner
        .run(
            &Command::new("docker", ["volume", "inspect", &new_volume]).cwd(install.folder.clone()),
        )
        .succeeded()
    {
        console.say(&format!(
            "  {STOP} The volume {new_volume} is there already, from a move that did not finish. Nothing in it is in use: remove it with docker volume rm {new_volume}, then run oneuptime upgrade-postgres again. Nothing changed."
        ));
        return Err(1);
    }

    let image = project
        .get("services")
        .and_then(|s| s.get(SERVICE))
        .and_then(|s| s.get("image"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("postgres:{to_version}"));

    if !context
        .runner
        .run(&Command::new("docker", ["image", "inspect", &image]).cwd(install.folder.clone()))
        .succeeded()
    {
        console.say(&format!("  {OK} Pulling {image}."));
        let pulled = context
            .runner
            .run(&Command::new("docker", ["pull", &image]).cwd(install.folder.clone()));
        if !pulled.succeeded() {
            console.say(&format!(
                "  {STOP} Docker could not pull {image}: {}. On a server with no way to the internet, load the image with docker load first. Nothing changed.",
                error_of(&pulled)
            ));
            return Err(1);
        }
    }

    let backups_dir = install.directory(&install.env.or("DATABASE_BACKUP_DIRECTORY", "./Backups"));
    if let Err(err) = crate::files::create_private_dir_all(&backups_dir) {
        console.say(&format!(
            "  {STOP} The dump goes to {}, which could not be made: {err}. Set DATABASE_BACKUP_DIRECTORY in {CONFIG_FILE} to a folder with room for the database. Nothing changed.",
            backups_dir.display()
        ));
        return Err(1);
    }
    let dump = backups_dir.join(format!(
        "postgres-{from_major}-before-{to_version}-{}Z.dump",
        stamp_of(context.now)
    ));

    Ok(Move {
        context,
        install,
        contents,
        from_version,
        to_version,
        to_major,
        to_volume,
        old_volume,
        new_volume,
        user,
        database,
        dump,
    })
}

/// Runs `oneuptime upgrade-postgres`; returns exit code (`0` moved or nothing to move, `1` failed).
pub async fn run(
    args: &UpgradePostgresArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    let config_path = install.folder.join(CONFIG_FILE);
    let planned = match planned_move(args, context, &install, &config_path, console) {
        Ok(planned) => planned,
        Err(code) => return code,
    };
    let Some((running, rows)) = planned.dump_the_old(console) else {
        return 1;
    };
    if let Err(why) = planned.restore_into_the_new(running, &rows, console) {
        planned.put_back(&why, console);
        return 1;
    }

    let (to_version, to_volume) = (&planned.to_version, &planned.to_volume);
    let moved = set_setting(&planned.contents, "POSTGRES_VERSION", to_version);
    let moved = set_setting(&moved, "POSTGRES_VOLUME", to_volume);
    // Should the PostgreSQL that ran until now be wanted back, the copy names it.
    let copy = match rewrite_config(&config_path, &moved, context.now) {
        Ok(copy) => copy,
        Err(error) => {
            let why = format!(
                "{CONFIG_FILE} could not be written, so it is as it was: {}.",
                not_written_reason_of(&error)
            );
            planned.put_back(&why, console);
            return 1;
        }
    };
    let copy = copy.file_name().unwrap_or_default().to_string_lossy();
    console.say(&format!(
        "  {OK} PostgreSQL {to_version} holds every row of the {} tables. {CONFIG_FILE} says POSTGRES_VERSION={to_version} and POSTGRES_VOLUME={to_volume}. {copy} holds {CONFIG_FILE} as it was before.",
        rows.len()
    ));

    let reloaded = Install::load(&install.folder, context.process.clone());
    let up = ["up", "-d"].map(String::from);
    let started = context
        .runner
        .run(&compose(&reloaded.folder, &reloaded.env, &up));
    let runs = if started.succeeded() {
        is_up(&reloaded, context, console).await
    } else {
        console.say(&format!(
            "  {STOP} Docker Compose could not start OneUptime on PostgreSQL {to_version}: {}. The data has moved: run npm start once that is put right.",
            error_of(&started)
        ));
        false
    };
    console.say(&format!(
        "  {WARN} PostgreSQL {running}'s data stays in the {0} volume, and the dump in {1}. Once OneUptime works on {to_version}, remove the volume with docker volume rm {0}.",
        planned.old_volume,
        planned.dump.display()
    ));
    i32::from(!runs)
}

/// Runs `oneuptime upgrade-postgres` on this server's terminal.
pub async fn main(args: &UpgradePostgresArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
