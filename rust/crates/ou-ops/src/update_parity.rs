//! `oneuptime update` safety and parity engines:
//! - `BreakingChanges.js`: reading `HelmChart/Public/oneuptime/files/breaking-changes.json`,
//!   filtering releases between `from` and `to`, formatting notes, and confirming interactively.
//! - `ChangedDefaults.js`: migrating shipped old defaults (`"auto"` vs `"tell"`, `tellWhen`
//!   predicates, `ONEUPTIME_KEEP_OLD_DEFAULTS` / `--keep-old-defaults`, wrapped comments).
//! - `PreUpgradeBackup.js`: Enterprise `BackupRun` pre-upgrade backup queueing, polling,
//!   unclaimed withdrawal, stalled-worker detection, and timeout cancellation before
//!   `docker compose up` replaces the running app container.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::compose::compose;
use crate::console::{listed, Console, WARN};
use crate::doctor::finding::Finding;
use crate::install::{compare_semver_strings, parse_release_version, Install};
use crate::runner::{Command, Input, Runner};
use crate::settings::{
    is_comment_line, last_assignment_of, split_line_ending, with_value_kept_quoted, Environment,
    Settings,
};
use crate::update::RENAMED_FROM;
use crate::CONFIG_TEMPLATE;

// ============================================================================
// 1. BreakingChanges.js parity
// ============================================================================

/// Relative path to the breaking-changes ledger shipped with every release.
pub const BREAKING_CHANGES_LEDGER_PATH: &str =
    "HelmChart/Public/oneuptime/files/breaking-changes.json";

/// Release notes URL referenced when breaking changes are listed or unknown.
pub const RELEASES_URL: &str = "https://github.com/OneUptime/oneuptime/releases";

const MAX_BREAKING_CHANGES_PER_RELEASE: usize = 50;
const MAX_BREAKING_CHANGE_LENGTH: usize = 500;

/// One release's breaking changes in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakingRelease {
    /// Strict `major.minor.patch` release version.
    pub version: String,
    /// Human-readable breaking-change lines.
    pub breaking_changes: Vec<String>,
}

/// Parsed breaking-changes ledger (`HelmChart/Public/oneuptime/files/breaking-changes.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakingChangesLedger {
    /// Release this ledger was written through.
    pub through: String,
    /// Releases with breaking changes, sorted newest-first.
    pub releases: Vec<BreakingRelease>,
}

fn strict_release_version(raw: &str) -> Option<String> {
    let parsed = parse_release_version(raw)?;
    let mut parts = parsed.split('.');
    let valid = parts
        .next()
        .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_none();
    valid.then_some(parsed)
}

/// Strictly parses `breaking-changes.json` (`BreakingChanges.js::parseLedger`).
pub fn parse_breaking_changes_ledger(text: &str) -> Option<BreakingChangesLedger> {
    let value: Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;
    let through = strict_release_version(obj.get("through")?.as_str()?)?;
    let raw_releases = obj.get("releases")?.as_array()?;

    let mut seen = HashSet::new();
    let mut releases = Vec::new();
    for entry in raw_releases {
        let Some(entry_obj) = entry.as_object() else {
            continue;
        };
        let Some(version) = entry_obj
            .get("version")
            .and_then(Value::as_str)
            .and_then(strict_release_version)
        else {
            continue;
        };
        let changes: Vec<String> = entry_obj
            .get("breakingChanges")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(MAX_BREAKING_CHANGES_PER_RELEASE)
            .map(|s| s.chars().take(MAX_BREAKING_CHANGE_LENGTH).collect())
            .collect();
        if !changes.is_empty() && seen.insert(version.clone()) {
            releases.push(BreakingRelease {
                version,
                breaking_changes: changes,
            });
        }
    }

    releases.sort_by(|left, right| compare_semver_strings(&right.version, &left.version));
    Some(BreakingChangesLedger { through, releases })
}

/// Reads `breaking-changes.json` from a git ref (`git show <ref>:...`), bundle, or workspace.
pub fn read_breaking_changes_ledger(
    runner: &dyn Runner,
    folder: &Path,
    git_ref: Option<&str>,
    bundle: Option<&Path>,
) -> Option<BreakingChangesLedger> {
    if let Some(ref_name) = git_ref {
        let shown = runner.run(
            &Command::new(
                "git",
                [
                    "show",
                    &format!("{ref_name}:{BREAKING_CHANGES_LEDGER_PATH}"),
                ],
            )
            .cwd(folder.to_path_buf()),
        );
        if shown.succeeded() {
            return parse_breaking_changes_ledger(&shown.stdout);
        }
        return None;
    }

    if let Some(bundle_dir) = bundle {
        for candidate in [
            bundle_dir.join("breaking-changes.json"),
            bundle_dir.join(BREAKING_CHANGES_LEDGER_PATH),
        ] {
            if let Ok(text) = fs::read_to_string(&candidate) {
                if let Some(ledger) = parse_breaking_changes_ledger(&text) {
                    return Some(ledger);
                }
            }
        }
    }

    fs::read_to_string(folder.join(BREAKING_CHANGES_LEDGER_PATH))
        .ok()
        .and_then(|text| parse_breaking_changes_ledger(&text))
}

/// Returns releases in `(from, to]` sorted newest-first (`BreakingChanges.js::between`).
pub fn breaking_releases_between<'a>(
    ledger: &'a BreakingChangesLedger,
    from: &str,
    to: &str,
) -> Vec<&'a BreakingRelease> {
    ledger
        .releases
        .iter()
        .filter(|release| {
            compare_semver_strings(&release.version, from).is_gt()
                && compare_semver_strings(&release.version, to).is_le()
        })
        .collect()
}

/// Formats breaking-change warning lines between `from` and `to` (`BreakingChanges.js::describeBreakingChanges`).
pub fn describe_breaking_changes(
    ledger: &BreakingChangesLedger,
    from: &str,
    to: &str,
) -> (usize, Vec<String>) {
    let releases = breaking_releases_between(ledger, from, to);
    let count: usize = releases.iter().map(|r| r.breaking_changes.len()).sum();
    let mut lines = Vec::new();

    if count > 0 {
        let noun = if count == 1 {
            "breaking change"
        } else {
            "breaking changes"
        };
        let title_words = if count == 1 {
            "Its title says"
        } else {
            "Each title says"
        };
        lines.push(format!(
            "  {WARN} {count} {noun} between {from} and {to}. {title_words} what to do:"
        ));
        for release in &releases {
            lines.push(format!("    {}", release.version));
            for change in &release.breaking_changes {
                lines.push(format!("      - {change}"));
            }
        }
    }

    if compare_semver_strings(&ledger.through, to).is_lt() {
        lines.push(format!(
            "  {WARN} The list of breaking changes that {to} ships stops at {}: read the notes of the releases after it before you go on: {RELEASES_URL}",
            ledger.through
        ));
    }

    if count > 0 {
        lines.push(format!("    Each release's notes say more: {RELEASES_URL}"));
    }

    (count, lines)
}

// ============================================================================
// 2. ChangedDefaults.js parity
// ============================================================================

/// Config/env setting naming old defaults kept on purpose (`"true"` or comma/space-separated keys).
pub const KEEP_OLD_DEFAULTS_SETTING: &str = "ONEUPTIME_KEEP_OLD_DEFAULTS";

const COMMENT_WIDTH: usize = 78;

const BACKUP_PASSWORD_WHY: &str = "backup.sh and restore.sh use DATABASE_PASSWORD when it is empty, as config.env cannot refer to one setting from another";
const BACKUP_DIRECTORY_WHY: &str = "./Backups is the Backups folder beside config.env, which /Backups also means unless a folder /Backups exists at the server's root";
const PROBE1_BUDGET_WHY: &str = "probe-1 fits its synthetic checks to its memory limit, which npm start gives it on a server with less than 16 GB only while both settings are empty; with no limit it runs 4 at once of up to 1.5 GiB, as these values say";
const PROBE2_BUDGET_WHY: &str = "probe-2 fits its synthetic checks to a memory limit you give it, and with none runs 4 at once of up to 1.5 GiB, as before";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MigrateMode {
    Auto,
    Tell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TellCondition {
    None,
    ReachesPostgresOverTls,
    UsesValkeyComposeProfile,
}

#[derive(Debug, Clone, Copy)]
struct ChangedDefaultSpec {
    key: &'static str,
    old_shipped: &'static [&'static str],
    reads_as_old: &'static [&'static str],
    new_default: &'static str,
    last_shipped_in: &'static str,
    why: &'static str,
    migrate: MigrateMode,
    tell_when: TellCondition,
    tell_why: Option<&'static str>,
    said_by: bool,
    health_finding: Option<&'static str>,
}

/// The scale tiers that run OneUptime's server beside the app, sharing its Valkey.
const TIERS_SHARING_VALKEY: [&str; 3] = ["worker", "critical-worker", "telemetry-writer"];

const VALKEY_HOST_WHY: &str = "empty runs single-node in-process cache and pub/sub without a Valkey container; set COMPOSE_PROFILES=ha and VALKEY_HOST=valkey for multi-replica HA";
const VALKEY_HOST_TELL_WHY: &str = "config.env runs a Compose HA or scale profile that starts Valkey, or names a tier on another server that shares it";

const CHANGED_DEFAULTS: [ChangedDefaultSpec; 15] = [
    ChangedDefaultSpec {
        key: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
        old_shipped: &["false"],
        reads_as_old: &["false", "0"],
        new_default: "true",
        last_shipped_in: "18.0.0",
        why: "ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost",
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: Some("telemetry-fire-and-forget"),
    },
    ChangedDefaultSpec {
        key: "LOG_LEVEL",
        old_shipped: &["ERROR"],
        reads_as_old: &[],
        new_default: "INFO",
        last_shipped_in: "18.4.0",
        why: "OneUptime's warnings reach its log too, such as telemetry it could not store or a setting it could not read",
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: true,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "VAPID_SUBJECT",
        old_shipped: &["mailto:support@oneuptime.com"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.4.0",
        why: "the push services that deliver browser notifications are given this server's own address, https:// and HOST, to reach you on, not OneUptime's support desk",
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_BACKUP_PASSWORD",
        old_shipped: &["${DATABASE_PASSWORD}"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.0.0",
        why: BACKUP_PASSWORD_WHY,
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: true,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_RESTORE_PASSWORD",
        old_shipped: &["${DATABASE_PASSWORD}"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.0.0",
        why: BACKUP_PASSWORD_WHY,
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: true,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "SESSION_REPLAY_ENABLED_BY_DEFAULT",
        old_shipped: &["true"],
        reads_as_old: &[],
        new_default: "false",
        last_shipped_in: "18.0.0",
        why: "session replay is off for every project until you turn it on, so recordings cannot fill ClickHouse's disk before you have sized SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY for it",
        migrate: MigrateMode::Tell,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_BACKUP_DIRECTORY",
        old_shipped: &["/Backups"],
        reads_as_old: &[],
        new_default: "./Backups",
        last_shipped_in: "18.0.0",
        why: BACKUP_DIRECTORY_WHY,
        migrate: MigrateMode::Tell,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_RESTORE_DIRECTORY",
        old_shipped: &["/Backups"],
        reads_as_old: &[],
        new_default: "./Backups",
        last_shipped_in: "18.0.0",
        why: BACKUP_DIRECTORY_WHY,
        migrate: MigrateMode::Tell,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_RESTORE_FILENAME",
        old_shipped: &["db-31.backup"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.4.0",
        why: "npm run restore restores the newest backup when it is empty, and shows when that backup was made before it asks, where db-31.backup could be two months old",
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
        old_shipped: &["4"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.4.0",
        why: PROBE1_BUDGET_WHY,
        migrate: MigrateMode::Tell,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
        old_shipped: &["1610612736"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.4.0",
        why: PROBE1_BUDGET_WHY,
        migrate: MigrateMode::Tell,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
        old_shipped: &["4"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.4.0",
        why: PROBE2_BUDGET_WHY,
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::None,
        tell_why: None,
        said_by: false,
        health_finding: None,
    },
    ChangedDefaultSpec {
        key: "DATABASE_SSL_REJECT_UNAUTHORIZED",
        old_shipped: &["false"],
        reads_as_old: &[],
        new_default: "true",
        last_shipped_in: "18.4.0",
        why: "over TLS, OneUptime accepts only a certificate signed for DATABASE_HOST by the CA in DATABASE_SSL_CA, or by a public CA, so whoever can get between them cannot pose as the database",
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::ReachesPostgresOverTls,
        tell_why: Some(
            "config.env reaches PostgreSQL over TLS, and OneUptime would not connect to a server whose certificate does not pass: check that yours does first",
        ),
        said_by: false,
        health_finding: Some("database-tls-unverified"),
    },
    ChangedDefaultSpec {
        key: "VALKEY_HOST",
        old_shipped: &["valkey"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "18.7.6",
        why: VALKEY_HOST_WHY,
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::UsesValkeyComposeProfile,
        tell_why: Some(VALKEY_HOST_TELL_WHY),
        said_by: false,
        health_finding: None,
    },
    // #17210: a config.env from before 13.0.0 has it under this name for good.
    ChangedDefaultSpec {
        key: "REDIS_HOST",
        old_shipped: &["redis"],
        reads_as_old: &[],
        new_default: "",
        last_shipped_in: "12.0.34",
        why: VALKEY_HOST_WHY,
        migrate: MigrateMode::Auto,
        tell_when: TellCondition::UsesValkeyComposeProfile,
        tell_why: Some(VALKEY_HOST_TELL_WHY),
        said_by: false,
        health_finding: None,
    },
];

/// Whether `spec` applies: config.example.env ships its new default, under
/// the name the setting has now (`ChangedDefaults.js::appliesWith`).
fn applies_with(spec: &ChangedDefaultSpec, template: Option<&Settings>) -> bool {
    let name_now = RENAMED_FROM
        .iter()
        .find(|(_, old)| *old == spec.key)
        .map_or(spec.key, |(new, _)| new);
    template.is_none_or(|template| template.get(name_now) == Some(spec.new_default))
}

/// Whether config.env runs a Compose profile that starts the bundled Valkey
/// for OneUptime's processes to share, or names a tier on another server
/// that shares it (`ChangedDefaults.js::usesValkeyComposeProfile`).
pub(crate) fn uses_valkey_compose_profile(settings: &Settings) -> bool {
    let names_one = |setting: &str, wanted: &[&str]| {
        settings
            .trimmed(setting)
            .split(|c: char| c.is_whitespace() || c == ',')
            .any(|name| wanted.contains(&name.to_ascii_lowercase().as_str()))
    };
    names_one("COMPOSE_PROFILES", &["ha"])
        || ["COMPOSE_PROFILES", "ONEUPTIME_TIERS_ON_OTHER_HOSTS"]
            .into_iter()
            .any(|setting| names_one(setting, &TIERS_SHARING_VALKEY))
}

fn reaches_postgres_over_tls(settings: &Settings) -> bool {
    settings
        .trimmed("DATABASE_SSL_ENABLED")
        .eq_ignore_ascii_case("true")
        || !settings.trimmed("DATABASE_SSL_CA").is_empty()
        || !settings.trimmed("DATABASE_SSL_CERT").is_empty()
        || !settings.trimmed("DATABASE_SSL_KEY").is_empty()
}

fn condition_holds(cond: TellCondition, settings: &Settings) -> bool {
    match cond {
        TellCondition::None => false,
        TellCondition::ReachesPostgresOverTls => reaches_postgres_over_tls(settings),
        TellCondition::UsesValkeyComposeProfile => uses_valkey_compose_profile(settings),
    }
}

/// Parsed value of `ONEUPTIME_KEEP_OLD_DEFAULTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptOldDefaults {
    /// True when all settings are kept (`true`, `1`, `yes`).
    pub all: bool,
    /// Specific setting names kept.
    pub keys: Vec<String>,
}

impl KeptOldDefaults {
    /// Parses `ONEUPTIME_KEEP_OLD_DEFAULTS`.
    pub fn parse(raw: Option<&str>) -> Self {
        let value = raw.unwrap_or_default().trim();
        if matches!(value.to_ascii_lowercase().as_str(), "true" | "1" | "yes") {
            return Self {
                all: true,
                keys: Vec::new(),
            };
        }
        let keys = value
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Self { all: false, keys }
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        self.all || self.keys.iter().any(|k| k == key)
    }
}

fn shown_default(value: &str) -> &str {
    if value.is_empty() {
        "empty"
    } else {
        value
    }
}

fn is_changed_before(lines: &[&str], index: usize, key: &str) -> bool {
    let mut above = Vec::new();
    let mut at = index as isize - 1;
    while at >= 0 && is_comment_line(lines[at as usize]) {
        let (body, _) = split_line_ending(lines[at as usize]);
        let stripped = body.trim_start();
        let stripped = stripped
            .strip_prefix("# ")
            .or_else(|| stripped.strip_prefix('#'))
            .unwrap_or(stripped);
        above.push(stripped);
        at -= 1;
    }
    above.reverse();
    let joined = above.join(" ");
    let prefix = "npm run update";
    let marker = format!(" changed {key} from ");
    if let Some(pos) = joined.find(prefix) {
        let after = &joined[pos + prefix.len()..];
        if after.starts_with(&marker) {
            return true;
        }
        if let Some(rest) = after.strip_prefix(" to ") {
            if let Some((_, tail)) = rest.split_once(' ') {
                if tail.starts_with(&format!("changed {key} from ")) {
                    return true;
                }
            }
        }
    }
    false
}

fn comment_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::from("#");
    for word in text.split(' ') {
        if current != "#" && current.len() + 1 + word.len() > COMMENT_WIDTH {
            lines.push(current);
            current = String::from("#");
        }
        current.push(' ');
        current.push_str(word);
    }
    lines.push(current);
    lines
}

#[derive(Debug, Clone)]
struct FoundOldDefault {
    spec: ChangedDefaultSpec,
    value: String,
    reads_as_old: bool,
    left_as: Option<&'static str>,
}

/// Output of [`apply_changed_defaults`] (`ChangedDefaults.js::applyChangedDefaults`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedDefaultsResult {
    /// Updated `config.env` text.
    pub contents: String,
    /// Lines to print: `(is_ok, message)` (`true` = `✓`, `false` = `!`).
    pub said: Vec<(bool, String)>,
}

fn group_old_defaults(items: &[FoundOldDefault]) -> Vec<Vec<&FoundOldDefault>> {
    let mut groups: Vec<Vec<&FoundOldDefault>> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for item in items {
        let key = format!(
            "{}\n{}\n{}\n{}",
            item.spec.why, item.spec.new_default, item.spec.last_shipped_in, item.reads_as_old
        );
        if let Some(&idx) = index_by_key.get(&key) {
            groups[idx].push(item);
        } else {
            let idx = groups.len();
            index_by_key.insert(key, idx);
            groups.push(vec![item]);
        }
    }
    groups
}

fn group_keys(group: &[&FoundOldDefault]) -> Vec<String> {
    group.iter().map(|i| i.spec.key.to_string()).collect()
}

fn group_values(group: &[&FoundOldDefault]) -> String {
    let mut unique = Vec::new();
    for item in group {
        let s = shown_default(&item.value).to_string();
        if !unique.contains(&s) {
            unique.push(s);
        }
    }
    listed(&unique)
}

fn ships_now(group: &[&FoundOldDefault]) -> String {
    let new_default = group[0].spec.new_default;
    if new_default.is_empty() {
        format!(
            "OneUptime ships {} empty now",
            if group.len() == 1 { "it" } else { "them" }
        )
    } else {
        format!("OneUptime ships {new_default} now")
    }
}

fn stands_sentence(group: &[&FoundOldDefault]) -> String {
    let spec = group[0].spec;
    let keys = group_keys(group);
    let one = group.len() == 1;
    let holds = if group[0].reads_as_old {
        format!(
            "is {}, which OneUptime reads as {}, the default up to OneUptime {}",
            group[0].value, spec.old_shipped[0], spec.last_shipped_in
        )
    } else {
        format!(
            "{} {}, the default{} up to OneUptime {}",
            if one { "is" } else { "are" },
            group_values(group),
            if one { "" } else { "s" },
            spec.last_shipped_in
        )
    };
    format!(
        "{} in config.env {holds}. {}: {}.",
        listed(&keys),
        ships_now(group),
        spec.why
    )
}

fn take_it(group: &[&FoundOldDefault]) -> String {
    let spec = group[0].spec;
    let keys = group_keys(group);
    if spec.new_default.is_empty() {
        format!("empty {} in config.env", listed(&keys))
    } else {
        let assignments: Vec<String> = keys
            .iter()
            .map(|k| format!("{k}={}", spec.new_default))
            .collect();
        format!("set {} in config.env", listed(&assignments))
    }
}

fn keep_it(group: &[&FoundOldDefault], settings: &Settings, when: &str) -> String {
    let keys = group_keys(group);
    let how = if settings.has(KEEP_OLD_DEFAULTS_SETTING) {
        format!(
            "add {} to {KEEP_OLD_DEFAULTS_SETTING} in config.env",
            listed(&keys)
        )
    } else {
        format!(
            "add {KEEP_OLD_DEFAULTS_SETTING}={} to config.env",
            keys.join(",")
        )
    };
    format!("To keep {}{when}, {how}.", group_values(group))
}

/// Applies `ChangedDefaults.js::applyChangedDefaults` to `config.env` contents.
pub fn apply_changed_defaults(
    contents: &str,
    template_settings: Option<&Settings>,
    release: Option<&str>,
    keep_this_time: Option<&str>,
) -> ChangedDefaultsResult {
    let settings = Settings::parse(contents);
    let kept_in_config = KeptOldDefaults::parse(settings.get(KEEP_OLD_DEFAULTS_SETTING));
    let kept_now = KeptOldDefaults::parse(keep_this_time);
    let raw_lines: Vec<&str> = contents.split('\n').collect();

    let mut changed: Vec<FoundOldDefault> = Vec::new();
    let mut kept: Vec<FoundOldDefault> = Vec::new();
    let mut told: Vec<FoundOldDefault> = Vec::new();

    for spec in CHANGED_DEFAULTS {
        if !applies_with(&spec, template_settings) {
            continue;
        }
        let Some(value) = settings.get(spec.key) else {
            continue;
        };
        let is_old = spec.old_shipped.contains(&value);
        let is_reads_as_old = !is_old
            && spec
                .reads_as_old
                .contains(&value.trim().to_ascii_lowercase().as_str());
        if !is_old && !is_reads_as_old {
            continue;
        }
        if kept_in_config.contains(spec.key) {
            continue;
        }
        let changed_before = last_assignment_of(&raw_lines, spec.key)
            .is_some_and(|idx| is_changed_before(&raw_lines, idx, spec.key));

        let item = FoundOldDefault {
            spec,
            value: value.to_string(),
            reads_as_old: is_reads_as_old,
            left_as: None,
        };

        if kept_now.contains(spec.key) {
            kept.push(item);
        } else if !is_reads_as_old && spec.migrate == MigrateMode::Auto && !changed_before {
            if condition_holds(spec.tell_when, &settings) {
                told.push(FoundOldDefault {
                    left_as: spec.tell_why,
                    ..item
                });
            } else {
                changed.push(item);
            }
        } else {
            told.push(item);
        }
    }

    let mut lines: Vec<String> = raw_lines.iter().map(|l| (*l).to_string()).collect();
    let mut places: Vec<(usize, &FoundOldDefault)> = changed
        .iter()
        .filter_map(|item| last_assignment_of(&raw_lines, item.spec.key).map(|idx| (idx, item)))
        .collect();
    places.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (idx, item) in places {
        let original = lines[idx].clone();
        let (_, ending) = split_line_ending(&original);
        let release_part = release
            .filter(|r| !r.is_empty())
            .map(|r| format!(" to {r}"))
            .unwrap_or_default();
        let note_text = format!(
            "npm run update{release_part} changed {} from {}: {}.",
            item.spec.key,
            shown_default(&item.value),
            item.spec.why
        );
        let mut replacement: Vec<String> = comment_lines(&note_text)
            .into_iter()
            .map(|c| format!("{c}{ending}"))
            .collect();
        replacement.push(with_value_kept_quoted(&original, item.spec.new_default));
        lines.splice(idx..=idx, replacement);
    }

    let mut said: Vec<(bool, String)> = Vec::new();
    for group in group_old_defaults(&changed) {
        let spec = group[0].spec;
        let one = group.len() == 1;
        said.push((
            true,
            format!(
                "Changed {} in config.env from {}, the default{} up to OneUptime {}, to {}: {}.",
                listed(&group_keys(&group)),
                group_values(&group),
                if one { "" } else { "s" },
                spec.last_shipped_in,
                shown_default(spec.new_default),
                spec.why
            ),
        ));
    }

    for group in group_old_defaults(&kept) {
        said.push((
            false,
            format!(
                "Kept {} at {} in config.env for this update, as {KEEP_OLD_DEFAULTS_SETTING} asked. {}: {}. {}",
                listed(&group_keys(&group)),
                group_values(&group),
                ships_now(&group),
                group[0].spec.why,
                keep_it(&group, &settings, " from now on")
            ),
        ));
    }

    for group in group_old_defaults(&told) {
        let left = group[0]
            .left_as
            .map(|why| format!(" It is left, as {why}."))
            .unwrap_or_default();
        said.push((
            false,
            format!(
                "{}{left} To take the new default, {}. {}",
                stands_sentence(&group),
                take_it(&group),
                keep_it(&group, &settings, "")
            ),
        ));
    }

    ChangedDefaultsResult {
        contents: lines.join("\n"),
        said,
    }
}

/// Reads `config.example.env` from `folder`, or `None` when it is absent or unreadable.
pub fn read_template_settings(folder: &Path) -> Option<Settings> {
    fs::read_to_string(folder.join(CONFIG_TEMPLATE))
        .ok()
        .map(|text| Settings::parse(&text))
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// `ChangedDefaults.js`'s `changedDefaultFindings`: doctor warnings for
/// settings in `config.env` still holding an old shipped default (not covered
/// by `said_by` and not listed in `ONEUPTIME_KEEP_OLD_DEFAULTS`), plus a
/// warning for unknown names in `ONEUPTIME_KEEP_OLD_DEFAULTS`.
pub fn changed_default_findings(
    contents: &str,
    template_settings: Option<&Settings>,
) -> Vec<Finding> {
    let settings = Settings::parse(contents);
    let kept_in_config = KeptOldDefaults::parse(settings.get(KEEP_OLD_DEFAULTS_SETTING));

    let mut found: Vec<FoundOldDefault> = Vec::new();
    for spec in CHANGED_DEFAULTS {
        if spec.said_by
            || kept_in_config.contains(spec.key)
            || !applies_with(&spec, template_settings)
        {
            continue;
        }
        let Some(value) = settings.get(spec.key) else {
            continue;
        };
        let is_old = spec.old_shipped.contains(&value);
        let is_reads_as_old = !is_old
            && spec
                .reads_as_old
                .contains(&value.trim().to_ascii_lowercase().as_str());
        if !is_old && !is_reads_as_old {
            continue;
        }
        found.push(FoundOldDefault {
            spec,
            value: value.to_string(),
            reads_as_old: is_reads_as_old,
            left_as: None,
        });
    }

    let mut findings = Vec::new();
    for group in group_old_defaults(&found) {
        let mut covers = Vec::new();
        for item in &group {
            if let Some(health_finding) = item.spec.health_finding {
                let id = health_finding.to_string();
                if !covers.contains(&id) {
                    covers.push(id);
                }
            }
        }
        let reads_note = if group[0].reads_as_old {
            " npm run update changes only a value a release shipped."
        } else {
            ""
        };
        let mut entry = Finding::warn(
            "setting-at-old-default",
            stands_sentence(&group),
            format!(
                "{}, then run npm start.{reads_note} {}",
                capitalize_first(&take_it(&group)),
                keep_it(&group, &settings, "")
            ),
        );
        entry.component = Some(group_keys(&group).join(", "));
        entry.covers = covers;
        findings.push(entry);
    }

    let known: Vec<&str> = CHANGED_DEFAULTS.iter().map(|spec| spec.key).collect();
    let unknown: Vec<String> = kept_in_config
        .keys
        .iter()
        .filter(|key| !known.contains(&key.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        let verb = if unknown.len() == 1 { "is" } else { "are" };
        findings.push(Finding::warn(
            "keep-old-defaults-unknown",
            format!(
                "{KEEP_OLD_DEFAULTS_SETTING} in config.env names {}, which {verb} no setting whose default OneUptime changed, so it keeps nothing there.",
                listed(&unknown)
            ),
            format!(
                "Name the settings npm run update or npm run doctor says are at an old default, separated by commas, or write {KEEP_OLD_DEFAULTS_SETTING}=true to keep every one."
            ),
        ));
    }

    findings
}

// ============================================================================
// 3. PreUpgradeBackup.js parity
// ============================================================================

/// Line prefix printed by `READ_FACTS_SQL` / `read_run_sql` / `queue_run_sql`.
pub const PRE_UPGRADE_MARK: &str = "oneuptime-pre-upgrade-backup:";

/// Enterprise backup license error message (`BackupRunTypes`).
pub const LICENSE_REQUIRED_MESSAGE: &str =
    "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

/// How long an existing pre-upgrade backup covers the database (6 hours).
pub const COVERS_FOR_MS: i64 = 6 * 60 * 60 * 1000;
/// Unclaimed queued run withdrawal threshold (3 minutes).
pub const UNCLAIMED_AFTER_MS: i64 = 3 * 60 * 1000;
/// Running worker stall threshold (5 minutes).
pub const STOPPED_AFTER_MS: i64 = 5 * 60 * 1000;
/// Default wait timeout in minutes (`DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`).
pub const DEFAULT_TIMEOUT_MINUTES: u64 = 60;
const POLL_INTERVAL_MS: u64 = 5 * 1000;
const LOG_INTERVAL_MS: i64 = 30 * 1000;
const READ_FAILURE_TOLERANCE_MS: i64 = 60 * 1000;

const MIGRATIONS_INDEX_FILES: [&str; 3] = [
    "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
    "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
    "Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
];

const PSQL_SCRIPT: &str = "IFS= read -r PGPASSWORD\nexport PGPASSWORD\nexport PGCONNECT_TIMEOUT=5\nexec psql -X -w -q -t -A -v ON_ERROR_STOP=1 -h \"$1\" -p \"$2\" -U \"$3\" -d \"$4\"";

const RUN_FIELDS_SQL: &str = "'id', r.\"_id\", 'status', r.\"status\", 'error', r.\"error\", 'steps', r.\"steps\", 'createdAtMs', floor(extract(epoch FROM r.\"createdAt\") * 1000), 'startedAtMs', floor(extract(epoch FROM r.\"startedAt\") * 1000), 'heartbeatAtMs', floor(extract(epoch FROM r.\"heartbeatAt\") * 1000), 'finishedAtMs', floor(extract(epoch FROM r.\"finishedAt\") * 1000), 'lastMigration', r.\"manifest\" -> 'postgres' ->> 'lastMigration'";

/// Single-shot psql query inspecting PostgreSQL clock, applied migrations, `BackupSetting`, and recent `BackupRun`s.
pub fn read_facts_sql() -> String {
    format!(
        "SELECT '{PRE_UPGRADE_MARK}now:' || floor(extract(epoch FROM now()) * 1000);\n\
         SELECT to_regclass('\"BackupSetting\"') IS NOT NULL AND to_regclass('\"BackupRun\"') IS NOT NULL AS has_backups, to_regclass('public.migrations') IS NOT NULL AS has_migrations \\gset\n\
         \\if :has_migrations\n\
         SELECT '{PRE_UPGRADE_MARK}applied:' || coalesce(string_agg(\"timestamp\"::text, ','), '') FROM public.migrations;\n\
         SELECT '{PRE_UPGRADE_MARK}newest:' || name FROM public.migrations ORDER BY \"timestamp\" DESC, id DESC LIMIT 1;\n\
         \\endif\n\
         \\if :has_backups\n\
         SELECT '{PRE_UPGRADE_MARK}setting:' || json_build_object('isEnabled', \"isEnabled\")::text FROM \"BackupSetting\" WHERE \"deletedAt\" IS NULL ORDER BY \"createdAt\" DESC LIMIT 1;\n\
         SELECT '{PRE_UPGRADE_MARK}run:' || json_build_object({RUN_FIELDS_SQL}, 'nowMs', floor(extract(epoch FROM now()) * 1000))::text FROM \"BackupRun\" r WHERE r.\"kind\" = 'backup' AND r.\"trigger\" = 'before-upgrade' AND r.\"deletedAt\" IS NULL ORDER BY r.\"createdAt\" DESC LIMIT 10;\n\
         \\endif"
    )
}

fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, b)| match idx {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

fn sanitize_word(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || matches!(c, ' ' | '.' | '_' | ':' | '@' | '/' | '+' | '-')
            {
                c
            } else {
                '-'
            }
        })
        .take(200)
        .collect()
}

/// Builds the SQL that queues a `before-upgrade` Enterprise `BackupRun`.
pub fn queue_run_sql(to_version: &str, pending: Option<usize>, requested_by: &str) -> String {
    let version = sanitize_word(to_version);
    let version = if version.is_empty() {
        "unknown".to_string()
    } else {
        version
    };
    let runner_state = serde_json::json!({
        "beforeUpgrade": {
            "toVersion": version,
            "pendingMigrationCount": pending,
            "requestedBy": sanitize_word(requested_by),
        }
    })
    .to_string();
    format!(
        "WITH queued AS (INSERT INTO \"BackupRun\" (\"version\", \"kind\", \"trigger\", \"status\", \"includesPostgres\", \"includesClickhouse\", \"runnerState\") VALUES (1, 'backup', 'before-upgrade', 'queued', true, false, '{runner_state}'::jsonb) RETURNING \"_id\") SELECT '{PRE_UPGRADE_MARK}queued:' || \"_id\"::text FROM queued;"
    )
}

/// Builds the SQL that polls a queued/running `BackupRun` and any other worker activity.
pub fn read_run_sql(id: &str) -> Option<String> {
    if !is_uuid(id) {
        return None;
    }
    let lowered = id.to_ascii_lowercase();
    Some(format!(
        "SELECT '{PRE_UPGRADE_MARK}run:' || json_build_object({RUN_FIELDS_SQL}, 'nowMs', floor(extract(epoch FROM now()) * 1000), 'otherActivityAtMs', (SELECT floor(extract(epoch FROM max(GREATEST(o.\"heartbeatAt\", o.\"finishedAt\"))) * 1000) FROM \"BackupRun\" o WHERE o.\"_id\" <> r.\"_id\" AND o.\"deletedAt\" IS NULL))::text FROM \"BackupRun\" r WHERE r.\"_id\" = '{lowered}';"
    ))
}

/// Builds the SQL that withdraws an unclaimed queued `BackupRun`.
pub fn withdraw_run_sql(id: &str) -> Option<String> {
    if !is_uuid(id) {
        return None;
    }
    let lowered = id.to_ascii_lowercase();
    Some(format!(
        "WITH withdrawn AS (DELETE FROM \"BackupRun\" WHERE \"_id\" = '{lowered}' AND \"status\" = 'queued' RETURNING \"_id\") SELECT '{PRE_UPGRADE_MARK}withdrawn:' || count(*)::text FROM withdrawn;"
    ))
}

/// Builds the SQL that requests cancellation of a timed-out `BackupRun`.
pub fn cancel_run_sql(id: &str) -> Option<String> {
    if !is_uuid(id) {
        return None;
    }
    let lowered = id.to_ascii_lowercase();
    Some(format!(
        "UPDATE \"BackupRun\" SET \"cancelRequestedAt\" = now(), \"updatedAt\" = now() WHERE \"_id\" = '{lowered}' AND \"cancelRequestedAt\" IS NULL;"
    ))
}

/// Parsed `BackupRun` row from PostgreSQL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupRunRow {
    /// Run UUID.
    pub id: String,
    /// Status (`queued`, `running`, `succeeded`, `failed`, `cancelled`).
    pub status: String,
    /// Failure message, if any.
    pub error: Option<String>,
    /// Raw step progress entries.
    pub steps: Vec<Value>,
    /// Creation timestamp (ms).
    pub created_at_ms: i64,
    /// Start timestamp (ms).
    pub started_at_ms: Option<i64>,
    /// Last worker heartbeat timestamp (ms).
    pub heartbeat_at_ms: Option<i64>,
    /// Completion timestamp (ms).
    pub finished_at_ms: Option<i64>,
    /// Manifest `postgres.lastMigration`.
    pub last_migration: Option<String>,
    /// Database `now()` at read time (ms).
    pub now_ms: Option<i64>,
    /// Most recent heartbeat/finish of any other `BackupRun` (ms).
    pub other_activity_at_ms: Option<i64>,
}

/// Parsed output of [`read_facts_sql`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreUpgradeFacts {
    /// Database `now()` in ms.
    pub now_ms: Option<i64>,
    /// Applied migration timestamps from `public.migrations`, or `None` if table absent.
    pub applied: Option<Vec<i64>>,
    /// Newest applied migration name.
    pub newest_migration: Option<String>,
    /// `BackupSetting.isEnabled` when a row exists.
    pub setting_enabled: Option<bool>,
    /// Recent `before-upgrade` backup runs.
    pub runs: Vec<BackupRunRow>,
}

fn values_of_mark(output: &str, kind: &str) -> Vec<String> {
    let prefix = format!("{PRE_UPGRADE_MARK}{kind}:");
    output
        .lines()
        .map(str::trim)
        .filter_map(|line| line.strip_prefix(&prefix).map(str::to_string))
        .collect()
}

fn value_i64(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn parse_run_row(val: &Value) -> Option<BackupRunRow> {
    let obj = val.as_object()?;
    Some(BackupRunRow {
        id: obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        status: obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        error: obj
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        steps: obj
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        created_at_ms: value_i64(obj.get("createdAtMs")).unwrap_or(0),
        started_at_ms: value_i64(obj.get("startedAtMs")),
        heartbeat_at_ms: value_i64(obj.get("heartbeatAtMs")),
        finished_at_ms: value_i64(obj.get("finishedAtMs")),
        last_migration: obj
            .get("lastMigration")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        now_ms: value_i64(obj.get("nowMs")),
        other_activity_at_ms: value_i64(obj.get("otherActivityAtMs")),
    })
}

/// Parses `psql` stdout produced by [`read_facts_sql`].
pub fn facts_of_psql_output(output: &str) -> PreUpgradeFacts {
    let now_ms = values_of_mark(output, "now")
        .first()
        .and_then(|s| s.parse::<i64>().ok());
    let applied = values_of_mark(output, "applied").first().map(|raw| {
        raw.split(',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<i64>().ok())
            .collect()
    });
    let newest_migration = values_of_mark(output, "newest")
        .into_iter()
        .find(|s| !s.is_empty());
    let setting_enabled = values_of_mark(output, "setting")
        .first()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.get("isEnabled").and_then(Value::as_bool));
    let runs = values_of_mark(output, "run")
        .into_iter()
        .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter_map(|val| parse_run_row(&val))
        .collect();
    PreUpgradeFacts {
        now_ms,
        applied,
        newest_migration,
        setting_enabled,
        runs,
    }
}

/// Extracts 13-digit migration timestamps from `typeorm_migrations.tsv` or `SchemaMigrations/Index.ts`.
pub fn migration_timestamps_of(source: &str) -> Option<Vec<i64>> {
    if let Some(start) = source.find("export default [") {
        let rest = &source[start + "export default [".len()..];
        let body = rest.split(']').next().unwrap_or(rest);
        let mut timestamps = Vec::new();
        for token in body.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')) {
            if token.len() >= 13 {
                let tail = &token[token.len() - 13..];
                if tail.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(ts) = tail.parse::<i64>() {
                        timestamps.push(ts);
                    }
                }
            }
        }
        return (!timestamps.is_empty()).then_some(timestamps);
    }

    let mut tsv = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some((ts_str, name)) = trimmed.split_once('\t') {
            if ts_str.len() == 13
                && ts_str.bytes().all(|b| b.is_ascii_digit())
                && !name.trim().is_empty()
            {
                if let Ok(ts) = ts_str.parse::<i64>() {
                    tsv.push(ts);
                }
            }
        }
    }
    (!tsv.is_empty()).then_some(tsv)
}

/// Counts target migrations not present in `applied`.
pub fn pending_migration_count(
    target_timestamps: Option<&[i64]>,
    applied: Option<&[i64]>,
) -> Option<usize> {
    let target = target_timestamps?;
    let ran: HashSet<i64> = applied?.iter().copied().collect();
    Some(target.iter().filter(|ts| !ran.contains(ts)).count())
}

/// Reads migration timestamps of the target release from `git show` or the workspace.
pub fn target_migrations_of(
    runner: &dyn Runner,
    folder: &Path,
    git_ref: Option<&str>,
) -> Option<Vec<i64>> {
    for file in MIGRATIONS_INDEX_FILES {
        let source = if let Some(ref_name) = git_ref {
            let shown = runner.run(
                &Command::new("git", ["show", &format!("{ref_name}:{file}")])
                    .cwd(folder.to_path_buf()),
            );
            shown.succeeded().then_some(shown.stdout)
        } else {
            fs::read_to_string(folder.join(file)).ok()
        };
        if let Some(text) = source {
            return migration_timestamps_of(&text);
        }
    }
    None
}

/// Whether `run` covers the database as it stands (`PreUpgradeBackup.js::isCovering`).
pub fn is_covering_backup(run: &BackupRunRow, newest_migration: Option<&str>, now_ms: i64) -> bool {
    let Some(newest) = newest_migration.filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(finished) = run.finished_at_ms else {
        return false;
    };
    run.status == "succeeded"
        && run.last_migration.as_deref() == Some(newest)
        && now_ms - finished <= COVERS_FOR_MS
}

fn is_run_stopped(run: &BackupRunRow, now_ms: i64) -> bool {
    let last_sign = run
        .heartbeat_at_ms
        .or(run.started_at_ms)
        .unwrap_or(run.created_at_ms);
    now_ms - last_sign > STOPPED_AFTER_MS
}

fn is_run_under_way(run: &BackupRunRow, now_ms: i64) -> bool {
    run.status == "queued" || (run.status == "running" && !is_run_stopped(run, now_ms))
}

/// Decision for a single poll of a pre-upgrade `BackupRun`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreUpgradeVerdict {
    /// Keep polling.
    Wait,
    /// Backup succeeded.
    Succeeded,
    /// License does not include backups.
    NotLicensed,
    /// Queued for >= 3 minutes with no worker taking it.
    NoWorker,
    /// Failed with an error.
    Failed,
    /// Cancelled.
    Cancelled,
    /// Worker stopped sending heartbeats for > 5 minutes.
    Stopped,
    /// Exceeded `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`.
    TimedOut,
}

/// Evaluates the current state of a `BackupRun` (`PreUpgradeBackup.js::judge`).
pub fn judge_pre_upgrade_run(
    run: &BackupRunRow,
    now_ms: i64,
    waited_ms: i64,
    timeout_ms: i64,
    last_worker_sign_ms: Option<i64>,
) -> PreUpgradeVerdict {
    match run.status.as_str() {
        "succeeded" => PreUpgradeVerdict::Succeeded,
        "failed" => {
            if run.error.as_deref().map(str::trim) == Some(LICENSE_REQUIRED_MESSAGE) {
                PreUpgradeVerdict::NotLicensed
            } else {
                PreUpgradeVerdict::Failed
            }
        }
        "cancelled" => PreUpgradeVerdict::Cancelled,
        _ if waited_ms >= timeout_ms => PreUpgradeVerdict::TimedOut,
        "queued" => {
            let unclaimed_since = run
                .created_at_ms
                .max(last_worker_sign_ms.unwrap_or(run.created_at_ms));
            if now_ms - unclaimed_since >= UNCLAIMED_AFTER_MS {
                PreUpgradeVerdict::NoWorker
            } else {
                PreUpgradeVerdict::Wait
            }
        }
        "running" => {
            if is_run_stopped(run, now_ms) {
                PreUpgradeVerdict::Stopped
            } else {
                PreUpgradeVerdict::Wait
            }
        }
        _ => PreUpgradeVerdict::Wait,
    }
}

/// Formats milliseconds as `PreUpgradeBackup.js::durationOf` (`45 s`, `2 min 30 s`, `12 min`, `1 h 5 min`).
pub fn format_duration_ms(ms: i64) -> String {
    let seconds = (ms.max(0) as f64 / 1000.0).round() as u64;
    if seconds < 60 {
        return format!("{seconds} s");
    }
    let minutes = seconds / 60;
    if minutes < 10 && !seconds.is_multiple_of(60) {
        return format!("{minutes} min {} s", seconds % 60);
    }
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

fn progress_of(steps: &[Value]) -> String {
    let Some(running) = steps
        .iter()
        .find(|s| s.get("status").and_then(Value::as_str) == Some("running"))
    else {
        return String::new();
    };
    let key = running
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let words = match key {
        "check-destination" => "checking the destination",
        "back-up-postgres" => "backing up PostgreSQL",
        "back-up-clickhouse" => "backing up ClickHouse",
        "verify-backup" => "checking the backup",
        "delete-old-backups" => "deleting the backups older than the retention",
        other => other,
    };
    let progress = running.get("progress").and_then(Value::as_object);
    let done = progress
        .and_then(|p| p.get("doneBytes"))
        .and_then(Value::as_u64);
    let total = progress
        .and_then(|p| p.get("totalBytes"))
        .and_then(Value::as_u64);
    if let (Some(d), Some(t)) = (done, total.filter(|t| *t > 0)) {
        let fmt_size = |bytes: u64| {
            if bytes >= 1024 * 1024 * 1024 {
                format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
            } else {
                format!("{} MB", (bytes as f64 / (1024.0 * 1024.0)).round() as u64)
            }
        };
        format!("{words}, {} of {}", fmt_size(d), fmt_size(t))
    } else {
        words.to_string()
    }
}

fn refusal_of(
    verdict: PreUpgradeVerdict,
    error: Option<&str>,
    timeout_minutes: u64,
    command: &str,
) -> String {
    let reason = match verdict {
        PreUpgradeVerdict::Cancelled => "it was cancelled".to_string(),
        PreUpgradeVerdict::Stopped => "the worker taking it stopped answering".to_string(),
        PreUpgradeVerdict::TimedOut => {
            format!("it did not finish within {timeout_minutes} minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES)")
        }
        _ => "it failed".to_string(),
    };
    let said = error
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(": {}", s.trim_end_matches('.')))
        .unwrap_or_default();
    format!(
        "The backup taken before the new release's migrations did not succeed, as {reason}{said}. Settings > Backups in the Admin Dashboard shows it. Fix what stopped it and run {command} again, or skip that backup for this one update: SKIP_PRE_UPGRADE_BACKUP=true {command}"
    )
}

/// Reads `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` (default 60).
pub fn timeout_minutes_of(env: &Environment) -> u64 {
    env.get("DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES")
        .map(str::trim)
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|minutes| *minutes >= 1)
        .unwrap_or(DEFAULT_TIMEOUT_MINUTES)
}

/// Outcome of [`take_pre_upgrade_backup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreUpgradeOutcome {
    /// Target release has 0 pending migrations.
    NotNeeded,
    /// PostgreSQL could not be queried.
    Unreachable(String),
    /// No `BackupSetting` row exists.
    NotSetUp,
    /// Scheduled backups are disabled (`isEnabled = false`).
    Off,
    /// A recent covering `before-upgrade` backup already exists.
    AlreadyTaken {
        /// Existing backup run ID.
        id: String,
        /// Age in milliseconds.
        ms: i64,
    },
    /// A new pre-upgrade backup succeeded.
    Taken {
        /// Completed backup run ID.
        id: String,
        /// Duration in milliseconds.
        ms: i64,
    },
    /// Enterprise license does not cover backups.
    NotLicensed {
        /// Backup run ID.
        id: String,
    },
    /// No worker claimed the queued backup within 3 minutes; withdrawn.
    NoWorker {
        /// Withdrawn backup run ID.
        id: String,
        /// Wait duration in milliseconds.
        ms: i64,
    },
    /// Failed, cancelled, stalled, or timed out (stops the update).
    Failed {
        /// Backup run ID, if queued.
        id: Option<String>,
        /// Operator-facing error message.
        error: String,
    },
}

/// Asks the running app container whether Enterprise scheduled backups are enabled.
pub fn ask_are_scheduled_backups_on(install: &Install, runner: &dyn Runner) -> Option<bool> {
    let cmd = compose(
        &install.folder,
        &install.env,
        &[
            "exec".to_string(),
            "-T".to_string(),
            "app".to_string(),
            "oneuptime".to_string(),
            "in-container".to_string(),
            "doctor".to_string(),
        ],
    );
    let ran = runner.run(&cmd);
    if !ran.succeeded() {
        return None;
    }
    let payload = ran
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix(crate::in_container::APP_ANSWER_MARK))?;
    let parsed: Value = serde_json::from_str(payload).ok()?;
    if parsed.get("status").and_then(Value::as_u64) != Some(200) {
        return None;
    }
    let body_json = parsed.get("json").cloned().or_else(|| {
        parsed
            .get("body")
            .and_then(Value::as_str)
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    })?;
    body_json
        .get("areScheduledBackupsOn")
        .and_then(Value::as_bool)
}

fn run_compose_psql(install: &Install, runner: &dyn Runner, sql: &str) -> Result<String, String> {
    let host = install.env.or("DATABASE_HOST", "postgres");
    let port = install.env.or("DATABASE_PORT", "5432");
    let user = install.env.or("DATABASE_USERNAME", "postgres");
    let name = install.env.or("DATABASE_NAME", "oneuptimedb");
    let password = install.env.or("DATABASE_PASSWORD", "");
    let cmd = compose(
        &install.folder,
        &install.env,
        &[
            "exec".to_string(),
            "-T".to_string(),
            "postgres".to_string(),
            "sh".to_string(),
            "-c".to_string(),
            PSQL_SCRIPT.to_string(),
            "oneuptime-pre-upgrade-backup".to_string(),
            host,
            port,
            user,
            name,
        ],
    )
    .stdin(Input::Bytes(format!("{password}\n{sql}\n").into_bytes()));
    let res = runner.run(&cmd);
    if res.succeeded() {
        Ok(res.stdout)
    } else {
        let msg = res
            .stderr
            .lines()
            .chain(res.stdout.lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| l.chars().take(200).collect())
            .unwrap_or_else(|| format!("psql ended with exit code {}", res.code()));
        Err(msg)
    }
}

/// Queues and waits on an Enterprise `before-upgrade` `BackupRun` while the running app is still alive.
#[allow(clippy::too_many_arguments)]
pub fn take_pre_upgrade_backup(
    install: &Install,
    runner: &dyn Runner,
    pause: &dyn Fn(Duration),
    target_migrations: Option<&[i64]>,
    force: bool,
    to_version: &str,
    command: &str,
    console: &mut Console<'_>,
) -> PreUpgradeOutcome {
    let timeout_minutes = timeout_minutes_of(&install.env);
    let timeout_ms = (timeout_minutes as i64) * 60 * 1000;

    let facts_raw = match run_compose_psql(install, runner, &read_facts_sql()) {
        Ok(out) => out,
        Err(err) => return PreUpgradeOutcome::Unreachable(err),
    };
    let facts = facts_of_psql_output(&facts_raw);
    let pending = pending_migration_count(target_migrations, facts.applied.as_deref());

    if pending == Some(0) && !force {
        return PreUpgradeOutcome::NotNeeded;
    }
    let Some(is_enabled) = facts.setting_enabled else {
        return PreUpgradeOutcome::NotSetUp;
    };
    if !is_enabled {
        return PreUpgradeOutcome::Off;
    }

    let facts_now_ms = facts
        .now_ms
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    if let Some(covering) = facts
        .runs
        .iter()
        .find(|run| is_covering_backup(run, facts.newest_migration.as_deref(), facts_now_ms))
    {
        return PreUpgradeOutcome::AlreadyTaken {
            id: covering.id.clone(),
            ms: facts_now_ms - covering.finished_at_ms.unwrap_or(facts_now_ms),
        };
    }

    let id = if let Some(under_way) = facts
        .runs
        .iter()
        .find(|run| is_run_under_way(run, facts_now_ms))
    {
        console.say(&format!(
            "    Waiting for backup {}, queued before an upgrade, to finish before anything is pulled.",
            under_way.id
        ));
        under_way.id.clone()
    } else {
        let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string());
        let queued = run_compose_psql(
            install,
            runner,
            &queue_run_sql(to_version, pending, &format!("{command} on {host}")),
        );
        let queued_id = match queued {
            Ok(out) => values_of_mark(&out, "queued").into_iter().next(),
            Err(err) => {
                return PreUpgradeOutcome::Failed {
                    id: None,
                    error: format!("The backup could not be queued: {err}."),
                };
            }
        };
        let Some(id) = queued_id.filter(|id| is_uuid(id)) else {
            return PreUpgradeOutcome::Failed {
                id: None,
                error: "The backup could not be queued: PostgreSQL returned no id.".to_string(),
            };
        };
        let migrations_phrase = match pending {
            Some(n) => format!("the {n} schema migration(s) of the new release"),
            None => "the new release's migrations".to_string(),
        };
        console.say(&format!(
            "    Backing up PostgreSQL before {migrations_phrase}, while OneUptime still runs: queued backup {id}, which the app's worker takes within a minute. This waits for it, at most {timeout_minutes} minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES)."
        ));
        id
    };

    let Some(poll_sql) = read_run_sql(&id) else {
        return PreUpgradeOutcome::Failed {
            id: Some(id),
            error: "The backup id was invalid.".to_string(),
        };
    };

    let mut elapsed_ms = 0i64;
    let mut last_said_ms = 0i64;
    let mut last_worker_sign_ms: Option<i64> = None;
    let mut failing_ms = 0i64;

    loop {
        let polled = run_compose_psql(install, runner, &poll_sql);
        let output = match polled {
            Ok(out) => {
                failing_ms = 0;
                out
            }
            Err(err) => {
                failing_ms += POLL_INTERVAL_MS as i64;
                if failing_ms >= READ_FAILURE_TOLERANCE_MS {
                    return PreUpgradeOutcome::Failed {
                        id: Some(id),
                        error: refusal_of(
                            PreUpgradeVerdict::Failed,
                            Some(&format!("its state could not be read: {err}")),
                            timeout_minutes,
                            command,
                        ),
                    };
                }
                pause(Duration::from_millis(POLL_INTERVAL_MS));
                elapsed_ms += POLL_INTERVAL_MS as i64;
                continue;
            }
        };

        let row = values_of_mark(&output, "run")
            .first()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|val| parse_run_row(&val));
        let Some(run) = row else {
            return PreUpgradeOutcome::Failed {
                id: Some(id),
                error: refusal_of(
                    PreUpgradeVerdict::Failed,
                    Some("it is no longer listed"),
                    timeout_minutes,
                    command,
                ),
            };
        };

        let now_ms = run
            .now_ms
            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
        if let Some(other) = run.other_activity_at_ms {
            last_worker_sign_ms = Some(last_worker_sign_ms.map_or(other, |prev| prev.max(other)));
        }

        let verdict =
            judge_pre_upgrade_run(&run, now_ms, elapsed_ms, timeout_ms, last_worker_sign_ms);
        match verdict {
            PreUpgradeVerdict::Wait => {
                if elapsed_ms - last_said_ms >= LOG_INTERVAL_MS {
                    last_said_ms = elapsed_ms;
                    let progress = progress_of(&run.steps);
                    if run.status == "queued" {
                        console.say(&format!(
                            "    Still waiting for the app's worker to take backup {id}, {} so far.",
                            format_duration_ms(now_ms - run.created_at_ms)
                        ));
                    } else {
                        let started = run.started_at_ms.unwrap_or(run.created_at_ms);
                        let suffix = if progress.is_empty() {
                            String::new()
                        } else {
                            format!(": {progress}")
                        };
                        console.say(&format!(
                            "    Still backing up{suffix}, {} so far.",
                            format_duration_ms(now_ms - started)
                        ));
                    }
                }
                pause(Duration::from_millis(POLL_INTERVAL_MS));
                elapsed_ms += POLL_INTERVAL_MS as i64;
            }
            PreUpgradeVerdict::Succeeded => {
                let finished = run.finished_at_ms.unwrap_or(now_ms);
                let started = run.started_at_ms.unwrap_or(run.created_at_ms);
                return PreUpgradeOutcome::Taken {
                    id,
                    ms: finished - started,
                };
            }
            PreUpgradeVerdict::NotLicensed => {
                return PreUpgradeOutcome::NotLicensed { id };
            }
            PreUpgradeVerdict::NoWorker => {
                if let Some(withdraw_sql) = withdraw_run_sql(&id) {
                    if let Ok(withdrawn) = run_compose_psql(install, runner, &withdraw_sql) {
                        if values_of_mark(&withdrawn, "withdrawn")
                            .first()
                            .map(String::as_str)
                            == Some("0")
                        {
                            // A worker claimed it meanwhile.
                            continue;
                        }
                    }
                }
                return PreUpgradeOutcome::NoWorker {
                    id,
                    ms: now_ms - run.created_at_ms,
                };
            }
            PreUpgradeVerdict::TimedOut => {
                if let Some(cancel_sql) = cancel_run_sql(&id) {
                    let _ = run_compose_psql(install, runner, &cancel_sql);
                }
                return PreUpgradeOutcome::Failed {
                    id: Some(id),
                    error: refusal_of(verdict, None, timeout_minutes, command),
                };
            }
            PreUpgradeVerdict::Failed
            | PreUpgradeVerdict::Cancelled
            | PreUpgradeVerdict::Stopped => {
                return PreUpgradeOutcome::Failed {
                    id: Some(id),
                    error: refusal_of(verdict, run.error.as_deref(), timeout_minutes, command),
                };
            }
        }
    }
}
