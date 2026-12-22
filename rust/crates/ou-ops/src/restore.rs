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

async fn check_backup_and_key(
    args: &RestoreArgs,
    r: &mut Restore<'_, '_>,
    plan: &mut RestorePlan,
    console: &mut Console<'_>,
) -> Option<i32> {
    let env = &r.install.env;
    r.step("Checking the backup", console);
    let listed = r
        .context
        .runner
        .run(&r.tools.list(&plan.folder, &plan.dump));
    if !listed.succeeded() {
        console.relay(&listed.stderr);
        return Some(
            r.fail(
                &format!(
                    "pg_restore cannot read {}: it is no dump backup.sh made (pg_dump --format=custom), or it is damaged.",
                    plan.dump_path.display()
                ),
                1,
                console,
            )
            .await,
        );
    }
    if let Some(version) = plan
        .dump_version
        .as_deref()
        .filter(|version| !plan.installed.is_empty() && version_is_newer(version, &plan.installed))
    {
        return Some(
            r.fail(
                &format!(
                    "OneUptime {version} made this backup, which is newer than this installation ({}). Update OneUptime first (set APP_TAG in config.env and run npm run update), then restore.",
                    plan.installed
                ),
                1,
                console,
            )
            .await,
        );
    }
    console.say("pg_restore reads it.");
    match &plan.dump_version {
        Some(version) if args.rollback => console.say(&format!(
            "OneUptime {version} made it, and goes back on it as it is."
        )),
        None if args.rollback => console.say("The release that made it goes back on it as it is."),
        Some(version)
            if !plan.installed.is_empty()
                && version_is_newer(&plan.installed, version)
                && plan.oneuptime =>
        {
            console.say(&format!(
                "OneUptime {version} made it. The restore brings its data up to {}.",
                plan.installed
            ))
        }
        _ => {}
    }
    let key_check = if let Some(file_answer) = key_file_answer(env) {
        file_answer
    } else {
        let extracted = r
            .context
            .runner
            .run(&r.tools.extract_key_check(&plan.folder, &plan.dump));
        check_dump_script(&extracted.stdout, env, args.rollback)
    };
    for line in key_check.line.lines() {
        console.say(line);
    }
    plan.key_check_status = key_check.exit_code;
    let allow_mismatch = env.get("ALLOW_ENCRYPTION_SECRET_MISMATCH") == Some("true");
    if plan.key_check_status == EXIT_DOES_NOT_MATCH {
        if allow_mismatch {
            console.say("ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway. Its stored credentials will read as empty, password sign-ins will fail, and API, probe and ingestion keys will not match until ENCRYPTION_SECRET is the backup's.");
        } else {
            console.warn("Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with. Restored, its stored credentials would read as empty, password sign-ins will fail, and API, probe and ingestion keys would not match.");
            console.warn("Set ENCRYPTION_SECRET in config.env to the value it had on the installation that made this backup (your config.env backup, or your secret store), then run npm run restore again. To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env.");
            return Some(3);
        }
    } else if plan.key_check_status == EXIT_NEEDS_BOTH_KEYS {
        if allow_mismatch {
            console.say("This backup was made during a rotation of ENCRYPTION_SECRET, config.env does not hold both of its keys, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway. What the missing key encrypted will read as empty, and the passwords and API keys it hashed will not match, until config.env holds both.");
        } else {
            console.warn("Restore stopped, and nothing was changed: this backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold both of its keys. Restored, what the missing key encrypted would read as empty, and the passwords and API keys it hashed will not match.");
            console.warn("Set ENCRYPTION_SECRET in config.env to the key that rotation went to, and ENCRYPTION_SECRET_PREVIOUS to the key it replaced, as the installation that made this backup had them (your config.env backup, or your secret store), then run npm run restore again. To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env.");
            return Some(3);
        }
    } else if plan.key_check_status != EXIT_MATCHES {
        console.say("Could not tell whether ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: make sure it is, or the restored credentials cannot be read.");
    }
    None
}

async fn check_postgres_preflight(
    args: &RestoreArgs,
    r: &mut Restore<'_, '_>,
    plan: &mut RestorePlan,
    console: &mut Console<'_>,
) -> Option<i32> {
    r.step("Checking PostgreSQL", console);
    let mut error = String::new();
    for candidate in ["postgres", "template1"]
        .into_iter()
        .filter(|candidate| *candidate != r.target.name)
    {
        match r.psql(candidate, &["SELECT 1".to_string()]) {
            Ok(_) => {
                r.maintenance = candidate.to_string();
                break;
            }
            Err(said) => error = said,
        }
    }
    let (host, port, user, live) = (
        r.target.host.clone(),
        r.target.port.clone(),
        r.target.user.clone(),
        r.target.name.clone(),
    );
    if r.maintenance.is_empty() {
        let error = if error.is_empty() {
            "no answer".to_string()
        } else {
            error
        };
        return Some(
            r.fail(
                &format!("Could not connect to PostgreSQL at {host}:{port} as {user}: {error}. Check DATABASE_RESTORE_* in config.env, and that PostgreSQL is running (docker compose up -d postgres)."),
                1,
                console,
            )
            .await,
        );
    }
    let facts_sql = format!(
        "SELECT (SELECT (rolsuper OR rolcreatedb)::text FROM pg_roles WHERE rolname = current_user) || '|' || COALESCE((SELECT pg_encoding_to_char(encoding) FROM pg_database WHERE datname = '{live}'), '') || '|' || (SELECT count(*) FROM pg_database WHERE datname IN ('{}', '{}'))::text || '|' || COALESCE((SELECT pg_has_role(current_user, datdba, 'USAGE')::text || '|' || pg_get_userbyid(datdba) FROM pg_database WHERE datname = '{live}'), 'true|')",
        plan.restored, plan.aside
    );
    let Ok(facts) = r.psql(&r.maintenance.clone(), &[facts_sql]) else {
        return Some(
            r.fail(
                &format!("Could not read the databases PostgreSQL holds at {host}:{port}."),
                1,
                console,
            )
            .await,
        );
    };
    let mut facts = facts.splitn(5, '|').map(str::to_string);
    let mut fact = || facts.next().unwrap_or_default();
    let (can_create, live_encoding, taken, may_rename, live_owner) =
        (fact(), fact(), fact(), fact(), fact());
    if can_create != "true" {
        return Some(
            r.fail(
                &format!("The database user {user} may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER {user} CREATEDB; and try again."),
                1,
                console,
            )
            .await,
        );
    }
    if may_rename != "true" {
        let owner_text = if live_owner.is_empty() {
            "another user".to_string()
        } else {
            live_owner
        };
        return Some(
            r.fail(
                &format!("The database user {user} may not rename {live}, which a restore needs: it puts the restored database in its place. {live} belongs to {owner_text}: set DATABASE_RESTORE_USERNAME and DATABASE_RESTORE_PASSWORD in config.env to that user, or to a superuser, and try again."),
                1,
                console,
            )
            .await,
        );
    }
    if taken != "0" {
        return Some(
            r.fail(
                &format!(
                    "A database named {} or {} is there already. Run the restore again.",
                    plan.restored, plan.aside
                ),
                1,
                console,
            )
            .await,
        );
    }
    plan.live_exists = !live_encoding.is_empty();
    plan.encoding = if plan.live_exists
        && live_encoding
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        live_encoding
    } else {
        "UTF8".to_string()
    };
    plan.safety = !args.no_safety_backup && plan.live_exists;
    console.say(&format!(
        "PostgreSQL at {host}:{port} answers, and {user} may create databases."
    ));
    None
}

async fn check_clickhouse_preflight(
    args: &RestoreArgs,
    r: &mut Restore<'_, '_>,
    plan: &mut RestorePlan,
    console: &mut Console<'_>,
) -> Option<i32> {
    if !plan.with_clickhouse {
        return None;
    }
    let env = &r.install.env;
    let export_dir = PathBuf::from(
        env.or(
            "CLICKHOUSE_RESTORE_DIRECTORY",
            &plan
                .folder
                .join(clickhouse_folder(&plan.dump))
                .display()
                .to_string(),
        ),
    );
    r.step("Checking ClickHouse", console);
    if !plan.oneuptime {
        return Some(
            r.fail(
                &format!(
                    "--with-clickhouse restores ClickHouse with the database OneUptime runs on, {}, and DATABASE_RESTORE_NAME is {}. Restore it without --with-clickhouse.",
                    env.or("DATABASE_NAME", "oneuptimedb"),
                    plan.live
                ),
                1,
                console,
            )
            .await,
        );
    }
    if !is_name(&plan.ch_db) {
        return Some(
            r.fail(
                &format!(
                    "CLICKHOUSE_DATABASE is \"{}\" in config.env, and restore.sh takes a name of letters, digits and _ only.",
                    plan.ch_db
                ),
                1,
                console,
            )
            .await,
        );
    }
    let holds = export_holds_tables(&export_dir);
    let record_path = export_dir.join("native-backup.txt");
    let use_native = args.clickhouse_native_restore.is_some() || (!holds && record_path.is_file());
    let ch_source = if use_native {
        let given = args
            .clickhouse_native_restore
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        let template = env.or("CLICKHOUSE_BACKUP_DESTINATION", "");
        let destination =
            match resolve_restore_destination(given, template.trim(), &record_path, &plan.dump) {
                Ok(dest) => dest,
                Err(error) => return Some(r.fail(&error, 1, console).await),
            };
        if !is_native_destination(&destination) {
            return Some(
                r.fail(
                    &format!(
                        "ClickHouse native restore destination is not valid: {}.",
                        shown_native_destination(&destination)
                    ),
                    1,
                    console,
                )
                .await,
            );
        }
        let source_database = record_value(&record_path, "database")
            .filter(|name| is_name(name))
            .unwrap_or_else(|| plan.ch_db.clone());
        ClickHouseSource::Native {
            destination,
            source_database,
        }
    } else {
        if !holds {
            return Some(
                r.fail(
                    &format!(
                        "There is no ClickHouse export beside the backup: {} holds none. npm run backup -- --with-clickhouse writes it with the dump. To restore the backup without ClickHouse, run the restore without --with-clickhouse.",
                        export_dir.display()
                    ),
                    1,
                    console,
                )
                .await,
            );
        }
        ClickHouseSource::Export(export_dir)
    };
    let ch = match ClickHouse::of(env, &r.install.folder, args.clickhouse_url.as_deref()) {
        Ok(ch) => ch,
        Err(error) => return Some(r.fail(&error, 1, console).await),
    };
    let part_restored = format!("{}_restore_{}", plan.ch_db, plan.time);
    let part_aside = format!("{}_old_{}", plan.ch_db, plan.time);
    let there = databases_there(&ch, r.context.runner, &[&plan.ch_db]).await;
    let taken = databases_there(&ch, r.context.runner, &[&part_restored, &part_aside]).await;
    let (Some(there), Some(taken)) = (there, taken) else {
        return Some(
            r.fail(
                "ClickHouse does not answer. Check that it is running (docker compose up -d clickhouse), and CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env.",
                1,
                console,
            )
            .await,
        );
    };
    if taken != 0 {
        return Some(
            r.fail(
                &format!("A ClickHouse database named {part_restored} or {part_aside} is there already. Run the restore again."),
                1,
                console,
            )
            .await,
        );
    }
    plan.ch_live_exists = there == 1;
    match &ch_source {
        ClickHouseSource::Export(dir) => console.say(&format!(
            "ClickHouse answers, and {} holds its export.",
            dir.display()
        )),
        ClickHouseSource::Native { destination, .. } => console.say(&format!(
            "ClickHouse answers, and its native backup is at {}.",
            shown_native_destination(destination)
        )),
    }
    let views = std::env::temp_dir().join(format!(
        "oneuptime-clickhouse-views.{}.{}",
        plan.time,
        std::process::id()
    ));
    r.clickhouse = Some(ClickHouseRestore {
        ch,
        source: ch_source,
        live: plan.ch_db.clone(),
        restored: part_restored,
        aside: part_aside,
        views,
        state: "",
    });
    None
}

fn print_plan_and_confirm(
    args: &RestoreArgs,
    r: &Restore<'_, '_>,
    plan: &RestorePlan,
    console: &mut Console<'_>,
) -> Option<i32> {
    let env = &r.install.env;
    console.say("");
    console.say("How it restores:");
    if plan.oneuptime {
        console.say("  - OneUptime stops: its app, ingress, probes and runner. PostgreSQL, Valkey and ClickHouse keep running.");
    }
    if plan.safety {
        console.say(&format!(
            "  - The current database is saved to {}.",
            plan.backups.join(&plan.safety_name).display()
        ));
    }
    console.say(&format!(
        "  - The backup is restored into a new database, {}.",
        plan.restored
    ));
    if let Some(part) = &r.clickhouse {
        match &part.source {
            ClickHouseSource::Export(_) => console.say(&format!("  - ClickHouse's tables are restored from the export beside the backup into a new ClickHouse database, {}, each table that holds rows once.", part.restored)),
            ClickHouseSource::Native { destination, .. } => console.say(&format!("  - ClickHouse's tables are restored from the native backup {} into a new ClickHouse database, {}, each table that holds rows once.", shown_native_destination(destination), part.restored)),
        }
        if plan.ch_live_exists {
            console.say(&format!("  - That takes the place of ClickHouse's {}, which is kept as {}, without its materialized views.", plan.ch_db, part.aside));
        } else {
            console.say(&format!(
                "  - That is named {}: ClickHouse has no such database now.",
                plan.ch_db
            ));
        }
    }
    if args.rollback {
        console.say(&format!("  - It keeps the schema of the release that made it: nothing brings it up to OneUptime {}.", plan.as_installed));
        if plan.with_clickhouse {
            console.say("  - ClickHouse's Distributed tables and views are made again by that release, when it starts.");
        }
    } else if plan.oneuptime && plan.with_clickhouse {
        console.say(&format!("  - It is brought up to OneUptime {}, with npm run migrate, which makes ClickHouse's Distributed tables and views again.", plan.as_installed));
    } else if plan.oneuptime {
        console.say(&format!(
            "  - It is brought up to OneUptime {}, with npm run migrate.",
            plan.as_installed
        ));
    }
    if plan.live_exists {
        console.say(&format!(
            "  - Only then does it take the place of {}, which is kept as {}.",
            plan.live, plan.aside
        ));
    } else {
        console.say(&format!(
            "  - Only then is it named {}: there is no such database now.",
            plan.live
        ));
    }
    if args.rollback {
        console.say(
            "  - OneUptime stays stopped, for the release that made the backup to start on it.",
        );
    } else if plan.oneuptime {
        console.say("  - OneUptime starts again.");
    }
    if plan.with_clickhouse {
        console.say(&format!(
            "If a step fails, {} and ClickHouse's {} stay as they are.",
            plan.live, plan.ch_db
        ));
    } else {
        console.say(&format!("If a step fails, {} stays as it is.", plan.live));
    }
    if plan.key_check_status != EXIT_MATCHES {
        console.say("Check that ENCRYPTION_SECRET in config.env is the one of the installation that made the backup.");
    }
    console.say("");
    if env.get("DATABASE_RESTORE_ASSUME_YES") == Some("1") {
        console.say("DATABASE_RESTORE_ASSUME_YES=1 is set, skipping confirmation.");
    } else {
        let answer = console
            .ask(&format!(
                "Do you want to restore into {}? [y/N] ",
                plan.live
            ))
            .unwrap_or_default();
        if !is_yes(&answer) {
            console.say("Restore aborted. Nothing was changed.");
            return Some(1);
        }
        console.say("OK!");
    }
    None
}

async fn stop_services_and_save_safety_backup(
    r: &mut Restore<'_, '_>,
    plan: &RestorePlan,
    interrupt: &RestoreInterrupt,
    console: &mut Console<'_>,
) -> Option<i32> {
    if plan.oneuptime {
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        r.step("Stopping OneUptime", console);
        r.stopped = r.running_services();
        if r.stopped.is_empty() {
            console.say("OneUptime is not running: nothing to stop.");
        } else {
            let mut stop = vec!["stop".to_string()];
            stop.extend(r.stopped.iter().cloned());
            let stopped = r.stopped.join(" ");
            let stop_ran = r
                .context
                .runner
                .run(&compose(&r.install.folder, &r.install.env, &stop).stdout(Output::Inherit));
            if let Some(code) = check_interrupted(interrupt, r, console).await {
                return Some(code);
            }
            if !stop_ran.succeeded() {
                return Some(
                    r.fail(
                        &format!("docker compose stop did not stop {stopped}."),
                        1,
                        console,
                    )
                    .await,
                );
            }
            console.say(&format!("Stopped {stopped}."));
        }
    }
    r.safety_partial = Some(plan.backups.join(format!("{}.partial", plan.safety_name)));
    if plan.safety {
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        r.step(
            &format!("Saving the current database to {}", plan.safety_name),
            console,
        );
        let _ = fs::create_dir_all(&plan.backups);
        if let Err(room) = have_room(r.context.runner, &plan.backups, 0, None) {
            if let Some(code) = check_interrupted(interrupt, r, console).await {
                return Some(code);
            }
            return Some(
                r.fail(
                    &format!("{room} Free some space there, or run npm run restore -- --no-safety-backup to restore without saving it: the current database is kept beside the restored one either way."),
                    1,
                    console,
                )
                .await,
            );
        }
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        let saved = r.context.runner.run(&r.tools.safety_dump(
            &r.target,
            &plan.backups,
            &format!("{}.partial", plan.safety_name),
        ));
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        console.relay(&saved.stderr);
        let partial = plan.backups.join(format!("{}.partial", plan.safety_name));
        let kept = saved.succeeded()
            && fs::metadata(&partial).is_ok_and(|meta| meta.len() > 0)
            && fs::rename(&partial, plan.backups.join(&plan.safety_name)).is_ok();
        if !kept {
            return Some(
                r.fail(
                    &format!(
                        "pg_dump did not save the current database (it exited with {}).",
                        saved.code()
                    ),
                    1,
                    console,
                )
                .await,
            );
        }
        console.say(&format!(
            "Saved: {}",
            plan.backups.join(&plan.safety_name).display()
        ));
    }
    None
}

async fn restore_postgres_staging(
    r: &mut Restore<'_, '_>,
    plan: &RestorePlan,
    interrupt: &RestoreInterrupt,
    console: &mut Console<'_>,
) -> Option<i32> {
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        return Some(code);
    }
    r.step(
        &format!(
            "Restoring the backup into a new database, {}",
            plan.restored
        ),
        console,
    );
    let owner_clause = plan
        .owner
        .as_ref()
        .map(|owner| format!(" OWNER \"{owner}\""))
        .unwrap_or_default();
    let created_db = r.psql(
        &r.maintenance.clone(),
        &[format!(
            "CREATE DATABASE \"{}\"{owner_clause} TEMPLATE template0 ENCODING '{}'",
            plan.restored, plan.encoding
        )],
    );
    if created_db.is_ok() {
        r.created = Some(plan.restored.clone());
    }
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        return Some(code);
    }
    if created_db.is_err() {
        return Some(
            r.fail(
                &format!("PostgreSQL did not create the database {}.", plan.restored),
                1,
                console,
            )
            .await,
        );
    }
    let pg_restored = r.context.runner.run(&r.tools.restore(
        &r.target,
        &plan.restored,
        &plan.folder,
        &plan.dump,
        plan.owner.as_deref(),
    ));
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        return Some(code);
    }
    console.relay(&pg_restored.stderr);
    if !pg_restored.succeeded() {
        let code = pg_restored.code();
        return Some(
            r.fail(
                &format!("pg_restore exited with {code}: its error is above."),
                code,
                console,
            )
            .await,
        );
    }
    console.say(&format!("Restored into {}.", plan.restored));
    None
}

async fn restore_and_switch_clickhouse(
    r: &mut Restore<'_, '_>,
    plan: &RestorePlan,
    interrupt: &RestoreInterrupt,
    console: &mut Console<'_>,
) -> Option<i32> {
    let part = r.clickhouse.take()?;
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        r.clickhouse = Some(part);
        return Some(code);
    }
    r.step(
        &format!(
            "Restoring ClickHouse into a new database, {}",
            part.restored
        ),
        console,
    );
    let (ch, source, part_restored, part_aside, views) = (
        part.ch.clone(),
        part.source.clone(),
        part.restored.clone(),
        part.aside.clone(),
        part.views.clone(),
    );
    r.clickhouse = Some(ClickHouseRestore {
        state: "restoring",
        ..part
    });
    match &source {
        ClickHouseSource::Export(dir) => {
            let restored_ch = tokio::select! {
                biased;
                () = interrupt.wait_interrupted() => {
                    let _mask = interrupt.mask();
                    interrupt.disarm();
                    return Some(
                        r.fail("It was stopped before it finished.", 130, console)
                            .await,
                    );
                }
                ok = restore_export(&ch, r.context.runner, dir, &part_restored, console) => ok,
            };
            if let Some(code) = check_interrupted(interrupt, r, console).await {
                return Some(code);
            }
            if !restored_ch {
                return Some(
                    r.fail(
                        &format!(
                            "ClickHouse did not restore the export in {}: its error is above.",
                            dir.display()
                        ),
                        1,
                        console,
                    )
                    .await,
                );
            }
        }
        ClickHouseSource::Native {
            destination,
            source_database,
        } => {
            let restored_ch = tokio::select! {
                biased;
                () = interrupt.wait_interrupted() => {
                    let _mask = interrupt.mask();
                    interrupt.disarm();
                    return Some(
                        r.fail("It was stopped before it finished.", 130, console)
                            .await,
                    );
                }
                ok = native_restore(
                    &ch,
                    r.context.runner,
                    r.context.pause,
                    destination,
                    source_database,
                    &part_restored,
                    console,
                ) => ok,
            };
            if let Some(code) = check_interrupted(interrupt, r, console).await {
                return Some(code);
            }
            if !restored_ch {
                return Some(
                    r.fail(
                        &format!(
                            "ClickHouse did not restore the native backup {}: its error is above.",
                            shown_native_destination(destination)
                        ),
                        1,
                        console,
                    )
                    .await,
                );
            }
        }
    }
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        return Some(code);
    }
    r.step(
        &format!(
            "Switching ClickHouse's {} to the restored database",
            plan.ch_db
        ),
        console,
    );
    // The ClickHouse rename switch is not stopped half way (`trap '' INT TERM`).
    let switched = {
        let _mask = interrupt.mask();
        switch(
            &ch,
            r.context.runner,
            &plan.ch_db,
            &part_restored,
            &part_aside,
            &views,
        )
        .await
    };
    let state = match switched {
        Switched::Done => "switched",
        Switched::Undone => "restoring",
        Switched::Stuck => "stuck",
    };
    r.clickhouse.iter_mut().for_each(|part| part.state = state);
    match switched {
        Switched::Stuck => Some(
            r.fail(
                &format!(
                    "ClickHouse did not rename the databases, and did not put its {} back as it was.",
                    plan.ch_db
                ),
                1,
                console,
            )
            .await,
        ),
        Switched::Undone => Some(
            r.fail(
                "ClickHouse did not rename the databases: its error is above.",
                1,
                console,
            )
            .await,
        ),
        Switched::Done if plan.ch_live_exists => {
            console.say(&format!(
                "ClickHouse's {} is the restored database. The one before is kept as {part_aside}, without its materialized views.",
                plan.ch_db
            ));
            None
        }
        Switched::Done => {
            console.say(&format!(
                "ClickHouse's {} is the restored database.",
                plan.ch_db
            ));
            None
        }
    }
}

async fn migrate_switch_postgres_and_restart(
    args: &RestoreArgs,
    r: &mut Restore<'_, '_>,
    plan: &RestorePlan,
    interrupt: &RestoreInterrupt,
    os_signals: &mut Option<OsSignalGuard>,
    hook_os_signals: bool,
    console: &mut Console<'_>,
) -> Option<i32> {
    if plan.oneuptime && !args.rollback {
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        r.step(
            &format!(
                "Bringing {} up to OneUptime {}",
                plan.restored, plan.as_installed
            ),
            console,
        );
        let migrate = compose(
            &r.install.folder,
            &r.install.env,
            &words(&[
                "run",
                "--rm",
                "-T",
                "-e",
                &format!("DATABASE_NAME={}", plan.restored),
                "app",
                "migrate",
            ]),
        )
        .stdout(Output::Inherit);
        let migrated = r.context.runner.run(&migrate);
        if let Some(code) = check_interrupted(interrupt, r, console).await {
            return Some(code);
        }
        if !migrated.succeeded() {
            return Some(
                r.fail(
                    "oneuptime migrate did not bring the restored database up to this OneUptime: its output above says why.",
                    1,
                    console,
                )
                .await,
            );
        }
    }
    if let Some(code) = check_interrupted(interrupt, r, console).await {
        return Some(code);
    }
    // The PostgreSQL rename switch is not stopped half way (`trap '' INT TERM`).
    {
        let _mask = interrupt.mask();
        if plan.live_exists {
            r.step(
                &format!("Switching {} to the restored database", plan.live),
                console,
            );
            if !r.switch(&plan.live, &plan.restored, &plan.aside) {
                interrupt.disarm();
                return Some(
                    r.fail(
                        "PostgreSQL did not rename the databases: its error is above.",
                        1,
                        console,
                    )
                    .await,
                );
            }
            console.say(&format!(
                "{} is the restored database. The one before is kept as {}.",
                plan.live, plan.aside
            ));
        } else {
            r.step(
                &format!("Naming the restored database {}", plan.live),
                console,
            );
            if r.psql(
                &r.maintenance.clone(),
                &[format!(
                    "ALTER DATABASE \"{}\" RENAME TO \"{}\"",
                    plan.restored, plan.live
                )],
            )
            .is_err()
            {
                interrupt.disarm();
                return Some(
                    r.fail(
                        &format!(
                            "PostgreSQL did not rename {} to {}.",
                            plan.restored, plan.live
                        ),
                        1,
                        console,
                    )
                    .await,
                );
            }
        }
        r.created = None;
    }
    // Past the switch (`trap - INT TERM`).
    interrupt.disarm();
    os_signals.take();
    if plan.oneuptime {
        r.step(
            "Clearing the permissions OneUptime cached from the data before",
            console,
        );
        clear_caches(r, console);
    }
    if !r.stopped.is_empty() && !args.rollback {
        r.step("Starting OneUptime", console);
        let started = r.context.runner.run(
            &compose(
                &r.install.folder,
                &r.install.env,
                &words(&["up", "--remove-orphans", "-d", "--wait"]),
            )
            .stdout(Output::Inherit),
        );
        if !started.succeeded() {
            return Some(
                not_started(
                    r,
                    started.code(),
                    plan.live_exists,
                    &plan.restored,
                    &plan.aside,
                    interrupt,
                    hook_os_signals,
                    console,
                )
                .await,
            );
        }
    }
    None
}

fn print_restore_summary(
    args: &RestoreArgs,
    r: &Restore<'_, '_>,
    plan: &RestorePlan,
    console: &mut Console<'_>,
) {
    let env = &r.install.env;
    console.say("");
    console.say(&format!(
        "Restore Completed: {} holds the backup {}.",
        plan.live, plan.dump
    ));
    if args.rollback {
        let release = plan
            .dump_version
            .clone()
            .unwrap_or("<its version>".to_string());
        let tag = if env.or("APP_TAG", "").starts_with("enterprise-") {
            format!("enterprise-{release}")
        } else {
            release.clone()
        };
        let made_by = plan
            .dump_version
            .clone()
            .unwrap_or("the release that made the backup".to_string());
        let installed_text = if plan.installed.is_empty() {
            "the release installed here".to_string()
        } else {
            plan.installed.clone()
        };
        console.say(&format!("OneUptime is stopped. npm run rollback starts {made_by} on it next. To start it yourself, check out the tag {release}, set APP_TAG in config.env to {tag}, and run npm start. npm start alone would start {installed_text} on it, and bring the data up to it."));
    } else if plan.oneuptime && r.stopped.is_empty() {
        console.say("OneUptime was not running: start it with npm start.");
    }
    if plan.live_exists {
        console.say(&format!("The database from before the restore is kept as {}. Once you are satisfied with the restored data, drop it:", plan.aside));
        match plan.host.as_str() {
            "host.docker.internal" | "localhost" | "127.0.0.1" => console.say(&format!(
                "  docker compose exec postgres psql -U {} -d postgres -c 'DROP DATABASE \"{}\"'",
                plan.user, plan.aside
            )),
            _ => console.say(&format!("  DROP DATABASE \"{}\";", plan.aside)),
        }
    }
    if plan.safety {
        console.say(&format!(
            "It is also saved in {}: npm run restore -- {} restores it.",
            plan.backups.join(&plan.safety_name).display(),
            plan.safety_name
        ));
    }
    if let Some(part) = r
        .clickhouse
        .as_ref()
        .filter(|part| part.state == "switched")
    {
        let _ = fs::remove_file(&part.views);
        let from = match &part.source {
            ClickHouseSource::Export(dir) => format!(
                "the export {}",
                dir.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            ClickHouseSource::Native { destination, .. } => {
                format!(
                    "the native backup {}",
                    shown_native_destination(destination)
                )
            }
        };
        if plan.ch_live_exists {
            console.say(&format!("ClickHouse's {} holds {from}. Its database from before the restore is kept as {}, without its materialized views. Once you are satisfied with the restored data, drop it:", plan.ch_db, part.aside));
            console.say(&format!(
                "  {}",
                clickhouse_command(&format!("DROP DATABASE `{}` SYNC", part.aside))
            ));
        } else {
            console.say(&format!("ClickHouse's {} holds {from}.", plan.ch_db));
        }
    }
    let effective_secret = env
        .get("ENCRYPTION_SECRET")
        .filter(|s| !s.is_empty())
        .unwrap_or("secret");
    let has_distinct_previous = env
        .get("ENCRYPTION_SECRET_PREVIOUS")
        .is_some_and(|p| !p.is_empty() && p != effective_secret);
    if plan.key_check_status == EXIT_MATCHES && has_distinct_previous {
        if args.rollback {
            console.say(
                "The keys in config.env read this backup, as its key check said before the restore.",
            );
        } else {
            console.say("ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS in config.env read this backup. Run npm run rotate-encryption-secret -- --apply to encrypt again with ENCRYPTION_SECRET what it holds under ENCRYPTION_SECRET_PREVIOUS, and keep ENCRYPTION_SECRET_PREVIOUS until it lists nothing left to hash again.");
        }
    } else if plan.key_check_status == EXIT_MATCHES {
        console.say("ENCRYPTION_SECRET in config.env is this backup's key.");
    } else {
        console.say("Reminder: verify ENCRYPTION_SECRET in config.env matches the installation that created this backup.");
    }
}

/// restore.sh's `^([yY][eE][sS]|[yY])+$`.
pub fn is_yes(answer: &str) -> bool {
    let mut rest = answer;
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        rest = if lower.starts_with("yes") {
            &rest[3..]
        } else if lower.starts_with('y') {
            &rest[1..]
        } else {
            return false;
        };
    }
    !answer.is_empty()
}

/// `restore_clear_caches`.
fn clear_caches(r: &Restore<'_, '_>, console: &mut Console<'_>) {
    let env = &r.install.env;
    let host = env.or("VALKEY_HOST", &env.or("REDIS_HOST", "valkey"));
    let database = env.or("VALKEY_DB", &env.or("REDIS_DB", "0"));
    if host != "valkey" && host != "redis" {
        console.say(&format!("Valkey is at {host}, not in this Docker Compose, so the cached permissions were not cleared. They expire on their own within a day. To clear them sooner, delete from Valkey each key that starts with project-permissions-, and each user-<user id> key."));
        return;
    }
    let cleared = r.context.runner.run(
        &compose(
            &r.install.folder,
            env,
            &words(&[
                "exec",
                "-T",
                "-e",
                &format!("RESTORE_VALKEY_DB={database}"),
                "valkey",
                "sh",
                "-s",
            ]),
        )
        .stdin(Input::Bytes(CLEAR_PERMISSION_CACHES.as_bytes().to_vec())),
    );
    console.relay(&cleared.stderr);
    if cleared.succeeded() {
        let count = cleared.stdout.trim();
        console.say(&format!(
            "Cleared {} cached permission sets.",
            if count.is_empty() { "0" } else { count }
        ));
    } else {
        console.say("Valkey did not answer, so the cached permissions were not cleared. They expire on their own within a day. To clear them sooner, delete from Valkey each key that starts with project-permissions-, and each user-<user id> key.");
    }
}

/// OneUptime did not start on the restored data: the database before put back.
#[allow(clippy::too_many_arguments)]
async fn not_started(
    r: &mut Restore<'_, '_>,
    code: i32,
    live_exists: bool,
    restored: &str,
    aside: &str,
    interrupt: &RestoreInterrupt,
    hook_os_signals: bool,
    console: &mut Console<'_>,
) -> i32 {
    let live = r.target.name.clone();
    console.warn("");
    console.warn(&format!("Restore failed at: {}.", r.step));
    console.warn(&format!("OneUptime did not start on the restored data (exit status {code}): the output above says why."));
    if !live_exists {
        console.warn(&format!("{live} is the restored database: there was none before it. Run npm run doctor to see why OneUptime does not start."));
        return 1;
    }
    // Keep signals ignored while putting the previous databases back (`trap '' INT TERM`).
    let _mask = interrupt.mask();
    let _os_signals = hook_os_signals.then(|| spawn_os_signal_forwarder(interrupt));
    let running = r.running_services();
    if !running.is_empty() {
        let mut stop = vec!["stop".to_string()];
        stop.extend(running);
        let _ = r
            .context
            .runner
            .run(&compose(&r.install.folder, &r.install.env, &stop).stdout(Output::Inherit));
    }
    if !r.switch(&live, aside, restored) {
        console.warn(&format!("The database from before the restore could not be put back: it is kept as {aside}, and {live} is the restored one. Run npm run doctor."));
        return 1;
    }
    if let Some(part) = r
        .clickhouse
        .as_ref()
        .filter(|part| part.state == "switched")
    {
        if switch_back(
            &part.ch,
            r.context.runner,
            &part.live,
            &part.restored,
            &part.aside,
            &part.views,
        )
        .await
        {
            let _ = fs::remove_file(&part.views);
            console.warn(&format!("ClickHouse's {} from before the restore is back too, with its views. The restored one is kept as {}.", part.live, part.restored));
        } else {
            Restore::clickhouse_stuck(part, console);
        }
    }
    clear_caches(r, console);
    r.start_stopped(console);
    console.warn(&format!("The database from before the restore is back as {live}, and OneUptime was started on it. The restored one is kept as {restored}. Run npm run doctor to see why OneUptime did not start on it."));
    1
}

/// `oneuptime restore` on this server's terminal.
pub async fn main(args: &RestoreArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
