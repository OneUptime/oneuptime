//! `oneuptime backup`: backup.sh's backup of a Docker Compose install.
//! PostgreSQL is dumped with pg_dump's custom format into
//! `db-<date>T<time>Z-v<version>.backup` in DATABASE_BACKUP_DIRECTORY, as
//! backup.sh names it, so either restores what the other made; older dumps
//! are pruned after BACKUP_KEEP_DAYS, ClickHouse is exported beside it with
//! `--with-clickhouse`, the dump is restore-checked with `--verify` (or
//! weekly), and OneUptime is told how it went.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;

use crate::clickhouse::{
    export, forget_native_backup, is_name, native_backup, native_backup_stays_message, ClickHouse,
};
use crate::console::Console;
use crate::doctor::in_container_fallback::APP_SERVICE;
use crate::dumps::{
    clickhouse_folder, day_of_month, dump_name, have_room, newest_first, prune, reserve_bytes,
    stamp_of,
};
use crate::files::{create_private_dir_all, open_private_append, set_private_file_mode};
use crate::install::{Context, Install};
use crate::offsite;
use crate::postgres::{PgTarget, PgTools};
use crate::report::{tell, Ran};
use crate::verify::{is_due, mark_passed, verify_dump};

/// `oneuptime backup`'s options: backup.sh's, and where its tools are.
#[derive(Debug, Clone, Default, Args)]
pub struct BackupArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Run as npm start schedules it (BACKUP_SCHEDULE): logged to backup.log in the backup folder.
    #[arg(long)]
    pub scheduled: bool,
    /// Check that the new dump restores, into a scratch PostgreSQL in Docker.
    #[arg(long)]
    pub verify: bool,
    /// Export ClickHouse beside the dump.
    #[arg(long)]
    pub with_clickhouse: bool,
    /// Make ClickHouse's native backup (`BACKUP DATABASE ... TO ...`), using DESTINATION or CLICKHOUSE_BACKUP_DESTINATION.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "", value_name = "DESTINATION")]
    pub clickhouse_native_backup: Option<String>,
    /// Run pg_dump and psql from this folder, not from the postgres image in Docker.
    #[arg(long, value_name = "FOLDER")]
    pub postgres_tools: Option<PathBuf>,
    /// Ask ClickHouse at this URL of its HTTP interface, not with docker compose exec.
    #[arg(long, value_name = "URL")]
    pub clickhouse_url: Option<String>,
}

/// How long a scheduled backup waits for PostgreSQL, and how often it asks.
const WAIT_SECONDS: u64 = 600;
const WAIT_EVERY: u64 = 15;

/// A log over 1 MiB is moved aside before a scheduled backup writes to it.
const LOG_LIMIT: u64 = 1_048_576;

/// The value psql said, its digits only.
fn digits_of(said: &str) -> Option<u64> {
    said.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// A value `SELECT` says of the database backed up.
fn database_says(
    context: &Context<'_>,
    tools: &PgTools,
    target: &PgTarget,
    sql: &str,
) -> Option<String> {
    let said = context
        .runner
        .run(&tools.psql(target, &target.name, &[sql.to_string()]));
    said.succeeded().then_some(said.stdout)
}

/// The backup, logged to backup.log when npm start scheduled it.
pub async fn run(args: &BackupArgs, context: &Context<'_>, console: &mut Console<'_>) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    let folder = install.directory(&install.env.or("DATABASE_BACKUP_DIRECTORY", "./Backups"));
    if !args.scheduled || install.env.get("ONEUPTIME_BACKUP_LOGGED") == Some("1") {
        return backup(args, context, &install, &folder, console).await;
    }
    let log = folder.join("backup.log");
    let _ = create_private_dir_all(&folder);
    if fs::metadata(&log).is_ok_and(|meta| meta.len() > LOG_LIMIT) {
        let _ = fs::rename(&log, folder.join("backup.log.1"));
    }
    let opened = open_private_append(&log);
    let (mut out, mut err) = match opened.and_then(|file| Ok((file.try_clone()?, file))) {
        Ok(files) => files,
        Err(_) => return backup(args, context, &install, &folder, console).await,
    };
    let stamp = context.now.format("%Y-%m-%dT%H:%M:%SZ");
    let _ = write!(
        out,
        "\n{stamp} The backup npm start scheduled (BACKUP_SCHEDULE in config.env):\n"
    );
    let mut input = std::io::empty();
    let mut logged = Console::new(&mut out, &mut err, &mut input);
    backup(args, context, &install, &folder, &mut logged).await
}

/// The lock backup.sh takes: backup.sh itself, so that the two never run at once.
fn lock_of(install: &Install) -> Option<File> {
    ["backup.sh", crate::CONFIG_FILE]
        .iter()
        .find_map(|name| File::open(install.folder.join(name)).ok())
}

async fn backup(
    args: &BackupArgs,
    context: &Context<'_>,
    install: &Install,
    folder: &Path,
    console: &mut Console<'_>,
) -> i32 {
    let env = &install.env;
    let native = args.clickhouse_native_backup.is_some()
        || env.get("CLICKHOUSE_NATIVE_BACKUP") == Some("true")
        || (args.with_clickhouse || env.get("BACKUP_CLICKHOUSE") == Some("true"))
            && !env.or("CLICKHOUSE_BACKUP_DESTINATION", "").is_empty();
    let with_clickhouse =
        native || args.with_clickhouse || env.get("BACKUP_CLICKHOUSE") == Some("true");
    let target = install.target("BACKUP", "localhost");
    let tools = PgTools::of(env, args.postgres_tools.as_deref());
    let name = dump_name(
        &stamp_of(context.now),
        &install.installed_version(context.runner),
        "db",
    );
    let partial = format!("{name}.partial");
    if let Err(error) = create_private_dir_all(folder) {
        console.warn(&format!(
            "Backup failed: {} could not be made ({error}).",
            folder.display()
        ));
        return 1;
    }
    let lock = lock_of(install);
    if lock.as_ref().is_some_and(|lock| lock.try_lock().is_err()) {
        console.say("Backup not started: another backup of this OneUptime is running. Run it again once that one has finished.");
        return 1;
    }
    console.say("Starting backup....");
    let (mut reserve, mut estimate) = (0, None);
    if args.scheduled {
        let mut waited = 0;
        while database_says(context, &tools, &target, "SELECT 1").is_none() {
            if waited >= WAIT_SECONDS {
                console.say("PostgreSQL has not answered for ten minutes. Backing up anyway, to say what fails.");
                break;
            }
            (context.pause)(Duration::from_secs(WAIT_EVERY));
            waited += WAIT_EVERY;
        }
        reserve = reserve_bytes(context.runner, folder);
        if newest_first(folder).is_empty() {
            estimate = database_says(
                context,
                &tools,
                &target,
                "SELECT pg_database_size(current_database())",
            )
            .as_deref()
            .and_then(digits_of);
        }
    }
    let refused = have_room(context.runner, folder, reserve, estimate).err();
    let mut status = 0;
    if refused.is_none() {
        let is_running = install
            .running_services(context.runner)
            .iter()
            .any(|service| service == APP_SERVICE);
        let dumped = context
            .runner
            .run(&tools.dump(&target, folder, &partial, is_running));
        console.relay(&dumped.stderr);
        status = dumped.code();
    }
    let partial_path = folder.join(&partial);
    let mut exit = 1;
    let mut dumped = false;
    if let Some(refused) = &refused {
        console.say(&format!("Backup refused: {refused} Free some space there, or keep fewer days of backups (BACKUP_KEEP_DAYS in config.env), and run it again."));
    } else if status != 0 || fs::metadata(&partial_path).map_or(true, |meta| meta.len() == 0) {
        let _ = fs::remove_file(&partial_path);
        console.say(&format!("Backup failed: pg_dump exited with {status}. Check the DATABASE_BACKUP_* settings in config.env, that OneUptime's PostgreSQL is running, and that your user can run docker."));
    } else if fs::rename(&partial_path, folder.join(&name)).is_err() {
        console.say(&format!("Backup failed: pg_dump finished, but {partial} could not be renamed to {name}. Check that you may write to {}.", folder.display()));
    } else {
        let _ = set_private_file_mode(&folder.join(&name));
        (exit, dumped) = (0, true);
        console.say(&format!(
            "Backup completed successfully: {}",
            folder.join(&name).display()
        ));
        console.say("Reminder: back up config.env (especially ENCRYPTION_SECRET) separately. Without ENCRYPTION_SECRET, encrypted secrets in PostgreSQL cannot be decrypted after a restore.");
        let is_at_url = args.clickhouse_url.is_some();
        keep_days(
            &env.or("BACKUP_KEEP_DAYS", "14"),
            folder,
            &name,
            &|ch_folder, console| {
                forget_native_backup(install, context.runner, is_at_url, ch_folder, console);
            },
            console,
        );
    }
    let mut clickhouse = "skipped";
    let mut native_destination: Option<String> = None;
    let mut ch_folder_written: Option<String> = None;
    if exit == 0 && with_clickhouse {
        clickhouse = "failed";
        exit = 1;
        let database = env.or("CLICKHOUSE_DATABASE", "oneuptime");
        let ch_name = clickhouse_folder(&name);
        if !is_name(&database) {
            console.say(&format!("ClickHouse backup failed: CLICKHOUSE_DATABASE is \"{database}\" in config.env, and backup.sh takes a name of letters, digits and _ only."));
        } else if native {
            let cli_dest = args
                .clickhouse_native_backup
                .as_deref()
                .map(str::trim)
                .unwrap_or_default();
            let template = if !cli_dest.is_empty() {
                cli_dest.to_string()
            } else {
                env.or("CLICKHOUSE_BACKUP_DESTINATION", "")
            };
            if template.trim().is_empty() {
                console.warn("ClickHouse native backup failed: CLICKHOUSE_BACKUP_DESTINATION is empty in config.env and no destination was passed to --clickhouse-native-backup=<destination>.");
            } else {
                match ClickHouse::of(env, &install.folder, args.clickhouse_url.as_deref()) {
                    Ok(ch) => {
                        let backup_stem = name
                            .strip_prefix("db-")
                            .unwrap_or(&name)
                            .strip_suffix(".backup")
                            .unwrap_or(&name);
                        let day = day_of_month(&name).unwrap_or_default();
                        if let Some(resolved) = native_backup(
                            &ch,
                            context.runner,
                            context.pause,
                            &database,
                            &folder.join(&ch_name),
                            backup_stem,
                            template.trim(),
                            &day,
                            context.now,
                            console,
                        )
                        .await
                        {
                            (clickhouse, exit) = ("ok", 0);
                            native_destination = Some(resolved);
                            if folder.join(&ch_name).is_dir() {
                                ch_folder_written = Some(ch_name);
                            }
                        }
                    }
                    Err(error) => console.say(&format!("ClickHouse backup failed: {error}")),
                }
            }
        } else {
            match ClickHouse::of(env, &install.folder, args.clickhouse_url.as_deref()) {
                Ok(ch)
                    if export(
                        &ch,
                        context.runner,
                        &database,
                        folder,
                        &ch_name,
                        reserve,
                        console,
                    )
                    .await =>
                {
                    (clickhouse, exit) = ("ok", 0);
                    ch_folder_written = Some(ch_name);
                }
                Ok(_) => {}
                Err(error) => console.say(&format!("ClickHouse backup failed: {error}")),
            }
        }
    }
    let mut offsite = "skipped";
    if dumped && !env.or("BACKUP_OFFSITE_DESTINATION", "").trim().is_empty() {
        let days_raw = env.or("BACKUP_KEEP_DAYS", "14");
        let keep_days_num =
            if (1..=5).contains(&days_raw.len()) && days_raw.chars().all(|c| c.is_ascii_digit()) {
                days_raw.parse::<i64>().unwrap_or(0)
            } else {
                0
            };
        let copied = offsite::copy_backup(
            env,
            context.runner,
            &install.folder,
            folder,
            &name,
            keep_days_num,
            ch_folder_written.as_deref(),
            console,
        )
        .await;
        if copied {
            if let Some(stay_msg) = native_destination
                .as_deref()
                .and_then(native_backup_stays_message)
            {
                console.say(&stay_msg);
                offsite = "clickhouse-not-copied";
            } else {
                offsite = "ok";
            }
        } else {
            (offsite, exit) = ("failed", 1);
        }
    }
    let weekly = match env
        .get("BACKUP_VERIFY")
        .unwrap_or_default()
        .to_lowercase()
        .split_whitespace()
        .collect::<String>()
        .as_str()
    {
        "weekly" => true,
        "" | "off" => false,
        _ => {
            console.say(&format!("No weekly restore check: BACKUP_VERIFY is \"{}\" in config.env, which is neither weekly nor empty.", env.get("BACKUP_VERIFY").unwrap_or_default()));
            false
        }
    };
    let now = context.now.timestamp();
    let mut checked = None;
    if dumped && (args.verify || weekly && is_due(folder, now)) {
        let size = database_says(
            context,
            &tools,
            &target,
            "SELECT pg_database_size(current_database())",
        )
        .as_deref()
        .and_then(digits_of);
        let verified = verify_dump(context, env, &tools, folder, &name, size, console);
        if verified.outcome == "ok" {
            mark_passed(folder, now);
        } else {
            exit = 1;
        }
        checked = Some(verified);
    }
    let ran = Ran {
        status,
        size: fs::metadata(folder.join(&name)).ok().map(|meta| meta.len()),
        clickhouse: clickhouse.to_string(),
        refused: refused.is_some(),
        offsite: offsite.to_string(),
        verified: checked
            .as_ref()
            .map_or(String::new(), |checked| checked.outcome.to_string()),
        verify_seconds: checked.and_then(|checked| checked.seconds),
        verify_weekly: weekly,
    };
    console.say(&tell(env, &ran).await);
    exit
}

/// `backup_keep_days`: the dumps from more than BACKUP_KEEP_DAYS days before this one, deleted,
/// and `forget` told of each one's ClickHouse folder ([`prune`]).
fn keep_days(
    days: &str,
    folder: &Path,
    kept: &str,
    forget: &dyn Fn(&Path, &mut Console<'_>),
    console: &mut Console<'_>,
) {
    let number = (1..=5).contains(&days.len()) && days.chars().all(|c| c.is_ascii_digit());
    match days.parse::<i64>() {
        Ok(days) if number && days > 0 => prune(folder, days, kept, forget, console),
        Ok(_) if number => {}
        _ => console.say(&format!("No backup was deleted: BACKUP_KEEP_DAYS is \"{days}\" in config.env, not a number of days (BACKUP_KEEP_DAYS=14 keeps two weeks).")),
    }
}

/// `oneuptime backup` on this server's terminal.
pub async fn main(args: &BackupArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
