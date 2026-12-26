//! One run of `Slo:EvaluateSlos` over many SLOs (#17425): it measures all that are due while its
//! time lasts, a slow one holds up no other, what it does not reach leads the next run, and only
//! an edit the result depends on brings an SLO's next measurement forward. And run after run
//! (#18764): each SLO is measured every five minutes.

use crate::common::TestResult;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, InteractionProps, ListChange, ListChanges, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::slo_evaluator::{evaluate_due_slos, evaluate_due_slos_until};
use ou_domain_platform::testing::ensure_project;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

/// The database, and what the worker measures its SLOs with.
struct Slos {
    pool: PgPool,
    deps: ExecutorDeps,
}

impl Slos {
    /// Measures `at_once` SLOs at a time.
    fn over(pool: &PgPool, at_once: usize) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let cache = Arc::new(LocalCacheBackend::new(100));
        let mut deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache);
        deps.env = Arc::new(EnvSource::from_pairs([(
            "SLO_EVALUATION_CONCURRENCY",
            at_once.to_string(),
        )]));
        Ok(Self {
            pool: pool.clone(),
            deps,
        })
    }

    /// A project whose one monitor has been up for a day, and `count` SLOs of that monitor: the
    /// first is due since `count` minutes, the last since one.
    async fn project_with(&self, count: i32) -> TestResult<(Uuid, Vec<Uuid>)> {
        let (project, status, monitor) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        ensure_project(&self.pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                 "isOperationalState", "priority", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Operational', 'operational', '#22c55e', true, 1, 'System',
                       now(), now())"#,
        )
        .bind(status)
        .bind(project)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                 "currentMonitorStatusId", "firstMeasuredAt", "createdByActorType", "createdAt",
                 "updatedAt")
               VALUES ($1, 1, $2, 'Checkout', $1::text, 'Website', $3, now() - interval '1 day',
                       'System', now(), now())"#,
        )
        .bind(monitor)
        .bind(project)
        .bind(status)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId",
                 "monitorStatusId", "startsAt", "isMonitoringOff", "isOwnerNotified",
                 "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, now() - interval '1 day', false, true,
                       'System', now(), now())"#,
        )
        .bind(project)
        .bind(monitor)
        .bind(status)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
                 "sliType", "targetPercentage", "windowType", "windowDays", "isEnabled",
                 "atRiskThresholdPercentage", "nextEvaluationAt", "createdByActorType",
                 "createdAt", "updatedAt")
               SELECT gen_random_uuid(), 1, $1, 'Checkout ' || n, $1::text || '-' || n,
                      'Monitor Uptime', 99, 'Rolling', 1, true, 20,
                      now() - ($2 + 1 - n) * interval '1 minute', 'System', now(), now()
               FROM generate_series(1, $2) n"#,
        )
        .bind(project)
        .bind(count)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               SELECT "_id", $2 FROM "ServiceLevelObjective" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .bind(monitor)
        .execute(&self.pool)
        .await?;
        let slos = sqlx::query_scalar(
            r#"SELECT "_id" FROM "ServiceLevelObjective" WHERE "projectId" = $1
               ORDER BY "nextEvaluationAt""#,
        );
        Ok((project, slos.bind(project).fetch_all(&self.pool).await?))
    }

    /// The SLOs measured so far, by the time of their measurement.
    async fn measured(&self) -> TestResult<Vec<Uuid>> {
        let measured = sqlx::query_scalar(
            r#"SELECT "_id" FROM "ServiceLevelObjective"
               WHERE "currentSliPercentage" = 100 AND "nextEvaluationAt" > now()
               ORDER BY "lastEvaluatedAt""#,
        );
        Ok(measured.fetch_all(&self.pool).await?)
    }

    /// Whether a measurement waits for the SLO it is slowed down by.
    async fn one_waits(&self) -> TestResult<bool> {
        let waits = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database() AND wait_event_type = 'Lock')",
        );
        Ok(waits.fetch_one(&self.pool).await?)
    }

    /// Makes the measurement of `slo` wait until the transaction this answers is over.
    async fn slow_down(&self, slo: Uuid) -> TestResult<Transaction<'static, Postgres>> {
        let mut held = self.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "ServiceLevelObjective" WHERE "_id" = $1 FOR UPDATE"#)
            .bind(slo)
            .execute(&mut *held)
            .await?;
        Ok(held)
    }

    /// The SLOs whose last measurement is of `time` or later.
    async fn measured_since(&self, time: DateTime<Utc>) -> TestResult<Vec<Uuid>> {
        let measured = sqlx::query_scalar(
            r#"SELECT "_id" FROM "ServiceLevelObjective" WHERE "lastEvaluatedAt" >= $1"#,
        );
        Ok(measured.bind(time).fetch_all(&self.pool).await?)
    }

    async fn next_measurement(&self, slo: Uuid) -> TestResult<DateTime<Utc>> {
        let next = sqlx::query_scalar(
            r#"SELECT "nextEvaluationAt" FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
        );
        Ok(next.bind(slo).fetch_one(&self.pool).await?)
    }

    async fn edit(&self, slo: Uuid, columns: Value, lists: Option<ListChanges>) -> TestResult {
        let table = find_table("ServiceLevelObjective").ok_or("no table")?;
        let columns: PgRow = columns.as_object().cloned().unwrap_or_default();
        let props = InteractionProps::root();
        let edited = (self.deps.service)
            .update_one_by_id(table, slo, columns, lists, &props)
            .await?;
        assert_eq!(edited, 1);
        Ok(())
    }
}

/// Asks again and again until `is_so` says yes, for 20 seconds at most.
async fn until<F: Future<Output = TestResult<bool>>>(is_so: impl Fn() -> F) -> TestResult {
    let asked = async {
        while !is_so().await? {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        TestResult::Ok(())
    };
    let asked = tokio::time::timeout(std::time::Duration::from_secs(20), asked).await;
    asked.map_err(|_| "It did not come to that in time.")?
}

#[tokio::test]
async fn one_run_measures_every_slo_that_is_due_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slos = Slos::over(&pool, 10)?;
    let mut due = Vec::new();
    for _ in 0..3 {
        due.extend(slos.project_with(150).await?.1);
    }
    let run = evaluate_due_slos(&slos.deps, Utc::now()).await?;
    assert_eq!(run.evaluated, 450);
    let mut measured = slos.measured().await?;
    measured.sort();
    due.sort();
    assert_eq!(measured, due);
    let next = evaluate_due_slos(&slos.deps, Utc::now()).await?;
    assert_eq!(next.evaluated, 0);
    Ok(())
}

#[tokio::test]
async fn a_slow_slo_holds_up_no_other() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slos = Slos::over(&pool, 10)?;
    let (_, due) = slos.project_with(30).await?;
    let slow = slos.slow_down(due[0]).await?;
    let deps = slos.deps.clone();
    let run = tokio::spawn(async move { evaluate_due_slos(&deps, Utc::now()).await });
    until(|| async { Ok(slos.measured().await?.len() == 29) }).await?;
    assert!(!run.is_finished());
    slow.rollback().await?;
    assert_eq!(run.await??.evaluated, 30);
    Ok(())
}

#[tokio::test]
async fn what_a_run_does_not_reach_leads_the_next() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slos = Slos::over(&pool, 1)?;
    let (_, due) = slos.project_with(5).await?;
    // The run's time is up while it measures the second one.
    let slow = slos.slow_down(due[1]).await?;
    let (deps, deadline) = (slos.deps.clone(), JobDeadline::none());
    let time = deadline.clone();
    let run = tokio::spawn(async move { evaluate_due_slos_until(&deps, Utc::now(), &time).await });
    until(|| slos.one_waits()).await?;
    deadline.end(DeadlineReason::Timeout("Its time is up.".to_string()));
    slow.rollback().await?;
    assert_eq!(run.await??.evaluated, 2);
    assert_eq!(slos.measured().await?, due[..2]);

    // An SLO that is due again since a moment comes after those that waited longer.
    let edit = json!({ "targetPercentage": 98 });
    slos.edit(due[0], edit, None).await?;
    let run = evaluate_due_slos(&slos.deps, Utc::now()).await?;
    assert_eq!(run.evaluated, 4);
    assert_eq!(
        slos.measured().await?,
        [due[1], due[2], due[3], due[4], due[0]]
    );
    Ok(())
}

/// Runs begin a minute apart, some a little sooner and some later, and take each SLO a while after
/// they began.
#[tokio::test]
async fn an_slo_is_measured_in_every_fifth_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slos = Slos::over(&pool, 2)?;
    let (_, made) = slos.project_with(5).await?;
    let first = Utc::now();
    let mut runs_of: BTreeMap<Uuid, Vec<i64>> = BTreeMap::new();
    let milliseconds_late = [0, 30, 900, 0, 12_000, -40, 700, 20_000, 0, 5, -900, 60, 0];
    for (run, late) in (0..).zip(milliseconds_late) {
        if run == 2 {
            slos.edit(made[1], json!({ "targetPercentage": 98 }), None)
                .await?;
        }
        let begins = first + Duration::minutes(run) + Duration::milliseconds(late);
        evaluate_due_slos(&slos.deps, begins).await?;
        for slo in slos.measured_since(begins).await? {
            runs_of.entry(slo).or_default().push(run);
        }
    }
    for (slo, runs) in [
        (made[0], vec![0, 5, 10]),
        // An edit had it measured at once. It goes on from there.
        (made[1], vec![0, 2, 7, 12]),
        (made[2], vec![0, 5, 10]),
        (made[3], vec![0, 5, 10]),
        (made[4], vec![0, 5, 10]),
    ] {
        assert_eq!(runs_of.remove(&slo), Some(runs));
    }
    Ok(())
}

#[tokio::test]
async fn only_an_edit_the_result_depends_on_brings_the_next_measurement_forward() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slos = Slos::over(&pool, 1)?;
    let (project, made) = slos.project_with(1).await?;
    let slo = made[0];
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color",
             "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments', 'payments', '#000000', 'System', now(), now())"#,
    )
    .bind(label)
    .bind(project)
    .execute(&pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "Monitor""#)
        .fetch_one(&pool)
        .await?;
    let list = |column: &str, add: Vec<Uuid>, remove: Vec<Uuid>| {
        let change = ListChange { add, remove };
        Some(ListChanges::from_iter([(column.to_string(), change)]))
    };
    for (columns, lists, counts) in [
        (json!({ "name": "Paying" }), None, false),
        (json!({ "description": "What a shop needs." }), None, false),
        (json!({ "labels": [{ "_id": label }] }), None, false),
        (json!({}), list("labels", vec![], vec![label]), false),
        (json!({ "targetPercentage": 99.5 }), None, true),
        (json!({ "windowDays": 7 }), None, true),
        (json!({ "windowType": "Calendar Month" }), None, true),
        (json!({ "timezone": "Europe/Berlin" }), None, true),
        (json!({ "monitors": [] }), None, true),
        (json!({}), list("monitors", vec![monitor], vec![]), true),
        (json!({ "monitors": [{ "_id": monitor }] }), None, true),
        (json!({ "isArchived": true }), None, false),
        (json!({ "isArchived": false }), None, true),
        (json!({ "isEnabled": false }), None, false),
        (json!({ "isEnabled": true }), None, true),
    ] {
        let edit = format!("{columns} {lists:?}");
        let later = (Utc::now() + Duration::minutes(4)).with_nanosecond(0);
        let later = later.ok_or("no such time")?;
        sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = $1"#)
            .bind(later)
            .execute(&pool)
            .await?;
        slos.edit(slo, columns, lists).await?;
        let next = slos.next_measurement(slo).await?;
        assert_eq!(next <= Utc::now(), counts, "{edit}: {next}");
        assert_eq!(next == later, !counts, "{edit}: {next}");
    }
    Ok(())
}
