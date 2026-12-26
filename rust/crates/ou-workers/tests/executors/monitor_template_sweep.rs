//! `MonitorTemplate:SweepTemplateChanges`: a change of monitors' template that has gone
//! quiet is picked up where it stopped, up to three times, and one that cannot go on fails
//! saying what was kept, as Node's `MonitorTemplateChangeRunner.sweep` does. And
//! `MonitorTemplate:RunTemplateChanges`, which runs a project's changes one after another.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::stop_template_change;
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::future::Future;
use std::time::Duration;
use tokio::time::sleep;
use uuid::Uuid;

const JOB: &str = "MonitorTemplate:SweepTemplateChanges";
const RUN_JOB: &str = "MonitorTemplate:RunTemplateChanges";

async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Templates', $1) RETURNING _id"#,
    )
    .bind(format!("templates-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A change of three monitors, `processed` of them dealt with, last written `quiet`
/// minutes ago and asked for `age` minutes ago.
async fn change(
    pool: &PgPool,
    project: Uuid,
    status: &str,
    resume_count: i32,
    processed: usize,
    quiet: i64,
    age: i64,
) -> Result<(Uuid, Vec<String>), sqlx::Error> {
    let monitors: Vec<String> = (0..3).map(|_| Uuid::new_v4().to_string()).collect();
    let lines: Vec<Value> = monitors
        .iter()
        .take(processed)
        .map(|id| json!({ "monitorId": id, "outcome": "changed" }))
        .collect();
    let id = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", status, settings, "monitorIds", results, progress,
              "resumeCount", "createdAt", "updatedAt")
           VALUES (1, $1, $2, '{}'::jsonb, $3, $4, $5, $6, $7, $8) RETURNING _id"#,
    )
    .bind(project)
    .bind(status)
    .bind(json!(monitors))
    .bind(json!({ "lines": lines, "processedCount": processed }))
    .bind(json!({ "total": 3, "processed": processed, "changed": processed, "notReached": 0 }))
    .bind(resume_count)
    .bind(Utc::now() - ChronoDuration::minutes(age))
    .bind(Utc::now() - ChronoDuration::minutes(quiet))
    .fetch_one(pool)
    .await?;
    Ok((id, monitors))
}

/// The job queued to run `change` again, if any.
async fn queued_run(pool: &PgPool, change: Uuid) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT payload FROM "ou_jobs"
           WHERE idempotency_key = $1 AND status = 'queued'"#,
    )
    .bind(format!("monitor-template-change:{change}"))
    .fetch_optional(pool)
    .await
}

struct Change {
    status: String,
    error: Option<String>,
    resume_count: i32,
    results: Value,
    progress: Value,
    completed_at: Option<DateTime<Utc>>,
}

async fn read(pool: &PgPool, change: Uuid) -> Result<Change, sqlx::Error> {
    let (status, error, resume_count, results, progress, completed_at) = sqlx::query_as(
        r#"SELECT status, error, "resumeCount", results, progress, "completedAt"
           FROM "MonitorTemplateChange" WHERE _id = $1"#,
    )
    .bind(change)
    .fetch_one(pool)
    .await?;
    Ok(Change {
        status,
        error,
        resume_count,
        results,
        progress,
        completed_at,
    })
}

/// A Running change no worker has written to for five minutes is picked up again where it
/// stopped, its resumes counted; one written to a minute ago is still running, and is left.
/// A Queued change whose job never ran is queued again.
#[tokio::test]
async fn a_change_gone_quiet_is_picked_up_where_it_stopped() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let (stalled, _) = change(&pool, project, "Running", 1, 1, 10, 30).await?;
    let (running, _) = change(&pool, project, "Running", 0, 1, 1, 30).await?;
    let (waiting, _) = change(&pool, project, "Queued", 0, 0, 5, 5).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);
    let picked = read(&pool, stalled).await?;
    assert_eq!(picked.status, "Running");
    assert_eq!(picked.resume_count, 2);
    let job = queued_run(&pool, stalled)
        .await?
        .ok_or("the stalled change is queued")?;
    assert_eq!(job["jobName"], "MonitorTemplate:RunTemplateChanges");
    assert_eq!(job["data"]["monitorTemplateChangeId"], stalled.to_string());
    assert_eq!(job["data"]["projectId"], project.to_string());
    assert!(queued_run(&pool, waiting).await?.is_some());
    assert!(queued_run(&pool, running).await?.is_none());
    assert_eq!(read(&pool, running).await?.resume_count, 0);
    Ok(())
}

/// A change picked up three times already, or one that waited six hours to start, fails:
/// every monitor it did not reach is listed as not reached, and it says what was kept.
#[tokio::test]
async fn a_change_that_cannot_go_on_fails_saying_what_was_kept() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let (worn, monitors) = change(&pool, project, "Running", 3, 1, 10, 60).await?;
    let (old, _) = change(&pool, project, "Queued", 0, 0, 400, 400).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 0, "{}", result.summary);
    let failed = read(&pool, worn).await?;
    assert_eq!(failed.status, "Failed");
    assert_eq!(
        failed.error.as_deref(),
        Some("The change stopped before it finished, more often than it is picked up again. What it changed is kept: retry the monitors it did not reach.")
    );
    assert!(failed.completed_at.is_some());
    assert_eq!(failed.results["processedCount"], 3);
    assert_eq!(
        failed.results["lines"],
        json!([
            { "monitorId": monitors[0], "outcome": "changed" },
            { "monitorId": monitors[1], "outcome": "notReached", "reason": "The change stopped before it finished." },
            { "monitorId": monitors[2], "outcome": "notReached", "reason": "The change stopped before it finished." },
        ])
    );
    assert_eq!(failed.progress["total"], 3);
    assert_eq!(failed.progress["processed"], 3);
    assert_eq!(failed.progress["changed"], 1);
    assert_eq!(failed.progress["notReached"], 2);
    assert!(queued_run(&pool, worn).await?.is_none());

    let waited = read(&pool, old).await?;
    assert_eq!(waited.status, "Failed");
    assert_eq!(
        waited.error.as_deref(),
        Some("The change waited too long to start. Nothing was changed: start it again.")
    );
    assert_eq!(waited.progress["notReached"], 3);
    Ok(())
}

async fn run_template_change_job(
    deps: &ExecutorDeps,
    project_id: Uuid,
    change_id: Uuid,
) -> Result<u64, ou_workers::cron::HandlerError> {
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let Some(spec) = find_job_spec(RUN_JOB, false) else {
        return Err(ou_workers::cron::HandlerError::Failed(
            "catalog missing MonitorTemplate:RunTemplateChanges".to_string(),
        ));
    };
    let ctx = WorkerJobContext::new(
        RUN_JOB,
        spec.queue,
        json!({
            "jobName": RUN_JOB,
            "data": {
                "projectId": project_id.to_string(),
                "monitorTemplateChangeId": change_id.to_string(),
            }
        }),
        JobDeadline::none(),
    );
    let res = registry.resolve(spec).execute(spec, &ctx).await?;
    Ok(res.records_processed)
}

async fn insert_template_and_monitor(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Operational', $2, '#00ff00', true, 1) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("op-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;

    let template_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" (version, "projectId", "templateName", slug, "monitorType", "monitoringInterval")
           VALUES (1, $1, 'API Template', $2, 'Website', '* * * * *') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("tpl-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;

    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout', $2, 'Website', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("mon-{}", Uuid::new_v4().simple()))
    .bind(status_id)
    .fetch_one(pool)
    .await?;

    Ok((template_id, monitor_id))
}

async fn insert_owner_user(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, name, slug)
           VALUES (1, $1, 'Project Owner', $2) RETURNING _id"#,
    )
    .bind(format!("owner-{}@example.test", Uuid::new_v4().simple()))
    .bind(format!("owner-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Owners', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("owners-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', false)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    Ok(user_id)
}

/// Concurrent `MonitorTemplate:RunTemplateChanges` runs for the same change ID
/// are serialized by the PostgreSQL advisory lock and `status` guard so exactly
/// ONE worker claims and executes the rollout, while an active `Running` row
/// with `resumeCount = 0` is never double-claimed (#16143).
#[tokio::test]
async fn concurrent_template_change_runs_claim_and_execute_only_once() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps_a, _) = deps(&pool, Vec::new());
    let (deps_b, _) = deps(&pool, Vec::new());
    let project_id = project(&pool).await?;
    let owner_id = insert_owner_user(&pool, project_id).await?;
    let (template_id, monitor_id) = insert_template_and_monitor(&pool, project_id).await?;

    let change_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", "monitorTemplateName", "createdByUserId",
              status, settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, 'API Template', $3, 'Queued', $4, $5, $6, $7, 0) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(owner_id)
    .bind(json!({ "kind": "link", "applyTemplateSettings": true }))
    .bind(json!([monitor_id.to_string()]))
    .bind(json!({ "lines": [], "processedCount": 0 }))
    .bind(json!({ "total": 1, "processed": 0, "changed": 0, "notReached": 0 }))
    .fetch_one(&pool)
    .await?;

    let (res_a, res_b) = tokio::join!(
        run_template_change_job(&deps_a, project_id, change_id),
        run_template_change_job(&deps_b, project_id, change_id),
    );
    let count_a = res_a?;
    let count_b = res_b?;
    assert_eq!(
        count_a + count_b,
        1,
        "exactly one concurrent runner may claim the change (got {count_a} + {count_b})"
    );

    let done = read(&pool, change_id).await?;
    assert_eq!(done.status, "Completed");
    assert_eq!(done.progress["changed"], 1);
    assert_eq!(
        done.results["lines"].as_array().map(Vec::len),
        Some(1),
        "monitor must appear exactly once in results"
    );

    // An active Running row with resumeCount = 0 must NOT be claimed by a duplicate delivery.
    let active_running_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", status, settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, 'Running', $3, $4, $5, $6, 0) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(json!({ "kind": "link" }))
    .bind(json!([monitor_id.to_string()]))
    .bind(json!({ "lines": [], "processedCount": 0 }))
    .bind(json!({ "total": 1, "processed": 0, "changed": 0, "notReached": 0 }))
    .fetch_one(&pool)
    .await?;

    let duplicate_count = run_template_change_job(&deps_a, project_id, active_running_id).await?;
    assert_eq!(duplicate_count, 0);
    assert_eq!(read(&pool, active_running_id).await?.status, "Running");

    Ok(())
}

/// A project with two templates, two monitors, and a person who may change them.
struct Shop {
    pool: PgPool,
    project: Uuid,
    person: Uuid,
    templates: [Uuid; 2],
    monitors: [Uuid; 2],
}

impl Shop {
    async fn open(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let project = project(pool).await?;
        let person = insert_owner_user(pool, project).await?;
        let (first, checkout) = insert_template_and_monitor(pool, project).await?;
        let (second, search) = insert_template_and_monitor(pool, project).await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            person,
            templates: [first, second],
            monitors: [checkout, search],
        })
    }

    /// The person asks, `ago` minutes ago, for `monitors` to be linked to `template`.
    async fn asks(&self, ago: i32, monitors: &[Uuid], template: Uuid) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "MonitorTemplateChange"
                 (version, "projectId", "monitorTemplateId", "createdByUserId", status, settings,
                  "monitorIds", results, progress, "resumeCount", "createdAt")
               VALUES (1, $1, $2, $3, 'Queued', '{"kind": "link"}', $4, '{"lines": []}', '{}', 0,
                       now() - make_interval(mins => $5))
               RETURNING _id"#,
        )
        .bind(self.project)
        .bind(template)
        .bind(self.person)
        .bind(json!(monitors))
        .bind(ago)
        .fetch_one(&self.pool)
        .await
    }

    /// The worker that ran `change` ended `ago` minutes ago.
    async fn left_behind(&self, change: Uuid, ago: i32) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "MonitorTemplateChange"
               SET status = 'Running', "updatedAt" = now() - make_interval(mins => $2)
               WHERE _id = $1"#,
        )
        .bind(change)
        .bind(ago)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Holds the row of a monitor: a job stops there until this is given back.
    async fn hold(&self, monitor: Uuid) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut held = self.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "Monitor" WHERE "_id" = $1 FOR UPDATE"#)
            .bind(monitor)
            .fetch_one(&mut *held)
            .await?;
        Ok(held)
    }

    /// Lets `job` go on until `change` has `status` and the job stops at a row that is held.
    async fn until_stopped(
        &self,
        job: impl Future<Output = Result<u64, HandlerError>>,
        change: Uuid,
        status: &str,
    ) -> TestResult {
        let stopped = async {
            loop {
                let is_stopped: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS (SELECT 1 FROM "MonitorTemplateChange"
                                      WHERE _id = $1 AND status = $2)
                          AND EXISTS (SELECT 1 FROM pg_stat_activity
                                      WHERE datname = current_database()
                                        AND wait_event_type = 'Lock')"#,
                )
                .bind(change)
                .bind(status)
                .fetch_one(&self.pool)
                .await?;
                if is_stopped {
                    return Ok::<(), sqlx::Error>(());
                }
                sleep(Duration::from_millis(25)).await;
            }
        };
        tokio::select! {
            ended = job => return Err(format!("the job was not stopped: {ended:?}").into()),
            stopped = stopped => stopped?,
        }
        Ok(())
    }

    async fn statuses<const N: usize>(
        &self,
        changes: [Uuid; N],
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut statuses = Vec::new();
        for change in changes {
            statuses.push(read(&self.pool, change).await?.status);
        }
        Ok(statuses)
    }

    /// The templates that the two monitors are linked to.
    async fn linked_to(&self) -> Result<Vec<Option<Uuid>>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "monitorTemplateId" FROM "Monitor" WHERE "_id" = ANY($1)
               ORDER BY array_position($1, "_id")"#,
        )
        .bind(&self.monitors[..])
        .fetch_all(&self.pool)
        .await
    }
}

/// While a change is under way, one of its monitors is given another template, and a third change
/// is called off. Those two wait, so that each monitor ends up with what was asked for last. The
/// changes of another project do not wait for them (#20020).
#[tokio::test]
async fn a_change_waits_until_the_one_before_it_is_done() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let shop = Shop::open(&pool).await?;
    let ([first, second], [checkout, search]) = (shop.templates, shop.monitors);
    let of_both = shop.asks(3, &[checkout, search], first).await?;
    let held = shop.hold(checkout).await?;
    let mut running = Box::pin(run_template_change_job(&deps, shop.project, of_both));
    shop.until_stopped(&mut running, of_both, "Running").await?;

    let called_off = shop.asks(2, &[checkout, search], second).await?;
    let of_one = shop.asks(1, &[search], second).await?;
    for change in [called_off, of_one] {
        let ran = run_template_change_job(&deps, shop.project, change).await?;
        assert_eq!(ran, 0);
    }
    stop_template_change(&pool, called_off).await?;
    let changes = [of_both, called_off, of_one];
    assert_eq!(
        shop.statuses(changes).await?,
        ["Running", "Stopped", "Queued"]
    );
    let other = Shop::open(&pool).await?;
    let elsewhere = other.asks(0, &other.monitors, other.templates[0]);
    let elsewhere = elsewhere.await?;
    let ran = run_template_change_job(&deps, other.project, elsewhere).await?;
    assert_eq!(ran, 1);
    assert_eq!(other.statuses([elsewhere]).await?, ["Completed"]);

    held.commit().await?;
    assert_eq!(running.await?, 2);
    assert_eq!(
        shop.statuses(changes).await?,
        ["Completed", "Stopped", "Completed"]
    );
    assert_eq!(shop.linked_to().await?, [Some(first), Some(second)]);
    Ok(())
}

/// The worker of a change ended. The change asked for after it waits until the sweep takes the
/// first one up again, and comes after it. One that was to stop holds up nobody (#20020).
#[tokio::test]
async fn a_change_does_not_overtake_one_whose_worker_ended() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let shop = Shop::open(&pool).await?;
    let ([first, second], monitors) = (shop.templates, shop.monitors);
    let older = shop.asks(20, &monitors, first).await?;
    shop.left_behind(older, 1).await?;
    let newer = shop.asks(5, &monitors, second).await?;
    let ran = run_template_change_job(&deps, shop.project, newer).await?;
    assert_eq!(ran, 0);
    let changes = [older, newer];
    assert_eq!(shop.statuses(changes).await?, ["Running", "Queued"]);

    shop.left_behind(older, 10).await?;
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(queued_run(&pool, older).await?.is_some());
    let ran = run_template_change_job(&deps, shop.project, older).await?;
    assert_eq!(ran, 2);
    assert_eq!(shop.statuses(changes).await?, ["Completed"; 2]);
    assert_eq!(shop.linked_to().await?, [Some(second); 2]);

    let to_stop = shop.asks(4, &monitors, second).await?;
    shop.left_behind(to_stop, 1).await?;
    stop_template_change(&pool, to_stop).await?;
    let last = shop.asks(3, &monitors, first).await?;
    let ran = run_template_change_job(&deps, shop.project, last).await?;
    assert_eq!(ran, 2);
    let changes = [to_stop, last];
    assert_eq!(shop.statuses(changes).await?, ["Stopped", "Completed"]);
    assert_eq!(shop.linked_to().await?, [Some(first); 2]);
    Ok(())
}

/// A change is asked for when a job is done with the last one and about to give back its turn. The
/// change's own job found the turn taken and ended, so the first job does it too (#20020).
#[tokio::test]
async fn a_change_asked_for_as_a_job_ends_is_not_left_waiting() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let shop = Shop::open(&pool).await?;
    let ([first, second], monitors) = (shop.templates, shop.monitors);
    let older = shop.asks(1, &monitors, first).await?;
    let held = shop.hold(monitors[0]).await?;
    let mut running = Box::pin(run_template_change_job(&deps, shop.project, older));
    shop.until_stopped(&mut running, older, "Running").await?;
    let mut turn = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "ou_cron_leases" WHERE "job_name" = $1 FOR UPDATE"#)
        .bind(format!("lock:monitor-template-changes:{}", shop.project))
        .fetch_one(&mut *turn)
        .await?;
    held.commit().await?;
    shop.until_stopped(&mut running, older, "Completed").await?;

    let newer = shop.asks(0, &monitors, second).await?;
    turn.commit().await?;
    assert_eq!(running.await?, 2);
    assert_eq!(shop.statuses([older, newer]).await?, ["Completed"; 2]);
    assert_eq!(shop.linked_to().await?, [Some(second); 2]);
    Ok(())
}

/// A monitor linked to a template with the template's settings takes its interval and its probe
/// agreement, an empty one too (#20534), and keeps its own labels, one of which the template has
/// too, and what was typed into its custom fields: a change of template never brings the template's
/// (#17360).
#[tokio::test]
async fn a_linked_monitor_keeps_its_own_labels_and_custom_fields() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let project_id = project(&pool).await?;
    let owner_id = insert_owner_user(&pool, project_id).await?;
    let (template_id, monitor_id) = insert_template_and_monitor(&pool, project_id).await?;
    let own_fields = json!({ "Vendor": "Acme", "Rack": "R4 / U12" });
    for (sql, id, fields) in [
        (
            r#"UPDATE "MonitorTemplate" SET "customFields" = $2 WHERE "_id" = $1"#,
            template_id,
            json!({ "Vendor": "to be filled in", "Room": "unknown" }),
        ),
        (
            r#"UPDATE "Monitor" SET "customFields" = $2, "minimumProbeAgreement" = 1
               WHERE "_id" = $1"#,
            monitor_id,
            own_fields.clone(),
        ),
    ] {
        sqlx::query(sql)
            .bind(id)
            .bind(fields)
            .execute(&pool)
            .await?;
    }
    for (name, is_monitors, is_templates) in [
        ("Payments", true, true),
        ("Shop Berlin", true, false),
        ("Of the template", false, true),
    ] {
        let label: Uuid = sqlx::query_scalar(
            r##"INSERT INTO "Label" (version, "projectId", name, slug, color)
               VALUES (1, $1, $2, $3, '#ff0000') RETURNING _id"##,
        )
        .bind(project_id)
        .bind(name)
        .bind(format!("label-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        for (has_it, sql, id) in [
            (
                is_monitors,
                r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#,
                monitor_id,
            ),
            (
                is_templates,
                r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
                template_id,
            ),
        ] {
            if has_it {
                sqlx::query(sql).bind(id).bind(label).execute(&pool).await?;
            }
        }
    }

    let change_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", "createdByUserId",
              status, settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, $3, 'Queued', $4, $5, $6, $7, 0) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(owner_id)
    .bind(json!({ "kind": "link", "applyTemplateSettings": true }))
    .bind(json!([monitor_id.to_string()]))
    .bind(json!({ "lines": [], "processedCount": 0 }))
    .bind(json!({ "total": 1, "processed": 0, "changed": 0, "notReached": 0 }))
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        run_template_change_job(&deps, project_id, change_id).await?,
        1
    );
    assert_eq!(read(&pool, change_id).await?.progress["changed"], 1);

    let (linked_to, interval, fields): (Option<Uuid>, Option<String>, Option<Value>) =
        sqlx::query_as(
            r#"SELECT "monitorTemplateId", "monitoringInterval", "customFields"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(linked_to, Some(template_id));
    assert_eq!(interval.as_deref(), Some("* * * * *"));
    assert_eq!(fields, Some(own_fields));
    let agreement: Option<i32> =
        sqlx::query_scalar(r#"SELECT "minimumProbeAgreement" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(agreement, None);
    let labels: Vec<String> = sqlx::query_scalar(
        r#"SELECT l.name FROM "MonitorLabel" ml JOIN "Label" l ON l."_id" = ml."labelId"
           WHERE ml."monitorId" = $1 ORDER BY l.name"#,
    )
    .bind(monitor_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(labels, ["Payments", "Shop Berlin"]);
    Ok(())
}

/// What the person who asked for a change may do cannot be read for a moment. That does not end the
/// change: it goes on once it is picked up again (#18712).
#[tokio::test]
async fn a_change_goes_on_later_when_its_persons_rights_cannot_be_read() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let project_id = project(&pool).await?;
    let owner_id = insert_owner_user(&pool, project_id).await?;
    let (template_id, monitor_id) = insert_template_and_monitor(&pool, project_id).await?;
    let change_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", "createdByUserId", status, settings,
              "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, $3, 'Queued', '{"kind": "link"}', $4, '{"lines": []}', '{}', 0)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(owner_id)
    .bind(json!([monitor_id.to_string()]))
    .fetch_one(&pool)
    .await?;

    sqlx::query(r#"ALTER TABLE "TeamPermission" RENAME TO "Away""#)
        .execute(&pool)
        .await?;
    let run = run_template_change_job(&deps, project_id, change_id).await;
    assert!(run.is_err(), "{run:?}");
    let waits = read(&pool, change_id).await?;
    assert_eq!((waits.status.as_str(), waits.error), ("Running", None));

    sqlx::raw_sql(
        r#"ALTER TABLE "Away" RENAME TO "TeamPermission";
           UPDATE "MonitorTemplateChange" SET "resumeCount" = 1"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        run_template_change_job(&deps, project_id, change_id).await?,
        1
    );
    let done = read(&pool, change_id).await?;
    assert_eq!(done.status, "Completed");
    assert_eq!(done.progress["changed"], 1);
    Ok(())
}

/// Terminal `"Completed"` and `"Cancelled"` template changes are never overwritten
/// back to `"Failed"` by the sweep (#16143).
#[tokio::test]
async fn sweep_never_overwrites_completed_or_cancelled_changes() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let project_id = project(&pool).await?;
    let (completed_id, _) = change(&pool, project_id, "Completed", 3, 3, 20, 400).await?;
    let (cancelled_id, _) = change(&pool, project_id, "Cancelled", 3, 1, 20, 400).await?;

    let _ = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(read(&pool, completed_id).await?.status, "Completed");
    assert_eq!(read(&pool, cancelled_id).await?.status, "Cancelled");
    Ok(())
}

/// Regression test for `#16543` (`R3-T2-01`):
/// `MonitorTemplate:RunTemplateChanges` refuses changes with no creator (`createdByUserId`),
/// refuses changes whose creator lost project membership, and enforces `PermissionScope::Owned`
/// per-monitor edit RBAC without leaking unowned monitor names.
#[tokio::test]
async fn template_change_worker_enforces_creator_membership_and_owned_rbac() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _) = deps(&pool, Vec::new());
    let project_id = project(&pool).await?;
    let (template_id, mon_owned) = insert_template_and_monitor(&pool, project_id).await?;
    let status_id: Uuid =
        sqlx::query_scalar(r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_owned)
            .fetch_one(&pool)
            .await?;
    let mon_unowned: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Secret Unowned Prod', $2, 'Website', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("unowned-{}", Uuid::new_v4().simple()))
    .bind(status_id)
    .fetch_one(&pool)
    .await?;

    // 1. Missing createdByUserId (with no networkAlertPolicyId) fails safely without touching monitors.
    let no_creator_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", status, settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, 'Queued', '{"kind":"link"}'::jsonb, $3, '{"lines":[],"processedCount":0}'::jsonb, '{"total":1,"processed":0}'::jsonb, 0)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(json!([mon_unowned.to_string()]))
    .fetch_one(&pool)
    .await?;
    run_template_change_job(&deps, project_id, no_creator_id).await?;
    let failed_no_creator = read(&pool, no_creator_id).await?;
    assert_eq!(failed_no_creator.status, "Failed");
    assert!(failed_no_creator
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("no longer in OneUptime"));

    // 2. Owned-scoped EditProjectMonitor user: updates ONLY mon_owned, skips mon_unowned without leaking name.
    let owned_user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, name, slug)
           VALUES (1, $1, 'Owned User', $2) RETURNING _id"#,
    )
    .bind(format!("owned-{}@example.test", Uuid::new_v4().simple()))
    .bind(format!("owned-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Owned Team', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("owned-team-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(owned_user)
    .execute(&pool)
    .await?;
    for perm in [
        "ReadProjectMonitor",
        "EditProjectMonitor",
        "ReadMonitorTemplate",
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission", scope)
               VALUES (1, $1, $2, $3, false, 'Owned')"#,
        )
        .bind(project_id)
        .bind(team_id)
        .bind(perm)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "monitorId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(mon_owned)
    .bind(owned_user)
    .execute(&pool)
    .await?;

    let owned_change_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", "createdByUserId", status,
              settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, $3, 'Queued', '{"kind":"link","applyTemplateSettings":true}'::jsonb,
                   $4, '{"lines":[],"processedCount":0}'::jsonb, '{"total":2,"processed":0}'::jsonb, 0)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(owned_user)
    .bind(json!([mon_owned.to_string(), mon_unowned.to_string()]))
    .fetch_one(&pool)
    .await?;
    run_template_change_job(&deps, project_id, owned_change_id).await?;
    let owned_done = read(&pool, owned_change_id).await?;
    assert_eq!(owned_done.status, "Completed");
    assert_eq!(owned_done.progress["changed"], 1);
    assert_eq!(owned_done.progress["skipped"], 1);
    let owned_tpl: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorTemplateId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_owned)
            .fetch_one(&pool)
            .await?;
    let unowned_tpl: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorTemplateId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_unowned)
            .fetch_one(&pool)
            .await?;
    assert_eq!(owned_tpl, Some(template_id));
    assert_eq!(unowned_tpl, None);
    assert!(
        !owned_done
            .results
            .to_string()
            .contains("Secret Unowned Prod"),
        "worker must not leak unowned monitor name: {}",
        owned_done.results
    );

    // 3. Removing user from project halts any newly queued change.
    sqlx::query(
        r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(owned_user)
    .execute(&pool)
    .await?;
    let departed_change_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", "monitorTemplateId", "createdByUserId", status,
              settings, "monitorIds", results, progress, "resumeCount")
           VALUES (1, $1, $2, $3, 'Queued', '{"kind":"unlink"}'::jsonb,
                   $4, '{"lines":[],"processedCount":0}'::jsonb, '{"total":1,"processed":0}'::jsonb, 0)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(owned_user)
    .bind(json!([mon_owned.to_string()]))
    .fetch_one(&pool)
    .await?;
    run_template_change_job(&deps, project_id, departed_change_id).await?;
    let departed_done = read(&pool, departed_change_id).await?;
    assert_eq!(departed_done.status, "Failed");
    assert!(departed_done
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("no longer a member of the project"));
    let still_linked: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorTemplateId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_owned)
            .fetch_one(&pool)
            .await?;
    assert_eq!(still_linked, Some(template_id));
    Ok(())
}
