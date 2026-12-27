//! What an upgrade changed, in OneUptime Health's log (#12894; Node's
//! `Types/InstallationHealth/UpgradeReport.ts`).
//!
//! Once the first process of another release has started (a
//! `version-changed` change) and run for [`UPGRADE_REPORT_SETTLE_MINUTES`],
//! the Workers write an Upgrade entry in Instance Logs and email it to master
//! admins (`InstanceHealth:RecordFindings`, Node's `RecordUpgradeReports`).
//! It says:
//!
//! - the release it came from and the one it went to;
//! - how long it took: from the first thing it did to the database - the
//!   backup taken before its migrations (#12908), or the start of its
//!   migrations (`MigrationRun`, #12883), its first try within
//!   [`UPGRADE_REPORT_STARTED_WITHIN_HOURS`] - to the new release's first
//!   process starting. Not known when it did neither: a release with no
//!   migration to run, which only restarted;
//! - the schema migrations it applied (`migrations-ran` changes);
//! - OneUptime Health's findings before it and after it, and which came and
//!   which went: those the last check before it began saw, and those seen
//!   [`UPGRADE_REPORT_SETTLE_MINUTES`] after the new release started.
//!
//! A release going back (`npm run rollback`, a helm rollback) gets one too,
//! said as going back. Pure: [`crate::upgrade_reports`] reads what it needs.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::health_history::HistoryPeriod;
use crate::instance_changes::{is_known_app_version, VERSION_CHANGED};
use crate::status_health::InstallationHealthLevel;

/// How long the new release runs before its report is written: three of
/// OneUptime Health's checks (`UPGRADE_REPORT_SETTLE_MINUTES`).
pub const UPGRADE_REPORT_SETTLE_MINUTES: i64 = 15;

/// A version change older than this gets no report: one from before the
/// Workers wrote them (`UPGRADE_REPORT_LOOKBACK_DAYS`).
pub const UPGRADE_REPORT_LOOKBACK_DAYS: i64 = 7;

/// How long before the new release started the backup taken before it, or
/// its migrations, may have begun to count as its start
/// (`UPGRADE_REPORT_STARTED_WITHIN_HOURS`).
pub const UPGRADE_REPORT_STARTED_WITHIN_HOURS: i64 = 24;

/// The most findings each list of a report keeps; the counts say the rest
/// (`UPGRADE_REPORT_MAX_FINDINGS`).
pub const UPGRADE_REPORT_MAX_FINDINGS: usize = 50;

/// The most migration names a change keeps (`INSTANCE_CHANGE_MAX_NAMES`).
pub const INSTANCE_CHANGE_MAX_NAMES: usize = 50;

/// The kind of change a run of the migrations is (`InstanceChangeKind.MigrationsRan`).
pub const MIGRATIONS_RAN: &str = "migrations-ran";

/// Which way the release went (`UpgradeReportDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeReportDirection {
    /// To a newer release.
    Up,
    /// Back to an older one.
    Down,
}

/// What the upgrade did first, that its time is counted from (`UpgradeReportStartedBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeReportStartedBy {
    /// The backup taken before it.
    Backup,
    /// A run of its migrations.
    Migrations,
}

/// A finding of OneUptime Health, as a report names it (`UpgradeReportFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpgradeReportFinding {
    /// The finding's id, with what tells one of its kind from another.
    pub key: String,
    pub level: InstallationHealthLevel,
    /// English, and the key the Admin Dashboard translates it by.
    pub title: String,
}

/// The report, as the Upgrade entry keeps it in its metadata
/// (`UpgradeReport`). Times are ISO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeReport {
    /// The version change it reports: one report each.
    pub version_change_id: String,
    pub from_version: Option<String>,
    pub to_version: String,
    pub direction: UpgradeReportDirection,
    pub started_at: Option<String>,
    pub started_by: Option<UpgradeReportStartedBy>,
    /// When the new release's first process started.
    pub finished_at: String,
    pub duration_ms: Option<i64>,
    pub migrations: Vec<String>,
    pub migration_count: u64,
    /// When the findings after it were read.
    pub judged_at: String,
    pub findings_before: Vec<UpgradeReportFinding>,
    pub findings_after: Vec<UpgradeReportFinding>,
    /// Seen after it, and not before.
    pub findings_appeared: Vec<UpgradeReportFinding>,
    /// Seen before it, and not after.
    pub findings_cleared: Vec<UpgradeReportFinding>,
    pub findings_before_count: usize,
    pub findings_after_count: usize,
    pub findings_appeared_count: usize,
    pub findings_cleared_count: usize,
}

/// Where an upgrade began: the backup taken before it, or a run of its
/// migrations (`UpgradeReportStart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeReportStart {
    /// The release it was for.
    pub to_version: String,
    pub at: DateTime<Utc>,
    pub started_by: UpgradeReportStartedBy,
}

/// A change of the server's change log, as the report reads it: an
/// `InstanceChange` of `ou_admin::health_history::read_changes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedChange {
    pub id: String,
    pub kind: String,
    pub at: Option<DateTime<Utc>>,
    pub app_version: Option<String>,
    pub from_version: Option<String>,
    pub migrations: Vec<String>,
    pub migration_count: u64,
}

impl ReportedChange {
    /// The change `value` says (`read_changes`' answer), or none.
    pub fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            id: text("id")?,
            kind: text("kind")?,
            at: text("at").and_then(|at| {
                DateTime::parse_from_rfc3339(&at)
                    .ok()
                    .map(|at| at.with_timezone(&Utc))
            }),
            app_version: text("appVersion"),
            from_version: text("fromVersion"),
            migrations: value
                .get("migrations")
                .and_then(Value::as_array)
                .map(|names| instance_change_names(names.as_slice()))
                .unwrap_or_default(),
            migration_count: value
                .get("migrationCount")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
        })
    }
}

/// The names of migrations a change keeps: each once, trimmed, at most
/// [`INSTANCE_CHANGE_MAX_NAMES`] (`getInstanceChangeNames`).
pub fn instance_change_names(names: &[Value]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let trimmed = name.as_str().map(str::trim).unwrap_or_default();
        if trimmed.is_empty() || kept.iter().any(|kept| kept == trimmed) {
            continue;
        }
        kept.push(trimmed.to_string());
        if kept.len() >= INSTANCE_CHANGE_MAX_NAMES {
            break;
        }
    }
    kept
}

fn is_known(version: Option<&str>) -> bool {
    version.is_some_and(is_known_app_version)
}

/// Whether a version change has run long enough for its report, and is
/// young enough to get one (`isUpgradeReportDue`).
pub fn is_upgrade_report_due(change: &ReportedChange, now: DateTime<Utc>) -> bool {
    let Some(at) = change.at else {
        return false;
    };
    if change.kind != VERSION_CHANGED || !is_known(change.app_version.as_deref()) {
        return false;
    }
    let age = now - at;
    age >= Duration::minutes(UPGRADE_REPORT_SETTLE_MINUTES)
        && age <= Duration::days(UPGRADE_REPORT_LOOKBACK_DAYS)
}

/// The findings the record says were seen at `time`: by the last check at
/// or before it. Each once, by its key; worst first; only those that need
/// attention (`getFindingsSeenAt`).
pub fn findings_seen_at(
    periods: &[HistoryPeriod],
    time: DateTime<Utc>,
) -> Vec<UpgradeReportFinding> {
    let mut seen: Vec<UpgradeReportFinding> = Vec::new();
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for period in periods {
        if period.opened_at > time
            || period.cleared_at.is_some_and(|cleared| cleared <= time)
            || period.level == InstallationHealthLevel::Info
            || keys.contains(period.finding_key.as_str())
        {
            continue;
        }
        keys.insert(period.finding_key.as_str());
        // What it said when last seen (`period.finding || period.worstFinding`).
        let title = period
            .finding_text("title")
            .or_else(|| Some(period.kind.as_str()).filter(|kind| !kind.is_empty()))
            .unwrap_or(period.finding_key.as_str());
        seen.push(UpgradeReportFinding {
            key: period.finding_key.clone(),
            level: period.level,
            title: title.to_string(),
        });
    }
    seen.sort_by(|a, b| {
        if a.level != b.level {
            return if a.level == InstallationHealthLevel::Fix {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        // As `localeCompare` orders English titles: by letter, then by case.
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.key.cmp(&b.key))
    });
    seen
}

/// `findings` but those `others` has, by key.
fn without(
    findings: &[UpgradeReportFinding],
    others: &[UpgradeReportFinding],
) -> Vec<UpgradeReportFinding> {
    findings
        .iter()
        .filter(|finding| others.iter().all(|other| other.key != finding.key))
        .cloned()
        .collect()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The report of the version change `change` (`getUpgradeReport`), from
/// what the server keeps: `changes`, every change read around it (for the
/// migrations that ran and the next version change); `starts`, the backups
/// taken before upgrades and the runs of migrations; and `periods`,
/// OneUptime Health's record.
pub fn upgrade_report(
    change: &ReportedChange,
    changes: &[ReportedChange],
    starts: &[UpgradeReportStart],
    periods: &[HistoryPeriod],
    now: DateTime<Utc>,
) -> UpgradeReport {
    let to_version = change.app_version.clone().unwrap_or_default();
    let from_version = change
        .from_version
        .clone()
        .filter(|from| is_known_app_version(from));
    let finished_at = change.at.unwrap_or(now);

    // The version change before this one, and the one after it.
    let mut previous_at: Option<DateTime<Utc>> = None;
    let mut next_at: Option<DateTime<Utc>> = None;
    for other in changes {
        let Some(at) = other.at else {
            continue;
        };
        if other.kind != VERSION_CHANGED || other.id == change.id {
            continue;
        }
        if at < finished_at && previous_at.is_none_or(|previous| at > previous) {
            previous_at = Some(at);
        }
        if at > finished_at && next_at.is_none_or(|next| at < next) {
            next_at = Some(at);
        }
    }

    // Its first step: the earliest of its backup and its migrations, since
    // the release before started.
    let within = finished_at - Duration::hours(UPGRADE_REPORT_STARTED_WITHIN_HOURS);
    let earliest_start = previous_at.map_or(within, |previous| previous.max(within));
    let start = starts
        .iter()
        .filter(|candidate| {
            candidate.to_version == to_version
                && candidate.at >= earliest_start
                && candidate.at <= finished_at
        })
        .fold(
            None::<&UpgradeReportStart>,
            |first, candidate| match first {
                Some(first) if first.at <= candidate.at => Some(first),
                _ => Some(candidate),
            },
        );
    let started_at = start.map(|start| start.at);

    // The migrations it applied: by the release it went to, from its start
    // until its report.
    let judged_at = next_at.map_or(now, |next| next.min(now));
    let mut migrations: Vec<Value> = Vec::new();
    let mut migration_count: u64 = 0;
    for ran in changes {
        let Some(at) = ran.at else {
            continue;
        };
        if ran.kind != MIGRATIONS_RAN
            || ran.app_version.as_deref() != Some(to_version.as_str())
            || at < started_at.unwrap_or(earliest_start)
            || at > judged_at
        {
            continue;
        }
        migrations.extend(ran.migrations.iter().cloned().map(Value::String));
        migration_count += ran.migration_count.max(ran.migrations.len() as u64);
    }

    let before = findings_seen_at(periods, started_at.unwrap_or(finished_at));
    let after = findings_seen_at(periods, judged_at);
    let appeared = without(&after, &before);
    let cleared = without(&before, &after);
    let kept = |findings: &[UpgradeReportFinding]| {
        findings
            .iter()
            .take(UPGRADE_REPORT_MAX_FINDINGS)
            .cloned()
            .collect::<Vec<_>>()
    };
    let direction = match &from_version {
        Some(from) if crate::version_util::compare(&to_version, from) == Some(Ordering::Less) => {
            UpgradeReportDirection::Down
        }
        _ => UpgradeReportDirection::Up,
    };

    UpgradeReport {
        version_change_id: change.id.clone(),
        from_version,
        direction,
        started_at: started_at.map(iso),
        started_by: start.map(|start| start.started_by),
        finished_at: iso(finished_at),
        duration_ms: started_at.map(|started| (finished_at - started).num_milliseconds()),
        migrations: instance_change_names(&migrations),
        migration_count,
        judged_at: iso(judged_at),
        findings_before: kept(&before),
        findings_after: kept(&after),
        findings_appeared: kept(&appeared),
        findings_cleared: kept(&cleared),
        findings_before_count: before.len(),
        findings_after_count: after.len(),
        findings_appeared_count: appeared.len(),
        findings_cleared_count: cleared.len(),
        to_version,
    }
}

/// Whether something to fix came with the upgrade: its entry is then
/// Partial (`hasUpgradeReportNewFix`).
pub fn has_new_fix(report: &UpgradeReport) -> bool {
    report
        .findings_appeared
        .iter()
        .any(|finding| finding.level == InstallationHealthLevel::Fix)
}

/// "Valkey memory, PostgreSQL storage and 2 more" (`titlesOf`).
fn titles_of(findings: &[UpgradeReportFinding], count: usize) -> String {
    let named: Vec<&str> = findings
        .iter()
        .take(3)
        .map(|finding| finding.title.as_str())
        .collect();
    let more = count.saturating_sub(named.len());
    if more > 0 {
        return format!("{} and {more} more", named.join(", "));
    }
    match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => named.join(""),
    }
}

/// The email's subject, and the first sentence of the entry
/// (`getUpgradeReportSubject`).
pub fn upgrade_report_subject(report: &UpgradeReport) -> String {
    let to = &report.to_version;
    match (&report.from_version, report.direction) {
        (None, _) => format!("OneUptime started running {to}"),
        (Some(from), UpgradeReportDirection::Down) => {
            format!("OneUptime went back from {from} to {to}")
        }
        (Some(from), UpgradeReportDirection::Up) => {
            format!("OneUptime upgraded from {from} to {to}")
        }
    }
}

/// The entry's message, in English, as Instance Logs keep it and the email
/// says it: one sentence each for the versions, the time, the migrations
/// and the findings (`getUpgradeReportMessage`).
pub fn upgrade_report_message(
    report: &UpgradeReport,
    for_how_long: impl Fn(Duration) -> String,
) -> String {
    let mut sentences = vec![format!("{}.", upgrade_report_subject(report))];
    if let Some(duration_ms) = report.duration_ms {
        sentences.push(format!(
            "It took {}, from {} to {} starting.",
            for_how_long(Duration::milliseconds(duration_ms)),
            match report.started_by {
                Some(UpgradeReportStartedBy::Backup) => "the backup taken before it",
                _ => "the start of its migrations",
            },
            report.to_version
        ));
    }
    sentences.push(match report.migration_count {
        0 => "It applied no schema migration.".to_string(),
        1 => "It applied 1 schema migration.".to_string(),
        count => format!("It applied {count} schema migrations."),
    });
    if report.findings_appeared_count == 0 && report.findings_cleared_count == 0 {
        sentences.push(
            if report.findings_after_count == 0 {
                "Nothing needed attention in OneUptime Health before it or after it."
            } else {
                "OneUptime Health found what it found before it: no finding came or went."
            }
            .to_string(),
        );
    } else {
        if report.findings_appeared_count > 0 {
            sentences.push(format!(
                "New in OneUptime Health since the upgrade: {}.",
                titles_of(&report.findings_appeared, report.findings_appeared_count)
            ));
        }
        if report.findings_cleared_count > 0 {
            sentences.push(format!(
                "Cleared since the upgrade: {}.",
                titles_of(&report.findings_cleared, report.findings_cleared_count)
            ));
        }
    }
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The new release's first process started.
    fn changed_at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-04T12:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::UNIX_EPOCH)
    }

    fn minutes(count: i64) -> Duration {
        Duration::minutes(count)
    }

    fn hours(count: i64) -> Duration {
        Duration::hours(count)
    }

    fn now() -> DateTime<Utc> {
        changed_at() + minutes(20)
    }

    /// A version change from 18.3.0 to 18.4.0, as `change` sets it otherwise.
    fn change(set: impl FnOnce(&mut ReportedChange)) -> ReportedChange {
        let mut change = ReportedChange {
            id: "change-1".to_string(),
            kind: VERSION_CHANGED.to_string(),
            at: Some(changed_at()),
            app_version: Some("18.4.0".to_string()),
            from_version: Some("18.3.0".to_string()),
            migrations: Vec::new(),
            migration_count: 0,
        };
        set(&mut change);
        change
    }

    fn period(
        key: &str,
        title: &str,
        level: InstallationHealthLevel,
        opened_at: DateTime<Utc>,
        cleared_at: Option<DateTime<Utc>>,
    ) -> HistoryPeriod {
        let finding = json!({ "id": key, "level": level, "title": title });
        HistoryPeriod {
            finding_key: key.to_string(),
            kind: key.to_string(),
            level,
            last_level: level,
            opened_at,
            last_seen_at: opened_at,
            cleared_at,
            closed_at: cleared_at,
            check_count: 1,
            finding: finding.clone(),
            worst_finding: finding,
            fix_since: None,
        }
    }

    const WARN: InstallationHealthLevel = InstallationHealthLevel::Warn;
    const FIX: InstallationHealthLevel = InstallationHealthLevel::Fix;

    fn iso_of(at: DateTime<Utc>) -> Option<String> {
        Some(iso(at))
    }

    fn keys(findings: &[UpgradeReportFinding]) -> Vec<&str> {
        findings
            .iter()
            .map(|finding| finding.key.as_str())
            .collect()
    }

    fn how_long(length: Duration) -> String {
        let minutes = length.num_minutes();
        format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
    }

    #[test]
    fn it_is_written_once_the_new_release_has_settled_for_a_known_version_within_a_week() {
        assert!(!is_upgrade_report_due(
            &change(|_| {}),
            changed_at() + minutes(14)
        ));
        assert!(is_upgrade_report_due(
            &change(|_| {}),
            changed_at() + minutes(15)
        ));
        assert!(!is_upgrade_report_due(
            &change(|change| change.kind = MIGRATIONS_RAN.to_string()),
            now()
        ));
        assert!(!is_upgrade_report_due(
            &change(|change| change.app_version = Some("unknown".to_string())),
            now()
        ));
        assert!(!is_upgrade_report_due(
            &change(|_| {}),
            changed_at() + Duration::days(8)
        ));
    }

    #[test]
    fn a_report_names_its_releases_time_migrations_and_the_findings_that_came_and_went() {
        let starts = [
            UpgradeReportStart {
                to_version: "18.4.0".to_string(),
                at: changed_at() - minutes(20),
                started_by: UpgradeReportStartedBy::Backup,
            },
            UpgradeReportStart {
                to_version: "18.4.0".to_string(),
                at: changed_at() - minutes(8),
                started_by: UpgradeReportStartedBy::Migrations,
            },
            // Another release's, and one too long before.
            UpgradeReportStart {
                to_version: "18.5.0".to_string(),
                at: changed_at() - minutes(30),
                started_by: UpgradeReportStartedBy::Migrations,
            },
            UpgradeReportStart {
                to_version: "18.4.0".to_string(),
                at: changed_at() - hours(25),
                started_by: UpgradeReportStartedBy::Migrations,
            },
        ];
        let changes = [
            change(|_| {}),
            change(|change| {
                change.id = "migrations".to_string();
                change.kind = MIGRATIONS_RAN.to_string();
                change.at = Some(changed_at() - minutes(2));
                change.from_version = None;
                change.migrations = vec![
                    "AddUpgradeReports1809273000000".to_string(),
                    "AddColumn1809273010000".to_string(),
                ];
                change.migration_count = 2;
            }),
            // The release before's own, which this upgrade did not apply.
            change(|change| {
                change.id = "older-migrations".to_string();
                change.kind = MIGRATIONS_RAN.to_string();
                change.at = Some(changed_at() - hours(3));
                change.app_version = Some("18.3.0".to_string());
                change.from_version = None;
                change.migrations = vec!["Older1700000000000".to_string()];
                change.migration_count = 1;
            }),
        ];
        let periods = [
            // Before and after: unchanged.
            period(
                "setup-email",
                "Email is not set up",
                WARN,
                changed_at() - hours(5),
                None,
            ),
            // Before only: cleared by the upgrade.
            period(
                "valkey-memory-queue",
                "Valkey is short of memory",
                FIX,
                changed_at() - hours(2),
                Some(changed_at() + minutes(5)),
            ),
            // During the upgrade only: neither.
            period(
                "migrations-running",
                "An upgrade is being applied",
                WARN,
                changed_at() - minutes(10),
                Some(changed_at() + minutes(1)),
            ),
            // After only: came with it.
            period(
                "global-probe-behind-1",
                "A global probe is behind",
                FIX,
                changed_at() + minutes(6),
                None,
            ),
        ];
        let report = upgrade_report(&change(|_| {}), &changes, &starts, &periods, now());

        assert_eq!(report.from_version.as_deref(), Some("18.3.0"));
        assert_eq!(report.to_version, "18.4.0");
        assert_eq!(report.direction, UpgradeReportDirection::Up);
        assert_eq!(report.started_by, Some(UpgradeReportStartedBy::Backup));
        assert_eq!(report.started_at, iso_of(changed_at() - minutes(20)));
        assert_eq!(report.finished_at, iso(changed_at()));
        assert_eq!(report.duration_ms, Some(20 * 60 * 1000));
        assert_eq!(report.version_change_id, "change-1");

        assert_eq!(
            report.migrations,
            vec!["AddUpgradeReports1809273000000", "AddColumn1809273010000"]
        );
        assert_eq!(report.migration_count, 2);

        assert_eq!(
            keys(&report.findings_before),
            vec!["valkey-memory-queue", "setup-email"]
        );
        assert_eq!(
            keys(&report.findings_after),
            vec!["global-probe-behind-1", "setup-email"]
        );
        assert_eq!(
            report.findings_appeared,
            vec![UpgradeReportFinding {
                key: "global-probe-behind-1".to_string(),
                level: FIX,
                title: "A global probe is behind".to_string(),
            }]
        );
        assert_eq!(keys(&report.findings_cleared), vec!["valkey-memory-queue"]);
        assert_eq!(report.findings_appeared_count, 1);
        assert_eq!(report.findings_cleared_count, 1);
        assert!(has_new_fix(&report));

        assert_eq!(
            upgrade_report_subject(&report),
            "OneUptime upgraded from 18.3.0 to 18.4.0"
        );
        assert_eq!(
            upgrade_report_message(&report, how_long),
            "OneUptime upgraded from 18.3.0 to 18.4.0. It took 20 minutes, from the backup taken before it to 18.4.0 starting. It applied 2 schema migrations. New in OneUptime Health since the upgrade: A global probe is behind. Cleared since the upgrade: Valkey is short of memory."
        );
        // As the Upgrade entry's metadata keeps it.
        let kept = serde_json::to_value(&report).unwrap_or_default();
        assert_eq!(kept["direction"], "up");
        assert_eq!(kept["startedBy"], "backup");
        assert_eq!(kept["durationMs"], 20 * 60 * 1000);
        assert_eq!(kept["findingsAppeared"][0]["level"], "fix");
        assert_eq!(kept["findingsClearedCount"], 1);
    }

    #[test]
    fn an_upgrade_counts_from_its_migrations_or_says_nothing_of_a_time_it_cannot_know() {
        let from_migrations = upgrade_report(
            &change(|_| {}),
            &[change(|_| {})],
            &[UpgradeReportStart {
                to_version: "18.4.0".to_string(),
                at: changed_at() - minutes(3),
                started_by: UpgradeReportStartedBy::Migrations,
            }],
            &[],
            now(),
        );
        assert_eq!(
            from_migrations.started_by,
            Some(UpgradeReportStartedBy::Migrations)
        );
        assert_eq!(from_migrations.duration_ms, Some(3 * 60 * 1000));
        assert!(upgrade_report_message(&from_migrations, how_long)
            .contains("It took 3 minutes, from the start of its migrations to 18.4.0 starting."));

        let unknown = upgrade_report(&change(|_| {}), &[change(|_| {})], &[], &[], now());
        assert_eq!(unknown.started_at, None);
        assert_eq!(unknown.duration_ms, None);
        assert_eq!(unknown.migration_count, 0);
        assert!(!has_new_fix(&unknown));
        assert_eq!(
            upgrade_report_message(&unknown, how_long),
            "OneUptime upgraded from 18.3.0 to 18.4.0. It applied no schema migration. Nothing needed attention in OneUptime Health before it or after it."
        );

        // No start from before the release it upgraded from began.
        let before = upgrade_report(
            &change(|_| {}),
            &[
                change(|_| {}),
                change(|change| {
                    change.id = "before".to_string();
                    change.at = Some(changed_at() - hours(2));
                }),
            ],
            &[UpgradeReportStart {
                to_version: "18.4.0".to_string(),
                at: changed_at() - hours(3),
                started_by: UpgradeReportStartedBy::Migrations,
            }],
            &[],
            now(),
        );
        assert_eq!(before.duration_ms, None);

        // A server that started on this release says so.
        let first = upgrade_report(
            &change(|change| change.from_version = None),
            &[],
            &[],
            &[],
            now(),
        );
        assert_eq!(
            upgrade_report_subject(&first),
            "OneUptime started running 18.4.0"
        );
    }

    #[test]
    fn going_back_is_said_so_and_the_findings_after_it_are_judged_before_the_next_change() {
        let back = upgrade_report(
            &change(|change| {
                change.app_version = Some("18.3.0".to_string());
                change.from_version = Some("18.4.0".to_string());
            }),
            &[],
            &[],
            &[],
            now(),
        );
        assert_eq!(back.direction, UpgradeReportDirection::Down);
        assert_eq!(
            upgrade_report_subject(&back),
            "OneUptime went back from 18.4.0 to 18.3.0"
        );

        let next = changed_at() + minutes(10);
        let judged = upgrade_report(
            &change(|_| {}),
            &[
                change(|_| {}),
                change(|change| {
                    change.id = "next".to_string();
                    change.at = Some(next);
                    change.app_version = Some("18.3.0".to_string());
                    change.from_version = Some("18.4.0".to_string());
                }),
            ],
            &[],
            &[period(
                "after-the-next",
                "Something after the next change",
                WARN,
                next + minutes(1),
                None,
            )],
            changed_at() + hours(2),
        );
        assert_eq!(judged.judged_at, iso(next));
        assert_eq!(judged.findings_after_count, 0);
    }

    #[test]
    fn the_findings_seen_at_a_time_are_each_once_worst_first_and_only_those_to_act_on() {
        let time = changed_at();
        let seen = findings_seen_at(
            &[
                period("b", "B", WARN, time - hours(1), None),
                period("a", "A", FIX, time, None),
                period("gone", "Gone", WARN, time - hours(1), Some(time)),
                period(
                    "later",
                    "Later",
                    WARN,
                    time + Duration::milliseconds(1),
                    None,
                ),
                period("b", "B again", WARN, time - hours(2), None),
                period(
                    "note",
                    "Note",
                    InstallationHealthLevel::Info,
                    time - hours(1),
                    None,
                ),
            ],
            time,
        );
        assert_eq!(keys(&seen), vec!["a", "b"]);
        assert_eq!(seen[1].title, "B");
    }

    #[test]
    fn many_findings_are_named_three_and_counted() {
        let finding = |key: &str| UpgradeReportFinding {
            key: key.to_string(),
            level: FIX,
            title: key.to_uppercase(),
        };
        assert_eq!(titles_of(&[finding("a")], 1), "A");
        assert_eq!(titles_of(&[finding("a"), finding("b")], 2), "A and B");
        assert_eq!(
            titles_of(&[finding("a"), finding("b"), finding("c")], 3),
            "A, B and C"
        );
        assert_eq!(
            titles_of(&[finding("a"), finding("b"), finding("c"), finding("d")], 5),
            "A, B, C and 2 more"
        );
        assert_eq!(
            instance_change_names(&[json!(" A "), json!("A"), json!(""), json!(3), json!("B")]),
            vec!["A", "B"]
        );
    }
}
