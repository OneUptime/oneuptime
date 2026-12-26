//! A new monitor is never there without the probes it was given, and gets its first status, its
//! owners and labels, and its places on status pages and SLOs, also where its server stops in the
//! middle of the create or a step of it fails for a moment (#18851), over a real PostgreSQL.

use super::cut_creates_pg::{assert_none, differences, service_on, Acme, Server};
use super::failed_starts_pg::looking_away_first;
use super::quiet_alerts_pg::{on_a_deep_stack, TestResult};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{CreateBy, DeleteBy, InteractionProps, PgRow};
use ou_workers::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer,
};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitor_status_timelines::keep_current_state_consistent;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

/// What every new monitor is called.
const NAME: &str = "Payments API";

/// The tables a create goes to once the monitor and its probes are there, in its order.
const STEPS: [&str; 8] = [
    "MonitorStatusTimeline",
    "MonitorOwnerUser",
    "MonitorOwnerTeam",
    "MonitorLabelRule",
    "MonitorOwnerRule",
    "ServiceLevelObjectiveMonitorRule",
    "StatusPageMonitorRule",
    "StatusPageResource",
];

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A project whose rules give every new monitor a label and owners and, by that label, a place on
/// a status page and in an SLO. `Oslo` checks new monitors, `Lima` those it is picked for.
async fn project(pool: &PgPool) -> TestResult<Acme> {
    let mut acme = Acme::seed(pool, false).await?;
    for (name, is_default) in [("Oslo", true), ("Lima", false)] {
        let probe = json!({
            "key": Uuid::new_v4(),
            "probeVersion": "1.0.0",
            "isGlobalProbe": false,
            "shouldAutoEnableProbeOnNewMonitors": is_default,
        });
        acme.add(pool, "Probe", name, probe).await?;
    }
    let table = "MonitorLabelRule";
    let rule = acme.add(pool, table, table, json!({})).await?;
    acme.put_on(pool, "MonitorLabelRuleLabelToAdd", rule, "payments")
        .await?;
    let table = "MonitorOwnerRule";
    let rule = acme.add(pool, table, table, json!({})).await?;
    acme.put_on(pool, "MonitorOwnerRuleOwnerUser", rule, "Omar")
        .await?;
    acme.put_on(pool, "MonitorOwnerRuleOwnerTeam", rule, "Platform")
        .await?;
    let page = acme.add(pool, "StatusPage", "The page", json!({})).await?;
    let table = "StatusPageMonitorRule";
    let of_page = json!({ "statusPageId": page, "isEnabled": true });
    let rule = acme.add(pool, table, table, of_page).await?;
    acme.put_on(pool, "StatusPageMonitorRuleMonitorLabel", rule, "payments")
        .await?;
    let slo = json!({ "targetPercentage": 99.9 });
    let slo = acme
        .add(pool, "ServiceLevelObjective", "The SLO", slo)
        .await?;
    let table = "ServiceLevelObjectiveMonitorRule";
    let of_slo = json!({ "serviceLevelObjectiveId": slo, "isEnabled": true });
    let rule = acme.add(pool, table, table, of_slo).await?;
    let labels = "ServiceLevelObjectiveMonitorRuleMonitorLabel";
    acme.put_on(pool, labels, rule, "payments").await?;
    Ok(acme)
}

/// A create of Maya's, with nothing picked on its form.
fn plain(acme: &Acme) -> CreateBy {
    let monitor = json!({
        "projectId": acme.project,
        "name": NAME,
        "monitorType": "Website",
    });
    CreateBy::new(row(monitor), acme.maya())
}

/// The same with probes and owners picked.
fn picked(acme: &Acme) -> CreateBy {
    let mut create_by = plain(acme);
    create_by.misc_data_props = row(json!({
        "probes": [acme.id_of("Oslo"), acme.id_of("Lima")],
        "ownerUsers": [acme.id_of("Lena")],
        "ownerTeams": [acme.id_of("Payments")],
    }));
    create_by
}

/// What the project holds after a create that came to its end.
async fn after_a_whole(
    server: &Server,
    create: fn(&Acme) -> CreateBy,
) -> TestResult<(Acme, Vec<String>)> {
    let acme = project(&server.pool).await?;
    let table = find_table("Monitor").ok_or("no table")?;
    server.service.create_with(table, create(&acme)).await?;
    server.follow_up().await?;
    let contents = server.contents(&acme).await?;
    Ok((acme, contents))
}

/// Where the project does not hold what is `expected` once the monitor's job ran, and once the
/// same job ran again.
async fn after_its_job(server: &Server, acme: &Acme, expected: &[String]) -> TestResult<String> {
    let jobs = server.waiting_jobs().await?;
    for (jobs, when) in [(&[][..], "once"), (&jobs[..], "twice")] {
        server.queue_again(jobs).await?;
        server.follow_up().await?;
        let differences = differences(expected, &server.contents(acme).await?);
        if !differences.is_empty() {
            return Ok(format!("its job ran {when}:\n{differences}"));
        }
    }
    Ok(String::new())
}

/// The monitor that the create wrote.
async fn monitor_of(server: &Server, acme: &Acme) -> TestResult<Option<Uuid>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "_id" FROM "Monitor" WHERE "projectId" = $1 AND "name" = $2"#)
            .bind(acme.project)
            .bind(NAME)
            .fetch_optional(&server.pool)
            .await?,
    )
}

/// The probes that check it, by name.
async fn probes_of(server: &Server, monitor: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT p."name"::text FROM "MonitorProbe" mp JOIN "Probe" p ON p."_id" = mp."probeId"
           WHERE mp."monitorId" = $1 AND mp."isEnabled" AND mp."nextPingAt" <= NOW() ORDER BY 1"#,
    )
    .bind(monitor)
    .fetch_all(&server.pool)
    .await?)
}

/// Has every statement of a server that looks away first which names a column of `table` fail, or
/// find it again.
async fn hide(pool: &PgPool, table: &str, is_hidden: bool) -> TestResult {
    let sql = if is_hidden {
        format!(r#"CREATE TABLE away."{table}" ()"#)
    } else {
        format!(r#"DROP TABLE away."{table}""#)
    };
    sqlx::query(AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

#[test]
fn no_monitor_is_there_without_its_probes_and_the_job_that_finishes_it() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        for step in ["MonitorProbe", "ou_jobs"] {
            let acme = project(&server.pool).await?;
            server
                .stop_over(&acme, "Monitor", picked(&acme), step)
                .await?;
            assert_eq!(monitor_of(&server, &acme).await?, None, "{step}");
        }
        // Once it is there it is checked, whatever its server does next.
        let acme = project(&server.pool).await?;
        server
            .stop_over(&acme, "Monitor", picked(&acme), "MonitorStatusTimeline")
            .await?;
        let monitor = monitor_of(&server, &acme).await?.ok_or("no monitor")?;
        assert_eq!(probes_of(&server, monitor).await?, ["Lima", "Oslo"]);
        Ok(())
    })
}

#[test]
fn a_monitor_is_finished_wherever_its_server_stopped() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let (_, expected) = after_a_whole(&server, picked).await?;
        let mut wrong = Vec::new();
        for step in STEPS {
            let acme = project(&server.pool).await?;
            server
                .stop_over(&acme, "Monitor", picked(&acme), step)
                .await
                .map_err(|error| format!("stopped at {step}: {error}"))?;
            let differences = after_its_job(&server, &acme, &expected).await?;
            if !differences.is_empty() {
                wrong.push(format!("stopped at {step}, {differences}"));
            }
        }
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_of_a_monitors_create_that_fails_is_done_seconds_later() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let (_, expected) = after_a_whole(&server, picked).await?;
        sqlx::query("CREATE SCHEMA IF NOT EXISTS away")
            .execute(&server.pool)
            .await?;
        let failing = service_on(&looking_away_first(&server.pool))?;
        let table = find_table("Monitor").ok_or("no table")?;
        let mut wrong = Vec::new();
        for step in STEPS {
            let acme = project(&server.pool).await?;
            hide(&server.pool, step, true).await?;
            let created = failing.create_with(table, picked(&acme)).await;
            hide(&server.pool, step, false).await?;
            created.map_err(|error| format!("{step} failed: {error}"))?;
            let is_due: Option<bool> = sqlx::query_scalar(
                r#"SELECT bool_and("available_at" < NOW() + INTERVAL '10 seconds') FROM "ou_jobs"
                   WHERE "status" = 'queued' AND "payload"->>'jobName' = 'RecordCreatedFollowUp'"#,
            )
            .fetch_one(&server.pool)
            .await?;
            if is_due != Some(true) {
                wrong.push(format!(
                    "{step} failed, and its job runs in seconds: {is_due:?}"
                ));
            }
            let differences = after_its_job(&server, &acme, &expected).await?;
            if !differences.is_empty() {
                wrong.push(format!("{step} failed, {differences}"));
            }
        }
        assert_none(&wrong);

        // Without its probes it is not created, and whoever asked for it hears so.
        for step in ["Probe", "MonitorProbe"] {
            let acme = project(&server.pool).await?;
            hide(&server.pool, step, true).await?;
            let created = failing.create_with(table, picked(&acme)).await;
            hide(&server.pool, step, false).await?;
            assert!(created.is_err(), "{step}: {created:?}");
            assert_eq!(monitor_of(&server, &acme).await?, None, "{step}");
        }
        Ok(())
    })
}

/// Somebody who takes the probes off before the rest of the create is done keeps that.
#[test]
fn probes_that_were_taken_off_meanwhile_stay_off() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let acme = project(&server.pool).await?;
        server
            .stop_over(&acme, "Monitor", picked(&acme), "MonitorStatusTimeline")
            .await?;
        let monitor = monitor_of(&server, &acme).await?.ok_or("no monitor")?;
        let probes = row(json!({ "monitorId": monitor }));
        let table = find_table("MonitorProbe").ok_or("no table")?;
        let taken_off = server
            .service
            .delete_by(table, DeleteBy::new(probes, acme.maya()))
            .await?;
        assert_eq!(taken_off, 2);

        server.follow_up().await?;
        assert_eq!(probes_of(&server, monitor).await?, [""; 0]);
        let (is_unchecked, statuses): (Option<bool>, i64) = sqlx::query_as(
            r#"SELECT "isNoProbeEnabledOnThisMonitor",
                      (SELECT COUNT(*) FROM "MonitorStatusTimeline" WHERE "monitorId" = $1)
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&server.pool)
        .await?;
        assert_eq!((is_unchecked, statuses), (Some(true), 1));
        Ok(())
    })
}

/// A probe may find a new monitor offline before its history has begun.
#[test]
fn its_history_begins_with_the_status_it_was_created_in() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let acme = project(&server.pool).await?;
        server
            .stop_over(&acme, "Monitor", picked(&acme), "MonitorStatusTimeline")
            .await?;
        let monitor = monitor_of(&server, &acme).await?.ok_or("no monitor")?;
        let offline = row(json!({
            "projectId": acme.project,
            "monitorId": monitor,
            "monitorStatusId": acme.id_of("Offline"),
        }));
        let history = find_table("MonitorStatusTimeline").ok_or("no table")?;
        let by = InteractionProps::root();
        server
            .service
            .create_with(history, CreateBy::new(offline, by))
            .await?;

        server.follow_up().await?;
        let statuses: Vec<(Uuid, bool, bool)> = sqlx::query_as(
            r#"SELECT t."monitorStatusId", t."endsAt" IS NULL,
                      t."startsAt" = date_trunc('milliseconds', m."createdAt")
               FROM "MonitorStatusTimeline" t JOIN "Monitor" m ON m."_id" = t."monitorId"
               WHERE m."_id" = $1 ORDER BY t."startsAt""#,
        )
        .bind(monitor)
        .fetch_all(&server.pool)
        .await?;
        let expected = [
            (acme.id_of("Operational"), false, true),
            (acme.id_of("Offline"), true, false),
        ];
        assert_eq!(statuses, expected);
        let now: Uuid = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(now, acme.id_of("Offline"));
        Ok(())
    })
}

/// A server before this one wrote a monitor's probes after it, and kept nothing of its create.
#[test]
fn a_create_that_a_server_before_left_is_finished_too() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let (_, expected) = after_a_whole(&server, plain).await?;
        for were_taken_off in [false, true] {
            let acme = project(&server.pool).await?;
            server
                .stop_over(&acme, "Monitor", picked(&acme), "MonitorStatusTimeline")
                .await?;
            let monitor = monitor_of(&server, &acme).await?.ok_or("no monitor")?;
            sqlx::query(r#"DELETE FROM "MonitorProbe" WHERE "monitorId" = $1"#)
                .bind(monitor)
                .execute(&server.pool)
                .await?;
            sqlx::query(
                r#"UPDATE "Monitor" SET "isNoProbeEnabledOnThisMonitor" = $2 WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .bind(were_taken_off)
            .execute(&server.pool)
            .await?;
            sqlx::query(r#"UPDATE "ou_jobs" SET "payload" = "payload" #- '{data,create}'"#)
                .execute(&server.pool)
                .await?;
            if were_taken_off {
                server.follow_up().await?;
                assert_eq!(probes_of(&server, monitor).await?, [""; 0]);
            } else {
                let differences = after_its_job(&server, &acme, &expected).await?;
                assert_eq!(differences, "");
                assert_eq!(probes_of(&server, monitor).await?, ["Oslo"]);
            }
        }
        Ok(())
    })
}

/// A monitor that such a server left without its job stood half made until now. The daily look finds
/// it by its feed, which does not say that it was created. The rest is done without a word in the
/// channels, and once.
#[test]
fn a_monitor_left_half_made_long_ago_is_finished() -> TestResult {
    on_a_deep_stack(|| async {
        let server = ou_testkit::or_skip!(Server::start().await?);
        let (_, expected) = after_a_whole(&server, plain).await?;
        let channels = Arc::new(RecordedChannels::default());
        let cache = Arc::new(LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(server.pool.clone(), Arc::clone(&server.service), cache)
            .with_workspace_messaging(channels.clone());
        let consumer =
            RecordCreatedFollowUpConsumer::new(deps.clone(), FollowUpHandlerKind::RecordCreated);
        let ctx =
            |queue, payload| WorkerJobContext::new("a job", queue, payload, JobDeadline::none());
        // Its history was given back, and begins with the status that OneUptime recorded again.
        let but_its_history = |mut contents: Vec<String>| {
            contents.retain(|line| !line.starts_with("MonitorStatusTimeline"));
            contents
        };
        let expected = but_its_history(expected);

        for were_taken_off in [false, true] {
            let acme = project(&server.pool).await?;
            server
                .stop_over(&acme, "Monitor", picked(&acme), "MonitorStatusTimeline")
                .await?;
            let monitor = monitor_of(&server, &acme).await?.ok_or("no monitor")?;
            for sql in [
                r#"DELETE FROM "ou_jobs" WHERE $1::uuid IS NOT NULL"#,
                r#"DELETE FROM "MonitorProbe" WHERE "monitorId" = $1"#,
                r#"UPDATE "Monitor" SET "createdAt" = NOW() - INTERVAL '3 days' WHERE "_id" = $1"#,
                r#"UPDATE "MonitorFeed" SET "createdAt" = NOW() - INTERVAL '9 days' WHERE "monitorId" <> $1"#,
            ] {
                sqlx::query(sql).bind(monitor).execute(&server.pool).await?;
            }
            sqlx::query(
                r#"UPDATE "Monitor" SET "isNoProbeEnabledOnThisMonitor" = $2 WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .bind(were_taken_off)
            .execute(&server.pool)
            .await?;

            let looks = ctx(QueueName::Worker, json!({}));
            keep_current_state_consistent(&deps, &looks)
                .await
                .map_err(|error| error.to_string())?;
            // Told again what it was told once it is done: it has nothing to do then.
            for is_left in [true, false] {
                let jobs = server.waiting_jobs().await?;
                let [job] = jobs.as_slice() else {
                    return Err(format!("{jobs:?}").into());
                };
                let data = &job["data"];
                assert_eq!(data["recordId"], json!(monitor));
                assert_eq!(data["isQuiet"], json!(true));
                assert_eq!(data.get("create").is_some(), is_left, "{data}");
                consumer
                    .run(ctx(QueueName::RecordCreatedFollowUp, job.clone()))
                    .await
                    .map_err(|error| error.to_string())?;
                let probes: &[&str] = if were_taken_off { &[] } else { &["Oslo"] };
                assert_eq!(probes_of(&server, monitor).await?, probes);
                if !were_taken_off {
                    let contents = but_its_history(server.contents(&acme).await?);
                    assert_eq!(differences(&expected, &contents), "");
                }
            }
            assert!(channels.take().is_empty());

            sqlx::query(r#"DELETE FROM "ou_jobs""#)
                .execute(&server.pool)
                .await?;
            keep_current_state_consistent(&deps, &looks)
                .await
                .map_err(|error| error.to_string())?;
            assert!(server.waiting_jobs().await?.is_empty());
        }
        Ok(())
    })
}
