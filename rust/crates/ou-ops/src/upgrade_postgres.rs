//! `oneuptime upgrade-postgres` (`Scripts/Install/UpgradePostgres.js`):
//! upgrades the bundled PostgreSQL container to a newer major version (default
//! `17`) on a fresh Docker volume (`postgres-<target>`), verifying exact
//! per-table row counts before switching `POSTGRES_VERSION` and
//! `POSTGRES_VOLUME` in `config.env`, and rolling back cleanly to the untouched
//! old volume if any step fails.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use serde_json::Value;

use crate::compose::compose;
use crate::console::{Console, OK, STOP};
use crate::dumps::stamp_of;
use crate::files::{not_written_reason_of, rewrite_config};
use crate::install::{Context, Install};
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
    /// Optional directory containing host `pg_dump`/`pg_restore`/`psql` tools.
    #[arg(long, value_name = "FOLDER")]
    pub postgres_tools: Option<PathBuf>,
}

impl Default for UpgradePostgresArgs {
    fn default() -> Self {
        Self {
            folder: PathBuf::from("."),
            target_version: "17".to_string(),
            postgres_tools: None,
        }
    }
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

fn run_compose_with(
    context: &Context<'_>,
    install: &Install,
    args: &[&str],
    overrides: &[(&str, &str)],
    stdin_file: Option<PathBuf>,
    stdout_file: Option<PathBuf>,
) -> Finished {
    let string_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    let mut cmd = compose(&install.folder, &install.env, &string_args);
    for &(k, v) in overrides {
        cmd = cmd.env(k, v);
    }
    if let Some(path) = stdin_file {
        cmd = cmd.stdin(Input::File(path));
    }
    if let Some(path) = stdout_file {
        cmd = cmd.stdout(Output::File(path));
    }
    context.runner.run(&cmd)
}

fn wait_postgres_ready(
    context: &Context<'_>,
    install: &Install,
    user: &str,
    database: &str,
    overrides: &[(&str, &str)],
) -> bool {
    for _ in 0..READY_TRIES {
        let ready = run_compose_with(
            context,
            install,
            &[
                "exec",
                "-T",
                SERVICE,
                "pg_isready",
                "-U",
                user,
                "-d",
                database,
            ],
            overrides,
            None,
            None,
        );
        if ready.succeeded() {
            return true;
        }
        (context.pause)(Duration::from_secs(READY_PAUSE_SECONDS));
    }
    false
}

fn rollback_new_volume(
    context: &Context<'_>,
    install: &Install,
    new_volume: &str,
    new_overrides: &[(&str, &str)],
    console: &mut Console<'_>,
) {
    let _ = run_compose_with(
        context,
        install,
        &["stop", SERVICE],
        new_overrides,
        None,
        None,
    );
    let _ = run_compose_with(
        context,
        install,
        &["rm", "-f", SERVICE],
        new_overrides,
        None,
        None,
    );
    let _ = context.runner.run(
        &Command::new("docker", ["volume", "rm", "-f", new_volume]).cwd(install.folder.clone()),
    );
    let _ = run_compose_with(context, install, &["up", "-d"], &[], None, None);
    console.say(&format!(
        "  {OK} Rolled back: removed {new_volume} and restarted OneUptime on its previous PostgreSQL volume. Nothing in config.env changed."
    ));
}

struct UpgradePlan {
    contents: String,
    from_version: String,
    to_version: String,
    to_volume: String,
    new_volume: String,
    user: String,
    database: String,
    dump_name: String,
    dump_path: PathBuf,
}

impl UpgradePlan {
    fn new_overrides(&self) -> [(&str, &str); 2] {
        [
            ("POSTGRES_VERSION", self.to_version.as_str()),
            ("POSTGRES_VOLUME", self.to_volume.as_str()),
        ]
    }
}

fn preflight_upgrade_postgres(
    args: &UpgradePostgresArgs,
    context: &Context<'_>,
    install: &Install,
    config_path: &std::path::Path,
    console: &mut Console<'_>,
) -> Result<UpgradePlan, i32> {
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
    let Some(to_major) = major_of(&to_version) else {
        console.say(&format!(
            "  {STOP} --target-version {to_version} is not a PostgreSQL major version."
        ));
        return Err(1);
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

    let new_overrides = [
        ("POSTGRES_VERSION", to_version.as_str()),
        ("POSTGRES_VOLUME", to_volume.as_str()),
    ];
    let rendered = run_compose_with(
        context,
        install,
        &["config", "--format", "json"],
        &new_overrides,
        None,
        None,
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
    let Some(vol_def) = project.get("volumes").and_then(|v| v.get(&to_volume)) else {
        console.say(&format!(
            "  {STOP} This release's compose files declare no {to_volume} volume for PostgreSQL {to_version}: run oneuptime update first, then oneuptime upgrade-postgres. Nothing changed."
        ));
        return Err(1);
    };
    let new_volume = vol_def
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{project_name}_{to_volume}"));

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
                "  {STOP} Could not pull {image}: {}. Nothing changed.",
                error_of(&pulled)
            ));
            return Err(1);
        }
    }

    let backups_dir = install.directory(&install.env.or("DATABASE_BACKUP_DIRECTORY", "./Backups"));
    if let Err(err) = fs::create_dir_all(&backups_dir) {
        console.say(&format!(
            "  {STOP} Could not create backup folder {}: {err}. Nothing changed.",
            backups_dir.display()
        ));
        return Err(1);
    }
    let dump_name = format!(
        "before-postgres-{from_major}-to-{to_major}-{}.backup",
        stamp_of(context.now)
    );
    let dump_path = backups_dir.join(&dump_name);

    Ok(UpgradePlan {
        contents,
        from_version,
        to_version,
        to_volume,
        new_volume,
        user,
        database,
        dump_name,
        dump_path,
    })
}

fn dump_old_postgres(
    context: &Context<'_>,
    install: &Install,
    plan: &UpgradePlan,
    console: &mut Console<'_>,
) -> Option<BTreeMap<String, u64>> {
    console.say(&format!(
        "  {OK} Stopping OneUptime and preparing PostgreSQL {} dump...",
        plan.from_version
    ));
    let stopped = run_compose_with(context, install, &["stop"], &[], None, None);
    if !stopped.succeeded() {
        console.say(&format!(
            "  {STOP} Could not stop OneUptime: {}.",
            error_of(&stopped)
        ));
        return None;
    }
    let up_old = run_compose_with(context, install, &["up", "-d", SERVICE], &[], None, None);
    if !up_old.succeeded()
        || !wait_postgres_ready(context, install, &plan.user, &plan.database, &[])
    {
        let _ = run_compose_with(context, install, &["up", "-d"], &[], None, None);
        console.say(&format!(
            "  {STOP} PostgreSQL {} did not become ready. Restarted OneUptime without changing data.",
            plan.from_version
        ));
        return None;
    }

    let before_res = run_compose_with(
        context,
        install,
        &[
            "exec",
            "-T",
            SERVICE,
            "psql",
            "-U",
            &plan.user,
            "-d",
            &plan.database,
            "-At",
            "-c",
            COUNT_ROWS_QUERY,
        ],
        &[],
        None,
        None,
    );
    if !before_res.succeeded() {
        let _ = run_compose_with(context, install, &["up", "-d"], &[], None, None);
        console.say(&format!(
            "  {STOP} Could not count rows before upgrade: {}.",
            error_of(&before_res)
        ));
        return None;
    }
    let before_counts = row_counts_of(&before_res.stdout);

    console.say(&format!(
        "  {OK} Dumping {} to {}...",
        plan.database,
        plan.dump_path.display()
    ));
    let dumped = run_compose_with(
        context,
        install,
        &[
            "exec",
            "-T",
            SERVICE,
            "pg_dump",
            "-U",
            &plan.user,
            "-d",
            &plan.database,
            "--format=custom",
        ],
        &[],
        None,
        Some(plan.dump_path.clone()),
    );
    if !dumped.succeeded() || fs::metadata(&plan.dump_path).map_or(true, |m| m.len() == 0) {
        let _ = fs::remove_file(&plan.dump_path);
        let _ = run_compose_with(context, install, &["up", "-d"], &[], None, None);
        console.say(&format!(
            "  {STOP} pg_dump failed: {}. Restarted OneUptime on PostgreSQL {}.",
            error_of(&dumped),
            plan.from_version
        ));
        return None;
    }

    Some(before_counts)
}

fn restore_and_verify_new_postgres(
    context: &Context<'_>,
    install: &Install,
    plan: &UpgradePlan,
    before_counts: &BTreeMap<String, u64>,
    console: &mut Console<'_>,
) -> Option<usize> {
    let new_overrides = plan.new_overrides();
    let _ = run_compose_with(context, install, &["stop", SERVICE], &[], None, None);
    let _ = run_compose_with(context, install, &["rm", "-f", SERVICE], &[], None, None);
    console.say(&format!(
        "  {OK} Starting PostgreSQL {} on new volume {}...",
        plan.to_version, plan.new_volume
    ));
    let up_new = run_compose_with(
        context,
        install,
        &["up", "-d", SERVICE],
        &new_overrides,
        None,
        None,
    );
    if !up_new.succeeded()
        || !wait_postgres_ready(context, install, &plan.user, &plan.database, &new_overrides)
    {
        console.say(&format!(
            "  {STOP} PostgreSQL {} did not start cleanly: {}.",
            plan.to_version,
            error_of(&up_new)
        ));
        rollback_new_volume(context, install, &plan.new_volume, &new_overrides, console);
        return None;
    }

    console.say(&format!(
        "  {OK} Restoring {} into PostgreSQL {}...",
        plan.dump_name, plan.to_version
    ));
    let mut restore_args = vec![
        "exec",
        "-T",
        SERVICE,
        "pg_restore",
        "-U",
        &plan.user,
        "-d",
        &plan.database,
    ];
    restore_args.extend(RESTORE_FLAGS);
    let restored = run_compose_with(
        context,
        install,
        &restore_args,
        &new_overrides,
        Some(plan.dump_path.clone()),
        None,
    );
    if !restored.succeeded() {
        console.say(&format!(
            "  {STOP} pg_restore into PostgreSQL {} failed: {}.",
            plan.to_version,
            error_of(&restored)
        ));
        rollback_new_volume(context, install, &plan.new_volume, &new_overrides, console);
        return None;
    }

    let _ = run_compose_with(
        context,
        install,
        &[
            "exec",
            "-T",
            SERVICE,
            "psql",
            "-U",
            &plan.user,
            "-d",
            &plan.database,
            "-c",
            "ANALYZE;",
        ],
        &new_overrides,
        None,
        None,
    );

    let after_res = run_compose_with(
        context,
        install,
        &[
            "exec",
            "-T",
            SERVICE,
            "psql",
            "-U",
            &plan.user,
            "-d",
            &plan.database,
            "-At",
            "-c",
            COUNT_ROWS_QUERY,
        ],
        &new_overrides,
        None,
        None,
    );
    if !after_res.succeeded() {
        console.say(&format!(
            "  {STOP} Could not verify row counts on PostgreSQL {}: {}.",
            plan.to_version,
            error_of(&after_res)
        ));
        rollback_new_volume(context, install, &plan.new_volume, &new_overrides, console);
        return None;
    }
    let after_counts = row_counts_of(&after_res.stdout);
    let diffs = row_count_differences(before_counts, &after_counts);
    if !diffs.is_empty() {
        let shown: Vec<&str> = diffs
            .iter()
            .take(MAX_TABLES_NAMED)
            .map(String::as_str)
            .collect();
        console.say(&format!(
            "  {STOP} Row counts differ after restore ({} table{}): {}.",
            diffs.len(),
            if diffs.len() == 1 { "" } else { "s" },
            shown.join("; ")
        ));
        rollback_new_volume(context, install, &plan.new_volume, &new_overrides, console);
        return None;
    }

    Some(after_counts.len())
}

/// Runs `oneuptime upgrade-postgres`; returns exit code (`0` ok/up-to-date, `1` failed).
pub async fn run(
    args: &UpgradePostgresArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    let config_path = install.folder.join(CONFIG_FILE);

    let plan = match preflight_upgrade_postgres(args, context, &install, &config_path, console) {
        Ok(plan) => plan,
        Err(code) => return code,
    };

    let Some(before_counts) = dump_old_postgres(context, &install, &plan, console) else {
        return 1;
    };

    let Some(verified_tables) =
        restore_and_verify_new_postgres(context, &install, &plan, &before_counts, console)
    else {
        return 1;
    };

    // Commit config.env change and start OneUptime
    let new_overrides = plan.new_overrides();
    let next_config = set_setting(
        &set_setting(&plan.contents, "POSTGRES_VERSION", &plan.to_version),
        "POSTGRES_VOLUME",
        &plan.to_volume,
    );
    if let Err(err) = rewrite_config(&config_path, &next_config, context.now) {
        console.say(&format!(
            "  {STOP} Could not update {CONFIG_FILE}: {}.",
            not_written_reason_of(&err)
        ));
        rollback_new_volume(context, &install, &plan.new_volume, &new_overrides, console);
        return 1;
    }

    let reloaded = Install::load(&install.folder, context.process.clone());
    let started = run_compose_with(context, &reloaded, &["up", "-d"], &[], None, None);
    if !started.succeeded() {
        console.say(&format!(
            "  {STOP} OneUptime did not start on PostgreSQL {}: {}.",
            plan.to_version,
            error_of(&started)
        ));
        return 1;
    }

    console.say(&format!(
        "  {OK} Upgraded PostgreSQL from {} to {} ({verified_tables} tables verified, dump kept at {}).",
        plan.from_version,
        plan.to_version,
        plan.dump_path.display()
    ));
    0
}

/// Runs `oneuptime upgrade-postgres` on this server's terminal.
pub async fn main(args: &UpgradePostgresArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
