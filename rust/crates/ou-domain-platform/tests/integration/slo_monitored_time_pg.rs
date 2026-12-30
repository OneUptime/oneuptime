//! The time a Monitor Uptime SLO is measured by (#18993). Its evaluation, its release check and
//! its monthly report count what the status pages count: the status a monitor is made with from
//! its first check, and what somebody or something else recorded from its start. An SLO whose
//! monitors nothing has checked yet is Waiting.

use crate::common::{router, send, user_headers, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::slo_evaluator::evaluate_due_slos;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::testing::ensure_project;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) const ANY_MONITOR_DOWN: &str = "Any Monitor Down";
pub(crate) const MONITOR_SECONDS_AVERAGE: &str = "Monitor Seconds Average";

/// A status, when it began, and when it was ended, if somebody ended it.
pub(crate) type Status<'a> = (&'a str, &'a str, Option<&'a str>);
/// A monitor's type, when it was made, when something first checked it, and its statuses.
pub(crate) type Monitor<'a> = (&'a str, &'a str, Option<&'a str>, &'a [Status<'a>]);

/// A month, a day and a time of the year these tests are in, such as `03-15 12:00`.
pub(crate) fn at(time: &str) -> TestResult<DateTime<Utc>> {
    Ok(format!("2046-{}:00Z", time.replace(' ', "T")).parse()?)
}

/// `seconds` in hours, to a tenth: an evaluation measures up to the moment it runs.
pub(crate) fn hours(seconds: f64) -> f64 {
    tenths(seconds / 3600.0)
}

pub(crate) fn tenths(number: f64) -> f64 {
    (number * 10.0).round() / 10.0
}

/// What is said of an SLO's time, in hours: how much of it was measured, and how much of that was
/// down.
#[derive(Debug, PartialEq)]
pub(crate) struct Readings {
    pub(crate) status: String,
    pub(crate) evaluation: Option<(f64, f64)>,
    /// The release check says only how much of the time was up, in percent.
    pub(crate) release_check: Option<f64>,
    pub(crate) monthly_report: (f64, f64),
}

impl Readings {
    pub(crate) fn of(measured: f64, down: f64) -> Self {
        Self {
            status: "Healthy".to_string(),
            evaluation: Some((measured, down)),
            release_check: Some(tenths(100.0 * (1.0 - down / measured))),
            monthly_report: (measured, down),
        }
    }

    pub(crate) fn waiting() -> Self {
        Self {
            status: "Waiting".to_string(),
            evaluation: None,
            release_check: None,
            monthly_report: (0.0, 0.0),
        }
    }
}

/// A server and its evaluation at one moment, and a project of its own.
pub(crate) struct Desk {
    pub(crate) pool: PgPool,
    router: Router,
    pub(crate) deps: ExecutorDeps,
    pub(crate) project: Uuid,
    pub(crate) now: DateTime<Utc>,
}

impl Desk {
    /// At `now`, on an installation that knows when its monitors were first checked.
    pub(crate) async fn open(pool: PgPool, now: &str) -> TestResult<Self> {
        let desk = Self::before_the_upgrade(pool, now).await?;
        desk.first_checks_filled_in(true).await?;
        Ok(desk)
    }

    /// At `now`, while the upgrade has not yet filled in when the older monitors were first
    /// checked.
    async fn before_the_upgrade(pool: PgPool, now: &str) -> TestResult<Self> {
        let (project, now) = (Uuid::new_v4(), at(now)?);
        ensure_project(&pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color",
                   "isOperationalState", "isOfflineState", "priority")
               VALUES (1, $1, 'Operational', 'operational', '#22c55e', true, false, 1),
                      (1, $1, 'Offline', 'offline', '#ef4444', false, true, 2),
                      (1, $1, 'Under repair', 'under-repair', '#f97316', true, true, 3)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        // A new installation counts the step as done: it has no monitors from before.
        sqlx::query(
            r#"DELETE FROM "DataMigrations"
               WHERE "name" = 'BackfillMonitorFirstMeasuredAtForUptimeHistory'"#,
        )
        .execute(&pool)
        .await?;

        let mut hooks = PgHookRegistry::new();
        let hook_deps = SecurityDataHookDeps::new(Some(pool.clone()), None);
        register_model_hooks(&mut hooks, &hook_deps)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let cache = Arc::new(LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache);

        let config = PlatformConfig::default();
        config.set_now(Some(now));
        let store = PgPlatformStore::new(pool.clone(), &config);
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        );
        Ok(Self {
            pool,
            router: router(Arc::new(state)),
            deps,
            project,
            now,
        })
    }

    /// The upgrade's step for the monitors made before it began, and it is over if `is_over`.
    async fn first_checks_filled_in(&self, is_over: bool) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt")
               VALUES (1, 'BackfillMonitorFirstMeasuredAtForUptimeHistory', $1, now())"#,
        )
        .bind(is_over)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// An SLO of the last day of `monitors`. Its target is 10 %, so an outage leaves it Healthy.
    pub(crate) async fn slo(&self, mode: &str, monitors: &[Monitor<'_>]) -> TestResult<Uuid> {
        let slo = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
                   "targetPercentage", "windowDays", "multiMonitorMode")
               VALUES ($1, 1, $2, 'Checkout', $1::text, 10, 1, $3)"#,
        )
        .bind(slo)
        .bind(self.project)
        .bind(mode)
        .execute(&self.pool)
        .await?;
        for monitor in monitors {
            self.add_monitor(slo, monitor).await?;
        }
        Ok(slo)
    }

    async fn add_monitor(
        &self,
        slo: Uuid,
        &(kind, made_at, first_check, statuses): &Monitor<'_>,
    ) -> TestResult {
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"WITH monitor AS (
                   INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                       "monitorType", "createdAt", "firstMeasuredAt", "currentMonitorStatusId")
                   SELECT $1, 1, $2, $1::text, $1::text, $3, $4, $5, "_id"
                   FROM "MonitorStatus" WHERE "projectId" = $2 AND "name" = 'Operational'
                   RETURNING "_id"
               )
               INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               SELECT $6, "_id" FROM monitor"#,
        )
        .bind(monitor)
        .bind(self.project)
        .bind(kind)
        .bind(at(made_at)?)
        .bind(first_check.map(at).transpose()?)
        .bind(slo)
        .execute(&self.pool)
        .await?;
        for &(status, starts_at, ends_at) in statuses {
            sqlx::query(
                r#"INSERT INTO "MonitorStatusTimeline" ("version", "projectId", "monitorId",
                       "monitorStatusId", "startsAt", "endsAt")
                   SELECT 1, $1, $2, "_id", $4, $5
                   FROM "MonitorStatus" WHERE "projectId" = $1 AND "name" = $3"#,
            )
            .bind(self.project)
            .bind(monitor)
            .bind(status)
            .bind(at(starts_at)?)
            .bind(ends_at.map(at).transpose()?)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn ask(&self, slo: Uuid, question: &str) -> TestResult<Value> {
        let project = self.project.to_string();
        let path = format!("/api/service-level-objective/{slo}/{question}");
        let ada = user_headers("ada", &project);
        let answer = send(&self.router, Method::GET, &path, &ada, None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
        answer.json()
    }

    /// Evaluates `slo`, and asks for the release check of its last six hours and for the report
    /// of this month.
    pub(crate) async fn readings(&self, slo: Uuid) -> TestResult<Readings> {
        evaluate_due_slos(&self.deps, self.now).await?;
        let (status, budget, left): (String, Option<f64>, Option<f64>) = sqlx::query_as(
            r#"SELECT "sloStatus", "errorBudgetTotalSeconds"::float8,
                      "errorBudgetRemainingSeconds"::float8
               FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
        )
        .bind(slo)
        .fetch_one(&self.pool)
        .await?;
        let check = self.ask(slo, "release-check?windowInMinutes=360").await?;
        let report = self.ask(slo, "monthly-report?months=1").await?;
        let of_month = |figure: &str| report["months"][0][figure].as_f64().map(hours);
        Ok(Readings {
            status,
            // The budget is the 90 % of the measured time that its target leaves.
            evaluation: budget
                .zip(left)
                .map(|(budget, left)| (hours(budget / 0.9), hours(budget - left))),
            release_check: check["sliPercentage"].as_f64().map(tenths),
            monthly_report: of_month("total")
                .zip(of_month("bad"))
                .ok_or_else(|| format!("no month: {report}"))?,
        })
    }
}

/// The status its monitors were made with is not a measurement.
#[tokio::test]
async fn an_slo_whose_monitors_nothing_has_checked_yet_is_waiting() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let new = [("Operational", "03-15 07:00", None)];
    for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
        let website = ("Website", "03-15 07:00", None, &new[..]);
        let api = ("API", "03-15 07:00", None, &new[..]);
        let slo = desk.slo(mode, &[website, api]).await?;
        assert_eq!(desk.readings(slo).await?, Readings::waiting(), "{mode}");
    }
    Ok(())
}

/// It counts from its own first check on, whatever the other monitors of the SLO did.
#[tokio::test]
async fn a_monitor_nothing_has_checked_yet_adds_no_time_to_an_slo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let checked = [
        ("Operational", "03-15 08:00", Some("03-15 09:00")),
        ("Offline", "03-15 09:00", Some("03-15 10:00")),
        ("Operational", "03-15 10:00", None),
    ];
    let new = [("Operational", "03-15 06:30", None)];
    for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
        let known = ("Website", "03-15 08:00", Some("03-15 08:00"), &checked[..]);
        let unknown = ("Website", "03-15 06:30", None, &new[..]);
        let slo = desk.slo(mode, &[known, unknown]).await?;
        assert_eq!(desk.readings(slo).await?, Readings::of(4.0, 1.0), "{mode}");
    }
    Ok(())
}

/// Nothing checks a manual monitor: its statuses are what people entered, also for a time before
/// it was made, and count whether or not it has a first check.
#[tokio::test]
async fn the_statuses_of_a_manual_monitor_count_from_their_start() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let entered = [
        ("Offline", "03-15 08:00", Some("03-15 09:00")),
        ("Operational", "03-15 09:00", None),
    ];
    for first_check in [None, Some("03-15 10:00")] {
        let manual = ("Manual", "03-15 10:00", first_check, &entered[..]);
        let slo = desk.slo(ANY_MONITOR_DOWN, &[manual]).await?;
        let read = desk.readings(slo).await?;
        assert_eq!(read, Readings::of(4.0, 1.0), "{first_check:?}");
    }
    Ok(())
}

/// Before the first check only the status a monitor is made with is left out: operational, and not
/// offline as well.
#[tokio::test]
async fn an_outage_an_incident_recorded_before_the_first_check_counts() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let (made_at, first_check) = ("03-15 07:00", Some("03-15 10:00"));

    // The incident lasted from eight to nine; from nine to its first check nothing is known.
    let incident = [
        ("Operational", "03-15 07:00", Some("03-15 08:00")),
        ("Offline", "03-15 08:00", Some("03-15 09:00")),
        ("Operational", "03-15 09:00", None),
    ];
    let website = ("Website", made_at, first_check, &incident[..]);
    let slo = desk.slo(ANY_MONITOR_DOWN, &[website]).await?;
    assert_eq!(desk.readings(slo).await?, Readings::of(3.0, 1.0));

    let repair = [("Under repair", "03-15 08:00", None)];
    let website = ("Website", made_at, first_check, &repair[..]);
    let slo = desk.slo(ANY_MONITOR_DOWN, &[website]).await?;
    assert_eq!(desk.readings(slo).await?, Readings::of(4.0, 0.0));
    Ok(())
}

/// Until then a monitor without a first check may be one that was checked all along.
#[tokio::test]
async fn until_the_upgrade_has_filled_in_first_checks_monitors_count_from_their_start() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::before_the_upgrade(pool, "03-15 12:00").await?;
    let up = [("Operational", "03-15 08:00", None)];
    let unchecked = ("Website", "03-15 08:00", None, &up[..]);
    let checked = ("Website", "03-15 08:00", Some("03-15 11:00"), &up[..]);

    for step in ["not begun", "begun"] {
        for monitor in [unchecked, checked] {
            let slo = desk.slo(ANY_MONITOR_DOWN, &[monitor]).await?;
            let read = desk.readings(slo).await?;
            assert_eq!(read, Readings::of(4.0, 0.0), "{step}: {monitor:?}");
        }
        desk.first_checks_filled_in(step == "begun").await?;
    }

    let slo = desk.slo(ANY_MONITOR_DOWN, &[unchecked]).await?;
    assert_eq!(desk.readings(slo).await?, Readings::waiting());
    let slo = desk.slo(ANY_MONITOR_DOWN, &[checked]).await?;
    assert_eq!(desk.readings(slo).await?, Readings::of(1.0, 0.0));
    Ok(())
}

#[tokio::test]
async fn a_status_nobody_ended_lasts_until_the_monitors_next_one() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let open = [
        ("Offline", "03-15 08:00", None),
        ("Operational", "03-15 09:00", None),
    ];
    for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
        let website = ("Website", "03-15 08:00", Some("03-15 08:00"), &open[..]);
        let slo = desk.slo(mode, &[website]).await?;
        assert_eq!(desk.readings(slo).await?, Readings::of(4.0, 1.0), "{mode}");
    }
    Ok(())
}

/// The SLI of a calendar month starts with the month, its burn rate is always that of the last
/// hour.
#[tokio::test]
async fn in_a_months_first_minutes_the_burn_rate_counts_the_month_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-01 00:30").await?;
    let around_midnight = [
        ("Operational", "02-28 12:00", Some("02-28 23:30")),
        ("Offline", "02-28 23:30", Some("03-01 00:00")),
        ("Operational", "03-01 00:00", None),
    ];
    let manual = ("Manual", "02-28 12:00", None, &around_midnight[..]);
    let slo = desk.slo(ANY_MONITOR_DOWN, &[manual]).await?;
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective" SET "windowType" = 'Calendar Month' WHERE "_id" = $1"#,
    )
    .bind(slo)
    .execute(&desk.pool)
    .await?;

    evaluate_due_slos(&desk.deps, desk.now).await?;
    let (sli, burn_rate): (f64, f64) = sqlx::query_as(
        r#"SELECT "currentSliPercentage"::float8, "currentBurnRate"::float8
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(slo)
    .fetch_one(&desk.pool)
    .await?;
    assert_eq!(sli, 100.0);
    // Down for half of the hour, where the target leaves 90 % of it.
    assert_eq!(tenths(burn_rate), tenths(0.5 / 0.9));
    Ok(())
}
