//! `oneuptime restore`: restore.sh's restore of a Docker Compose install.
//! The backup is restored into a new database beside the current one, which
//! is saved first, and takes its place only once restored (and, for the
//! database OneUptime runs on, brought up to this release); a step that
//! fails leaves the current one as it was. Nothing is changed before the
//! operator says yes, or DATABASE_RESTORE_ASSUME_YES=1.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::Args;
#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::clickhouse::{
    databases_there, drop_database, export_holds_tables, is_name, is_native_destination,
    native_restore, record_value, resolve_restore_destination, restore_export,
    shown_native_destination, switch, switch_back, ClickHouse, Switched,
};
use crate::compose::{compose, words};
use crate::console::Console;
use crate::dumps::{
    clickhouse_folder, describe, dump_name, have_room, newest_first, stamp_of, version_is_newer,
    version_of,
};
use crate::encryption_key_check::{
    check_dump_script, key_file_answer, EXIT_DOES_NOT_MATCH, EXIT_MATCHES, EXIT_NEEDS_BOTH_KEYS,
};
use crate::install::{Context, Install};
use crate::postgres::{PgTarget, PgTools};
use crate::runner::{Input, Output};

mod steps;

pub use steps::is_yes;
use steps::{
    check_backup_and_key, check_clickhouse_preflight, check_postgres_preflight,
    migrate_switch_postgres_and_restart, print_plan_and_confirm, print_restore_summary,
    restore_and_switch_clickhouse, restore_postgres_staging, stop_services_and_save_safety_backup,
};
/// Scripts/Install/ClearPermissionCaches.sh, run in the Valkey container:
/// the permissions OneUptime cached from the data before, deleted.
pub const CLEAR_PERMISSION_CACHES: &str = r#"set -e
if [ -n "${VALKEY_PASSWORD:-}" ]; then
    REDISCLI_AUTH="$VALKEY_PASSWORD"
    export REDISCLI_AUTH
fi
database="${RESTORE_VALKEY_DB:-0}"
if [ "$(valkey-cli -n "$database" PING 2>/dev/null)" != "PONG" ]; then
    echo "Valkey did not answer PING." >&2
    exit 1
fi
{
    valkey-cli -n "$database" --scan --pattern 'project-permissions-*' |
        grep -E '^project-permissions-[A-Za-z0-9_:.-]+$' || true
    valkey-cli -n "$database" --scan --pattern 'user-*' |
        grep -E '^user-[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$' || true
} | xargs -r -n 500 valkey-cli -n "$database" UNLINK | awk '{ deleted += $1 } END { print deleted + 0 }'
"#;

/// The services a restore leaves running: the datastores.
const DATASTORES: [&str; 4] = ["postgres", "valkey", "clickhouse", "clamav"];

/// `oneuptime restore`'s options: restore.sh's, and where its tools are.
#[derive(Debug, Clone, Default, Args)]
pub struct RestoreArgs {
    /// The backup to restore: a file in the backup folder, or its path. The newest when left out.
    pub dump: Option<String>,
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Do not save the current database first.
    #[arg(long)]
    pub no_safety_backup: bool,
    /// Restore ClickHouse too, from the export beside the backup.
    #[arg(long)]
    pub with_clickhouse: bool,
    /// Restore ClickHouse from a native backup (`RESTORE DATABASE ... FROM ...`), using DESTINATION, native-backup.txt, or CLICKHOUSE_BACKUP_DESTINATION.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "", value_name = "DESTINATION")]
    pub clickhouse_native_restore: Option<String>,
    /// Keep the backup's schema, and leave OneUptime stopped for the release that made it.
    #[arg(long)]
    pub rollback: bool,
    /// Run pg_restore, pg_dump and psql from this folder, not from the postgres image in Docker.
    #[arg(long, value_name = "FOLDER")]
    pub postgres_tools: Option<PathBuf>,
    /// Ask ClickHouse at this URL of its HTTP interface, not with docker compose exec.
    #[arg(long, value_name = "URL")]
    pub clickhouse_url: Option<String>,
}

/// `restore_check_name`: a database name restore.sh takes.
pub fn is_database_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 63
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `restore_suffixed_name`: `name` cut so that it ends with `suffix` in 63 characters.
pub fn suffixed_name(name: &str, suffix: &str) -> String {
    let kept: String = name
        .chars()
        .take(63usize.saturating_sub(suffix.len()))
        .collect();
    format!("{kept}{suffix}")
}

/// `restore_end_connections_sql`: every other session on `names` ended, within 30 seconds.
pub fn end_connections_sql(names: &[&str]) -> String {
    let list = names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("DO $$ DECLARE deadline timestamptz := clock_timestamp() + interval '30 seconds'; BEGIN LOOP PERFORM pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname IN ({list}) AND pid <> pg_backend_pid(); PERFORM pg_stat_clear_snapshot(); EXIT WHEN NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname IN ({list}) AND pid <> pg_backend_pid()); IF clock_timestamp() > deadline THEN RAISE EXCEPTION 'Connections to {} did not close within 30 seconds.'; END IF; PERFORM pg_sleep(0.25); END LOOP; END $$", names.first().copied().unwrap_or_default())
}

/// `docker compose exec clickhouse clickhouse-client --query '<sql>'`.
fn clickhouse_command(sql: &str) -> String {
    format!("docker compose exec clickhouse clickhouse-client --query '{sql}'")
}

/// What a restore changed, to undo when a step fails.
struct Restore<'a, 'c> {
    context: &'a Context<'c>,
    install: &'a Install,
    tools: PgTools,
    target: PgTarget,
    maintenance: String,
    step: String,
    stopped: Vec<String>,
    created: Option<String>,
    safety_partial: Option<PathBuf>,
    clickhouse: Option<ClickHouseRestore>,
    /// CLICKHOUSE_DATABASE, when the restore restores ClickHouse.
    clickhouse_database: Option<String>,
}

/// Where ClickHouse's restored tables come from: an export directory or a native backup.
#[derive(Debug, Clone)]
enum ClickHouseSource {
    Export(PathBuf),
    Native {
        destination: String,
        source_database: String,
    },
}

/// ClickHouse's part of a restore.
struct ClickHouseRestore {
    ch: ClickHouse,
    source: ClickHouseSource,
    live: String,
    restored: String,
    aside: String,
    views: PathBuf,
    state: &'static str,
}

impl Restore<'_, '_> {
    /// `restore_psql`: the statements run on `database`; what psql said, or why not.
    fn psql(&self, database: &str, statements: &[String]) -> Result<String, String> {
        let said = self
            .context
            .runner
            .run(&self.tools.psql(&self.target, database, statements));
        if said.succeeded() {
            Ok(said.stdout.trim().to_string())
        } else {
            Err(said.stderr.trim().to_string())
        }
    }

    /// `restore_step`.
    fn step(&mut self, step: &str, console: &mut Console<'_>) {
        self.step = step.to_string();
        console.say("");
        console.say(&format!("==> {step}"));
    }

    /// `restore_drop_database`.
    fn drop_database(&self, name: &str) -> bool {
        self.psql(
            &self.maintenance,
            &[
                end_connections_sql(&[name]),
                format!("DROP DATABASE IF EXISTS \"{name}\""),
            ],
        )
        .is_ok()
    }

    /// `restore_switch`: `incoming` named `live`, and `live` kept as `aside`, at once.
    fn switch(&self, live: &str, incoming: &str, aside: &str) -> bool {
        let statements = [
            format!("ALTER DATABASE \"{live}\" WITH ALLOW_CONNECTIONS false"),
            end_connections_sql(&[live, incoming]),
            format!("ALTER DATABASE \"{live}\" RENAME TO \"{aside}\"; ALTER DATABASE \"{incoming}\" RENAME TO \"{live}\""),
            format!("ALTER DATABASE \"{aside}\" WITH ALLOW_CONNECTIONS true"),
        ];
        if self.psql(&self.maintenance, &statements).is_ok() {
            return true;
        }
        let _ = self.psql(
            &self.maintenance,
            &[format!(
                "ALTER DATABASE \"{live}\" WITH ALLOW_CONNECTIONS true"
            )],
        );
        let _ = self.psql(
            &self.maintenance,
            &[format!(
                "ALTER DATABASE \"{aside}\" WITH ALLOW_CONNECTIONS true"
            )],
        );
        self.psql(
            &self.maintenance,
            &[format!(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = '{incoming}')::text"
            )],
        )
        .is_ok_and(|said| said == "true")
    }

    /// `restore_running_services`: OneUptime's running services, not its datastores.
    fn running_services(&self) -> Vec<String> {
        let said = self.context.runner.run(&compose(
            &self.install.folder,
            &self.install.env,
            &words(&["ps", "--services", "--status", "running"]),
        ));
        let listed = if said.succeeded() {
            said.stdout
        } else {
            String::new()
        };
        listed
            .split_whitespace()
            .filter(|service| !DATASTORES.contains(service))
            .map(str::to_string)
            .collect()
    }

    /// `restore_start_stopped`.
    fn start_stopped(&self, console: &mut Console<'_>) {
        if self.stopped.is_empty() {
            return;
        }
        let mut args = vec!["start".to_string()];
        args.extend(self.stopped.iter().cloned());
        if !self
            .context
            .runner
            .run(&compose(&self.install.folder, &self.install.env, &args).stdout(Output::Inherit))
            .succeeded()
        {
            console.warn(&format!(
                "Could not start {} again: run npm start.",
                self.stopped.join(" ")
            ));
        }
    }

    /// `restore_clickhouse_stuck`.
    fn clickhouse_stuck(part: &ClickHouseRestore, console: &mut Console<'_>) {
        let (live, restored, aside) = (&part.live, &part.restored, &part.aside);
        console.warn(&format!("ClickHouse did not switch back: its error is above. See which databases it has with {}", clickhouse_command("SHOW DATABASES")));
        console.warn(&format!(
            "While {aside} is there, it is ClickHouse's database from before the restore. To put it back, with OneUptime stopped, run {}, then {}, then {}, and npm start: OneUptime makes its views again. Without {aside}, {live} is the one from before: npm start makes its views again.",
            clickhouse_command(&format!("RENAME DATABASE `{live}` TO `{restored}`")),
            clickhouse_command(&format!("RENAME DATABASE `{aside}` TO `{live}`")),
            clickhouse_command(&format!("DROP DATABASE `{restored}` SYNC")),
        ));
    }

    /// `restore_clickhouse_undo`.
    async fn undo_clickhouse(&mut self, console: &mut Console<'_>) {
        let runner = self.context.runner;
        let Some(part) = self.clickhouse.as_mut() else {
            if let Some(database) = &self.clickhouse_database {
                console.warn(&format!("ClickHouse's {database} was not changed."));
            }
            return;
        };
        let (live, restored) = (part.live.clone(), part.restored.clone());
        let dropped = format!("DROP DATABASE `{restored}` SYNC");
        match part.state {
            "restoring" if drop_database(&part.ch, runner, &restored).await.is_ok() => console.warn(&format!("The new ClickHouse database {restored} was dropped. ClickHouse's {live} was not changed.")),
            "restoring" => console.warn(&format!("ClickHouse's {live} was not changed, but the new ClickHouse database {restored} could not be dropped. Drop it yourself: {}", clickhouse_command(&dropped))),
            "switched" if !switch_back(&part.ch, runner, &live, &restored, &part.aside, &part.views).await => Self::clickhouse_stuck(part, console),
            "switched" => {
                let _ = fs::remove_file(&part.views);
                if drop_database(&part.ch, runner, &restored).await.is_ok() {
                    console.warn(&format!("ClickHouse's {live} is back as it was, with its views, and the restored one was dropped."));
                } else {
                    console.warn(&format!("ClickHouse's {live} is back as it was, with its views. The restored one, {restored}, could not be dropped. Drop it yourself: {}", clickhouse_command(&dropped)));
                }
            }
            "stuck" => Self::clickhouse_stuck(part, console),
            _ => console.warn(&format!("ClickHouse's {live} was not changed.")),
        }
        part.state = "";
    }

    /// `restore_fail`: why, undone, and the exit status.
    async fn fail(&mut self, message: &str, code: i32, console: &mut Console<'_>) -> i32 {
        console.warn("");
        console.warn(&format!("Restore failed at: {}.", self.step));
        console.warn(message);
        self.undo_clickhouse(console).await;
        if let Some(created) = self.created.take() {
            if self.drop_database(&created) {
                console.warn(&format!("The new database {created} was dropped."));
            } else {
                console.warn(&format!("Could not drop the new database {created}. Drop it yourself: DROP DATABASE \"{created}\";"));
            }
        }
        if let Some(partial) = &self.safety_partial {
            let _ = fs::remove_file(partial);
        }
        self.start_stopped(console);
        console.warn(&format!("{} was not changed.", self.target.name));
        code
    }
}

/// How the dump to restore was chosen.
struct Chosen {
    folder: PathBuf,
    name: String,
    as_: String,
}

/// The dump the operator named, or config.env's, or the newest.
fn choose(args: &RestoreArgs, install: &Install, backups: &Path) -> Result<Chosen, String> {
    let env = &install.env;
    let mut filename = env.or("DATABASE_RESTORE_FILENAME", "");
    let shipped = args.dump.is_none() && filename == "db-31.backup";
    if shipped {
        filename.clear();
    }
    let given = args
        .dump
        .clone()
        .map(|dump| match dump.contains('/') && !dump.starts_with('/') {
            true => std::path::absolute(&dump).map_or(dump, |path| path.display().to_string()),
            false => dump,
        });
    let mut name = given.clone().unwrap_or(filename);
    let mut folder = backups.to_path_buf();
    if let Some((parent, base)) = name.rsplit_once('/') {
        folder = install.directory(if parent.is_empty() { "/" } else { parent });
        name = base.to_string();
    }
    let as_ = if given.is_some() {
        "named on the command line".to_string()
    } else if !name.is_empty() {
        "DATABASE_RESTORE_FILENAME in config.env".to_string()
    } else {
        name = newest_first(&folder).into_iter().next().ok_or_else(|| {
            format!("Restore failed: there is no backup in {}. npm run backup writes them there; to restore one kept somewhere else, run npm run restore -- <its path>.", folder.display())
        })?;
        if shipped {
            "the newest backup in the folder: DATABASE_RESTORE_FILENAME=db-31.backup is the default older releases shipped, not a choice (npm run restore -- db-31.backup restores that one)".to_string()
        } else {
            "the newest backup in the folder, as DATABASE_RESTORE_FILENAME is empty".to_string()
        }
    };
    Ok(Chosen { folder, name, as_ })
}

/// `list_backups`: the five newest backups of `folder`.
fn list_backups(folder: &Path, context: &Context<'_>, console: &mut Console<'_>) {
    let newest: Vec<String> = newest_first(folder).into_iter().take(5).collect();
    if newest.is_empty() {
        return;
    }
    console.say(&format!("The newest backups in {}:", folder.display()));
    for name in &newest {
        console.say(&format!(
            "  {name}: {}",
            describe(folder, name, context.now)
        ));
    }
    console.say("To restore another one, run npm run restore -- <its file name>.");
}

/// Tracks `SIGINT`/`SIGTERM` interruption and critical-section signal masking for [`run`].
#[derive(Debug, Clone, Default)]
pub struct RestoreInterrupt {
    inner: Arc<RestoreInterruptInner>,
}

#[derive(Debug, Default)]
struct RestoreInterruptInner {
    armed: AtomicBool,
    masked: AtomicBool,
    interrupted: AtomicBool,
    notify: Notify,
}

struct SignalMaskGuard<'a> {
    interrupt: &'a RestoreInterrupt,
    previous: bool,
}

impl Drop for SignalMaskGuard<'_> {
    fn drop(&mut self) {
        self.interrupt
            .inner
            .masked
            .store(self.previous, Ordering::SeqCst);
    }
}

struct OsSignalGuard {
    handle: Option<JoinHandle<()>>,
}

impl Drop for OsSignalGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

impl RestoreInterrupt {
    /// Creates an unarmed interrupt controller.
    pub fn new() -> Self {
        Self::default()
    }

    /// Arms interrupt handling (matching `trap 'restore_fail ... 130' INT TERM`).
    pub fn arm(&self) {
        self.inner.masked.store(false, Ordering::SeqCst);
        self.inner.armed.store(true, Ordering::SeqCst);
    }

    /// Disarms interrupt handling (matching `trap - INT TERM`).
    pub fn disarm(&self) {
        self.inner.armed.store(false, Ordering::SeqCst);
        self.inner.masked.store(false, Ordering::SeqCst);
    }

    /// Masks interrupts while a database rename switch is in flight (matching `trap '' INT TERM`).
    fn mask(&self) -> SignalMaskGuard<'_> {
        let previous = self.inner.masked.swap(true, Ordering::SeqCst);
        SignalMaskGuard {
            interrupt: self,
            previous,
        }
    }

    /// Delivers an interrupt signal (`SIGINT` or `SIGTERM`). Ignored when unarmed or masked.
    pub fn trigger(&self) {
        if self.inner.armed.load(Ordering::SeqCst) && !self.inner.masked.load(Ordering::SeqCst) {
            self.inner.interrupted.store(true, Ordering::SeqCst);
            self.inner.notify.notify_waiters();
        }
    }

    /// Returns whether signals are currently masked inside a critical section.
    pub fn is_masked(&self) -> bool {
        self.inner.masked.load(Ordering::SeqCst)
    }

    /// Returns whether interrupt undo handling is currently armed.
    pub fn is_armed(&self) -> bool {
        self.inner.armed.load(Ordering::SeqCst)
    }

    /// Yields once to let pending OS signal tasks run, then consumes any pending interruption.
    async fn take_interrupted(&self) -> bool {
        tokio::task::yield_now().await;
        self.inner.interrupted.swap(false, Ordering::SeqCst)
    }

    /// Resolves as soon as an unmasked interruption is recorded.
    async fn wait_interrupted(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.inner.interrupted.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(unix)]
fn spawn_os_signal_forwarder(interrupt: &RestoreInterrupt) -> OsSignalGuard {
    let sigint = signal(SignalKind::interrupt()).ok();
    let sigterm = signal(SignalKind::terminate()).ok();
    if sigint.is_none() && sigterm.is_none() {
        return OsSignalGuard { handle: None };
    }
    let interrupt = interrupt.clone();
    let handle = tokio::spawn(async move {
        let mut sigint = sigint;
        let mut sigterm = sigterm;
        loop {
            match (&mut sigint, &mut sigterm) {
                (Some(int), Some(term)) => {
                    tokio::select! {
                        recv = int.recv() => {
                            if recv.is_none() {
                                sigint = None;
                            } else {
                                interrupt.trigger();
                            }
                        }
                        recv = term.recv() => {
                            if recv.is_none() {
                                sigterm = None;
                            } else {
                                interrupt.trigger();
                            }
                        }
                    }
                }
                (Some(int), None) => {
                    if int.recv().await.is_none() {
                        break;
                    }
                    interrupt.trigger();
                }
                (None, Some(term)) => {
                    if term.recv().await.is_none() {
                        break;
                    }
                    interrupt.trigger();
                }
                (None, None) => break,
            }
        }
    });
    OsSignalGuard {
        handle: Some(handle),
    }
}

#[cfg(not(unix))]
fn spawn_os_signal_forwarder(interrupt: &RestoreInterrupt) -> OsSignalGuard {
    let interrupt = interrupt.clone();
    let handle = tokio::spawn(async move {
        while tokio::signal::ctrl_c().await.is_ok() {
            interrupt.trigger();
        }
    });
    OsSignalGuard {
        handle: Some(handle),
    }
}

/// The restore.
pub async fn run(args: &RestoreArgs, context: &Context<'_>, console: &mut Console<'_>) -> i32 {
    let interrupt = RestoreInterrupt::new();
    run_inner(args, context, console, interrupt, true).await
}

/// Runs a restore with a caller-controlled [`RestoreInterrupt`] handle (for deterministic signal tests).
pub async fn run_with_interrupt(
    args: &RestoreArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
    interrupt: RestoreInterrupt,
) -> i32 {
    run_inner(args, context, console, interrupt, false).await
}

/// Validated parameters and derived names carried across the steps of [`run_inner`].
struct RestorePlan {
    with_clickhouse: bool,
    backups: PathBuf,
    folder: PathBuf,
    dump: String,
    dump_path: PathBuf,
    oneuptime: bool,
    owner: Option<String>,
    time: String,
    restored: String,
    aside: String,
    installed: String,
    as_installed: String,
    dump_version: Option<String>,
    host: String,
    user: String,
    live: String,
    live_exists: bool,
    encoding: String,
    safety: bool,
    safety_name: String,
    ch_db: String,
    ch_live_exists: bool,
    key_check_status: i32,
}

async fn check_interrupted(
    interrupt: &RestoreInterrupt,
    r: &mut Restore<'_, '_>,
    console: &mut Console<'_>,
) -> Option<i32> {
    if interrupt.take_interrupted().await {
        let _mask = interrupt.mask();
        interrupt.disarm();
        return Some(
            r.fail("It was stopped before it finished.", 130, console)
                .await,
        );
    }
    None
}

async fn run_inner(
    args: &RestoreArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
    interrupt: RestoreInterrupt,
    hook_os_signals: bool,
) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    let env = &install.env;
    let with_clickhouse = args.with_clickhouse
        || args.clickhouse_native_restore.is_some()
        || env.get("RESTORE_CLICKHOUSE") == Some("true");
    let target = install.target("RESTORE", "host.docker.internal");
    let backups = install.directory(&env.or("DATABASE_RESTORE_DIRECTORY", "./Backups"));
    let chosen = match choose(args, &install, &backups) {
        Ok(chosen) => chosen,
        Err(message) => {
            console.warn(&message);
            return 1;
        }
    };
    let (folder, dump) = (chosen.folder.clone(), chosen.name.clone());
    let dump_path = folder.join(&dump);
    if fs::metadata(&dump_path).map_or(true, |meta| meta.len() == 0) {
        console.warn(&format!(
            "Restore failed: backup file not found or empty: {}",
            dump_path.display()
        ));
        list_backups(&folder, context, console);
        return 1;
    }
    let oneuptime = target.name == env.or("DATABASE_NAME", "oneuptimedb");
    let owner = env.or("DATABASE_USERNAME", "");
    let owner = (oneuptime && !owner.is_empty() && owner != target.user).then_some(owner);
    let bad_name = [
        ("DATABASE_RESTORE_NAME", Some(&target.name)),
        ("DATABASE_USERNAME", owner.as_ref()),
    ]
    .into_iter()
    .find_map(|(setting, value)| {
        value
            .filter(|value| !is_database_name(value))
            .map(|value| (setting, value))
    });
    if let Some((setting, value)) = bad_name
        .filter(|(setting, _)| *setting == "DATABASE_RESTORE_NAME" || !args.rollback || oneuptime)
    {
        console.warn(&format!("Restore aborted: {setting} is \"{value}\". restore.sh takes a name of letters, digits, _, . and - only, 63 at most. Nothing was changed."));
        return 1;
    }
    if args.rollback && !oneuptime {
        console.warn(&format!("Restore aborted: --rollback restores the database OneUptime runs on, {}, and DATABASE_RESTORE_NAME is {}. Nothing was changed.", env.or("DATABASE_NAME", "oneuptimedb"), target.name));
        return 1;
    }

    let time = context.now.format("%Y%m%d%H%M%S").to_string();
    let restored = suffixed_name(&target.name, &format!("_restore_{time}"));
    let aside = suffixed_name(&target.name, &format!("_old_{time}"));
    let installed = install.installed_version(context.runner);
    let as_installed = if installed.is_empty() {
        "as installed here".to_string()
    } else {
        installed.clone()
    };
    let dump_version = version_of(&dump);
    let safety_name = dump_name(&stamp_of(context.now), &installed, "before-restore");
    let newest = newest_first(&folder).into_iter().next();
    console.say(&format!(
        "WARNING: this restore replaces the database {} with the backup.",
        target.name
    ));
    console.say(&format!(
        "  Target database : {} on {}:{}",
        target.name, target.host, target.port
    ));
    console.say(&format!("  Dump file       : {}", dump_path.display()));
    console.say(&format!(
        "  Made            : {}",
        describe(&folder, &dump, context.now)
    ));
    console.say(&format!("  Chosen          : {}", chosen.as_));
    if let Some(newest) = newest.filter(|newest| *newest != dump) {
        console.say(&format!(
            "  Not the newest  : {newest} is newer: {}",
            describe(&folder, &newest, context.now)
        ));
    }
    console.say("");
    list_backups(&folder, context, console);

    let mut plan = RestorePlan {
        with_clickhouse,
        backups,
        folder,
        dump,
        dump_path,
        oneuptime,
        owner,
        time,
        restored,
        aside,
        installed,
        as_installed,
        dump_version,
        host: target.host.clone(),
        user: target.user.clone(),
        live: target.name.clone(),
        live_exists: false,
        encoding: "UTF8".to_string(),
        safety: false,
        safety_name,
        ch_db: env.or("CLICKHOUSE_DATABASE", "oneuptime"),
        ch_live_exists: false,
        key_check_status: EXIT_MATCHES,
    };

    let mut restore = Restore {
        context,
        install: &install,
        tools: PgTools::of(env, args.postgres_tools.as_deref()),
        target,
        maintenance: String::new(),
        step: String::new(),
        stopped: Vec::new(),
        created: None,
        safety_partial: None,
        clickhouse: None,
        clickhouse_database: with_clickhouse.then(|| env.or("CLICKHOUSE_DATABASE", "oneuptime")),
    };
    let r = &mut restore;

    if let Some(code) = check_backup_and_key(args, r, &mut plan, console).await {
        return code;
    }
    if let Some(code) = check_postgres_preflight(args, r, &mut plan, console).await {
        return code;
    }
    if let Some(code) = check_clickhouse_preflight(args, r, &mut plan, console).await {
        return code;
    }
    if let Some(code) = print_plan_and_confirm(args, r, &plan, console) {
        return code;
    }

    console.say("Starting restore....");
    interrupt.arm();
    let mut os_signals = hook_os_signals.then(|| spawn_os_signal_forwarder(&interrupt));

    if let Some(code) = stop_services_and_save_safety_backup(r, &plan, &interrupt, console).await {
        return code;
    }
    if let Some(code) = restore_postgres_staging(r, &plan, &interrupt, console).await {
        return code;
    }
    if let Some(code) = restore_and_switch_clickhouse(r, &plan, &interrupt, console).await {
        return code;
    }
    if let Some(code) = migrate_switch_postgres_and_restart(
        args,
        r,
        &plan,
        &interrupt,
        &mut os_signals,
        hook_os_signals,
        console,
    )
    .await
    {
        return code;
    }

    print_restore_summary(args, r, &plan, console);
    0
}

/// `oneuptime restore` on this server's terminal.
pub async fn main(args: &RestoreArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
