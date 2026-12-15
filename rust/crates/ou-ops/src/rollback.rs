//! `oneuptime rollback` (`Scripts/Install/Rollback.js`):
//! takes a Docker Compose install back to an earlier release — its git tag,
//! pinned `APP_TAG`, and images — optionally restoring the backup that release
//! made (`--restore <backup>`) via `restore::run` with `--rollback`.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;

use crate::compose::{compose, words};
use crate::console::{Console, OK, STOP};
use crate::dumps::version_of;
use crate::files::{not_written_reason_of, rewrite_config, unreadable_finding_of};
use crate::install::{Context, Install};
use crate::restore::{self, RestoreArgs};
use crate::runner::{Command, Output, Runner};
use crate::settings::set_setting;
use crate::update::{parse_version, read_previous_version};
use crate::CONFIG_FILE;

const ROLLING_BACK_URL: &str = "https://oneuptime.com/docs/installation/upgrading#rolling-back";
const ENTERPRISE_TAG_PREFIX: &str = "enterprise-";

/// `oneuptime rollback` CLI options.
#[derive(Debug, Clone, Default, Args)]
pub struct RollbackArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Release version to roll back to (defaults to backup version or `.oneuptime/previous-version`).
    #[arg(long, value_name = "VERSION")]
    pub to: Option<String>,
    /// Backup filename or path to restore before rolling back (`restore --rollback`).
    #[arg(long, value_name = "BACKUP")]
    pub restore: Option<String>,
    /// Skip interactive confirmation during backup restore (`DATABASE_RESTORE_ASSUME_YES=1`).
    #[arg(long)]
    pub yes: bool,
}

fn git(runner: &dyn Runner, folder: &Path, args: &[&str]) -> crate::runner::Finished {
    runner.run(&Command::new("git", args.iter().copied()).cwd(folder.to_path_buf()))
}

fn resolve_backup(install: &Install, named: &str) -> (String, PathBuf, bool) {
    let where_path = if named.contains('/') {
        let p = PathBuf::from(named);
        if p.is_absolute() {
            p
        } else {
            install.folder.join(p)
        }
    } else {
        install
            .directory(&install.env.or("DATABASE_RESTORE_DIRECTORY", "./Backups"))
            .join(named)
    };
    let name = where_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| named.to_string());
    let found = fs::metadata(&where_path).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
    (name, where_path, found)
}

/// Runs `oneuptime rollback`; returns exit code (`0` ok, `1` stopped/failed).
pub async fn run(args: &RollbackArgs, context: &Context<'_>, console: &mut Console<'_>) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    console.say("Rolling OneUptime back:");

    let config_path = install.folder.join(CONFIG_FILE);
    if !config_path.exists() {
        console.say(&format!(
            "  {STOP} There is no {CONFIG_FILE} in {}. Nothing was changed.",
            install.folder.display()
        ));
        return 1;
    }
    if let Some(unreadable) = unreadable_finding_of(
        &config_path,
        "oneuptime rollback",
        crate::files::current_uid(),
    ) {
        console.say(&format!(
            "  {STOP} {} Nothing was changed.",
            unreadable.message
        ));
        console.say(&format!("      Fix: {}", unreadable.fix));
        return 1;
    }

    let current_raw = install
        .running_version(context.runner)
        .await
        .version
        .unwrap_or_default();
    let Some(current_ver) = parse_version(&current_raw) else {
        console.say(&format!(
            "  {STOP} Could not tell which release of OneUptime runs here, so there is nothing to go back from, and nothing was changed. Start OneUptime and run oneuptime rollback again, or go to a release with oneuptime update --to <version>."
        ));
        return 1;
    };

    let named_to = args
        .to
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            install
                .env
                .get("ONEUPTIME_ROLLBACK_TO")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        });
    let restore_arg = args
        .restore
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            install
                .env
                .get("ONEUPTIME_ROLLBACK_RESTORE")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        });

    let mut target_ver = match &named_to {
        Some(raw) => match parse_version(raw) {
            Some(v) => Some(v),
            None => {
                console.say(&format!(
                    "  {STOP} --to / ONEUPTIME_ROLLBACK_TO is {raw}, which names no release, so nothing was changed. Write a release's version, such as 17.3.0."
                ));
                return 1;
            }
        },
        None => None,
    };

    let mut backup_info: Option<(String, String)> = None;
    if let Some(ref restore_raw) = restore_arg {
        let (name, path, found) = resolve_backup(&install, restore_raw);
        if !found {
            console.say(&format!(
                "  {STOP} --restore names {restore_raw}, and {} is no backup (it is not there, or it is empty), so nothing was changed.",
                path.display()
            ));
            return 1;
        }
        let made_by = version_of(&name).and_then(|v| parse_version(&v));
        if made_by.is_none() && target_ver.is_none() {
            console.say(&format!(
                "  {STOP} {name} does not say which release of OneUptime made it, so nothing was changed. Name that release as well: oneuptime rollback --to <version> --restore {restore_raw}"
            ));
            return 1;
        }
        if let (Some(made), Some(target)) = (made_by, target_ver) {
            if made != target {
                console.say(&format!(
                    "  {STOP} OneUptime {made} made {name}, not {target}, so nothing was changed. A backup restores onto the release that made it: name a backup {target} made, or leave --to out to go back to {made}."
                ));
                return 1;
            }
        }
        if target_ver.is_none() {
            target_ver = made_by;
        }
        backup_info = Some((name, restore_raw.clone()));
    }

    let Some(target) = target_ver
        .or_else(|| read_previous_version(&install.folder).and_then(|prev| parse_version(&prev)))
    else {
        console.say(&format!(
            "  {STOP} Nothing here says which release ran before {current_ver}, so nothing was changed. Name the release to go back to: oneuptime rollback --to <version>"
        ));
        return 1;
    };

    if target == current_ver {
        console.say(&format!(
            "  {STOP} OneUptime {current_ver} runs here already, so nothing was changed."
        ));
        return 1;
    }
    if target > current_ver {
        console.say(&format!(
            "  {STOP} {target} is newer than {current_ver}, which runs here, and oneuptime rollback only goes back, so nothing was changed. To go to {target}, run oneuptime update --to {target}."
        ));
        return 1;
    }

    if !git(
        context.runner,
        &install.folder,
        &["rev-parse", "--is-inside-work-tree"],
    )
    .succeeded()
    {
        console.say(&format!(
            "  {STOP} This folder is not a git checkout, so oneuptime rollback cannot put {target}'s files here, and nothing was changed. How to roll back: {ROLLING_BACK_URL}"
        ));
        return 1;
    }

    let dirty = git(
        context.runner,
        &install.folder,
        &["status", "--porcelain", "--untracked-files=no"],
    );
    if !dirty.succeeded() || !dirty.stdout.trim().is_empty() {
        console.say(&format!(
            "  {STOP} Files changed in this folder by hand (git status shows them) could keep git from checking out {target}, so nothing was restored or changed. Put your changes in docker-compose.override.yml or config.env instead, then run oneuptime rollback again."
        ));
        return 1;
    }

    let backup_note = backup_info
        .as_ref()
        .map(|(name, _)| format!(", on the backup {name}"))
        .unwrap_or_default();
    console.say(&format!(
        "  {OK} Going back from {current_ver} to {target}{backup_note}."
    ));

    // Optional database restore in --rollback mode
    if let Some((backup_name, backup_raw)) = backup_info {
        let mut restore_process = context.process.clone();
        if args.yes {
            restore_process.insert("DATABASE_RESTORE_ASSUME_YES".to_string(), "1".to_string());
        }
        let restore_ctx = Context {
            runner: context.runner,
            now: context.now,
            process: restore_process,
            pause: context.pause,
        };
        let restore_args = RestoreArgs {
            dump: Some(backup_raw),
            folder: install.folder.clone(),
            rollback: true,
            ..RestoreArgs::default()
        };
        let rcode = restore::run(&restore_args, &restore_ctx, console).await;
        if rcode != 0 {
            console.say(&format!(
                "  {STOP} Restore of {backup_name} failed, so nothing was rolled back."
            ));
            return 1;
        }
    }

    // Checkout target release tag
    let tag_v = format!("v{target}");
    let tag_plain = target.to_string();
    let checked = git(context.runner, &install.folder, &["checkout", &tag_v]);
    if !checked.succeeded() {
        let fallback = git(context.runner, &install.folder, &["checkout", &tag_plain]);
        if !fallback.succeeded() {
            console.say(&format!(
                "  {STOP} git checkout {target} failed: {}",
                fallback.stderr.trim()
            ));
            return 1;
        }
    }

    // Pin APP_TAG in config.env
    let raw_config = match fs::read_to_string(&config_path) {
        Ok(raw) => raw,
        Err(err) => {
            console.say(&format!("  {STOP} Could not read {CONFIG_FILE}: {err}"));
            return 1;
        }
    };
    let current_tag = install.env.or("APP_TAG", "");
    let pinned_tag = if current_tag.starts_with(ENTERPRISE_TAG_PREFIX) {
        format!("{ENTERPRISE_TAG_PREFIX}{target}")
    } else {
        target.to_string()
    };
    let next_config = set_setting(&raw_config, "APP_TAG", &pinned_tag);
    if let Err(err) = rewrite_config(&config_path, &next_config, context.now) {
        console.say(&format!(
            "  {STOP} Could not update {CONFIG_FILE}: {}.",
            not_written_reason_of(&err)
        ));
        return 1;
    }

    let reloaded = Install::load(&install.folder, context.process.clone());
    let pulled = context
        .runner
        .run(&compose(&reloaded.folder, &reloaded.env, &words(&["pull"])).stdout(Output::Inherit));
    if !pulled.succeeded() {
        console.say(&format!(
            "  {STOP} docker compose pull for {target} failed (exit {}). Fix the pull issue and run docker compose up -d.",
            pulled.code()
        ));
        return 1;
    }

    let started = context.runner.run(
        &compose(
            &reloaded.folder,
            &reloaded.env,
            &words(&["up", "--remove-orphans", "-d"]),
        )
        .stdout(Output::Inherit),
    );
    if !started.succeeded() {
        console.say(&format!(
            "  {STOP} docker compose up -d failed (exit {}). Run oneuptime doctor to inspect.",
            started.code()
        ));
        return 1;
    }

    let _ = fs::create_dir_all(reloaded.folder.join(".oneuptime"));
    let _ = fs::write(
        reloaded.folder.join(".oneuptime/running-version"),
        format!("{target}\n"),
    );
    console.say(&format!(
        "  {OK} Rolled back OneUptime from {current_ver} to {target}."
    ));
    0
}

/// Runs `oneuptime rollback` on this server's terminal.
pub async fn main(args: &RollbackArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &Context::of_this_server(), &mut console).await
}
