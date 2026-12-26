//! The on-call policy run jobs as the worker runs them: the executor its registry resolves for
//! the job's catalog entry, on a database copied from Node's baseline.

use super::RecordingCache;
use crate::common::{AnyError, TestResult};
use ou_auth::member_set_up::NewMember;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::domain_jobs::OVERRIDDEN_JOBS;
use ou_domain_incidents::policy_runs::ai_holds::REVIEW_AI_FIRST_RESPONDER_HOLDS;
use ou_domain_incidents::policy_runs::execute_pending::EXECUTE_PENDING_EXECUTIONS;
use ou_domain_incidents::policy_runs::jobs::REFRESH_HOLIDAY_CALENDARS;
use ou_domain_incidents::policy_runs::page_again::PAGE_AGAIN_AFTER_ACK_TIMEOUT;
use ou_domain_incidents::policy_runs::register_executors;
use ou_domain_incidents::policy_runs::schedule_roster::{
    BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES, REFRESH_HANDOFF_TIME, SEND_SHIFT_REMINDERS,
    TELL_LAYER_CHANGES,
};
use ou_domain_incidents::policy_runs::stuck::TIMEOUT_STUCK_EXECUTIONS;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    USER_ON_CALL_EXECUTE_PENDING, USER_ON_CALL_SETTLE_STUCK_TIMELINES,
};
use ou_domain_incidents::readiness::digest::{EMAIL_WEEKLY_READINESS, WEEKLY_READINESS_DIGEST};
use ou_jobs::PgJobQueue;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::not_ported::is_not_run;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The worker's stores on `pool`: a service with no hooks, and a cache of its own.
fn deps(pool: &PgPool) -> (ExecutorDeps, Arc<RecordingCache>) {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(RecordingCache::default());
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone());
    (deps, cache)
}

/// Runs the job as the worker does, until `deadline`.
async fn run_job(
    deps: &ExecutorDeps,
    deadline: JobDeadline,
) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(TIMEOUT_STUCK_EXECUTIONS, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(TIMEOUT_STUCK_EXECUTIONS, spec.queue, json!({}), deadline);
    Ok(registry.resolve(spec).execute(spec, &ctx).await)
}

/// A run still `status` six minutes after it was written: a policy's, or a direct page. The
/// project and policy it names are not there: the job reads and writes the run's own columns.
async fn run(pool: &PgPool, status: &str, of_a_policy: bool) -> Result<Uuid, AnyError> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    let id = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
             (version, "projectId", "onCallDutyPolicyId", status, "statusMessage",
              "userNotificationEventType", "createdAt", "updatedAt")
           VALUES (1, gen_random_uuid(), CASE WHEN $2 THEN gen_random_uuid() END, $1,
                   'Starting', 'Incident Created', now() - interval '6 minutes', now())
           RETURNING "_id""#,
    )
    .bind(status)
    .bind(of_a_policy)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

async fn status_of(pool: &PgPool, id: Uuid) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn the_job_has_an_executor_of_its_own_and_runs_on_a_server() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (deps, _cache) = deps(&pool);
    // Every job of the crate's, as the server puts them on its executors.
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(&mut registry, &deps);
    let mut overrides = registry.job_overrides();
    overrides.sort();
    let mut expected = vec![
        BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES,
        EXECUTE_PENDING_EXECUTIONS,
        PAGE_AGAIN_AFTER_ACK_TIMEOUT,
        REFRESH_HANDOFF_TIME,
        REFRESH_HOLIDAY_CALENDARS,
        REVIEW_AI_FIRST_RESPONDER_HOLDS,
        SEND_SHIFT_REMINDERS,
        TELL_LAYER_CHANGES,
        TIMEOUT_STUCK_EXECUTIONS,
        USER_ON_CALL_EXECUTE_PENDING,
        USER_ON_CALL_SETTLE_STUCK_TIMELINES,
        WEEKLY_READINESS_DIGEST,
    ];
    expected.extend(OVERRIDDEN_JOBS);
    // Not in Node's catalog: first those about the people whom policies page.
    let all_of_its_own = registry.extra_jobs().to_vec();
    let (of_people, jobs_of_its_own): (Vec<&JobSpec>, Vec<&JobSpec>) = all_of_its_own
        .iter()
        .copied()
        .partition(|job| job.name.starts_with("OnCallDutyPolicy:"));
    let of_people: Vec<&str> = of_people.iter().map(|job| job.name).collect();
    assert_eq!(
        of_people,
        [
            "OnCallDutyPolicy:TellWhoJoined",
            "OnCallDutyPolicy:TellWhoLeft",
            "OnCallDutyPolicy:SetUpWhoJoined",
            "OnCallDutyPolicy:GiveDefaultRules",
            "OnCallDutyPolicy:TellAddedOrRemoved",
            "OnCallDutyPolicy:TellWhomANewRowPages",
            "OnCallDutyPolicy:TellWhomRemovedRowsPaged",
            EMAIL_WEEKLY_READINESS
        ]
    );
    expected.extend(of_people);
    let names: Vec<&str> = jobs_of_its_own.iter().map(|job| job.name).collect();
    assert_eq!(
        names,
        [
            "Monitor:GiveBackMonitorsNothingPauses",
            "Incident:KeepCurrentStateConsistent",
            "IncidentSla:TellOwnersOfBreach",
            "ReminderRule:WorkOutNextReminders"
        ]
    );
    expected.extend(names);
    expected.sort();
    assert_eq!(overrides, expected);
    // Each has its executor, and runs unless the not-ported register says it
    // is not run (#14546): then it is neither scheduled nor taken.
    for job_name in expected {
        let spec = find_job_spec(job_name, false)
            .or_else(|| {
                all_of_its_own
                    .iter()
                    .copied()
                    .find(|job| job.name == job_name)
            })
            .ok_or("the catalog has the job")?;
        assert!(registry.has_executor(spec), "registry must have {job_name}");
        assert_eq!(
            registry.runs(spec),
            !is_not_run(job_name),
            "registry runs {job_name} unless it is not ported"
        );
    }
    Ok(())
}

/// Somebody who could not be set up as they joined a project can be paged in it once the worker
/// has run the job that was saved with their membership (#18856).
#[tokio::test]
async fn the_job_saved_with_a_membership_gives_them_a_way_to_be_paged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, team, person] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'SRE', 'sre');
           INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           VALUES ('{person}', 1, 'Ann', 'ann@example.com', 'ann', true);
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, '{project}', '{team}', '{person}', true);"#
    )))
    .execute(&pool)
    .await?;
    let mut write = pool.begin().await?;
    let member = NewMember::left_without(project, person);
    member.queue_on(&mut write).await?;
    write.commit().await?;

    let (deps, _cache) = deps(&pool);
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, &deps);
    let lease = std::time::Duration::from_secs(60);
    let job = PgJobQueue::new(pool.clone())
        .claim_next("Worker", "a-worker", lease)
        .await?
        .ok_or("no job waits")?;
    let mut jobs = registry.extra_jobs().iter().copied();
    let spec = jobs
        .find(|spec| job.payload["jobName"] == spec.name)
        .ok_or("the server has no such job")?;
    let payload = job.payload.clone();
    let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
    registry.resolve(spec).execute(spec, &ctx).await?;
    let has: (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "UserEmail" WHERE "userId" = $1 AND "isVerified"),
                  (SELECT count(*) FROM "UserNotificationSetting" WHERE "userId" = $1)"#,
    )
    .bind(person)
    .fetch_one(&pool)
    .await?;
    assert_eq!(has, (1, 55));
    Ok(())
}

#[tokio::test]
async fn a_tick_hands_stuck_runs_over_and_ends_direct_pages_until_its_deadline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let handed = run(&pool, "Started", true).await?;
    let direct = run(&pool, "Scheduled", false).await?;
    let (deps, cache) = deps(&pool);

    // A run whose deadline has passed settles nothing.
    let passed = JobDeadline::none();
    passed.end(DeadlineReason::Shutdown(
        "the server is shutting down".into(),
    ));
    let nothing = run_job(&deps, passed).await??;
    assert_eq!(nothing.records_processed, 0);
    assert_eq!(status_of(&pool, handed).await?.0, "Started");

    let settled = run_job(&deps, JobDeadline::none()).await??;
    assert_eq!(settled.records_processed, 2);
    assert_eq!(
        settled.summary,
        format!("{TIMEOUT_STUCK_EXECUTIONS}: 1 handed to their escalation, 1 ended, 0 moved on")
    );
    assert_eq!(
        status_of(&pool, handed).await?,
        ("Executing".to_string(), "Starting".to_string())
    );
    assert_eq!(
        status_of(&pool, direct).await?,
        (
            "Error".to_string(),
            "Paging never started and was timed out.".to_string()
        )
    );
    assert!(cache
        .kept(&format!("on-call-run-started-feed-pending-{handed}"))
        .is_some());
    Ok(())
}

#[tokio::test]
async fn a_tick_whose_database_cannot_be_read_fails_the_job() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool);
    pool.close().await;
    let failed = run_job(&deps, JobDeadline::none()).await?;
    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    Ok(())
}
