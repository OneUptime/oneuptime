//! `Runner:UpdateLiveStatus` run as the worker runs it on a database with the schema a new
//! installation has: a Runner that goes silent is marked offline and its owners are told once,
//! and told again once it is back, as Node's job told them (#12963).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_notifications::test_mail::TestMail;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::can_mark_disconnected_in_cache;
use ou_workers::executors::runner_status::{
    decide, update_runner_live_status_at, RunnerLook, RunnerOfflineEpisodeAction, RunnerRead,
    RUNNER_CONNECTION_NOTICE_JOB_NAME, RUNNER_DOWNTIME_GRACE_NAMESPACE,
};
use ou_workers::node_dates::dates_in_timezones;
use ou_workers::notices_on_their_way;
use ou_workers::testing::seed_project;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::fixtures::{
    deps, has_been_up, mail_to, run_waiting_jobs, server_email, Mailbox, TestResult,
};

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Runners', $1) RETURNING _id"#,
    )
    .bind(format!("runners-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A person of `project` whose verified address is `email`.
async fn person(pool: &PgPool, project: Uuid, email: &str) -> Result<Uuid, sqlx::Error> {
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, timezone) VALUES (1, $1, $2, 'Europe/Berlin') RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("user-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (version, "projectId", "userId", email, "isVerified", "verificationCode")
           VALUES (1, $1, $2, $3, TRUE, '000000')"#,
    )
    .bind(project)
    .bind(user)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(user)
}

/// A Runner of `project` (a global one for `None`) that last heartbeated at `last_alive`.
async fn runner(
    pool: &PgPool,
    project: Option<Uuid>,
    name: &str,
    last_alive: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", key, name, slug, "connectionStatus", "lastAlive", "isGlobalRunner")
           VALUES (1, $1, $2, $3, $2, 'connected', $4, $5) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("runner-{}", Uuid::new_v4().simple()))
    .bind(name)
    .bind(last_alive)
    .bind(project.is_none())
    .fetch_one(pool)
    .await
}

/// The subjects of the emails written to `email`, oldest first, once every notice on its way is
/// sent.
async fn emails_to(pool: &PgPool, email: &str) -> Result<Vec<String>, sqlx::Error> {
    notices_on_their_way::finish().await;
    sqlx::query_scalar(
        r#"SELECT subject FROM "EmailLog" WHERE "toEmail" = $1 ORDER BY "createdAt""#,
    )
    .bind(email)
    .fetch_all(pool)
    .await
}

async fn standing(
    pool: &PgPool,
    runner: Uuid,
) -> Result<(Option<String>, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(r#"SELECT "connectionStatus", "markedOfflineAt" FROM "Runner" WHERE _id = $1"#)
        .bind(runner)
        .fetch_one(pool)
        .await
}

/// The owners of the Runners are told what they are owed. Why each of those notices that is still
/// owed could not be given.
async fn tell(deps: &ExecutorDeps) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, failed) = run_waiting_jobs(deps, RUNNER_CONNECTION_NOTICE_JOB_NAME).await?;
    Ok(failed)
}

/// A Runner silent for ten minutes is written disconnected and marked offline, and its owner is
/// told once - not again while it stays away. Back and heartbeating, the mark goes and the owner
/// is told it is back.
#[tokio::test]
async fn a_runners_owner_is_told_once_it_goes_offline_and_once_it_is_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps.with_mail_service(mail_to(&pool, &mailbox));
    has_been_up(&deps).await?;
    server_email(&pool).await?;
    let project = create_project(&pool).await?;
    let owner = person(&pool, project, "runner-owner@example.com").await?;
    sqlx::query(r#"UPDATE "User" SET "clockFormat" = '24-hour' WHERE _id = $1"#)
        .bind(owner)
        .execute(&pool)
        .await?;
    let bystander = person(&pool, project, "bystander@example.com").await?;
    // Both are members of the project, as the people a Runner's owners are picked from are.
    let members: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, 'Members', 'members') RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    for user in [owner, bystander] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, TRUE)"#,
        )
        .bind(project)
        .bind(members)
        .bind(user)
        .execute(&pool)
        .await?;
    }
    let now = Utc::now();
    let edge = runner(
        &pool,
        Some(project),
        "Edge runner",
        now - ChronoDuration::minutes(10),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunnerOwnerUser" (version, "projectId", "runnerId", "userId") VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(edge)
    .bind(owner)
    .execute(&pool)
    .await?;

    let run = update_runner_live_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!(
        (run.marked_disconnected, run.went_offline),
        (1, 1),
        "{run:?}"
    );
    let (status, marked) = standing(&pool, edge).await?;
    assert_eq!(status.as_deref(), Some("disconnected"));
    assert!(marked.is_some());
    assert!(tell(&deps).await?.is_empty());
    assert_eq!(
        emails_to(&pool, "runner-owner@example.com").await?,
        vec!["[Runner Offline] Edge runner".to_string()]
    );
    assert!(emails_to(&pool, "bystander@example.com").await?.is_empty());
    // Its last heartbeat is written in the owner's time zone, on their 24-hour clock.
    let heartbeat =
        dates_in_timezones(now - ChronoDuration::minutes(10), &["Europe/Berlin"], false);
    let html = mailbox
        .sent
        .lock()
        .first()
        .map(|email| email.html.clone())
        .unwrap_or_default();
    assert!(html.contains(&heartbeat[0]), "{} in {html}", heartbeat[0]);

    // Still away a minute later: nobody is told again.
    let run = update_runner_live_status_at(
        &deps,
        &JobDeadline::none(),
        now + ChronoDuration::minutes(1),
    )
    .await?;
    assert_eq!(run.moved(), 0, "{run:?}");
    assert!(tell(&deps).await?.is_empty());
    assert_eq!(emails_to(&pool, "runner-owner@example.com").await?.len(), 1);

    // Back: its heartbeats say it runs now, and it was found silent over six minutes ago.
    let back_at = now + ChronoDuration::minutes(7);
    sqlx::query(
        r#"UPDATE "Runner" SET "lastAlive" = $2, "connectionStatus" = 'connected' WHERE _id = $1"#,
    )
    .bind(edge)
    .bind(back_at)
    .execute(&pool)
    .await?;
    let run = update_runner_live_status_at(
        &deps,
        &JobDeadline::none(),
        back_at + ChronoDuration::seconds(30),
    )
    .await?;
    assert_eq!(run.back_online, 1, "{run:?}");
    assert_eq!(standing(&pool, edge).await?.1, None);
    assert!(tell(&deps).await?.is_empty());
    assert_eq!(
        emails_to(&pool, "runner-owner@example.com").await?,
        vec![
            "[Runner Offline] Edge runner".to_string(),
            "[Runner Back Online] Edge runner".to_string()
        ]
    );
    Ok(())
}

/// A Runner of the project Acme that Ada and Ben own, silent for ten minutes, and found so.
struct SilentRunner {
    deps: ExecutorDeps,
    mail: TestMail,
    runner: Uuid,
}

impl SilentRunner {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let (deps, _cache) = deps(pool, Vec::new());
        let mail = TestMail::default();
        let service = mail.service(Arc::clone(&deps.service));
        let deps = deps.with_mail_service(service);
        has_been_up(&deps).await?;
        let (project, _) = seed_project(pool, &["ada", "ben"]).await?;
        let silent_since = Utc::now() - ChronoDuration::minutes(10);
        let runner = runner(pool, Some(project), "Edge runner", silent_since).await?;
        let run = update_runner_live_status_at(&deps, &JobDeadline::none(), Utc::now()).await?;
        assert_eq!(run.went_offline, 1, "{run:?}");
        Ok(Self { deps, mail, runner })
    }

    /// Whom the mail server took an email to, and its subject.
    fn told(&self) -> Vec<(String, String)> {
        let mut told = self.mail.taken();
        told.sort_unstable();
        told
    }
}

fn of_the_runner(name: &str, what: &str) -> (String, String) {
    (
        format!("{name}@example.com"),
        format!("[Runner {what}] Edge runner"),
    )
}

/// The database fails for a moment, then the mail server is away, then it takes the email to one
/// of the two: each of them has it once, whenever it can be given.
#[tokio::test]
async fn whoever_could_not_be_told_of_a_runner_is_told_by_a_later_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = SilentRunner::new(&pool).await?;

    sqlx::query(r#"ALTER TABLE "RunnerOwnerUser" RENAME TO "Away""#)
        .execute(&pool)
        .await?;
    assert_eq!(tell(&acme.deps).await?.len(), 1);
    sqlx::query(r#"ALTER TABLE "Away" RENAME TO "RunnerOwnerUser""#)
        .execute(&pool)
        .await?;
    acme.mail.refuse(2);
    assert_eq!(tell(&acme.deps).await?.len(), 1);
    assert!(acme.told().is_empty());

    acme.mail.refuse_address("ben@example.com");
    assert_eq!(tell(&acme.deps).await?.len(), 1);
    assert_eq!(acme.told(), [of_the_runner("ada", "Offline")]);

    acme.mail.take_every_address();
    let both = ["ada", "ben"].map(|name| of_the_runner(name, "Offline"));
    for _ in 0..2 {
        assert!(tell(&acme.deps).await?.is_empty());
        assert_eq!(acme.told(), both);
    }
    Ok(())
}

/// The owners could not be told in time that it went offline: once it heartbeats again they are
/// not, and they hear that it is back when it is.
#[tokio::test]
async fn a_runner_that_is_back_is_not_told_of_as_offline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = SilentRunner::new(&pool).await?;
    acme.mail.refuse(2);
    assert_eq!(tell(&acme.deps).await?.len(), 1);

    let now = Utc::now();
    sqlx::query(
        r#"UPDATE "Runner"
           SET "lastAlive" = $2, "connectionStatus" = 'connected',
               "markedOfflineAt" = "markedOfflineAt" - INTERVAL '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(acme.runner)
    .bind(now)
    .execute(&pool)
    .await?;
    assert!(tell(&acme.deps).await?.is_empty());
    assert!(acme.told().is_empty());

    let run = update_runner_live_status_at(&acme.deps, &JobDeadline::none(), now).await?;
    assert_eq!(run.back_online, 1, "{run:?}");
    assert!(tell(&acme.deps).await?.is_empty());
    let both = ["ada", "ben"].map(|name| of_the_runner(name, "Back Online"));
    assert_eq!(acme.told(), both);
    Ok(())
}

/// A Runner with no owners tells the project's owners; a global Runner is marked and tells
/// nobody; and while Runbooks and Code are both switched off, Runners are still written
/// disconnected, but no episode is kept and nobody is told.
#[tokio::test]
async fn project_owners_stand_in_global_runners_tell_nobody_and_runner_work_off_tells_nobody(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_mail_service(mail_to(&pool, &Arc::new(Mailbox::default())));
    server_email(&pool).await?;
    has_been_up(&deps).await?;
    let project = create_project(&pool).await?;
    let project_owner = person(&pool, project, "project-owner@example.com").await?;
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, 'Owners', 'owners') RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project)
    .bind(team)
    .bind(project_owner)
    .execute(&pool)
    .await?;
    let now = Utc::now();
    let unowned = runner(
        &pool,
        Some(project),
        "Unowned runner",
        now - ChronoDuration::minutes(9),
    )
    .await?;
    let global = runner(&pool, None, "Global runner", now - ChronoDuration::days(3)).await?;

    let run = update_runner_live_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!(run.went_offline, 2, "{run:?}");
    assert!(standing(&pool, unowned).await?.1.is_some());
    assert!(standing(&pool, global).await?.1.is_some());
    assert!(tell(&deps).await?.is_empty());
    assert_eq!(
        emails_to(&pool, "project-owner@example.com").await?,
        vec!["[Runner Offline] Unowned runner".to_string()]
    );

    // Runbooks and Code switched off: no Runner work runs.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "serverProducts" = '{"off": ["runbooks", "code"]}'::jsonb
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let quiet = runner(
        &pool,
        Some(project),
        "Quiet runner",
        now - ChronoDuration::minutes(8),
    )
    .await?;
    let run = update_runner_live_status_at(&deps, &JobDeadline::none(), now).await?;
    assert!(run.is_runner_work_off, "{run:?}");
    assert_eq!(
        (run.marked_disconnected, run.went_offline),
        (1, 0),
        "{run:?}"
    );
    let (status, marked) = standing(&pool, quiet).await?;
    assert_eq!((status.as_deref(), marked), (Some("disconnected"), None));
    assert!(tell(&deps).await?.is_empty());
    assert_eq!(
        emails_to(&pool, "project-owner@example.com").await?.len(),
        1
    );
    Ok(())
}

/// Node's rules of a Runner's episode (`RunnerOfflineEpisodeUtil.decide`).
#[test]
fn a_runners_episode_is_read_by_nodes_rules() {
    let now = Utc::now();
    let ago = |minutes: i64| Some(now - ChronoDuration::minutes(minutes));
    let look = RunnerLook {
        now,
        silent_before: now - ChronoDuration::minutes(5),
        can_mark_offline: true,
    };
    let project = |last_alive, marked_offline_at| RunnerRead {
        is_global_runner: false,
        last_alive,
        marked_offline_at,
    };
    // Never heartbeated: never offline.
    assert_eq!(decide(&project(None, None), &look), None);
    // Heartbeating: nothing to do.
    assert_eq!(decide(&project(ago(1), None), &look), None);
    // Silent: offline.
    assert_eq!(
        decide(&project(ago(6), None), &look),
        Some(RunnerOfflineEpisodeAction::WentOffline)
    );
    // A project Runner silent for over a day is not told of; a global one is marked anyway.
    assert_eq!(decide(&project(ago(25 * 60), None), &look), None);
    let global = RunnerRead {
        is_global_runner: true,
        ..project(ago(25 * 60), None)
    };
    assert_eq!(
        decide(&global, &look),
        Some(RunnerOfflineEpisodeAction::WentOffline)
    );
    // In the grace after OneUptime's own downtime, nothing is marked.
    let in_grace = RunnerLook {
        can_mark_offline: false,
        ..look
    };
    assert_eq!(decide(&project(ago(6), None), &in_grace), None);
    // Marked, heartbeated since, and silent again: still offline, told nobody.
    assert_eq!(
        decide(&project(ago(6), ago(20)), &look),
        Some(RunnerOfflineEpisodeAction::StillOffline)
    );
    assert_eq!(decide(&project(ago(30), ago(20)), &look), None);
    // Back once heartbeating and marked six minutes ago or more, also in the grace.
    assert_eq!(
        decide(&project(ago(1), ago(6)), &in_grace),
        Some(RunnerOfflineEpisodeAction::BackOnline)
    );
    assert_eq!(decide(&project(ago(1), ago(5)), &look), None);
    assert_eq!(decide(&project(ago(3), ago(10)), &look), None);
}

/// The Runners keep a downtime grace of their own: the first tick after a stretch with none
/// starts it, no Runner is marked for its length, and the probes' grace is not started.
#[tokio::test]
async fn the_runners_downtime_grace_is_their_own() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    assert!(!can_mark_disconnected_in_cache(&cache, RUNNER_DOWNTIME_GRACE_NAMESPACE, 300).await);
    assert!(!can_mark_disconnected_in_cache(&cache, RUNNER_DOWNTIME_GRACE_NAMESPACE, 300).await);
    assert!(cache
        .get("runner-connection-status-disconnect-grace")
        .await?
        .is_some());
    assert!(cache
        .get("probe-connection-status-disconnect-grace")
        .await?
        .is_none());
    Ok(())
}

/// While OneUptime was down no Runner could report to it, so none is called offline in the first
/// minutes after; one that is still silent then is. A server without Valkey waits as well.
#[tokio::test]
async fn after_a_downtime_the_runners_get_time_to_report_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = deps(&pool, Vec::new());
    let project = create_project(&pool).await?;
    let now = Utc::now();
    let silent_since = now - ChronoDuration::minutes(10);
    let edge = runner(&pool, Some(project), "Edge runner", silent_since).await?;

    for minute in 0..2 {
        let now = now + ChronoDuration::minutes(minute);
        let run = update_runner_live_status_at(&deps, &JobDeadline::none(), now).await?;
        assert!(!run.can_mark_offline, "{run:?}");
        assert_eq!(run.moved(), 0, "{run:?}");
        assert_eq!(standing(&pool, edge).await?.0.as_deref(), Some("connected"));
    }

    let wait = format!("{RUNNER_DOWNTIME_GRACE_NAMESPACE}-disconnect-grace");
    cache.delete(&wait).await?;
    let run = update_runner_live_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!(run.went_offline, 1, "{run:?}");
    Ok(())
}
