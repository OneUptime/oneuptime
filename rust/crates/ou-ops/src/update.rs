//! `oneuptime update` (`Scripts/Install/Update.js` & `MergeEnvTemplate.js`):
//! checks the currently running release, resolves the target release (from git
//! upstream, `--to <version>`, or air-gapped `--bundle <folder>`), blocks
//! multi-major jumps unless `--allow-major-skip`, looks for room on the disk
//! and at what the pull needs, optionally backs up first, moves the checkout,
//! merges `config.example.env` into `config.env` while preserving renamed keys
//! and pinning `enterprise-` tags when requested, loads/pulls images, lets a
//! release from before 18.8 finish its queued jobs, starts the new release
//! beside the one that serves, and waits until OneUptime answers.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use ou_config::settings_list::is_switch_on;

use crate::backup::{self, BackupArgs};
use crate::before_update::{can_pull, has_room_for_release, has_room_to_pull};
use crate::compose::{compose, words};
use crate::console::{listed, Console, OK, STOP, WARN};
use crate::doctor::services::compose_check_of;
use crate::doctor::{self, DoctorArgs};
use crate::fetch_release::{fetch_upstream, git, number_of, release_tag_of};
use crate::files::{not_written_reason_of, rewrite_config, unreadable_finding_of};
use crate::init::ready_to_start;
use crate::install::{Context, Install};
use crate::is_up::is_up;
use crate::node_queues::wait_for_node_queues;
use crate::release_migrations::release_migrations_of;
use crate::rollback_check::FIRST_RUST_RELEASE;
use crate::runner::{Command, Output, Runner};
use crate::settings::{
    assigned_key_of, is_comment_line, set_setting, split_line_ending, unquoted_value_of, Settings,
};
use crate::start::start;
use crate::turned_off_services::{stop_turned_off_services, stop_turned_off_valkey};
use crate::update_parity::{
    apply_changed_defaults, ask_are_scheduled_backups_on, describe_breaking_changes,
    format_duration_ms, read_breaking_changes_ledger, take_pre_upgrade_backup, PreUpgradeOutcome,
    KEEP_OLD_DEFAULTS_SETTING, RELEASES_URL,
};
use crate::{CONFIG_FILE, CONFIG_TEMPLATE};

const UPGRADING_DOCS_URL: &str = "https://oneuptime.com/docs/installation/upgrading";
pub(crate) const ENTERPRISE_TAG_PREFIX: &str = "enterprise-";

/// Settings renamed in `config.example.env`: `(new_name, old_name)`.
pub(crate) const RENAMED_FROM: [(&str, &str); 9] = [
    ("VALKEY_HOST", "REDIS_HOST"),
    ("VALKEY_PORT", "REDIS_PORT"),
    ("VALKEY_DB", "REDIS_DB"),
    ("VALKEY_USERNAME", "REDIS_USERNAME"),
    ("VALKEY_PASSWORD", "REDIS_PASSWORD"),
    ("VALKEY_TLS_CA", "REDIS_TLS_CA"),
    ("VALKEY_TLS_CERT", "REDIS_TLS_CERT"),
    ("VALKEY_TLS_KEY", "REDIS_TLS_KEY"),
    ("VALKEY_TLS_SENTINEL_MODE", "REDIS_TLS_SENTINEL_MODE"),
];

/// Settings removed from `config.example.env` because nothing reads them any
/// more (reported to the operator, never deleted): those of
/// `Scripts/Settings/Config/NoLongerRead.ts`, as ou-config holds them
/// (#14400).
fn removed_settings() -> impl Iterator<Item = ou_config::SettingNotRead> {
    ou_config::settings_not_read().filter(|setting| setting.last_shipped_in.is_some())
}

/// `oneuptime update` CLI options.
#[derive(Debug, Clone, Default, Args)]
pub struct UpdateArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Target version tag to update to (instead of newest on tracked branch).
    #[arg(long, value_name = "VERSION")]
    pub to: Option<String>,
    /// Permit upgrading across more than one major version at once.
    #[arg(long)]
    pub allow_major_skip: bool,
    /// Skip pre-update backup even if configured.
    #[arg(long)]
    pub skip_backup: bool,
    /// Run a PostgreSQL backup before updating.
    #[arg(long)]
    pub run_backup: bool,
    /// Keep old config defaults instead of updating changed defaults.
    #[arg(long)]
    pub keep_old_defaults: bool,
    /// Update offline from a saved air-gap release bundle folder.
    #[arg(long, value_name = "FOLDER")]
    pub bundle: Option<PathBuf>,
}

/// Parsed semantic version `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    /// Major release number.
    pub major: u64,
    /// Minor release number.
    pub minor: u64,
    /// Patch release number.
    pub patch: u64,
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parses a release string or Docker tag (`18.7.0`, `v18.7.0`, `enterprise-18.7.0`).
pub fn parse_version(raw: &str) -> Option<SemVer> {
    let text = raw.trim();
    let stripped = text
        .strip_prefix(ENTERPRISE_TAG_PREFIX)
        .unwrap_or(text)
        .trim_start_matches(['v', 'V']);
    let core = stripped.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() || major == 0 {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
    })
}

/// Result of checking a major version jump (`Update.js::checkMajorVersionJump`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MajorJumpDecision {
    /// True when the update must stop unless `--allow-major-skip` is passed.
    pub blocked: bool,
    /// Warning when crossing 1 major version or skipping with `--allow-major-skip`.
    pub warning: Option<String>,
    /// Blocking explanation when `blocked == true`.
    pub message: Option<String>,
    /// Skipped intermediate major versions.
    pub skipped: Vec<u64>,
}

/// Evaluates whether moving from `current` to `target` crosses or skips major versions.
pub fn check_major_version_jump(
    current: &str,
    target: &str,
    allow_major_skip: bool,
) -> MajorJumpDecision {
    let mut decision = MajorJumpDecision {
        blocked: false,
        warning: None,
        message: None,
        skipped: Vec::new(),
    };
    let (Some(cur), Some(tgt)) = (parse_version(current), parse_version(target)) else {
        return decision;
    };
    if tgt.major <= cur.major {
        return decision;
    }
    for major in (cur.major + 1)..tgt.major {
        decision.skipped.push(major);
    }
    if tgt.major - cur.major == 1 {
        decision.warning = Some(format!(
            "Major version upgrade: this update moves OneUptime from {current} to {target}. Read what {} asks of you before it starts: {UPGRADING_DOCS_URL}#upgrading-from-oneuptime-{}-{}",
            tgt.major, cur.major, tgt.major
        ));
        return decision;
    }
    let skipped_words = listed(
        &decision
            .skipped
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    );
    if allow_major_skip {
        let plural = if decision.skipped.len() == 1 { "" } else { "s" };
        decision.warning = Some(format!(
            "Skipping major version{plural} {skipped_words} ({current} -> {target}), as --allow-major-skip / ONEUPTIME_ALLOW_MAJOR_SKIP=true asks: their database migrations and setting changes all run at once. Have a backup you have checked, and read every version's notes: {UPGRADING_DOCS_URL}"
        ));
        return decision;
    }
    decision.blocked = true;
    decision.message = Some(format!(
        "This update would take OneUptime from {current} to {target}, skipping {skipped_words}. Upgrade one major version at a time, so each one's database migrations and setting changes run in turn. Nothing was updated or restarted. To skip them anyway, run oneuptime update --allow-major-skip."
    ));
    decision
}

/// Result of merging `config.example.env` into `config.env`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeResult {
    /// Merged `config.env` contents.
    pub contents: String,
    /// New keys appended from `config.example.env`.
    pub added: Vec<String>,
    /// Changes made to `APP_TAG` to preserve `enterprise-` prefix.
    pub enterprise_tag_changes: Vec<(String, String)>,
    /// Removed keys still present in `config.env`.
    pub no_longer_read: Vec<String>,
}

fn comment_block_above(lines: &[&str], index: usize) -> (usize, usize) {
    let mut at = index as isize - 1;
    while at >= 0 {
        let trimmed = lines[at as usize].trim();
        if trimmed.is_empty() || is_comment_line(trimmed) {
            break;
        }
        at -= 1;
    }
    let end = (at + 1) as usize;
    while at >= 0 && is_comment_line(lines[at as usize]) {
        at -= 1;
    }
    ((at + 1) as usize, end)
}

/// Pure template merge (`MergeEnvTemplate.js`): preserves all user values,
/// avoids re-introducing renamed keys when old names exist, keeps `enterprise-`
/// `APP_TAG` when `IS_ENTERPRISE_EDITION=true`, and appends newly introduced
/// template settings with their explanatory comments.
pub fn merge_env_template(template: &str, existing: &str, release: Option<&str>) -> MergeResult {
    let raw_lines: Vec<String> = existing.split('\n').map(str::to_string).collect();
    let mut is_enterprise = false;
    let mut present_keys: HashSet<String> = HashSet::new();
    for line in &raw_lines {
        let (body, _) = split_line_ending(line);
        if let Some(key) = assigned_key_of(body) {
            if key == "IS_ENTERPRISE_EDITION" {
                is_enterprise = unquoted_value_of(body) == "true";
            }
            present_keys.insert(key);
        }
    }

    let mut enterprise_tag_changes: Vec<(String, String)> = Vec::new();
    let mut merged_lines: Vec<String> = raw_lines
        .into_iter()
        .map(|line| {
            if !is_enterprise {
                return line;
            }
            let (body, ending) = split_line_ending(&line);
            if assigned_key_of(body).as_deref() != Some("APP_TAG") {
                return line;
            }
            let tag = unquoted_value_of(body);
            if tag.is_empty() || tag.to_ascii_lowercase().starts_with(ENTERPRISE_TAG_PREFIX) {
                return line;
            }
            let new_tag = format!("{ENTERPRISE_TAG_PREFIX}{tag}");
            enterprise_tag_changes.push((tag, new_tag.clone()));
            let key_part = body.split_once('=').map_or(body, |(k, _)| k);
            format!("{key_part}={new_tag}{ending}")
        })
        .collect();

    let template_lines: Vec<&str> = template
        .split('\n')
        .map(|l| split_line_ending(l).0)
        .collect();
    let mut missing_indexes: Vec<usize> = Vec::new();
    let mut added: Vec<String> = Vec::new();
    let mut seen_template_keys: HashSet<String> = HashSet::new();

    for (idx, line) in template_lines.iter().enumerate() {
        let Some(key) = assigned_key_of(line) else {
            continue;
        };
        if !seen_template_keys.insert(key.clone()) {
            continue;
        }
        if present_keys.contains(&key) {
            continue;
        }
        if let Some((_, old_name)) = RENAMED_FROM.iter().find(|(new_name, _)| *new_name == key) {
            if present_keys.contains(*old_name) {
                continue;
            }
        }
        missing_indexes.push(idx);
        added.push(key);
    }

    if !missing_indexes.is_empty() {
        while merged_lines
            .last()
            .is_some_and(|line| line.trim().is_empty())
        {
            merged_lines.pop();
        }
        if !merged_lines.is_empty() {
            merged_lines.push(String::new());
        }
        let header = match release.filter(|r| !r.is_empty()) {
            Some(rel) => format!("# --- Added by npm run update to {rel} ---"),
            None => "# --- Added from config.example.env ---".to_string(),
        };
        merged_lines.push(header);
        let mut last_comment: Option<(usize, usize)> = None;
        for idx in missing_indexes {
            let block = comment_block_above(&template_lines, idx);
            if last_comment != Some(block) {
                merged_lines.push(String::new());
                for comment_line in template_lines.iter().take(block.1).skip(block.0) {
                    merged_lines.push((*comment_line).to_string());
                }
                last_comment = Some(block);
            }
            merged_lines.push(template_lines[idx].to_string());
        }
        merged_lines.push(String::new());
    }

    let no_longer_read = removed_settings()
        .filter(|setting| present_keys.contains(setting.name))
        .map(|setting| setting.name.to_string())
        .collect();

    MergeResult {
        contents: merged_lines.join("\n"),
        added,
        enterprise_tag_changes,
        no_longer_read,
    }
}

fn is_truthy(val: Option<&str>) -> bool {
    matches!(
        val.unwrap_or_default().trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes"
    )
}

pub(crate) fn record_version_files(folder: &Path, previous: &str, current: &str) {
    let dir = folder.join(".oneuptime");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    if !previous.is_empty() && previous != current {
        let _ = fs::write(dir.join("previous-version"), format!("{previous}\n"));
    }
    if !current.is_empty() {
        let _ = fs::write(dir.join("running-version"), format!("{current}\n"));
    }
}

/// Reads `.oneuptime/previous-version` if present and non-empty.
pub fn read_previous_version(folder: &Path) -> Option<String> {
    fs::read_to_string(folder.join(".oneuptime/previous-version"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn load_bundle_images(
    runner: &dyn Runner,
    folder: &Path,
    bundle: &Path,
    console: &mut Console<'_>,
) -> bool {
    if !bundle.is_dir() {
        console.say(&format!(
            "  {STOP} Update bundle folder {} does not exist.",
            bundle.display()
        ));
        return false;
    }
    let mut archives: Vec<PathBuf> = fs::read_dir(bundle)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".tar") || n.ends_with(".tar.gz"))
        })
        .collect();
    archives.sort();
    if archives.is_empty() {
        console.say(&format!(
            "  {STOP} Update bundle {} holds no Docker image archives (.tar or .tar.gz).",
            bundle.display()
        ));
        return false;
    }
    for archive in archives {
        console.say(&format!(
            "  {OK} Loading images from {}...",
            archive.display()
        ));
        let loaded = runner.run(
            &Command::new("docker", ["load", "-i", &archive.display().to_string()])
                .cwd(folder.to_path_buf()),
        );
        if !loaded.succeeded() {
            console.say(&format!(
                "  {STOP} docker load failed for {}: {}",
                archive.display(),
                loaded.stderr.trim()
            ));
            return false;
        }
    }
    true
}

struct UpdateTarget {
    version: String,
    git_ref: Option<String>,
    /// Whether the checkout moves there by a reset ([`fetch_upstream`]).
    by_reset: bool,
    is_bundle: bool,
}

fn resolve_update_target(
    install: &Install,
    runner: &dyn Runner,
    target_override: Option<&str>,
    bundle: Option<&Path>,
    is_git: bool,
    console: &mut Console<'_>,
) -> Option<UpdateTarget> {
    let mut target_git_ref: Option<String> = None;
    let mut by_reset = false;
    let target_version = if let Some(explicit) = target_override {
        if is_git && bundle.is_none() {
            target_git_ref = Some(release_tag_of(runner, &install.folder, explicit, console)?);
        }
        number_of(explicit).to_string()
    } else if let Some(bundle_dir) = bundle {
        fs::read_to_string(bundle_dir.join("version.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    } else if is_git {
        match fetch_upstream(runner, &install.folder) {
            Ok(moves_by_reset) => by_reset = moves_by_reset,
            Err(failed) => {
                console.say(&format!(
                    "  {STOP} Could not fetch updates from git: {}. Nothing was changed.",
                    failed.stderr.trim()
                ));
                return None;
            }
        }
        target_git_ref = Some("@{u}".to_string());
        let upstream_pkg = git(runner, &install.folder, &["show", "@{u}:package.json"]);
        if upstream_pkg.succeeded() {
            crate::dumps::package_version(&upstream_pkg.stdout).unwrap_or_default()
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    Some(UpdateTarget {
        version: target_version,
        git_ref: target_git_ref,
        by_reset,
        is_bundle: bundle.is_some(),
    })
}

/// Whether the update goes forward, and past no major version it must stop at.
fn guard_version(
    current_version: &str,
    target_version: &str,
    allow_major_skip: bool,
    console: &mut Console<'_>,
) -> bool {
    if current_version.is_empty() || target_version.is_empty() {
        return true;
    }
    if let (Some(cur), Some(tgt)) = (
        parse_version(current_version),
        parse_version(target_version),
    ) {
        if tgt < cur {
            console.say(&format!(
                "  {STOP} {target_version} is older than {current_version}, which runs here. Going back is a rollback, not an update: run oneuptime rollback --to {target_version}. Nothing was changed."
            ));
            return false;
        }
    }
    let jump = check_major_version_jump(current_version, target_version, allow_major_skip);
    if jump.blocked {
        if let Some(msg) = jump.message {
            console.say(&format!("  {STOP} {msg}"));
        }
        return false;
    }
    if let Some(warn) = jump.warning {
        console.say(&format!("  {WARN} {warn}"));
    }
    true
}

/// Whether the branch brings the release `APP_TAG` names, if it names one: its images run with
/// its own files. After `oneuptime rollback`, and where a release was picked, the branch goes on
/// without them, and which of the two was meant is not for an update to guess.
fn is_release_of_app_tag(app_tag: &str, newest: &str, console: &mut Console<'_>) -> bool {
    let (Some(pinned), Some(newest)) = (parse_version(app_tag), parse_version(newest)) else {
        return true;
    };
    if pinned == newest {
        return true;
    }
    let edition = if app_tag.starts_with(ENTERPRISE_TAG_PREFIX) {
        ENTERPRISE_TAG_PREFIX
    } else {
        ""
    };
    console.say(&format!(
        "  {STOP} APP_TAG in {CONFIG_FILE} is {app_tag}, so {pinned}'s images run here, which this update would leave with {newest}'s files. Nothing was changed. To update to the newest release and follow it from then on, set APP_TAG={edition}release in {CONFIG_FILE}, then run oneuptime update. To move to one release and stay on it, run oneuptime update --to {newest}."
    ));
    false
}

/// BreakingChanges.js: says the breaking changes on the way, and asks whether
/// to go on, before anything is backed up, pulled or moved.
fn review_breaking_changes(
    install: &Install,
    runner: &dyn Runner,
    current_version: &str,
    target: &UpdateTarget,
    bundle: Option<&Path>,
    console: &mut Console<'_>,
) -> bool {
    if let (Some(cur), Some(tgt)) = (
        parse_version(current_version),
        parse_version(&target.version),
    ) {
        if tgt > cur {
            let from_str = cur.to_string();
            let to_str = tgt.to_string();
            match read_breaking_changes_ledger(
                runner,
                &install.folder,
                target.git_ref.as_deref(),
                bundle,
            ) {
                None => {
                    console.say(&format!(
                        "  {WARN} {to_str} ships no list of the breaking changes since {from_str}, so read each release's notes before you go on: {RELEASES_URL}"
                    ));
                }
                Some(ledger) => {
                    let (count, lines) = describe_breaking_changes(&ledger, &from_str, &to_str);
                    for line in lines {
                        console.say(&line);
                    }
                    if count > 0 {
                        if let Some(answer) = console.ask("Go on with the update? [Y/n]: ") {
                            let trimmed = answer.trim().to_ascii_lowercase();
                            if !trimmed.is_empty() && trimmed != "y" && trimmed != "yes" {
                                console.say(&format!(
                                    "  {STOP} Update stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run oneuptime update again."
                                ));
                                return false;
                            }
                        }
                    }
                }
            }
        }
    }
    true
}

async fn run_pre_update_backups(
    install: &Install,
    context: &Context<'_>,
    target: &UpdateTarget,
    skip_backup: bool,
    run_backup: bool,
    console: &mut Console<'_>,
) -> bool {
    // As the server reads the two.
    let is_on = |name: &str| is_switch_on(name, install.env.get(name));
    let skip_pre_upgrade = is_on("SKIP_PRE_UPGRADE_BACKUP");
    let is_enterprise = is_on("IS_ENTERPRISE_EDITION")
        || install
            .env
            .or("APP_TAG", "")
            .starts_with(ENTERPRISE_TAG_PREFIX);
    let mut ee_backup_handled = false;
    if !skip_backup
        && is_enterprise
        && !skip_pre_upgrade
        && ask_are_scheduled_backups_on(install, context.runner) == Some(true)
    {
        // A bundle has the release's images, not its files: what it runs is not known.
        let release = if target.is_bundle {
            None
        } else {
            release_migrations_of(context.runner, &install.folder, target.git_ref.as_deref())
        };
        let outcome = take_pre_upgrade_backup(
            install,
            context.runner,
            context.pause,
            release.as_ref(),
            run_backup,
            &target.version,
            "oneuptime update",
            console,
        );
        match outcome {
            PreUpgradeOutcome::NotNeeded => {
                console.say(&format!(
                    "  {OK} The release updated to has no schema migration to run, so no backup is needed before this update."
                ));
                ee_backup_handled = true;
            }
            PreUpgradeOutcome::AlreadyTaken { id, ms } => {
                console.say(&format!(
                    "  {OK} Backup {id}, taken {} ago before an upgrade, covers the database: no other is needed before this update.",
                    format_duration_ms(ms)
                ));
                ee_backup_handled = true;
            }
            PreUpgradeOutcome::Taken { id, ms } => {
                console.say(&format!(
                    "  {OK} Backed up PostgreSQL before this update in {}: backup {id}, in Settings > Backups in the Admin Dashboard, which the upgrade guide's way back restores. The new release finds it as it starts.",
                    format_duration_ms(ms)
                ));
                ee_backup_handled = true;
            }
            PreUpgradeOutcome::Failed { error, .. } => {
                console.say(&format!(
                    "  {STOP} Pre-update backup failed, so nothing new was pulled or started. {error}"
                ));
                return false;
            }
            PreUpgradeOutcome::NotLicensed { .. } => {
                console.say(&format!(
                    "  {WARN} The Enterprise license does not include backups, so the Enterprise Edition's backup was not taken before this update."
                ));
            }
            PreUpgradeOutcome::NoWorker { ms, .. } => {
                console.say(&format!(
                    "  {WARN} No worker of the app that runs took the backup queued before this update in {}, so it was withdrawn, and the Enterprise Edition's backup was not taken.",
                    format_duration_ms(ms)
                ));
            }
            PreUpgradeOutcome::Unreachable(err) => {
                console.say(&format!(
                    "  {WARN} PostgreSQL could not be asked for the Enterprise Edition's backup before this update: {err}."
                ));
            }
            PreUpgradeOutcome::NotSetUp | PreUpgradeOutcome::Off => {}
        }
    }

    if run_backup && !ee_backup_handled {
        console.say(&format!("  {OK} Running pre-update backup..."));
        let backup_args = BackupArgs {
            folder: install.folder.clone(),
            ..BackupArgs::default()
        };
        let bcode = backup::run(&backup_args, context, console).await;
        if bcode != 0 {
            console.say(&format!(
                "  {STOP} Pre-update backup failed (exit {bcode}); stopping update before changing anything."
            ));
            return false;
        }
    }
    true
}

fn advance_git_checkout(
    install: &Install,
    runner: &dyn Runner,
    tag: Option<&str>,
    by_reset: bool,
    console: &mut Console<'_>,
) -> bool {
    let dirty = git(
        runner,
        &install.folder,
        &["status", "--porcelain", "--untracked-files=no"],
    );
    if dirty.succeeded() && !dirty.stdout.trim().is_empty() {
        console.say(&format!(
            "  {STOP} Tracked files in {} have local modifications (git status shows them). Commit or stash them, or move customizations to docker-compose.override.yml / config.env, then run oneuptime update again.",
            install.folder.display()
        ));
        return false;
    }
    if let Some(tag) = tag {
        let checked = git(runner, &install.folder, &["checkout", tag]);
        if !checked.succeeded() {
            console.say(&format!(
                "  {STOP} git checkout {tag} failed: {}",
                checked.stderr.trim()
            ));
            return false;
        }
    } else {
        let (command, args): (&str, &[&str]) = if by_reset {
            ("git reset --keep", &["reset", "--keep", "--quiet", "@{u}"])
        } else {
            ("git merge --ff-only", &["merge", "--ff-only", "@{u}"])
        };
        let moved = git(runner, &install.folder, args);
        if !moved.succeeded() {
            console.say(&format!(
                "  {STOP} {command} failed: {}. Nothing was pulled or restarted.",
                moved.stderr.trim()
            ));
            return false;
        }
    }
    true
}

fn update_config_file(
    install: &Install,
    context: &Context<'_>,
    config_path: &Path,
    target_version: &str,
    target_override: Option<&str>,
    keep_old_defaults_flag: bool,
    console: &mut Console<'_>,
) -> bool {
    let template_path = install.folder.join(CONFIG_TEMPLATE);
    let mut updated_config = match fs::read_to_string(config_path) {
        Ok(raw) => raw,
        Err(err) => {
            console.say(&format!("  {STOP} Could not read {CONFIG_FILE}: {err}"));
            return false;
        }
    };
    let mut config_changed = false;
    let mut template_settings: Option<Settings> = None;
    let release_label = (!target_version.is_empty()).then_some(target_version);
    if template_path.is_file() {
        if let Ok(template) = fs::read_to_string(&template_path) {
            template_settings = Some(Settings::parse(&template));
            let merged = merge_env_template(&template, &updated_config, release_label);
            if merged.contents != updated_config {
                updated_config = merged.contents;
                config_changed = true;
            }
            if !merged.added.is_empty() {
                console.say(&format!(
                    "  {OK} Added {} new setting{} to {CONFIG_FILE}: {}.",
                    merged.added.len(),
                    if merged.added.len() == 1 { "" } else { "s" },
                    merged.added.join(", ")
                ));
            }
            if !merged.enterprise_tag_changes.is_empty() {
                let pairs: Vec<String> = merged
                    .enterprise_tag_changes
                    .iter()
                    .map(|(from, to)| format!("{from} to {to}"))
                    .collect();
                console.say(&format!(
                    "  {WARN} IS_ENTERPRISE_EDITION=true in {CONFIG_FILE}, so APP_TAG was changed from {}.",
                    pairs.join(", ")
                ));
            }
            if !merged.no_longer_read.is_empty() {
                console.say(&format!(
                    "  {WARN} Settings no longer read by OneUptime (safe to remove from {CONFIG_FILE}): {}.",
                    merged.no_longer_read.join(", ")
                ));
            }
        }
    }

    // ChangedDefaults.js: migrate shipped old defaults unless kept on purpose
    let keep_old_defaults = if keep_old_defaults_flag {
        Some("true")
    } else {
        context
            .process
            .get(KEEP_OLD_DEFAULTS_SETTING)
            .map(String::as_str)
    };
    let defaults_result = apply_changed_defaults(
        &updated_config,
        template_settings.as_ref(),
        release_label,
        keep_old_defaults,
    );
    if defaults_result.contents != updated_config {
        updated_config = defaults_result.contents;
        config_changed = true;
    }
    for (is_ok, text) in defaults_result.said {
        let mark = if is_ok { OK } else { WARN };
        console.say(&format!("  {mark} {text}"));
    }

    // Pin APP_TAG when --to was passed
    if let Some(to_ver) = target_override {
        let current_tag = install.env.or("APP_TAG", "");
        let pinned = if current_tag.starts_with(ENTERPRISE_TAG_PREFIX)
            && !to_ver.starts_with(ENTERPRISE_TAG_PREFIX)
        {
            format!("{ENTERPRISE_TAG_PREFIX}{}", to_ver.trim_start_matches('v'))
        } else {
            to_ver.trim_start_matches('v').to_string()
        };
        let next = set_setting(&updated_config, "APP_TAG", &pinned);
        if next != updated_config {
            updated_config = next;
            config_changed = true;
        }
    }

    if config_changed {
        if let Err(err) = rewrite_config(config_path, &updated_config, context.now) {
            console.say(&format!(
                "  {STOP} Could not write {CONFIG_FILE}: {}.",
                not_written_reason_of(&err)
            ));
            return false;
        }
    }
    true
}

fn pull_images(
    reloaded: &Install,
    runner: &dyn Runner,
    bundle: Option<&Path>,
    console: &mut Console<'_>,
) -> bool {
    if let Some(bundle_dir) = bundle {
        if !load_bundle_images(runner, &reloaded.folder, bundle_dir, console) {
            return false;
        }
    } else {
        if !has_room_to_pull(
            reloaded,
            runner,
            "oneuptime update",
            "The release that ran still runs; this folder's files and config.env are the new release's now.",
            console,
        ) {
            return false;
        }
        console.say(&format!("  {OK} Pulling updated container images..."));
        let pulled = runner.run(
            &compose(&reloaded.folder, &reloaded.env, &words(&["pull"])).stdout(Output::Inherit),
        );
        if !pulled.succeeded() {
            console.say(&format!(
                "  {STOP} docker compose pull failed (exit {}): the previous release still runs. Fix the pull error and run oneuptime update again.",
                pulled.code()
            ));
            return false;
        }
    }
    true
}

/// Starts the release just pulled, once it can use the datastores and the old queues are done.
fn start_release(
    reloaded: &Install,
    runner: &dyn Runner,
    leaves_node: bool,
    console: &mut Console<'_>,
) -> bool {
    if !datastores_are_usable(reloaded, runner, console) {
        return false;
    }
    if leaves_node && !wait_for_node_queues(reloaded, runner, console) {
        return false;
    }
    stop_turned_off_services(reloaded, runner, console);

    console.say(&format!("  {OK} Starting updated OneUptime services..."));
    start(reloaded, runner, console)
}

/// What turns TLS to a datastore on, when it is set and not false.
const TLS_SETTINGS: [&str; 13] = [
    "DATABASE_SSL_ENABLED",
    "DATABASE_SSL_CA",
    "DATABASE_SSL_CERT",
    "VALKEY_TLS_ENABLED",
    "VALKEY_TLS_CA",
    "VALKEY_TLS_CERT",
    "REDIS_TLS_ENABLED",
    "REDIS_TLS_CA",
    "REDIS_TLS_CERT",
    "CLICKHOUSE_IS_HOST_HTTPS",
    "CLICKHOUSE_TLS_ENABLED",
    "CLICKHOUSE_TLS_CA",
    "CLICKHOUSE_TLS_CERT",
];

/// Whether the release just pulled can use the datastores, asked by a one-off container while the
/// release before it still runs (`CheckConnectionPooler.js`): with a PostgreSQL that is not
/// Compose's own, or TLS to one of them. A pooler that keeps no prepared statements (#17259) stops
/// the update, and a certificate the release refuses (#17370). The server waits for the rest.
fn datastores_are_usable(
    install: &Install,
    runner: &dyn Runner,
    console: &mut Console<'_>,
) -> bool {
    let host = install.env.or("DATABASE_HOST", "postgres");
    let is_bundled = ["postgres", "pgbouncer"].contains(&host.trim().to_lowercase().as_str());
    let has_tls = TLS_SETTINGS.iter().any(|name| {
        let value = install.env.or(name, "").trim().to_lowercase();
        !value.is_empty() && value != "false"
    });
    if is_bundled && !has_tls {
        return true;
    }
    let ask = |args: &[&str]| runner.run(&compose(&install.folder, &install.env, &words(args)));
    if ask(&["ps", "--quiet", "app"]).stdout.trim().is_empty() {
        return true;
    }
    let asked = ask(&[
        "run",
        "--rm",
        "--no-deps",
        "-T",
        "app",
        "migrate",
        "--check-connection",
    ]);
    let said = || asked.stdout.lines().chain(asked.stderr.lines());
    let mut refused: Vec<String> = said()
        .filter(|line| line.starts_with("could not use ") && line.contains(": TLS failed: "))
        .map(|line| format!("This release {}", compose_check_of(line.trim_end())))
        .collect();
    if said().any(|line| line.contains("does not keep prepared statements")) {
        refused.push(format!(
            "The connection pooler at {host}:{} (DATABASE_HOST in {CONFIG_FILE}) does not keep prepared statements, so this release cannot start behind it. Set max_prepared_statements to 200 in PgBouncer (1.21 or later), or point DATABASE_HOST and DATABASE_PORT at PostgreSQL itself.",
            install.env.or("DATABASE_PORT", "5432")
        ));
    }
    for why in &refused {
        console.say(&format!(
            "  {STOP} {why} Then run oneuptime update again. The release that runs was left running."
        ));
    }
    refused.is_empty()
}

/// Runs `oneuptime update`; returns exit code (`0` ok, `1` stopped/failed).
pub async fn run(args: &UpdateArgs, context: &Context<'_>, console: &mut Console<'_>) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());
    let config_path = install.folder.join(CONFIG_FILE);
    if !config_path.exists() {
        console.say(&format!(
            "  {STOP} There is no {CONFIG_FILE} in {}, so there is no OneUptime here to update.",
            install.folder.display()
        ));
        return 1;
    }
    if let Some(unreadable) = unreadable_finding_of(
        &config_path,
        "oneuptime update",
        crate::files::current_uid(),
    ) {
        console.say(&format!("  {STOP} {}", unreadable.message));
        console.say(&format!("      Fix: {}", unreadable.fix));
        return 1;
    }

    let allow_major_skip =
        args.allow_major_skip || is_truthy(install.env.get("ONEUPTIME_ALLOW_MAJOR_SKIP"));
    let skip_backup = args.skip_backup || is_truthy(install.env.get("ONEUPTIME_SKIP_BACKUP"));
    let run_backup =
        !skip_backup && (args.run_backup || is_truthy(install.env.get("ONEUPTIME_RUN_BACKUP")));
    let target_override = args
        .to
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            install
                .env
                .get("ONEUPTIME_UPDATE_TO")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        });
    let bundle = args.bundle.clone().or_else(|| {
        install
            .env
            .get("ONEUPTIME_UPDATE_BUNDLE")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });

    let running = install.running_version(context.runner).await;
    let current_version = running
        .version
        .clone()
        .or_else(|| {
            let tag = install.env.or("APP_TAG", "");
            parse_version(&tag).map(|v| v.to_string())
        })
        .unwrap_or_default();

    console.say("Updating OneUptime:");
    if !current_version.is_empty() {
        let source_note = running
            .source
            .map(|src| format!(" (from {})", src.label()))
            .unwrap_or_default();
        console.say(&format!(
            "  {OK} Running version: {current_version}{source_note}"
        ));
    }

    let is_git = git(
        context.runner,
        &install.folder,
        &["rev-parse", "--is-inside-work-tree"],
    )
    .succeeded();

    // Before git fetches anything.
    if !has_room_for_release(&install, context.runner, "oneuptime update", console) {
        return 1;
    }
    let Some(target) = resolve_update_target(
        &install,
        context.runner,
        target_override.as_deref(),
        bundle.as_deref(),
        is_git,
        console,
    ) else {
        return 1;
    };

    let follows_branch = is_git && bundle.is_none() && target_override.is_none();
    if !guard_version(&current_version, &target.version, allow_major_skip, console)
        || (follows_branch
            && !is_release_of_app_tag(&install.env.or("APP_TAG", ""), &target.version, console))
        || (bundle.is_none()
            && !can_pull(
                &install,
                context.runner,
                &context.process,
                "oneuptime update",
                console,
            ))
        || !review_breaking_changes(
            &install,
            context.runner,
            &current_version,
            &target,
            bundle.as_deref(),
            console,
        )
    {
        return 1;
    }

    if !run_pre_update_backups(&install, context, &target, skip_backup, run_backup, console).await {
        return 1;
    }

    if is_git
        && bundle.is_none()
        && !advance_git_checkout(
            &install,
            context.runner,
            target_override.as_ref().and(target.git_ref.as_deref()),
            target.by_reset,
            console,
        )
    {
        return 1;
    }

    if !update_config_file(
        &install,
        context,
        &config_path,
        &target.version,
        target_override.as_deref(),
        args.keep_old_defaults,
        console,
    ) {
        return 1;
    }

    let reloaded = Install::load(&install.folder, context.process.clone());
    if !pull_images(&reloaded, context.runner, bundle.as_deref(), console)
        || !ready_to_start(&install.folder, context, console)
    {
        return 1;
    }
    // With what the checks wrote into config.env.
    let reloaded = Install::load(&install.folder, context.process.clone());
    // A release from before 18.8 keeps jobs in queues that this server does not all read.
    let is_node = |version: &str| parse_version(version).map(|one| one < FIRST_RUST_RELEASE);
    let leaves_node =
        is_node(&current_version) != Some(false) && is_node(&target.version) != Some(true);
    if !start_release(&reloaded, context.runner, leaves_node, console) {
        return 1;
    }

    let final_version = if !target.version.is_empty() {
        target.version
    } else {
        reloaded.installed_version(context.runner)
    };
    record_version_files(&reloaded.folder, &current_version, &final_version);
    if !is_up(&reloaded, context, console).await {
        return 1;
    }
    stop_turned_off_valkey(&reloaded, context.runner, console);
    console.say(&format!("  {OK} The images of earlier releases stay on the disk: npm run cleanup, or docker image prune --all, removes those that no container uses."));
    console.say(&format!(
        "  {OK} OneUptime update complete{}.",
        if final_version.is_empty() {
            String::new()
        } else {
            format!(" ({final_version})")
        }
    ));
    0
}

/// Runs `oneuptime update` on this server's terminal.
pub async fn main(args: &UpdateArgs) -> i32 {
    let code = {
        let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
        let mut input = std::io::stdin().lock();
        let mut console = Console::new(&mut out, &mut err, &mut input);
        run(args, &Context::of_this_server(), &mut console).await
    };
    if code == 0 {
        // The last step of `npm start`: it schedules the backups and the doctor as config.env
        // says, and says what needs attention.
        let after_start = DoctorArgs {
            folder: args.folder.clone(),
            after_start: true,
            ..DoctorArgs::default()
        };
        doctor::main(&after_start).await;
    }
    code
}
