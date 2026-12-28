//! `oneuptime rollback` (`Scripts/Install/Rollback.js`):
//! takes a Docker Compose install back to an earlier release — its git tag,
//! pinned `APP_TAG`, and images — optionally restoring the backup that release
//! made (`--restore <backup>`) via `restore::run` with `--rollback`.
//!
//! What could stop the older release is looked at first, in the order of the
//! npm script: the release's tag, the PostgreSQL it runs, the schema
//! migrations since it, the workflow runs it cannot go on with, what the pull
//! needs, and whether git can check it out. Until all of that is known
//! nothing changes, the database least of all.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;

use crate::before_update::can_pull;
use crate::compose::{compose, words};
use crate::console::{Console, OK, STOP, WARN};
use crate::dumps::{package_version, version_of};
use crate::fetch_release::{git, release_tag_of};
use crate::files::{not_written_reason_of, rewrite_config, unreadable_finding_of};
use crate::install::{recorded_running_version, Context, Install};
use crate::is_up::is_up;
use crate::restore::{self, RestoreArgs};
use crate::rollback_check::{can_use_the_database, postgres_refusal, say_waiting_runs, ReleaseAt};
use crate::runner::Output;
use crate::settings::set_setting;
use crate::start::start;
use crate::turned_off_services::{stop_turned_off_services, stop_turned_off_valkey};
use crate::update::{
    parse_version, read_previous_version, record_version_files, SemVer, ENTERPRISE_TAG_PREFIX,
};
use crate::CONFIG_FILE;

pub(crate) const ROLLING_BACK_URL: &str =
    "https://oneuptime.com/docs/installation/upgrading#rolling-back";
/// What every release has that this can go back to: the first is 14.0.94.
const OLDEST_FILE_NEEDED: &str = "Scripts/Install/WithConfig.sh";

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

/// The release whose files are in `folder`.
fn release_in(folder: &Path) -> Option<String> {
    let package = fs::read_to_string(folder.join("package.json")).ok()?;
    package_version(&package)
}

/// The release to go back to from `current`: the one that runs, where `current` did not start, or
/// else the last that a start recorded before it.
fn release_before(folder: &Path, running: SemVer, current: SemVer) -> Option<SemVer> {
    let last = recorded_running_version(folder).and_then(|last| parse_version(&last));
    [Some(running), last]
        .into_iter()
        .flatten()
        .find(|release| *release < current)
        .or_else(|| read_previous_version(folder).and_then(|before| parse_version(&before)))
}

/// Whether nothing is in the way of going back from `current` to `target`;
/// `false`, once it has said what is. `running`: the release that runs, where
/// `current` did not start. `restores`: a backup that `target` made takes the
/// database's place, so the migrations since go with it.
fn can_go_back(
    install: &Install,
    context: &Context<'_>,
    running: SemVer,
    current: SemVer,
    target: ReleaseAt<'_>,
    restores: bool,
    console: &mut Console<'_>,
) -> bool {
    let (runner, folder) = (context.runner, install.folder.as_path());
    let (to, tag) = (target.version, target.git_ref);
    let has = |file: &str| {
        git(
            runner,
            folder,
            &["cat-file", "-e", &format!("{tag}:{file}")],
        )
    };
    if !has(OLDEST_FILE_NEEDED).succeeded() {
        console.say(&format!("  {STOP} {to} is older than the releases oneuptime rollback can go back to, so nothing was changed. How to go back to it: {ROLLING_BACK_URL}"));
        return false;
    }
    if let Some(refusal) = postgres_refusal(runner, folder, install.env.config(), target) {
        console.say(&format!("  {STOP} {refusal}"));
        console.say(&format!("    Stay on {current}, or go back to a release from after POSTGRES_VERSION came. How to roll back: {ROLLING_BACK_URL}"));
        return false;
    }
    if !restores {
        // An earlier rollback that restored nothing left a newer release's migrations there too.
        let newest = read_previous_version(folder)
            .and_then(|before| parse_version(&before))
            .filter(|before| *before > current)
            .unwrap_or(current)
            .to_string();
        let newest_ref = if release_in(folder).as_deref() == Some(newest.as_str()) {
            "HEAD".to_string()
        } else {
            [newest.clone(), format!("v{newest}")]
                .into_iter()
                .find(|candidate| {
                    git(
                        runner,
                        folder,
                        &[
                            "rev-parse",
                            "--verify",
                            "--quiet",
                            &format!("refs/tags/{candidate}"),
                        ],
                    )
                    .succeeded()
                })
                .unwrap_or_else(|| newest.clone())
        };
        let newest = ReleaseAt {
            version: &newest,
            git_ref: &newest_ref,
        };
        if !can_use_the_database(
            install,
            runner,
            &current.to_string(),
            newest,
            target,
            console,
        ) {
            return false;
        }
        say_waiting_runs(install, runner, &running.to_string(), to, console);
    }
    if !can_pull(
        install,
        runner,
        &context.process,
        "oneuptime rollback",
        console,
    ) {
        return false;
    }

    let dirty = git(
        runner,
        folder,
        &["status", "--porcelain", "--untracked-files=no"],
    );
    if !dirty.succeeded() || !dirty.stdout.trim().is_empty() {
        console.say(&format!(
            "  {STOP} Files changed in this folder by hand (git status shows them) could keep git from checking out {to}, so nothing was restored or changed. Put your changes in docker-compose.override.yml or config.env instead, then run oneuptime rollback again."
        ));
        return false;
    }
    // What git checkout would do, without doing it: files git does not know can be in its way.
    let tried = git(
        runner,
        folder,
        &[
            "read-tree",
            "--dry-run",
            "-m",
            "-u",
            "--exclude-per-directory=.gitignore",
            "HEAD",
            tag,
        ],
    );
    if !tried.succeeded() {
        console.say(&format!(
            "  {STOP} git cannot check out {to}, so nothing was restored or changed: {} Move what is in the way, then run oneuptime rollback again.",
            tried.stderr.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
        return false;
    }
    true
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

    let running_raw = install
        .running_version(context.runner)
        .await
        .version
        .unwrap_or_default();
    let Some(running) = parse_version(&running_raw) else {
        console.say(&format!(
            "  {STOP} Could not tell which release of OneUptime runs here, so there is nothing to go back from, and nothing was changed. Start OneUptime and run oneuptime rollback again, or go to a release with oneuptime update --to <version>."
        ));
        return 1;
    };
    // Where the files are a newer release's than what runs, that one did not start, and it is the
    // one to go back from: its migrations may be in the database.
    let current_ver = release_in(&install.folder)
        .and_then(|version| parse_version(&version))
        .map_or(running, |files| files.max(running));
    let here = if current_ver > running {
        "whose files are here"
    } else {
        "which runs here"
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

    let Some(target) = target_ver.or_else(|| release_before(&install.folder, running, current_ver))
    else {
        console.say(&format!(
            "  {STOP} Nothing here says which release ran before {current_ver}, so nothing was changed. Name the release to go back to: oneuptime rollback --to <version>"
        ));
        return 1;
    };

    if target == current_ver {
        console.say(&if current_ver > running {
            format!("  {STOP} {current_ver}'s files are here already, and OneUptime {running} runs: oneuptime update --to {current_ver} starts {current_ver}. Nothing was changed.")
        } else {
            format!("  {STOP} OneUptime {current_ver} runs here already, so nothing was changed.")
        });
        return 1;
    }
    if target > current_ver {
        console.say(&format!(
            "  {STOP} {target} is newer than {current_ver}, {here}, and oneuptime rollback only goes back, so nothing was changed. To go to {target}, run oneuptime update --to {target}."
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

    let target_text = target.to_string();
    let Some(tag) = release_tag_of(context.runner, &install.folder, &target_text, console) else {
        return 1;
    };
    if !can_go_back(
        &install,
        context,
        running,
        current_ver,
        ReleaseAt {
            version: &target_text,
            git_ref: &tag,
        },
        backup_info.is_some(),
        console,
    ) {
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
    let restored = backup_info.as_ref().map(|(name, _)| name.clone());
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

    let current_tag = install.env.or("APP_TAG", "");
    let pinned_tag = if current_tag.starts_with(ENTERPRISE_TAG_PREFIX) {
        format!("{ENTERPRISE_TAG_PREFIX}{target}")
    } else {
        target.to_string()
    };
    // The database is the backup from here on, and OneUptime is stopped.
    let say_restored = |console: &mut Console<'_>, steps: &str| {
        if let Some(name) = &restored {
            console.say(&format!("    The database is the backup {name} now, and OneUptime is stopped. To start {target} on it: {steps}sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d"));
        }
    };

    let checked = git(context.runner, &install.folder, &["checkout", &tag]);
    if !checked.succeeded() {
        console.say(&format!(
            "  {STOP} git checkout {tag} failed: {}",
            checked.stderr.trim()
        ));
        say_restored(
            console,
            &format!("git checkout {tag}, set APP_TAG={pinned_tag} in {CONFIG_FILE}, then "),
        );
        return 1;
    }

    // Pin APP_TAG in config.env
    let raw_config = match fs::read_to_string(&config_path) {
        Ok(raw) => raw,
        Err(err) => {
            console.say(&format!("  {STOP} Could not read {CONFIG_FILE}: {err}"));
            say_restored(
                console,
                &format!("set APP_TAG={pinned_tag} in {CONFIG_FILE}, then "),
            );
            return 1;
        }
    };
    let next_config = set_setting(&raw_config, "APP_TAG", &pinned_tag);
    if let Err(err) = rewrite_config(&config_path, &next_config, context.now) {
        console.say(&format!(
            "  {STOP} Could not update {CONFIG_FILE}: {}.",
            not_written_reason_of(&err)
        ));
        say_restored(
            console,
            &format!("set APP_TAG={pinned_tag} in {CONFIG_FILE}, then "),
        );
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
        say_restored(console, "");
        return 1;
    }
    stop_turned_off_services(&reloaded, context.runner, console);

    if !start(&reloaded, context.runner, console) {
        return 1;
    }

    record_version_files(&reloaded.folder, &current_ver.to_string(), &target_text);
    console.say(&format!("  {WARN} Not checked here: what {target}'s own npm start checks of this server and {CONFIG_FILE}, such as memory, ports and secrets. Run npm start once: it checks them, and leaves what runs running."));
    if !is_up(&reloaded, context, console).await {
        return 1;
    }
    stop_turned_off_valkey(&reloaded, context.runner, console);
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
