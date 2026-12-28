//! The restore check, as Scripts/Install/BackupVerify.sh makes it: the new
//! dump restored into a scratch PostgreSQL in Docker, on no network, and
//! its projects counted; the scratch PostgreSQL removed afterwards.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::console::Console;
use crate::dumps::human_size;
use crate::install::Context;
use crate::postgres::PgTools;
use crate::runner::Command;
use crate::settings::Environment;

/// A week less half a day: when a weekly check is due again.
pub const DUE_SECONDS: i64 = 561_600;

/// The file the time of the last passed check is kept in.
pub const MARK: &str = ".restore-checked";

/// The database the dump is restored into.
const DATABASE: &str = "restore_check";

/// `backup_verify_is_due`: whether a week has passed since the last passed check.
pub fn is_due(folder: &Path, now: i64) -> bool {
    let last: String = fs::read_to_string(folder.join(MARK))
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    last.parse::<i64>()
        .map_or(true, |last| now - last >= DUE_SECONDS)
}

/// `backup_verify_mark_passed`.
pub fn mark_passed(folder: &Path, now: i64) {
    let _ = fs::write(folder.join(MARK), format!("{now}\n"));
}

/// `backup_verify_human_seconds`: "42 s", "3 min".
pub fn human_seconds(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds.div_ceil(60))
    }
}

/// How the check went: `ok`, `failed` or `unchecked`, and how long the restore took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// `ok`, `failed` or `unchecked`.
    pub outcome: &'static str,
    /// pg_restore's seconds, when it ran.
    pub seconds: Option<u64>,
}

fn unchecked() -> Checked {
    Checked {
        outcome: "unchecked",
        seconds: None,
    }
}

/// `backup_verify_remove`.
fn remove(context: &Context<'_>, name: &str, console: &mut Console<'_>) {
    let removed = context.runner.run(&Command::new(
        "docker",
        ["rm", "--force", "--volumes", name],
    ));
    if !removed.succeeded() {
        console.say(&format!("The scratch PostgreSQL {name} could not be removed. Remove it with: docker rm --force --volumes {name}"));
    }
}

/// The second line of `df -Pk`: its total and free bytes.
fn space_of(df: &str) -> Option<(u64, u64)> {
    let fields: Vec<&str> = df.lines().nth(1)?.split_whitespace().collect();
    let total: u64 = fields.get(1)?.parse().ok()?;
    let free: u64 = fields.get(3)?.parse().ok()?;
    Some((total * 1024, free * 1024))
}

/// `backup_verify_dump`: `dump` in `folder` restored and read in a scratch
/// PostgreSQL; `database_size` is the live database's, when known.
pub fn verify_dump(
    context: &Context<'_>,
    env: &Environment,
    tools: &PgTools,
    folder: &Path,
    dump: &str,
    database_size: Option<u64>,
    console: &mut Console<'_>,
) -> Checked {
    if let PgTools::Local { .. } = tools {
        console.say("Restore check not run: it restores into a scratch PostgreSQL in Docker, and --postgres-tools runs PostgreSQL's tools without Docker. The backup is kept.");
        return unchecked();
    }
    let registry = env.get("IMAGE_REGISTRY").unwrap_or_default();
    let image = format!(
        "{registry}{}postgres:{}",
        if registry.is_empty() { "" } else { "/" },
        env.or("POSTGRES_VERSION", "15")
    );
    let name = format!(
        "oneuptime-restore-check-{}-{}",
        context.now.format("%Y%m%d%H%M%S"),
        std::process::id()
    );
    let label = format!("label=oneuptime.restore-check={}", folder.display());
    let leftovers = context.runner.run(&Command::new(
        "docker",
        ["ps", "--all", "--quiet", &format!("--filter={label}")],
    ));
    for leftover in leftovers.stdout.split_whitespace() {
        remove(context, leftover, console);
    }
    console.say(&format!("Checking that {dump} restores, into a scratch PostgreSQL in Docker ({name}) that is removed afterwards...."));
    let started = context.runner.run(&Command::new(
        "docker",
        [
            "run".to_string(),
            "--detach".to_string(),
            "--rm".to_string(),
            "--network=none".to_string(),
            format!("--name={name}"),
            format!("--label=oneuptime.restore-check={}", folder.display()),
            "-e".to_string(),
            "POSTGRES_HOST_AUTH_METHOD=trust".to_string(),
            format!("--volume={}:/backups:ro", folder.display()),
            image.clone(),
        ],
    ));
    let checked = if started.succeeded() {
        check_in(context, env, &name, folder, dump, database_size, console)
    } else {
        console.relay(&started.stderr);
        console.say(&format!("Restore check not run: Docker did not start a scratch PostgreSQL ({image}). The backup is kept; what Docker said is above."));
        unchecked()
    };
    remove(context, &name, console);
    checked
}

/// The check, once the scratch PostgreSQL `name` runs.
fn check_in(
    context: &Context<'_>,
    env: &Environment,
    name: &str,
    folder: &Path,
    dump: &str,
    database_size: Option<u64>,
    console: &mut Console<'_>,
) -> Checked {
    let ready_seconds: u64 = env
        .or("BACKUP_VERIFY_READY_SECONDS", "120")
        .parse()
        .unwrap_or(120);
    let mut waited = 0;
    while !context
        .runner
        .run(&PgTools::in_container(
            name,
            "pg_isready",
            &["-q", "-h", "127.0.0.1", "-U", "postgres"],
        ))
        .succeeded()
    {
        if waited >= ready_seconds {
            console.say(&format!("Restore check not run: the scratch PostgreSQL did not start within {ready_seconds} seconds. The backup is kept."));
            return unchecked();
        }
        (context.pause)(Duration::from_secs(1));
        waited += 1;
    }
    let df = context.runner.run(&PgTools::in_container(
        name,
        "df",
        &["-Pk", "--", "/var/lib/postgresql/data"],
    ));
    let Some((total, free)) = space_of(&df.stdout) else {
        console.say("Restore check not run: the free disk space of the scratch PostgreSQL could not be read. The backup is kept.");
        return unchecked();
    };
    let size = database_size
        .unwrap_or_else(|| fs::metadata(folder.join(dump)).map_or(0, |meta| meta.len()) * 10);
    let needed = size + size / 5;
    let reserve = (total / 10).min(crate::dumps::RESERVE_BYTES);
    if free < needed + reserve {
        console.say(&format!("Restore check not run: the disk Docker keeps the scratch PostgreSQL on has {} free, and restoring this backup needs about {} (the database's size and a fifth more) with {} to spare, so that it never fills a disk the live database may be on. Free some space there, and run npm run backup -- --verify. The backup is kept.", human_size(free), human_size(needed), human_size(reserve)));
        return unchecked();
    }
    if !context
        .runner
        .run(&PgTools::in_container(
            name,
            "createdb",
            &["--host=127.0.0.1", "--username=postgres", DATABASE],
        ))
        .succeeded()
    {
        console.say("Restore check not run: the scratch PostgreSQL did not create a database to restore into. The backup is kept.");
        return unchecked();
    }
    let path = format!("/backups/{dump}");
    let started = Instant::now();
    let restored = context.runner.run(&PgTools::in_container(
        name,
        "pg_restore",
        &[
            "--no-owner",
            "--no-acl",
            "--no-comments",
            "--no-publications",
            "--no-subscriptions",
            "--no-security-labels",
            "--exit-on-error",
            "--host=127.0.0.1",
            "--username=postgres",
            &format!("--dbname={DATABASE}"),
            &path,
        ],
    ));
    let elapsed = started.elapsed().as_secs();
    let seconds = Some(elapsed);
    if !restored.succeeded() {
        console.relay(&restored.stderr);
        console.say(&format!("Restore check failed: pg_restore stopped with {} restoring {dump}, so this backup does not restore (its error is above). The dump is kept; make another backup, and check it with npm run backup -- --verify.", restored.code()));
        return Checked {
            outcome: "failed",
            seconds,
        };
    }
    let counted = context.runner.run(&PgTools::in_container(
        name,
        "psql",
        &[
            "--no-psqlrc",
            "--quiet",
            "--tuples-only",
            "--no-align",
            "--host=127.0.0.1",
            "--username=postgres",
            &format!("--dbname={DATABASE}"),
            "--command=SELECT count(*) FROM \"Project\"",
        ],
    ));
    let projects: String = counted
        .stdout
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if projects.is_empty() || !projects.chars().all(|c| c.is_ascii_digit()) {
        console.relay(&counted.stderr);
        console.say(&format!("Restore check failed: {dump} restored, but it holds no projects table to read (what psql said is above), so it is no backup of OneUptime's database."));
        return Checked {
            outcome: "failed",
            seconds,
        };
    }
    let plural = if projects == "1" { "" } else { "s" };
    console.say(&format!("Restore check passed: {dump} restored in {}, with {projects} project{plural}. The scratch PostgreSQL is removed.", human_seconds(elapsed)));
    Checked {
        outcome: "ok",
        seconds,
    }
}
