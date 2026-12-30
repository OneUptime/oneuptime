//! A data check's health, kept on the check (Node's `DataCheckHealthSync`,
//! #6554).
//!
//! Checks lists failing checks first and filters by health on the server, so
//! a failing check is never on the third page while the first shows passing
//! ones. Health is worked out by the rule the Status column reads
//! ([`data_check_health`], Node's `getDataCheckHealth`: failing while an alert
//! of its monitor is open, could not run when its query failed, ...), and
//! written to `DataCheck.health` and `healthRank` whenever what it is worked
//! out from changes: the check runs, dbt reports its test, an alert of its
//! monitor opens, moves or goes, the state such an alert is in takes another
//! place among the project's, it is turned on or off, or its alert is set up or
//! removed.
//!
//! Only an alert every reader may see counts (read as no one: the alerts that
//! are not private), so a check whose open alert is private is listed as its
//! last run says to those it is private from.
//!
//! Nothing here fails: a health that cannot be written stays as it was, and
//! the next change writes it.

use crate::service::found_out::{write_found, FoundRow};
use chrono::{DateTime, Utc};
use ou_runtime::job_failures::one_failed;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// `DataCheckType.DbtTest`: a test of the project's dbt models, run by dbt and
/// read from its artifacts.
pub const DBT_TEST_CHECK_TYPE: &str = "dbt Test";

/// What a dbt test's check holds of a test the data failed
/// (`DBT_TEST_FAILED_STATUS`).
pub const DBT_TEST_FAILED_STATUS: &str = "Failed";

/// What a dbt test's check holds of a test that did not run
/// (`DBT_TEST_ERRORED_STATUS`).
pub const DBT_TEST_ERRORED_STATUS: &str = "Errored";

/// `DataCheckRunStatus.Failed`: a check of OneUptime's own whose query could
/// not run.
pub const CHECK_RUN_FAILED_STATUS: &str = "Failed";

/// How many checks a refresh reads at once: batch follows batch until each is refreshed.
const CHECKS_PER_BATCH: usize = 1_000;

/// How often a refresh works out checks that turn out different each time.
const LOOKS: usize = 5;

/// How a check stands now, in a word (`DataCheckHealth`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataCheckHealth {
    /// Its alert is open, or dbt failed its test: the data broke what the check says.
    Failing,
    /// Its query failed last time, so nothing is known of what it tests.
    CouldNotRun,
    /// It ran, and its alert is not open.
    Passing,
    /// It ran, and has no alert to say whether what it found is wrong.
    NoAlert,
    /// It has not run yet.
    Waiting,
    /// Turned off: it does not run.
    Off,
}

impl DataCheckHealth {
    /// The order checks are listed in, worst first (`DATA_CHECK_HEALTH_ORDER`).
    pub const ORDER: [Self; 6] = [
        Self::Failing,
        Self::CouldNotRun,
        Self::Passing,
        Self::NoAlert,
        Self::Waiting,
        Self::Off,
    ];

    /// The word the check keeps (`DataCheck.health`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Failing => "Failing",
            Self::CouldNotRun => "Could Not Run",
            Self::Passing => "Passing",
            Self::NoAlert => "No Alert",
            Self::Waiting => "Waiting",
            Self::Off => "Off",
        }
    }

    /// Its place in [`Self::ORDER`], 0 for failing (`getDataCheckHealthRank`).
    pub fn rank(self) -> i32 {
        Self::ORDER
            .iter()
            .position(|health| *health == self)
            .and_then(|rank| i32::try_from(rank).ok())
            .unwrap_or(6)
    }

    /// The health a check keeps as this word, none for a word that is none of them.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ORDER
            .into_iter()
            .find(|health| health.as_str() == word)
    }
}

/// What a check's health is worked out from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DataCheckHealthFacts<'a> {
    /// `isEnabled`: only `Some(false)` is off.
    pub is_enabled: Option<bool>,
    /// Whether it ran (`lastRunAt` is set).
    pub has_run: bool,
    /// `lastRunStatus`.
    pub last_run_status: Option<&'a str>,
    /// Whether it is a dbt test, whose result is dbt's verdict with or without an alert.
    pub is_dbt_test: bool,
    /// Whether it has an alert (`monitorId` is set).
    pub has_alert: bool,
    /// Whether an alert of its monitor is open.
    pub has_open_alert: bool,
}

/// `getDataCheckHealth`: how a check stands.
pub fn data_check_health(facts: DataCheckHealthFacts<'_>) -> DataCheckHealth {
    if facts.is_enabled == Some(false) {
        return DataCheckHealth::Off;
    }
    // An open alert is the check failing, whatever its last run: someone is told.
    if facts.has_open_alert {
        return DataCheckHealth::Failing;
    }
    if facts.is_dbt_test {
        return match facts.last_run_status {
            Some(DBT_TEST_FAILED_STATUS) => DataCheckHealth::Failing,
            Some(DBT_TEST_ERRORED_STATUS) => DataCheckHealth::CouldNotRun,
            _ if facts.has_run => DataCheckHealth::Passing,
            _ => DataCheckHealth::Waiting,
        };
    }
    if facts.last_run_status == Some(CHECK_RUN_FAILED_STATUS) {
        return DataCheckHealth::CouldNotRun;
    }
    if !facts.has_run {
        return DataCheckHealth::Waiting;
    }
    if facts.has_alert {
        DataCheckHealth::Passing
    } else {
        DataCheckHealth::NoAlert
    }
}

/// A check as its health is worked out and kept (`DataCheckHealthSync.SELECT`).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckHealthRow {
    /// The check.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// `checkType`.
    pub check_type: Option<String>,
    /// `isEnabled`.
    pub is_enabled: Option<bool>,
    /// `lastRunAt`.
    pub last_run_at: Option<DateTime<Utc>>,
    /// `lastRunStatus`.
    pub last_run_status: Option<String>,
    /// `monitorId`: its alert's monitor.
    pub monitor_id: Option<Uuid>,
    /// The health it keeps now.
    pub health: Option<String>,
    /// The rank it keeps now.
    pub health_rank: Option<i32>,
}

impl CheckHealthRow {
    /// Its health, with `has_open_alert` saying whether an alert of its monitor is open.
    pub fn health_with(&self, has_open_alert: bool) -> DataCheckHealth {
        data_check_health(DataCheckHealthFacts {
            is_enabled: self.is_enabled,
            has_run: self.last_run_at.is_some(),
            last_run_status: self.last_run_status.as_deref(),
            is_dbt_test: self.check_type.as_deref() == Some(DBT_TEST_CHECK_TYPE),
            has_alert: self.monitor_id.is_some(),
            has_open_alert,
        })
    }

    /// Whether what it keeps is already `health` (`isStored`).
    pub fn keeps(&self, health: DataCheckHealth) -> bool {
        self.health.as_deref() == Some(health.as_str()) && self.health_rank == Some(health.rank())
    }
}

/// The checks `ids` (of `project_id` when given), as their health is worked out from.
pub async fn read_check_health_rows(
    pool: &PgPool,
    ids: &[Uuid],
    project_id: Option<Uuid>,
) -> Result<Vec<CheckHealthRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "checkType", "isEnabled", "lastRunAt", "lastRunStatus",
                  "monitorId", "health", "healthRank"
           FROM "DataCheck"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
             AND ($2::uuid IS NULL OR "projectId" = $2)
           LIMIT $3"#,
    )
    .bind(ids)
    .bind(project_id)
    .bind(i64::try_from(ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(CheckHealthRow {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                check_type: row.try_get("checkType")?,
                is_enabled: row.try_get("isEnabled")?,
                last_run_at: row.try_get("lastRunAt")?,
                last_run_status: row.try_get("lastRunStatus")?,
                monitor_id: row.try_get("monitorId")?,
                health: row.try_get("health")?,
                health_rank: row.try_get("healthRank")?,
            })
        })
        .collect()
}

/// The monitors with an alert of the project `$1` open now, of the alerts that what follows picks:
/// in a state that is not resolved by the project's rule (at or below its resolved state, or
/// flagged resolved).
const MONITORS_WITH_OPEN_ALERTS: &str = r#"
    WITH resolved AS (
        SELECT MIN("order") AS min_order
        FROM "AlertState"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
    )
    SELECT DISTINCT alert_row."monitorId"
    FROM "Alert" alert_row
    JOIN "AlertState" state_row
      ON state_row."_id" = alert_row."currentAlertStateId"
     AND state_row."projectId" = $1
     AND state_row."deletedAt" IS NULL
    CROSS JOIN resolved
    WHERE alert_row."projectId" = $1
      AND alert_row."deletedAt" IS NULL
      AND COALESCE(state_row."isResolvedState", FALSE) = FALSE
      AND (resolved.min_order IS NULL OR state_row."order" < resolved.min_order)"#;

/// The monitors of `monitor_ids` with an alert of `project_id` open now that no one is kept from:
/// not private.
pub async fn monitors_with_open_public_alerts(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if monitor_ids.is_empty() {
        return Ok(HashSet::new());
    }
    // Composed only of this file's constants: no value is spliced in.
    let monitors: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"{MONITORS_WITH_OPEN_ALERTS}
           AND alert_row."monitorId" = ANY($2) AND alert_row."isPrivate" IS NOT TRUE"#
    )))
    .bind(project_id)
    .bind(monitor_ids)
    .fetch_all(pool)
    .await?;
    Ok(monitors.into_iter().collect())
}

/// The monitors that checks alert through with a private alert of `project_id` open now. Such an
/// alert does not count in the health a check keeps, so its check fails for those alone who may
/// see it.
pub async fn monitors_with_open_private_alerts(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashSet<Uuid>, sqlx::Error> {
    // Composed only of this file's constants: no value is spliced in.
    let monitors: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"{MONITORS_WITH_OPEN_ALERTS}
           AND alert_row."isPrivate" = TRUE
           AND EXISTS (SELECT 1 FROM "DataCheck" checked
                       WHERE checked."monitorId" = alert_row."monitorId"
                         AND checked."deletedAt" IS NULL)"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(monitors.into_iter().collect())
}

/// The check `id` of `project_id`, for a write of how its run went. All of that moves with every
/// run: whether the check fails now, or passes again, is told by its health ([`refresh_checks`]).
pub fn run_of_check(project_id: Uuid, id: Uuid) -> FoundRow {
    FoundRow {
        table_name: "DataCheck",
        id,
        project_id,
        news: &[],
        moves_with_every_pass: &[
            "lastRunAt",
            "lastRunStatus",
            "lastRunMessage",
            "lastValue",
            "lastSegmentCount",
            "failingRowsSample",
        ],
    }
}

/// `DataCheckHealthSync.refreshChecks`: works out the health of the checks
/// `check_ids` (of `project_id` when given) now, batch after batch, and writes
/// each one that changed. Returns how many it wrote. Never fails: what
/// cannot be read or written is logged, and stays as it was.
///
/// Checks it wrote are looked at again. Somebody may have resolved an alert
/// while its check was being written as failing: they still found it passing,
/// and had nothing to write.
pub async fn refresh_checks(pool: &PgPool, check_ids: &[Uuid], project_id: Option<Uuid>) -> usize {
    let mut seen = HashSet::new();
    let ids: Vec<Uuid> = check_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    let mut written = 0;
    for batch in ids.chunks(CHECKS_PER_BATCH) {
        for _ in 0..LOOKS {
            let newly = match read_check_health_rows(pool, batch, project_id).await {
                Ok(rows) => write_health_of(pool, &rows).await,
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not keep the health of {} checks: {error}",
                        batch.len()
                    );
                    one_failed("data checks", &error);
                    0
                }
            };
            if newly == 0 {
                break;
            }
            written += newly;
        }
    }
    written
}

/// Works out again the health of the checks whose monitor raised one of the alerts `alert_ids`,
/// which were just written. Nearly every alert is of a monitor that no check alerts through: it
/// costs one read by index. Never fails, as [`refresh_checks`].
pub async fn refresh_checks_of_alerts(pool: &PgPool, alert_ids: &[Uuid]) -> usize {
    let checks = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataCheck"
           WHERE "deletedAt" IS NULL
             AND "monitorId" IN (SELECT "monitorId" FROM "Alert" WHERE "_id" = ANY($1))"#,
    );
    let checks = checks.bind(alert_ids).fetch_all(pool).await;
    refresh_checks(pool, &read_or_logged(checks), None).await
}

/// Works out again the health of the checks in the projects of the alert states `state_ids`, which
/// were just moved, changed or deleted: which alerts are open goes by where a project's states
/// stand in their list. Never fails, as [`refresh_checks`].
pub async fn refresh_checks_of_alert_states(pool: &PgPool, state_ids: &[Uuid]) -> usize {
    let checks = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataCheck"
           WHERE "deletedAt" IS NULL AND "monitorId" IS NOT NULL
             AND "projectId" IN (SELECT "projectId" FROM "AlertState" WHERE "_id" = ANY($1))"#,
    );
    let checks = checks.bind(state_ids).fetch_all(pool).await;
    refresh_checks(pool, &read_or_logged(checks), None).await
}

/// Works out again the health of every check. Until 19.0 a check whose alert somebody resolved
/// stood as before until it next ran, and some never run again.
pub async fn refresh_every_check(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let checks: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "DataCheck" WHERE "deletedAt" IS NULL"#)
            .fetch_all(pool)
            .await?;
    Ok(refresh_checks(pool, &checks, None).await)
}

/// The checks that alert through the monitors `monitor_ids`, for [`refresh_checks`] once an alert
/// or a monitor is gone. None when they cannot be read, which is logged.
pub async fn checks_of_monitors(pool: &PgPool, monitor_ids: &[Uuid]) -> Vec<Uuid> {
    if monitor_ids.is_empty() {
        return Vec::new();
    }
    let checks = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataCheck" WHERE "monitorId" = ANY($1) AND "deletedAt" IS NULL"#,
    );
    read_or_logged(checks.bind(monitor_ids).fetch_all(pool).await)
}

fn read_or_logged(checks: Result<Vec<Uuid>, sqlx::Error>) -> Vec<Uuid> {
    checks.unwrap_or_else(|error| {
        tracing::error!(
            "Data Observability: could not read which checks alert through a monitor, so their health stays as it was: {error}"
        );
        Vec::new()
    })
}

/// `DataCheckHealthSync.writeHealthOf`: works out each check's health with the
/// alerts no one is kept from, writes those that changed, and tells the
/// workflows that wait for it and the open pages. A project whose alerts
/// cannot be read writes nothing: a failing check is never written as passing
/// because a read failed.
pub async fn write_health_of(pool: &PgPool, checks: &[CheckHealthRow]) -> usize {
    let mut by_project: BTreeMap<Uuid, Vec<&CheckHealthRow>> = BTreeMap::new();
    for check in checks {
        by_project.entry(check.project_id).or_default().push(check);
    }
    let mut written = 0;
    for (project_id, project_checks) in by_project {
        let mut monitor_ids: Vec<Uuid> = project_checks
            .iter()
            .filter_map(|check| check.monitor_id)
            .collect();
        monitor_ids.sort_unstable();
        monitor_ids.dedup();
        let open = match monitors_with_open_public_alerts(pool, project_id, &monitor_ids).await {
            Ok(open) => open,
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not keep the health of {} checks: {error}",
                    project_checks.len()
                );
                one_failed("data checks", &error);
                continue;
            }
        };
        for check in project_checks {
            let has_open_alert = check.monitor_id.is_some_and(|id| open.contains(&id));
            let health = check.health_with(has_open_alert);
            if check.keeps(health) {
                continue;
            }
            let statement = sqlx::query(
                r#"UPDATE "DataCheck"
                   SET "health" = $2, "healthRank" = $3,
                       "healthChangedAt" = CASE WHEN "health" IS DISTINCT FROM $2 THEN now()
                                                ELSE "healthChangedAt" END,
                       "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
                   WHERE "_id" = $1
                     AND ("health" IS DISTINCT FROM $2 OR "healthRank" IS DISTINCT FROM $3)"#,
            )
            .bind(check.id)
            .bind(health.as_str())
            .bind(health.rank());
            let result = if check.health.is_some() {
                let row = FoundRow {
                    table_name: "DataCheck",
                    id: check.id,
                    project_id,
                    news: &["health", "healthRank"],
                    moves_with_every_pass: &[],
                };
                write_found(pool, row, statement).await
            } else {
                // A check from before its health was kept: it stands as it did, so that is no news.
                let done = statement.execute(pool).await;
                done.map(|done| done.rows_affected() > 0)
            };
            match result {
                Ok(is_written) => written += usize::from(is_written),
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not write the health of check {}: {error}",
                        check.id
                    );
                    one_failed("data checks", &error);
                }
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> DataCheckHealthFacts<'static> {
        DataCheckHealthFacts {
            is_enabled: Some(true),
            ..DataCheckHealthFacts::default()
        }
    }

    #[test]
    fn the_order_is_worst_first_and_each_word_reads_back() {
        let ranks: Vec<i32> = DataCheckHealth::ORDER.iter().map(|h| h.rank()).collect();
        assert_eq!(ranks, vec![0, 1, 2, 3, 4, 5]);
        for health in DataCheckHealth::ORDER {
            assert_eq!(DataCheckHealth::parse(health.as_str()), Some(health));
        }
        assert_eq!(DataCheckHealth::CouldNotRun.as_str(), "Could Not Run");
        assert_eq!(DataCheckHealth::NoAlert.as_str(), "No Alert");
        assert_eq!(DataCheckHealth::parse("Healthy"), None);
    }

    #[test]
    fn a_check_turned_off_is_off_whatever_else() {
        let health = data_check_health(DataCheckHealthFacts {
            is_enabled: Some(false),
            has_open_alert: true,
            has_run: true,
            ..facts()
        });
        assert_eq!(health, DataCheckHealth::Off);
        // Only false is off: a check with no answer runs.
        let unset = data_check_health(DataCheckHealthFacts {
            is_enabled: None,
            ..facts()
        });
        assert_eq!(unset, DataCheckHealth::Waiting);
    }

    #[test]
    fn an_open_alert_is_failing_whatever_the_last_run() {
        for status in [None, Some("Ran"), Some("Failed"), Some("Passed")] {
            for is_dbt_test in [false, true] {
                let health = data_check_health(DataCheckHealthFacts {
                    has_open_alert: true,
                    has_alert: true,
                    has_run: true,
                    last_run_status: status,
                    is_dbt_test,
                    ..facts()
                });
                assert_eq!(health, DataCheckHealth::Failing);
            }
        }
    }

    #[test]
    fn a_dbt_test_is_judged_by_dbt_with_or_without_an_alert() {
        let dbt = |status: Option<&'static str>, has_run: bool| {
            data_check_health(DataCheckHealthFacts {
                is_dbt_test: true,
                last_run_status: status,
                has_run,
                ..facts()
            })
        };
        assert_eq!(dbt(Some("Failed"), true), DataCheckHealth::Failing);
        assert_eq!(dbt(Some("Errored"), true), DataCheckHealth::CouldNotRun);
        assert_eq!(dbt(Some("Passed"), true), DataCheckHealth::Passing);
        assert_eq!(dbt(Some("Warned"), true), DataCheckHealth::Passing);
        assert_eq!(dbt(None, false), DataCheckHealth::Waiting);
    }

    #[test]
    fn a_check_of_oneuptimes_own_is_judged_by_its_run_and_its_alert() {
        let own = |status: Option<&'static str>, has_run: bool, has_alert: bool| {
            data_check_health(DataCheckHealthFacts {
                last_run_status: status,
                has_run,
                has_alert,
                ..facts()
            })
        };
        assert_eq!(
            own(Some("Failed"), true, true),
            DataCheckHealth::CouldNotRun
        );
        assert_eq!(own(None, false, true), DataCheckHealth::Waiting);
        assert_eq!(own(Some("Ran"), true, true), DataCheckHealth::Passing);
        assert_eq!(own(Some("Ran"), true, false), DataCheckHealth::NoAlert);
    }

    #[test]
    fn a_row_keeps_a_health_only_with_its_rank() {
        let row = CheckHealthRow {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            check_type: Some(DBT_TEST_CHECK_TYPE.to_string()),
            is_enabled: Some(true),
            last_run_at: Some(Utc::now()),
            last_run_status: Some("Failed".to_string()),
            monitor_id: None,
            health: Some("Failing".to_string()),
            health_rank: Some(0),
        };
        assert_eq!(row.health_with(false), DataCheckHealth::Failing);
        assert!(row.keeps(DataCheckHealth::Failing));
        let wrong_rank = CheckHealthRow {
            health_rank: Some(4),
            ..row.clone()
        };
        assert!(!wrong_rank.keeps(DataCheckHealth::Failing));
    }
}
