//! Issue #18813: a network site that goes down has its alert opened, and one that is back has it
//! resolved, whatever fails and wherever the server stops while the site is rolled up. Issue
//! #20125: so has one that is deleted. Issue #20674: one that goes down while the server opens no
//! alerts by itself has its alert once the server does.

use super::{deps, device_answers, estate, run, site_status, timeline, waiting_jobs, Estate};
use crate::support::{AnyError, TestResult};
use chrono::Utc;
use ou_config::automatic_records::HELD_BACK_FOR;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_core::hooks::register_delete_and_media_hooks;
use ou_domain_core::infra_jobs::site_rollups::{RECOMPUTE_DUE_ROLLUPS, RECOMPUTE_STALE_ROLLUPS};
use ou_domain_core::network_site_rollup::{
    recompute_rollup_for_site, SiteRollupOutcome, SiteRollupWriter,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::NetworkInventoryStore;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// HQ, whose alerts are on, with everything at it up, and the server that rolls it up.
struct World {
    deps: ExecutorDeps,
    estate: Estate,
    pool: PgPool,
    _database: ou_testkit::TestPgDatabase,
}

impl World {
    /// `None` where there is no database to test on.
    async fn open() -> Result<Option<Self>, AnyError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let world = Self {
            deps: deps(&pool)?,
            estate: estate(&pool, &database).await?,
            pool,
            _database: database,
        };
        world.goes_up().await?;
        assert_eq!(world.hq().await?, (Some(world.estate.operational), None));
        Ok(Some(world))
    }

    /// The device that was down answers, and the sites are rolled up.
    async fn goes_up(&self) -> TestResult {
        device_answers(&self.pool, self.estate.down, true).await?;
        self.roll_up().await
    }

    /// The device answers no more, and the sites are rolled up.
    async fn goes_down(&self) -> TestResult {
        device_answers(&self.pool, self.estate.down, false).await?;
        self.roll_up().await
    }

    async fn sql(&self, sql: String) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
            .map(|_| ())
    }

    /// Rolls every site of the project up, as its job does: again when it failed.
    async fn roll_up(&self) -> TestResult {
        self.sql(r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = now()"#.to_string())
            .await?;
        let project = json!({ "data": { "projectId": self.estate.project } });
        if self.job(&project, 1).await?.is_err() {
            self.job(&project, 2).await??;
        }
        Ok(())
    }

    /// Runs the sites' job with `payload`, as the queue does.
    async fn job(
        &self,
        payload: &Value,
        attempt: i32,
    ) -> Result<Result<(), HandlerError>, AnyError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_core::register_executors(&mut registry, &self.deps);
        let name = RECOMPUTE_DUE_ROLLUPS;
        let spec = find_job_spec(name, false).ok_or("the catalog has the job")?;
        let ctx = WorkerJobContext::new(name, spec.queue, payload.clone(), JobDeadline::none())
            .with_attempt(attempt, 5);
        Ok(registry.resolve(spec).execute(spec, &ctx).await.map(|_| ()))
    }

    /// The jobs of what the sites owe their alerts, that run within a minute.
    async fn owed(&self) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "queue" = 'Worker' AND "status" = 'queued'
                 AND "payload" ->> 'jobName' = 'NetworkSite:RecomputeDueRollups'
                 AND "payload" -> 'data' -> 'siteAlert' IS NOT NULL
                 AND "available_at" <= now() + interval '1 minute'
               ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Runs those jobs, as whichever server takes them does.
    async fn do_what_is_owed(&self) -> TestResult {
        for payload in self.owed().await? {
            self.job(&payload, 1).await??;
            sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "payload" = $1"#)
                .bind(&payload)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// HQ's status, and the alert it names.
    async fn hq(&self) -> Result<(Option<Uuid>, Option<Uuid>), sqlx::Error> {
        site_status(&self.pool, self.estate.root).await
    }

    /// The project's alerts, the oldest first, and whether each is open.
    async fn alerts(&self) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "_id", "currentAlertStateId" IS DISTINCT FROM $1 FROM "Alert"
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.estate.resolved_state)
        .fetch_all(&self.pool)
        .await
    }

    /// Why `alert` was resolved, as its timeline says it.
    async fn why_resolved(&self, alert: Uuid) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "rootCause" FROM "AlertStateTimeline"
               WHERE "alertId" = $1 AND "alertStateId" = $2"#,
        )
        .bind(alert)
        .bind(self.estate.resolved_state)
        .fetch_one(&self.pool)
        .await
    }

    /// Deletes the sites whose `column` is `id`, as their pages do.
    async fn delete_sites(&self, column: &str, id: Uuid) -> TestResult {
        let mut hooks = PgHookRegistry::new();
        register_delete_and_media_hooks(&mut hooks)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(self.pool.clone(), None);
        let service = PgService::new(Arc::new(executor), config);
        let sites = Map::from_iter([(column.to_string(), json!(id))]);
        let table = find_table("NetworkSite").ok_or("the table of the sites")?;
        service
            .delete_by(table, DeleteBy::new(sites, InteractionProps::root()))
            .await?;
        Ok(())
    }

    async fn owners(&self, alert: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "userId" FROM "AlertOwnerUser" WHERE "alertId" = $1"#)
            .bind(alert)
            .fetch_all(&self.pool)
            .await
    }

    /// Has the first `times` writes on `table` fail that are an `event` and `when`.
    async fn fails(&self, table: &str, event: &str, when: &str, times: u8) -> TestResult {
        self.sql(format!(
            r#"DROP TRIGGER IF EXISTS "fails" ON "{table}";
               DROP SEQUENCE IF EXISTS "tries of {table}";
               CREATE SEQUENCE "tries of {table}";
               CREATE OR REPLACE FUNCTION "{table} fails"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF nextval('"tries of {table}"') <= {times} THEN
                   RAISE EXCEPTION 'this write fails';
                 END IF;
                 RETURN NEW;
               END $$;
               CREATE TRIGGER "fails" BEFORE {event} ON "{table}" FOR EACH ROW WHEN ({when})
                 EXECUTE FUNCTION "{table} fails"()"#
        ))
        .await?;
        Ok(())
    }

    /// Returns once a write waits for the lock another connection holds on `Alert`.
    async fn an_alert_waits_to_be_written(&self) -> TestResult {
        let is_waiting = r#"SELECT EXISTS (
            SELECT 1 FROM pg_locks l JOIN pg_database d ON d."oid" = l."database"
            WHERE d."datname" = current_database() AND NOT l."granted"
              AND l."relation" = '"Alert"'::regclass)"#;
        while !sqlx::query_scalar::<_, bool>(is_waiting)
            .fetch_one(&self.pool)
            .await?
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    fn writer(&self) -> SiteRollupWriter<'_> {
        SiteRollupWriter {
            service: self.deps.service.as_ref(),
            pool: &self.pool,
            alerts_disabled: false,
        }
    }
}

#[tokio::test]
async fn a_site_that_went_down_has_its_alert_whichever_write_failed() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (hq, offline, operational) = (
        world.estate.root,
        world.estate.offline,
        world.estate.operational,
    );
    let row_of_hq = format!(r#"NEW."siteId" = '{hq}'"#);
    let mut history = vec![(operational, true)];
    let mut alerts = Vec::new();
    for (table, event, when) in [
        ("NetworkSiteStatusTimeline", "INSERT", row_of_hq.as_str()),
        (
            "NetworkSite",
            r#"UPDATE OF "currentActiveAlertId""#,
            r#"NEW."currentActiveAlertId" IS NOT NULL"#,
        ),
        ("Alert", "INSERT", "TRUE"),
    ] {
        world.fails(table, event, when, 1).await?;
        world.goes_down().await?;
        world.do_what_is_owed().await?;
        let (status, alert) = world.hq().await?;
        assert_eq!(status, Some(offline), "{table}");
        let alert = alert.ok_or_else(|| format!("{table}: HQ names no alert"))?;
        alerts.push((alert, true));
        assert_eq!(world.alerts().await?, alerts, "{table}");
        assert_eq!(
            world.owners(alert).await?,
            [world.estate.owner],
            "{table}: the site's owner owns its alert"
        );

        world.goes_up().await?;
        for (_, is_open) in &mut alerts {
            *is_open = false;
        }
        assert_eq!(world.alerts().await?, alerts, "{table}");
        assert!(world.owed().await?.is_empty(), "{table}");
        history.extend([(offline, true), (operational, true)]);
    }
    if let Some((_, has_ended)) = history.last_mut() {
        *has_ended = false;
    }
    assert_eq!(timeline(&world.pool, hq).await?, history);
    Ok(())
}

/// The alert of a site that goes down while the server opens none by itself is opened once it does,
/// for the status the site has then. A site that is up again by that time has none.
#[tokio::test]
async fn a_site_that_is_still_down_has_its_alert_once_the_server_opens_alerts_again() -> TestResult
{
    let mut world = ou_testkit::or_skip!(World::open().await?);
    let opens_alerts = world.deps.clone();
    let opens_none = opens_alerts.clone().with_env(EnvSource::from_pairs([(
        "DISABLE_AUTOMATIC_ALERT_CREATION",
        "true",
    )]));
    world.deps = opens_none.clone();
    world.goes_down().await?;
    world.goes_up().await?;
    world.goes_down().await?;
    let owed = world.owed().await?;
    let [of_the_first_outage, of_this_one] = owed.as_slice() else {
        return Err(format!("not the two alerts that wait: {owed:?}").into());
    };
    world.job(of_the_first_outage, 1).await??;
    let waits = world.job(of_this_one, 1).await?;
    assert!(
        matches!(&waits, Err(HandlerError::NotItsTurn { wait, .. }) if *wait == HELD_BACK_FOR),
        "{waits:?}"
    );
    let (status, alert) = world.hq().await?;
    assert_eq!(status, Some(world.estate.offline));
    let alert = alert.ok_or("HQ names the alert that is owed")?;
    assert!(world.alerts().await?.is_empty());
    let degraded = format!(
        r#"UPDATE "NetworkSite" SET "currentMonitorStatusId" =
             (SELECT "_id" FROM "MonitorStatus" WHERE "name" = 'Degraded')
           WHERE "_id" = '{}'"#,
        world.estate.root
    );
    world.sql(degraded).await?;

    world.deps = opens_alerts;
    world.do_what_is_owed().await?;
    assert_eq!(world.alerts().await?, [(alert, true)]);
    let title: String = sqlx::query_scalar(r#"SELECT "title" FROM "Alert""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(title, "Network site HQ is Degraded");
    assert_eq!(world.owners(alert).await?, [world.estate.owner]);

    // One that is open is resolved whatever the server opens.
    world.deps = opens_none;
    world.goes_up().await?;
    assert_eq!(world.alerts().await?, [(alert, false)]);
    Ok(())
}

/// A rollup that fails is made again within seconds, also when the database was gone for the note
/// that the site is due as well.
#[tokio::test]
async fn a_rollup_that_failed_is_not_left_to_the_next_sweep() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let row_of_hq = format!(r#"NEW."siteId" = '{}'"#, world.estate.root);
    let table = "NetworkSiteStatusTimeline";
    device_answers(&world.pool, world.estate.down, false).await?;
    let due = |when: &str| format!(r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = {when}"#);

    world.fails(table, "INSERT", &row_of_hq, 1).await?;
    world.sql(due("now()")).await?;
    run(&world.deps, RECOMPUTE_STALE_ROLLUPS, json!({})).await?;
    assert_eq!(world.hq().await?, (Some(world.estate.operational), None));
    assert_eq!(waiting_jobs(&world.pool, world.estate.project).await?, 1);

    world.fails(table, "INSERT", &row_of_hq, 1).await?;
    world.sql(due("now()")).await?;
    let project = json!({ "data": { "projectId": world.estate.project } });
    let failed = world.job(&project, 1).await?;
    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    world.sql(due("now() + interval '4 minutes'")).await?;
    world.job(&project, 2).await??;
    assert_eq!(world.hq().await?.0, Some(world.estate.offline));
    assert_eq!(world.alerts().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_alert_that_a_stopped_server_did_not_open_is_opened_by_another() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    device_answers(&world.pool, world.estate.down, false).await?;
    let mut holds_alerts = world.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Alert" IN SHARE MODE"#)
        .execute(&mut *holds_alerts)
        .await?;
    let writer = world.writer();
    tokio::select! {
        ran = recompute_rollup_for_site(&writer, world.estate.root, Utc::now()) => {
            return Err(format!("the server got past the alert: {ran:?}").into());
        }
        waits = world.an_alert_waits_to_be_written() => waits?,
    }
    holds_alerts.rollback().await?;

    let (status, alert) = world.hq().await?;
    assert_eq!(status, Some(world.estate.offline));
    let alert = alert.ok_or("HQ names the alert that is to be opened")?;
    assert!(world.alerts().await?.is_empty());
    world.do_what_is_owed().await?;
    assert_eq!(world.alerts().await?, [(alert, true)]);
    assert_eq!(world.owners(alert).await?, [world.estate.owner]);
    Ok(())
}

#[tokio::test]
async fn an_outage_has_one_alert_whoever_opens_it_and_however_often() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world.fails("Alert", "INSERT", "TRUE", 2).await?;
    world.goes_down().await?;
    let owed = world.owed().await?;
    let [owed] = owed.as_slice() else {
        return Err(format!("one alert is owed, not {owed:?}").into());
    };
    // What fails is no attempt of the job's, and comes again within a minute.
    let again = world.job(owed, 1).await?;
    let comes_again = matches!(
        &again,
        Err(HandlerError::NotItsTurn { wait, .. }) if *wait <= Duration::from_secs(60)
    );
    assert!(comes_again, "{again:?}");
    assert!(world.alerts().await?.is_empty());

    // Two servers at once, one of them again, and the next look at the site.
    let (one, other) = tokio::join!(world.job(owed, 1), world.job(owed, 1));
    one??;
    other??;
    world.job(owed, 1).await??;
    world.roll_up().await?;
    let alert = world.hq().await?.1.ok_or("HQ names its alert")?;
    assert_eq!(world.alerts().await?, [(alert, true)]);

    // From Offline to Degraded it is the same outage.
    world
        .sql(format!(
            r#"UPDATE "NetworkDevice" SET "monitoringMethod" = 'Monitor', "currentMonitorStatusId" =
                 (SELECT "_id" FROM "MonitorStatus" WHERE "name" = 'Degraded')
               WHERE "_id" = '{}'"#,
            world.estate.down
        ))
        .await?;
    world.roll_up().await?;
    let (status, named) = world.hq().await?;
    assert_ne!(status, Some(world.estate.offline));
    assert_ne!(status, Some(world.estate.operational));
    assert_eq!(named, Some(alert));
    assert_eq!(world.alerts().await?, [(alert, true)]);
    Ok(())
}

#[tokio::test]
async fn a_site_that_recovers_while_its_alert_is_opened_leaves_none_open() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (hq, writer) = (world.estate.root, world.writer());
    // Before its alert could be opened: nobody is told of what is over.
    world.fails("Alert", "INSERT", "TRUE", 1).await?;
    world.goes_down().await?;
    assert_eq!(world.owed().await?.len(), 1);
    world.goes_up().await?;
    world.do_what_is_owed().await?;
    assert!(world.alerts().await?.is_empty());

    // While it is being written.
    device_answers(&world.pool, world.estate.down, false).await?;
    let mut holds_alerts = world.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Alert" IN SHARE MODE"#)
        .execute(&mut *holds_alerts)
        .await?;
    let recovers = async {
        world.an_alert_waits_to_be_written().await?;
        device_answers(&world.pool, world.estate.down, true).await?;
        let recovered = recompute_rollup_for_site(&writer, hq, Utc::now()).await?;
        holds_alerts.rollback().await?;
        Ok::<_, AnyError>(recovered)
    };
    let (went_down, recovered) =
        tokio::join!(recompute_rollup_for_site(&writer, hq, Utc::now()), recovers);
    assert_eq!(
        (went_down?, recovered?),
        (
            SiteRollupOutcome::Changed(world.estate.offline),
            SiteRollupOutcome::Changed(world.estate.operational)
        )
    );
    assert_eq!(world.hq().await?.1, None);
    let is_open: Vec<bool> = world.alerts().await?.iter().map(|alert| alert.1).collect();
    assert_eq!(is_open, [false]);
    assert!(world.owed().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_resolve_that_failed_is_made_good_beside_the_next_outage() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world.goes_down().await?;
    let first = world.hq().await?.1.ok_or("HQ names its alert")?;
    let resolves = format!(r#"NEW."alertStateId" = '{}'"#, world.estate.resolved_state);
    world
        .fails("AlertStateTimeline", "INSERT", &resolves, 1)
        .await?;
    world.goes_up().await?;
    assert_eq!(world.alerts().await?, [(first, true)]);

    world.goes_down().await?;
    let second = world.hq().await?.1.ok_or("HQ names its next alert")?;
    assert_eq!(world.alerts().await?, [(first, true), (second, true)]);
    world.do_what_is_owed().await?;
    assert_eq!(world.alerts().await?, [(first, false), (second, true)]);
    assert_eq!(world.hq().await?.1, Some(second));
    Ok(())
}

/// What an earlier version left half-written: the site is up, and names the alert of its last
/// outage still.
#[tokio::test]
async fn an_alert_left_over_from_an_outage_that_is_over_holds_nothing_up() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let is_up_already = format!(
        r#"UPDATE "NetworkSite" SET "currentMonitorStatusId" = '{}'"#,
        world.estate.operational
    );
    // It is resolved with the next look.
    world.goes_down().await?;
    world.sql(is_up_already.clone()).await?;
    world.goes_up().await?;
    assert_eq!(world.hq().await?.1, None);
    let mut alerts = world.alerts().await?;
    assert_eq!(
        alerts.iter().map(|alert| alert.1).collect::<Vec<_>>(),
        [false]
    );

    // One that somebody resolved or deleted, as either version left it, keeps no other from being
    // opened at the next outage.
    let resolved = format!(
        r#""currentAlertStateId" = '{}'"#,
        world.estate.resolved_state
    );
    for by_hand in [resolved.as_str(), r#""deletedAt" = now()"#] {
        for is_left_over in [false, true] {
            world.goes_down().await?;
            let alert = world.hq().await?.1.ok_or("HQ names its alert")?;
            assert!(!alerts.iter().any(|(before, _)| *before == alert));
            let change = format!(r#"UPDATE "Alert" SET {by_hand} WHERE "_id" = '{alert}'"#);
            world.sql(change).await?;
            if is_left_over {
                world.sql(is_up_already.clone()).await?;
            } else {
                world.goes_up().await?;
                assert_eq!(world.hq().await?.1, None);
            }

            world.goes_down().await?;
            let next = world.hq().await?.1.ok_or("HQ names its next alert")?;
            assert_ne!(next, alert, "{by_hand}");
            assert_eq!(world.alerts().await?.last(), Some(&(next, true)));
            world.goes_up().await?;
            alerts = world.alerts().await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn alerting_switched_on_or_off_during_an_outage_counts_from_the_next_change() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let alerts_are = |on: bool| {
        format!(
            r#"UPDATE "NetworkSite" SET "shouldAlertWhenUnhealthy" = {on} WHERE "_id" = '{}'"#,
            world.estate.root
        )
    };
    world.sql(alerts_are(false)).await?;
    world.goes_down().await?;
    world.sql(alerts_are(true)).await?;
    world.roll_up().await?;
    assert_eq!(world.hq().await?, (Some(world.estate.offline), None));
    assert!(world.alerts().await?.is_empty());

    // Switched off before its alert could be opened, a site opens none.
    world.goes_up().await?;
    world.fails("Alert", "INSERT", "TRUE", 1).await?;
    world.goes_down().await?;
    world.sql(alerts_are(false)).await?;
    world.do_what_is_owed().await?;
    assert_eq!(world.hq().await?, (Some(world.estate.offline), None));
    assert!(world.alerts().await?.is_empty());

    world.sql(alerts_are(true)).await?;
    world.goes_up().await?;
    world.goes_down().await?;
    let alert = world.hq().await?.1.ok_or("HQ names its alert")?;
    assert_eq!(world.alerts().await?, [(alert, true)]);
    Ok(())
}

#[tokio::test]
async fn a_deleted_site_has_its_alert_resolved_also_when_that_fails_at_first() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world.goes_down().await?;
    let alert = world.hq().await?.1.ok_or("HQ names its alert")?;
    world
        .delete_sites("projectId", world.estate.project)
        .await?;

    world
        .fails("AlertStateTimeline", "INSERT", "TRUE", 1)
        .await?;
    let owed = world.owed().await?;
    assert_eq!(owed.len(), 1);
    assert!(world.job(&owed[0], 1).await?.is_err());
    assert_eq!(world.alerts().await?, [(alert, true)]);
    world.do_what_is_owed().await?;
    assert_eq!(world.alerts().await?, [(alert, false)]);
    assert_eq!(
        world.why_resolved(alert).await?,
        "Network site **HQ** was deleted. Nothing checks the site any more, so this alert was resolved."
    );
    Ok(())
}

#[tokio::test]
async fn a_site_that_is_deleted_while_its_alert_is_opened_leaves_none_open() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let (hq, writer) = (world.estate.root, world.writer());
    device_answers(&world.pool, world.estate.down, false).await?;
    let mut holds_alerts = world.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Alert" IN SHARE MODE"#)
        .execute(&mut *holds_alerts)
        .await?;
    let is_deleted = async {
        world.an_alert_waits_to_be_written().await?;
        world
            .delete_sites("projectId", world.estate.project)
            .await?;
        // There is no alert to resolve yet.
        world.do_what_is_owed().await?;
        holds_alerts.rollback().await?;
        Ok::<_, AnyError>(())
    };
    let (went_down, is_deleted) = tokio::join!(
        recompute_rollup_for_site(&writer, hq, Utc::now()),
        is_deleted
    );
    is_deleted?;
    assert_eq!(went_down?, SiteRollupOutcome::Changed(world.estate.offline));
    let alerts = world.alerts().await?;
    assert_eq!(alerts.len(), 1);
    let (alert, is_open) = alerts[0];
    assert!(!is_open);
    assert_eq!(
        world.why_resolved(alert).await?,
        "The network site was deleted while this alert was being opened. Nothing checks the site any more, so this alert was resolved."
    );
    Ok(())
}

#[tokio::test]
async fn a_site_that_is_deleted_as_an_empty_one_has_its_alert_resolved() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    world.goes_down().await?;
    let alert = world.hq().await?.1.ok_or("HQ names its alert")?;
    // The store below it goes, whose devices are at no site then, and nothing rolls HQ up before
    // it goes too.
    world.delete_sites("_id", world.estate.child).await?;
    let (project, hq) = (world.estate.project, world.estate.root);
    let deleted = PgCoreStore::new(world.pool.clone())
        .delete_empty_network_sites(&project.to_string(), &[hq.to_string()])
        .await?;
    assert_eq!(deleted, [hq.to_string()]);
    world.do_what_is_owed().await?;
    assert_eq!(world.alerts().await?, [(alert, false)]);
    Ok(())
}
