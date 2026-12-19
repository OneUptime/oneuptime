//! An upgrade to a newer release that has not finished, as OneUptime Health
//! says it (#14998, the Node release's `upgradeFindings` and
//! `UpgradeHealthUtil`, #12883).
//!
//! On Kubernetes the migrate Job applies a new release's migrations while
//! the old release's pods serve, so while an upgrade is under way, or stuck,
//! this older release answers OneUptime Health. The Migrations page's answer
//! (`crate::migration_status`) holds the upgrade, read from the latest runs
//! of the migrations (`MigrationRun`), else from the failures a newer
//! release's migrations recorded. Here it is said:
//!
//! - `upgrade-in-progress`, worth a look: its migrations are being applied,
//!   with the migration it is on, its place and how long it has run;
//! - `upgrade-stuck`, to fix: a migration of it failed, with its error, or
//!   what applied its migrations went silent, with for how long. One the
//!   migrate Job refused for skipping a major version (#13116) takes the
//!   major versions in turn.
//!
//! The fix is the install's own: on Kubernetes the chart's migrate Job, or
//! the app's pods where the chart runs none (`migrate.enabled: false`).
//! While an upgrade reaches the latest release, the version check says no
//! newer release is out: the upgrade's own finding says what to do.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use serde_json::Value;

use crate::health_catalogue::{catalogue, finding, HealthFinding, HealthPlural};
use crate::health_findings::MigrationFixOn;
use crate::migration_status::UPGRADE_NO_ERROR_RECORDED;
use crate::status_health::InstallationHealthLevel;
use crate::version_util;

/// An upgrade whose migrations are being applied (`UpgradeInProgress`).
pub const UPGRADE_IN_PROGRESS: &str = "upgrade-in-progress";
/// An upgrade that stopped (`UpgradeStuck`).
pub const UPGRADE_STUCK: &str = "upgrade-stuck";

/// What a command names where the server could not say (`MIGRATE_JOB_UNKNOWN_VALUES`).
const UNKNOWN_RELEASE: &str = "<release>";
const UNKNOWN_NAMESPACE: &str = "<namespace>";
const UNKNOWN_CHART_VERSION: &str = "<chart version>";

/// What a time no one recorded reads as (`formatTime(null)`).
const UNKNOWN_DATE: &str = "an unknown date";

/// The most major versions a refused upgrade's fix lists one by one
/// (`MAX_MAJOR_VERSION_STEPS`).
const MAX_MAJOR_VERSION_STEPS: u64 = 10;

const MINUTE_MS: u64 = 60 * 1000;
const MINUTES_PER_HOUR: u64 = 60;
const MINUTES_PER_DAY: u64 = 24 * MINUTES_PER_HOUR;

/// How an upgrade goes (`InstallationHealthUpgradeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeState {
    /// A migration of it failed: the upgrade stopped there.
    Failed,
    /// Its migrations are being applied.
    Running,
    /// What applied its migrations stopped saying it goes on.
    Stopped,
}

impl UpgradeState {
    fn of(state: &str) -> Option<Self> {
        match state {
            "failed" => Some(Self::Failed),
            "running" => Some(Self::Running),
            "stopped" => Some(Self::Stopped),
            _ => None,
        }
    }
}

/// An upgrade to a newer release than this server runs, that has not
/// finished (`InstallationHealthUpgrade`), as the Migrations page's answer
/// holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgrade {
    /// The release it upgrades to.
    pub target_version: String,
    /// How it goes.
    pub state: UpgradeState,
    /// The migration it is on, or stopped at; empty between two.
    pub migration_name: String,
    /// Why that migration failed, or that no error was recorded.
    pub reason: String,
    /// When it failed, when that is known.
    pub failed_at: Option<DateTime<Utc>>,
    /// The migration's place among those its step applies, from 1.
    pub migration_index: Option<u64>,
    /// How many its step applies.
    pub migration_total: Option<u64>,
    /// How long the migration, or the run between two, has run, in milliseconds.
    pub running_for_ms: Option<u64>,
    /// How long since the run last said it goes on, in milliseconds.
    pub silent_for_ms: Option<u64>,
    /// The migrate Job refused it before it migrated anything, as it skips a
    /// major version (#13116).
    pub is_major_version_skip: bool,
}

/// A count an answer holds: a whole number, from 0 (`countOf`).
fn count_of(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|count| count.is_finite() && *count >= 0.0 && count.fract() == 0.0)
            .map(|count| count as u64)
    })
}

/// How long, in milliseconds: a number from 0 (`durationOf`).
fn duration_of(value: Option<&Value>) -> Option<u64> {
    value?
        .as_f64()
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
        .map(|ms| ms.floor() as u64)
}

/// A time an answer holds (`isTime`).
fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

impl Upgrade {
    /// The upgrade as the Migrations page's answer has it, read strictly:
    /// anything else is none (`UpgradeHealthUtil.read`).
    pub fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let target_version = object.get("targetVersion")?.as_str()?;
        if !version_util::is_valid(target_version) {
            return None;
        }
        let state = UpgradeState::of(object.get("state")?.as_str()?)?;
        // An upgrade between two migrations names none.
        let migration_name = object.get("migrationName")?.as_str()?;
        let reason = object
            .get("reason")
            .and_then(Value::as_str)
            .map(ou_config::js::trim)
            .filter(|reason| !reason.is_empty())
            .unwrap_or(UPGRADE_NO_ERROR_RECORDED);
        Some(Self {
            target_version: target_version.to_string(),
            state,
            migration_name: ou_config::js::trim(migration_name).to_string(),
            reason: reason.to_string(),
            failed_at: time_of(object.get("failedAt")),
            migration_index: count_of(object.get("migrationIndex")),
            migration_total: count_of(object.get("migrationTotal")),
            running_for_ms: duration_of(object.get("runningForMs")),
            silent_for_ms: duration_of(object.get("silentForMs")),
            // Only an upgrade that failed was refused.
            is_major_version_skip: state == UpgradeState::Failed
                && object.get("isMajorVersionSkip") == Some(&Value::Bool(true)),
        })
    }

    /// Whether the upgrade brings this server to `version` or past it: then
    /// "a newer release is out" says nothing it does not, and its fix would
    /// send the admin to start over what has stopped (`reaches`).
    pub fn reaches(&self, version: &str) -> bool {
        matches!(
            version_util::compare(&self.target_version, version),
            Some(std::cmp::Ordering::Equal | std::cmp::Ordering::Greater)
        )
    }
}

/// How long, in the unit the dashboards say it in: whole minutes under an
/// hour, then whole hours, then from two days whole days
/// (`ProbeBehindUtil.getBehindByAmount`, `INSTALLATION_HEALTH_BEHIND_BY`).
pub fn behind_by_amount(ms: u64) -> HealthPlural {
    let minutes = ms / MINUTE_MS;
    let catalogue = catalogue();
    if minutes < MINUTES_PER_HOUR {
        catalogue.plural("minutes", minutes.max(1))
    } else if minutes < 2 * MINUTES_PER_DAY {
        catalogue.plural("hours", minutes / MINUTES_PER_HOUR)
    } else {
        catalogue.plural("days", minutes / MINUTES_PER_DAY)
    }
}

/// The major versions from this release's to the one an upgrade goes to, in
/// turn: "18 → 19 → 20"; only the ends past [`MAX_MAJOR_VERSION_STEPS`]
/// (`majorVersionStepsOf`).
fn major_version_steps(current: &str, target: &str) -> String {
    let from = version_util::parse(current).map(|version| version.major);
    let Some(to) = version_util::parse(target).map(|version| version.major) else {
        return target.to_string();
    };
    match from {
        Some(from) if from < to => {
            if to - from > MAX_MAJOR_VERSION_STEPS {
                format!("{from} → … → {to}")
            } else {
                (from..=to)
                    .map(|major| major.to_string())
                    .collect::<Vec<_>>()
                    .join(" → ")
            }
        }
        _ => to.to_string(),
    }
}

/// What OneUptime Health says of an upgrade (`UpgradeHealthSentence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeSentence {
    /// Stopped, so something to fix; else being applied, worth a look.
    pub is_stuck: bool,
    /// The words, or `None` for the catalogue's own.
    pub words: Option<String>,
    /// The fix, or `None` for the catalogue's own.
    pub fix: Option<String>,
    /// The placeholders' values.
    pub values: BTreeMap<String, String>,
    /// How long, in milliseconds, by placeholder: `elapsed`, `silence`.
    pub durations: BTreeMap<String, u64>,
    /// When, by placeholder: `time`.
    pub times: BTreeMap<String, DateTime<Utc>>,
}

/// The words `key` of the catalogue, as an owned sentence.
fn word(key: &str) -> Option<String> {
    Some(catalogue().word(key).to_string())
}

/// What OneUptime Health says of `upgrade`, on a server running `current`
/// installed as `install_kind`, whose migration fixes name `fix_on`
/// (`UpgradeHealthUtil.describe`): being applied, with the migration it is
/// on, its place and how long it has run; stopped, with how long it has
/// been silent; failed, with its error. On Kubernetes the fix names the
/// chart's migrate Job, or the app's pods where the chart runs none.
pub fn describe(
    upgrade: &Upgrade,
    current: &str,
    install_kind: InstallKind,
    fix_on: &MigrationFixOn,
) -> UpgradeSentence {
    let name = upgrade.migration_name.trim();
    let mut values = BTreeMap::from([
        ("target".to_string(), upgrade.target_version.clone()),
        ("current".to_string(), current.to_string()),
    ]);
    if !name.is_empty() {
        values.insert("name".to_string(), name.to_string());
    }
    let is_kubernetes = install_kind == InstallKind::Kubernetes;
    let is_docker_compose = install_kind == InstallKind::DockerCompose;
    // The standalone quickstart's own words (#13059), never npm run update.
    let is_quickstart = install_kind == InstallKind::DockerComposeQuickstart;
    // On Kubernetes, the fix names the migrate Job only while the chart runs one.
    let is_without_migrate_job = fix_on.install_kind != Some(InstallKind::Kubernetes);
    let job_value = |key: &str, unknown: &str| {
        fix_on
            .values
            .iter()
            .find(|(name, _)| name == key)
            .map_or_else(|| unknown.to_string(), |(_, value)| value.clone())
    };
    let release = job_value("release", UNKNOWN_RELEASE);
    let namespace = job_value("namespace", UNKNOWN_NAMESPACE);
    // The chart of the release it upgrades to, whose migrate Job runs again.
    let fix_values: Vec<(String, String)> = if is_kubernetes {
        vec![
            ("release".to_string(), release.clone()),
            ("namespace".to_string(), namespace.clone()),
            (
                "chartVersion".to_string(),
                if upgrade.target_version.is_empty() {
                    UNKNOWN_CHART_VERSION.to_string()
                } else {
                    upgrade.target_version.clone()
                },
            ),
        ]
    } else {
        Vec::new()
    };

    match upgrade.state {
        UpgradeState::Running => {
            let is_placed = match (upgrade.migration_index, upgrade.migration_total) {
                (Some(index), Some(total)) => !name.is_empty() && index >= 1 && index <= total,
                _ => false,
            };
            if is_placed {
                values.insert(
                    "index".to_string(),
                    upgrade.migration_index.unwrap_or_default().to_string(),
                );
                values.insert(
                    "total".to_string(),
                    upgrade.migration_total.unwrap_or_default().to_string(),
                );
            }
            UpgradeSentence {
                is_stuck: false,
                words: if is_placed {
                    None
                } else if name.is_empty() {
                    word("upgradeInProgress.betweenMigrations")
                } else {
                    word("upgradeInProgress.migration")
                },
                fix: None,
                values,
                durations: BTreeMap::from([(
                    "elapsed".to_string(),
                    upgrade.running_for_ms.unwrap_or(0),
                )]),
                times: BTreeMap::new(),
            }
        }
        UpgradeState::Stopped => {
            let fix = if is_kubernetes {
                if is_without_migrate_job {
                    "upgradeStoppedFix.kubernetesWithoutMigrateJob"
                } else {
                    "upgradeStoppedFix.kubernetes"
                }
            } else if is_docker_compose {
                "upgradeStoppedFix.dockerCompose"
            } else if is_quickstart {
                "upgradeStoppedFix.quickstart"
            } else {
                "upgradeStoppedFix.anyInstall"
            };
            values.extend(fix_values);
            UpgradeSentence {
                is_stuck: true,
                words: if name.is_empty() {
                    word("upgradeStuck.stoppedBetweenMigrations")
                } else {
                    word("upgradeStuck.stopped")
                },
                fix: word(fix),
                values,
                durations: BTreeMap::from([(
                    "silence".to_string(),
                    upgrade.silent_for_ms.unwrap_or(0),
                )]),
                times: BTreeMap::new(),
            }
        }
        // Refused for skipping a major version: nothing was migrated, and the
        // same upgrade is refused again. The quickstart has no migrate Job.
        UpgradeState::Failed if upgrade.is_major_version_skip && !is_quickstart => {
            values.insert("release".to_string(), release);
            values.insert("namespace".to_string(), namespace);
            values.insert(
                "steps".to_string(),
                major_version_steps(current, &upgrade.target_version),
            );
            UpgradeSentence {
                is_stuck: true,
                words: word("upgradeRefused.words"),
                fix: word("upgradeRefused.fix"),
                values,
                durations: BTreeMap::new(),
                times: upgrade
                    .failed_at
                    .map(|at| BTreeMap::from([("time".to_string(), at)]))
                    .unwrap_or_default(),
            }
        }
        UpgradeState::Failed => {
            let fix = if is_kubernetes {
                if is_without_migrate_job {
                    word("upgradeStuckFix.kubernetesWithoutMigrateJob")
                } else {
                    word("upgradeStuckFix.kubernetes")
                }
            } else if is_docker_compose {
                word("upgradeStuckFix.dockerCompose")
            } else if is_quickstart {
                word("upgradeStuckFix.quickstart")
            } else {
                None
            };
            values.extend(fix_values);
            values.insert("reason".to_string(), upgrade.reason.clone());
            UpgradeSentence {
                is_stuck: true,
                words: if name.is_empty() {
                    word("upgradeStuck.failedBetweenMigrations")
                } else {
                    None
                },
                fix,
                values,
                durations: BTreeMap::new(),
                times: upgrade
                    .failed_at
                    .map(|at| BTreeMap::from([("time".to_string(), at)]))
                    .unwrap_or_default(),
            }
        }
    }
}

/// The finding of an upgrade that has not finished (`upgradeFindings`):
/// one that stopped is something to fix, since this release serves until
/// its migrations run; one being applied is worth a look.
pub fn upgrade_finding(
    upgrade: &Upgrade,
    current: &str,
    install_kind: InstallKind,
    fix_on: &MigrationFixOn,
) -> HealthFinding {
    let sentence = describe(upgrade, current, install_kind, fix_on);
    let (id, level) = if sentence.is_stuck {
        (UPGRADE_STUCK, InstallationHealthLevel::Fix)
    } else {
        (UPGRADE_IN_PROGRESS, InstallationHealthLevel::Warn)
    };
    let catalogue = catalogue();
    let words = sentence.words.clone().unwrap_or_else(|| {
        catalogue
            .finding(id)
            .map(|entry| entry.words.clone())
            .unwrap_or_default()
    });
    let mut built = finding(id, level, install_kind).words(&words);
    if let Some(fix) = &sentence.fix {
        built = built.fix(fix);
    }
    for (key, value) in &sentence.values {
        built = built.value(key, value.clone());
    }
    // A failure whose time is not known says so, in words.
    if words.contains("{{time}}") && !sentence.times.contains_key("time") {
        built = built.value("time", UNKNOWN_DATE);
    }
    // How long, in the reader's plural: "has run for 9 minutes".
    for (key, ms) in &sentence.durations {
        built = built.plural(key, behind_by_amount(*ms));
    }
    for (key, at) in &sentence.times {
        built = built.time(key, *at);
    }
    built.admin_path(catalogue.admin_path("migrations")).build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn kubernetes_with_job() -> MigrationFixOn {
        crate::health_findings::migration_fix_on(
            InstallKind::Kubernetes,
            Some(&crate::health_findings::MigrateJob {
                release: Some("oneuptime".to_string()),
                namespace: Some("monitoring".to_string()),
            }),
            "18.4.0",
        )
    }

    fn found(upgrade: Value, install_kind: InstallKind, fix_on: &MigrationFixOn) -> HealthFinding {
        let upgrade = Upgrade::read(&upgrade).unwrap_or_else(|| Upgrade {
            target_version: String::new(),
            state: UpgradeState::Failed,
            migration_name: String::new(),
            reason: String::new(),
            failed_at: None,
            migration_index: None,
            migration_total: None,
            running_for_ms: None,
            silent_for_ms: None,
            is_major_version_skip: false,
        });
        upgrade_finding(&upgrade, "18.4.0", install_kind, fix_on)
    }

    #[test]
    fn an_upgrade_is_read_strictly() {
        assert_eq!(Upgrade::read(&json!(null)), None);
        assert_eq!(
            Upgrade::read(
                &json!({"targetVersion": "not a version", "state": "failed", "migrationName": "X"})
            ),
            None
        );
        assert_eq!(
            Upgrade::read(
                &json!({"targetVersion": "18.5.0", "state": "done", "migrationName": "X"})
            ),
            None
        );
        assert_eq!(
            Upgrade::read(&json!({"targetVersion": "18.5.0", "state": "failed"})),
            None
        );
        let read = Upgrade::read(&json!({
            "targetVersion": "18.5.0",
            "state": "running",
            "migrationName": " AddIndex ",
            "reason": "  ",
            "failedAt": null,
            "migrationIndex": 3,
            "migrationTotal": 7.0,
            "runningForMs": 61000.5,
            "silentForMs": -1,
            "isMajorVersionSkip": true
        }));
        assert_eq!(
            read,
            Some(Upgrade {
                target_version: "18.5.0".to_string(),
                state: UpgradeState::Running,
                migration_name: "AddIndex".to_string(),
                reason: UPGRADE_NO_ERROR_RECORDED.to_string(),
                failed_at: None,
                migration_index: Some(3),
                migration_total: Some(7),
                running_for_ms: Some(61000),
                silent_for_ms: None,
                // Only an upgrade that failed was refused.
                is_major_version_skip: false,
            })
        );
    }

    #[test]
    fn an_upgrade_reaches_its_target_and_the_releases_before_it() -> Result<(), String> {
        let upgrade = Upgrade::read(
            &json!({"targetVersion": "18.5.0", "state": "failed", "migrationName": "X"}),
        )
        .ok_or("the upgrade reads")?;
        assert!(upgrade.reaches("18.5.0"));
        assert!(upgrade.reaches("18.4.9"));
        assert!(!upgrade.reaches("18.6.0"));
        Ok(())
    }

    #[test]
    fn a_length_of_time_is_said_in_minutes_hours_then_days() {
        assert_eq!(behind_by_amount(0).english(), "1 minute");
        assert_eq!(
            behind_by_amount(9 * 60 * 1000 + 59_000).english(),
            "9 minutes"
        );
        assert_eq!(behind_by_amount(60 * 60 * 1000).english(), "1 hour");
        assert_eq!(behind_by_amount(47 * 60 * 60 * 1000).english(), "47 hours");
        assert_eq!(behind_by_amount(49 * 60 * 60 * 1000).english(), "2 days");
    }

    #[test]
    fn an_upgrade_being_applied_names_its_migration_its_place_and_how_long() {
        let fix_on = kubernetes_with_job();
        let placed = found(
            json!({
                "targetVersion": "18.5.0", "state": "running", "migrationName": "AddIndex",
                "migrationIndex": 3, "migrationTotal": 7, "runningForMs": 540_000
            }),
            InstallKind::Kubernetes,
            &fix_on,
        );
        assert_eq!(placed.id, UPGRADE_IN_PROGRESS);
        assert_eq!(placed.level, InstallationHealthLevel::Warn);
        assert_eq!(
            placed.sentence,
            "Upgrading to 18.5.0: migration 3 of 7 (AddIndex) has run for 9 minutes. OneUptime keeps serving on 18.4.0 until it finishes."
        );
        assert_eq!(
            placed.fix_sentence.as_deref(),
            Some("Nothing to do while it runs: OneUptime moves to 18.5.0 once its migrations are applied. Follow it under Database migrations on the Migrations page.")
        );
        assert_eq!(
            placed.admin_path.as_deref(),
            Some("/admin/health/migrations")
        );

        let unplaced = found(
            json!({"targetVersion": "18.5.0", "state": "running", "migrationName": "AddIndex", "migrationIndex": 9, "migrationTotal": 7}),
            InstallKind::Kubernetes,
            &fix_on,
        );
        assert_eq!(
            unplaced.sentence,
            "Upgrading to 18.5.0: migration AddIndex has run for 1 minute. OneUptime keeps serving on 18.4.0 until it finishes."
        );
        let between = found(
            json!({"targetVersion": "18.5.0", "state": "running", "migrationName": "", "runningForMs": 7_200_000}),
            InstallKind::DockerCompose,
            &MigrationFixOn::default(),
        );
        assert_eq!(
            between.sentence,
            "Upgrading to 18.5.0: its migrations have run for 2 hours. OneUptime keeps serving on 18.4.0 until they finish."
        );
    }

    #[test]
    fn a_failed_upgrade_is_to_fix_with_its_error_and_the_installs_own_fix() -> Result<(), String> {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
            .single()
            .ok_or("a time")?;
        let failed = json!({
            "targetVersion": "18.5.0", "state": "failed", "migrationName": "AddIndex",
            "reason": "relation exists", "failedAt": "2026-12-01T10:00:00.000Z"
        });
        let on_kubernetes = found(
            failed.clone(),
            InstallKind::Kubernetes,
            &kubernetes_with_job(),
        );
        assert_eq!(on_kubernetes.id, UPGRADE_STUCK);
        assert_eq!(on_kubernetes.level, InstallationHealthLevel::Fix);
        assert_eq!(
            on_kubernetes.sentence,
            format!(
                "The upgrade to 18.5.0 stopped: its database migration AddIndex failed on {}, so OneUptime still runs 18.4.0. The error: relation exists",
                crate::health_catalogue::format_time(at)
            )
        );
        assert_eq!(
            on_kubernetes.fix_sentence.as_deref(),
            Some("Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n monitoring -l app=oneuptime-migrate, then helm upgrade oneuptime oneuptime/oneuptime -n monitoring --version 18.5.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n monitoring -l app=oneuptime-migrate --prefix --tail=-1.")
        );
        assert!(on_kubernetes.times.is_some());

        // migrate.enabled: false: the app's pods run it again.
        let without_job =
            crate::health_findings::migration_fix_on(InstallKind::Kubernetes, None, "18.4.0");
        let restart = found(failed.clone(), InstallKind::Kubernetes, &without_job);
        assert!(restart
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix
                .contains("kubectl rollout restart deployment -n <namespace> <release>-app")));

        let compose = found(
            failed.clone(),
            InstallKind::DockerCompose,
            &MigrationFixOn::default(),
        );
        assert_eq!(
            compose.fix_sentence.as_deref(),
            Some("Fix what the error names, then run npm run update again: OneUptime runs the migration again when it starts.")
        );
        // An install that does not say: the catalogue's, for both.
        let unknown = found(failed, InstallKind::Unknown, &MigrationFixOn::default());
        assert_eq!(
            unknown.fix_sentence.as_deref(),
            Some("Fix what the error names, then run the upgrade again: on Kubernetes, delete the failed migrate Job and run helm upgrade; on Docker Compose, run npm run update.")
        );

        // Between two migrations, with no time recorded.
        let between = found(
            json!({"targetVersion": "18.5.0", "state": "failed", "migrationName": "", "reason": "lost"}),
            InstallKind::DockerCompose,
            &MigrationFixOn::default(),
        );
        assert_eq!(
            between.sentence,
            "The upgrade to 18.5.0 stopped on an unknown date, so OneUptime still runs 18.4.0. The error: lost"
        );
        Ok(())
    }

    #[test]
    fn an_upgrade_that_went_silent_says_for_how_long() {
        let stopped = found(
            json!({"targetVersion": "18.5.0", "state": "stopped", "migrationName": "AddIndex", "silentForMs": 3 * 60 * 60 * 1000}),
            InstallKind::DockerCompose,
            &MigrationFixOn::default(),
        );
        assert_eq!(stopped.level, InstallationHealthLevel::Fix);
        assert_eq!(
            stopped.sentence,
            "The upgrade to 18.5.0 stopped reporting 3 hours ago, in its database migration AddIndex, so OneUptime still runs 18.4.0. What applied it stopped without saying why: it was killed, or lost the database."
        );
        assert_eq!(
            stopped.fix_sentence.as_deref(),
            Some("See why OneUptime stopped in docker compose logs app, then run npm run update again: OneUptime applies the migrations that are left when it starts.")
        );
        let anywhere = found(
            json!({"targetVersion": "18.5.0", "state": "stopped", "migrationName": ""}),
            InstallKind::Unknown,
            &MigrationFixOn::default(),
        );
        assert!(anywhere.sentence.starts_with(
            "The upgrade to 18.5.0 stopped reporting 1 minute ago, so OneUptime still runs 18.4.0."
        ));
        assert!(anywhere
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with("See why it stopped in its log")));
    }

    #[test]
    fn an_upgrade_refused_for_skipping_a_major_version_takes_them_in_turn() {
        let refused = json!({
            "targetVersion": "20.1.0", "state": "failed", "migrationName": "",
            "failedAt": "2026-12-01T10:00:00.000Z", "isMajorVersionSkip": true
        });
        let said = found(
            refused.clone(),
            InstallKind::Kubernetes,
            &kubernetes_with_job(),
        );
        assert_eq!(said.level, InstallationHealthLevel::Fix);
        assert!(said
            .sentence
            .starts_with("The migrate Job refused the upgrade to 20.1.0 on "));
        assert!(said.fix_sentence.as_deref().is_some_and(|fix| fix.starts_with(
            "Upgrade one major version at a time (18 → 19 → 20), with the latest chart of each in turn: helm upgrade oneuptime oneuptime/oneuptime -n monitoring"
        )));
        // The quickstart has no migrate Job: it reads as any other failure.
        let quickstart = found(
            refused,
            InstallKind::DockerComposeQuickstart,
            &MigrationFixOn::default(),
        );
        assert!(quickstart
            .sentence
            .starts_with("The upgrade to 20.1.0 stopped on "));
        assert_eq!(major_version_steps("1.0.0", "20.0.0"), "1 → … → 20");
        assert_eq!(major_version_steps("20.0.0", "20.1.0"), "20");
    }
}
