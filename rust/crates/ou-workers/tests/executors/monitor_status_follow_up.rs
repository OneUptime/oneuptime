//! `MonitorStatusTimeline:FollowUpStatusChanges`: a monitor's status change is filed in its
//! feed as Node files it, and posted to the monitor's Slack, Microsoft Teams and Mattermost
//! channels led by whoever made it, a monitor's status changes one at a time, in the order
//! they were made.

use crate::fixtures::{deps, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageOfMany,
    WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel,
};
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::{FnJobHandler, WorkerJobContext};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
    NoopBootMigrationHooks,
};
use ou_workers::executors::monitor_status_follow_up::{
    follow_up_job, follow_up_together_job, history_follow_up_job, queue_key, LOOK_AGAIN_AFTER,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_executors, ExecutorDeps, JobProcessOutcome, PgQueueBackend, WorkerConfig,
    WorkerQueueBackend, WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A feed item, as its row says it: its type, its words, its cause, its colour, who made the
/// change and when.
type FeedItem = (
    String,
    String,
    Option<String>,
    String,
    Option<Uuid>,
    Option<DateTime<Utc>>,
);

const JOB: &str = "MonitorStatusTimeline:FollowUpStatusChanges";

/// The messages posted to records' channels, one at a time and together.
#[derive(Debug, Default)]
struct Channels {
    posted: Mutex<Vec<WorkspaceMessage>>,
    posted_together: Mutex<Vec<WorkspaceMessagesOfMany>>,
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.posted_together.lock().push(messages.clone());
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

struct Seeded {
    project: Uuid,
    monitor: Uuid,
    user: Uuid,
    offline: Uuid,
    online: Uuid,
}

async fn seed(pool: &PgPool) -> Result<Seeded, sqlx::Error> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Follow-ups', $1) RETURNING _id"#,
    )
    .bind(format!("follow-ups-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(format!("ana-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("ana-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let offline: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
             (version, "projectId", name, slug, color, priority,
              "isOperationalState", "isOfflineState")
           VALUES (1, $1, 'Offline', $2, '#ef4444', 2, FALSE, TRUE) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("offline-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let online: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
             (version, "projectId", name, slug, color, priority,
              "isOperationalState", "isOfflineState")
           VALUES (1, $1, 'Operational', $2, '#2ab57d', 1, TRUE, FALSE) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("operational-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let monitor = seed_monitor(pool, project, "API *prod*", offline).await?;
    Ok(Seeded {
        project,
        monitor,
        user,
        offline,
        online,
    })
}

async fn seed_monitor(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    status: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
             (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, $2, $3, 'Website', $4) RETURNING _id"#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("monitor-{}", Uuid::new_v4().simple()))
    .bind(status)
    .fetch_one(pool)
    .await
}

/// A status change of the seeded monitor to Offline, made by `user` at `at`.
async fn status_change(
    pool: &PgPool,
    seeded: &Seeded,
    user: Option<Uuid>,
    at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    status_change_of(pool, seeded, seeded.monitor, seeded.offline, user, at).await
}

/// A status change of `monitor` to `status`, made by `user` at `at`.
async fn status_change_of(
    pool: &PgPool,
    seeded: &Seeded,
    monitor: Uuid,
    status: Uuid,
    user: Option<Uuid>,
    at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline"
             (version, "projectId", "monitorId", "monitorStatusId", "rootCause",
              "createdByUserId", "startsAt", "createdAt", "updatedAt")
           VALUES (1, $1, $2, $3, 'Ping timed out.', $4, $5, $5, $5) RETURNING _id"#,
    )
    .bind(seeded.project)
    .bind(monitor)
    .bind(status)
    .bind(user)
    .bind(at)
    .fetch_one(pool)
    .await
}

fn deps_posting_to(pool: &PgPool, channels: &Arc<Channels>) -> ExecutorDeps {
    let workspace: Arc<dyn WorkspaceMessaging> = channels.clone();
    deps(pool, Vec::new())
        .0
        .with_env(Arc::new(EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "app.example.com"),
        ])))
        .with_workspace_messaging(workspace)
}

/// A worker that runs this job off `pool`'s queue, as a server does.
async fn worker_on(
    pool: &PgPool,
    deps: &ExecutorDeps,
) -> Result<WorkerRuntime, Box<dyn std::error::Error>> {
    let queue = PgQueueBackend::new(pool.clone());
    queue.ensure_schema().await?;
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&EnvSource::from_pairs([
            ("APP_VERSION", "18.8.0"),
            ("WORKER_QUEUES", "all"),
        ])),
        Arc::new(queue),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the catalog has the job")?;
    let executor = registry.resolve(spec);
    runtime.dictionary().register_handler(
        JOB,
        None,
        FnJobHandler::new(JOB, move |ctx: WorkerJobContext| {
            let executor = Arc::clone(&executor);
            async move { executor.execute(spec, &ctx).await.map(|_| ()) }
        }),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    Ok(runtime)
}

/// Makes status change `change`'s job the next one its queue hands out, `at` seconds from
/// now (before now: at once).
async fn due_in(pool: &PgPool, change: Uuid, seconds: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_jobs" SET "available_at" = NOW() + make_interval(secs => $2)
           WHERE "idempotency_key" = $1 AND "status" = 'queued'"#,
    )
    .bind(queue_key(change))
    .bind(f64::from(seconds))
    .execute(pool)
    .await?;
    Ok(())
}

async fn attempts_of(pool: &PgPool, change: Uuid) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "attempts" FROM "ou_jobs" WHERE "idempotency_key" = $1"#)
        .bind(queue_key(change))
        .fetch_one(pool)
        .await
}

/// Runs the job as the worker does, for the job data `data`.
async fn run(
    deps: &ExecutorDeps,
    data: Value,
) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
    // The job reads its queue: whether earlier status changes of the monitor still wait.
    PgQueueBackend::new(deps.pool.clone())
        .ensure_schema()
        .await?;
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        JOB,
        spec.queue,
        json!({ "data": data }),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(stub.execution_count(JOB), 0, "{JOB} ran the stub");
    Ok(result)
}

/// A status change is filed in the monitor's feed as Node files it - its type, its line
/// with the monitor's name placed as text, its cause, who made it and when - and posted
/// to the monitor's channels led by that person. Its owners are not told here: their job
/// does that.
#[tokio::test]
async fn a_status_change_is_filed_in_the_feed_and_posted_led_by_whoever_made_it() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let made_at = (Utc::now() - ChronoDuration::minutes(3)).trunc_subsecs(3);
    let change = status_change(&pool, &seeded, Some(seeded.user), made_at).await?;
    let channels = Arc::new(Channels::default());
    let deps = deps_posting_to(&pool, &channels);

    let result = run(
        &deps,
        json!({
            "monitorId": seeded.monitor.to_string(),
            "monitorStatusTimelineId": change.to_string(),
            "projectId": seeded.project.to_string(),
        }),
    )
    .await?;
    assert_eq!(result.records_processed, 1, "{}", result.summary);

    let line = format!(
        "🔴 Changed Monitor **[API \\*prod\\*](https://app.example.com/dashboard/{}/monitors/{}) State** to **Offline**",
        seeded.project, seeded.monitor
    );
    let feed: Vec<FeedItem> = sqlx::query_as(
        r#"SELECT "monitorFeedEventType", "feedInfoInMarkdown", "moreInformationInMarkdown",
                      "displayColor", "userId", "postedAt"
               FROM "MonitorFeed" WHERE "monitorId" = $1"#,
    )
    .bind(seeded.monitor)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        feed,
        vec![(
            "MonitorStatusChanged".to_string(),
            line.clone(),
            Some("**Cause:**\n    Ping timed out.".to_string()),
            "#ef4444".to_string(),
            Some(seeded.user),
            Some(made_at),
        )]
    );

    let posted = channels.posted.lock().clone();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].record,
        WorkspaceRecord::new(
            seeded.project.to_string(),
            WorkspaceEventType::Monitor,
            seeded.monitor.to_string()
        )
    );
    assert_eq!(posted[0].markdown, line);
    assert_eq!(posted[0].author_user_id, Some(seeded.user.to_string()));

    let owners_told: bool = sqlx::query_scalar(
        r#"SELECT "isOwnerNotified" FROM "MonitorStatusTimeline" WHERE _id = $1"#,
    )
    .bind(change)
    .fetch_one(&pool)
    .await?;
    assert!(!owners_told, "the owners' own job tells them");
    Ok(())
}

/// A status change no person made opens with no name; one deleted since has nothing to
/// follow up; a job that names no monitor is dropped.
#[tokio::test]
async fn a_status_change_gone_or_made_by_nobody_is_followed_up_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let channels = Arc::new(Channels::default());
    let deps = deps_posting_to(&pool, &channels);

    let by_nobody = status_change(&pool, &seeded, None, Utc::now()).await?;
    run(
        &deps,
        json!({
            "monitorId": seeded.monitor.to_string(),
            "monitorStatusTimelineId": by_nobody.to_string(),
        }),
    )
    .await?;
    let posted = channels.posted.lock().clone();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].author_user_id, None);

    let gone = status_change(&pool, &seeded, None, Utc::now()).await?;
    sqlx::query(r#"UPDATE "MonitorStatusTimeline" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(gone)
        .execute(&pool)
        .await?;
    let result = run(
        &deps,
        json!({
            "monitorId": seeded.monitor.to_string(),
            "monitorStatusTimelineId": gone.to_string(),
        }),
    )
    .await?;
    assert_eq!(result.records_processed, 0);

    let result = run(&deps, json!({})).await?;
    assert_eq!(result.records_processed, 0);

    let filed: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "MonitorFeed" WHERE "monitorId" = $1"#)
            .bind(seeded.monitor)
            .fetch_one(&pool)
            .await?;
    assert_eq!(filed, 1);
    assert_eq!(channels.posted.lock().len(), 1);
    Ok(())
}

/// A status that was over already when it was added to a monitor's timeline is filed and posted as
/// part of its history, with the time the monitor was in it. One that merely ended before its job
/// came to run is told as the change it was.
#[tokio::test]
async fn a_status_of_a_monitors_past_is_told_as_its_history() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let channels = Arc::new(Channels::default());
    let deps = deps_posting_to(&pool, &channels);
    let (project, monitor) = (seeded.project, seeded.monitor);
    let began = DateTime::UNIX_EPOCH + ChronoDuration::seconds(1_772_442_000);
    let ended = began + ChronoDuration::minutes(30);

    let added = status_change(&pool, &seeded, Some(seeded.user), began).await?;
    let added = history_follow_up_job(project, monitor, added, ended);
    run(&deps, added.payload["data"].clone()).await?;
    let quick = status_change(&pool, &seeded, Some(seeded.user), began).await?;
    sqlx::query(r#"UPDATE "MonitorStatusTimeline" SET "endsAt" = $2 WHERE _id = $1"#)
        .bind(quick)
        .bind(ended)
        .execute(&pool)
        .await?;
    let quick = follow_up_job(project, monitor, quick);
    run(&deps, quick.payload["data"].clone()).await?;

    let link =
        format!("[API \\*prod\\*](https://app.example.com/dashboard/{project}/monitors/{monitor})");
    let said = [
        format!("📜 Added **Offline** to the history of **Monitor {link}**: it was in this state from Mar 2, 2026, 9:00 AM UTC to Mar 2, 2026, 9:30 AM UTC."),
        format!("🔴 Changed Monitor **{link} State** to **Offline**"),
    ];
    let filed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed" WHERE "monitorId" = $1 ORDER BY "createdAt""#,
    )
    .bind(monitor)
    .fetch_all(&pool)
    .await?;
    assert_eq!(filed, said);
    let posted = channels.posted.lock().clone();
    let posted: Vec<String> = posted.into_iter().map(|post| post.markdown).collect();
    assert_eq!(posted, said);
    Ok(())
}

/// A monitor's status changes reach its channels in the order they were made, whichever
/// job the queue hands out first: one whose earlier ones are still queued, being tried
/// again, waits for its turn, none of its tries used, and holds back no other monitor's.
/// One left out after its last try holds up nothing.
#[tokio::test]
async fn a_monitors_status_changes_are_followed_up_in_the_order_they_were_made() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let other = seed_monitor(&pool, seeded.project, "Checkout", seeded.offline).await?;
    let channels = Arc::new(Channels::default());
    let deps = deps_posting_to(&pool, &channels);
    let worker = worker_on(&pool, &deps).await?;
    let queue = PgQueueBackend::new(pool.clone());
    let at = (Utc::now() - ChronoDuration::minutes(3)).trunc_subsecs(3);
    let (monitor, online) = (seeded.monitor, seeded.online);

    let down = status_change(&pool, &seeded, None, at).await?;
    let up = status_change_of(
        &pool,
        &seeded,
        monitor,
        online,
        None,
        at + ChronoDuration::seconds(20),
    )
    .await?;
    let others = status_change_of(
        &pool,
        &seeded,
        other,
        online,
        None,
        at + ChronoDuration::seconds(30),
    )
    .await?;
    for (of, change) in [(monitor, down), (monitor, up), (other, others)] {
        queue
            .enqueue(&follow_up_job(seeded.project, of, change))
            .await?
            .ok_or("each status change has a job of its own")?;
    }
    let said = || -> Vec<String> {
        channels
            .posted
            .lock()
            .iter()
            .map(|message| {
                let monitor = if message.record.id == other.to_string() {
                    "Checkout"
                } else {
                    "API"
                };
                let up = message.markdown.contains("**Operational**");
                format!("{monitor} {}", if up { "up" } else { "down" })
            })
            .collect()
    };

    // "down" is tried again later: "up", handed out first, waits behind it.
    due_in(&pool, down, 3600).await?;
    due_in(&pool, up, -60).await?;
    due_in(&pool, others, -30).await?;
    let first = worker.process_next_job(QueueName::Worker).await?;
    assert!(
        matches!(
            first,
            Some(JobProcessOutcome::WaitsItsTurn { wait, .. }) if wait == LOOK_AGAIN_AFTER
        ),
        "{first:?}"
    );
    assert_eq!(attempts_of(&pool, up).await?, 0);
    assert!(said().is_empty());
    let second = worker.process_next_job(QueueName::Worker).await?;
    assert!(
        matches!(
            second,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ),
        "{second:?}"
    );
    assert_eq!(said(), ["Checkout up"]);

    // "down" is followed up, then "up".
    due_in(&pool, down, -60).await?;
    for _ in 0..2 {
        due_in(&pool, up, -1).await?;
        worker.process_next_job(QueueName::Worker).await?;
    }
    assert_eq!(said(), ["Checkout up", "API down", "API up"]);

    // One left out after its last try holds up nothing.
    let left_out = status_change(&pool, &seeded, None, at + ChronoDuration::seconds(60)).await?;
    let last = status_change_of(
        &pool,
        &seeded,
        monitor,
        online,
        None,
        at + ChronoDuration::seconds(80),
    )
    .await?;
    for change in [left_out, last] {
        queue
            .enqueue(&follow_up_job(seeded.project, monitor, change))
            .await?;
    }
    sqlx::query(r#"UPDATE "ou_jobs" SET "status" = 'dead_letter' WHERE "idempotency_key" = $1"#)
        .bind(queue_key(left_out))
        .execute(&pool)
        .await?;
    worker.process_next_job(QueueName::Worker).await?;
    assert_eq!(said(), ["Checkout up", "API down", "API up", "API up"]);
    Ok(())
}

/// The status changes one change made to many monitors are each filed in their monitor's feed,
/// and posted in one go, each with what a message about several says of it: a channel of all
/// three hears of them once, and one of two of them of those two.
#[tokio::test]
async fn status_changes_made_together_are_each_filed_and_posted_in_one_go() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let web = seed_monitor(&pool, seeded.project, "Web", seeded.offline).await?;
    let gone = seed_monitor(&pool, seeded.project, "Gone", seeded.offline).await?;
    let mut made = Vec::new();
    for monitor in [seeded.monitor, web, gone] {
        let by = Some(seeded.user);
        let change =
            status_change_of(&pool, &seeded, monitor, seeded.offline, by, Utc::now()).await?;
        made.push((monitor, change));
    }
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(gone)
        .execute(&pool)
        .await?;
    let channels = Arc::new(Channels::default());
    let deps = deps_posting_to(&pool, &channels);

    assert!(follow_up_together_job(seeded.project, &[]).is_none());
    let job = follow_up_together_job(seeded.project, &made).ok_or("no job for three")?;
    let result = run(&deps, job.payload["data"].clone()).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);

    let filed: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "MonitorFeed" ORDER BY "createdAt""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(filed.len(), 2);
    assert!(filed.contains(&seeded.monitor) && filed.contains(&web));

    assert!(channels.posted.lock().is_empty(), "none is said on its own");
    let together = channels.posted_together.lock().clone();
    assert_eq!(together.len(), 1);
    // Every channel that hears of them: each monitor's own, and those its rules name.
    assert!(!together[0].shared_channels_only);
    assert!(together[0].except_where_heard.is_none());
    let together: Vec<&WorkspaceMessageOfMany> = together[0].messages.iter().collect();
    let about: Vec<&str> = together
        .iter()
        .map(|said| said.message.record.id.as_str())
        .collect();
    assert_eq!(about, [seeded.monitor.to_string(), web.to_string()]);
    assert_eq!(
        WorkspaceMessageOfMany::markdown_of(&together),
        format!(
            "🔴 Changed the State of **2 Monitors** to **Offline**:\n\
             - [API \\*prod\\*](https://app.example.com/dashboard/{project}/monitors/{})\n\
             - [Web](https://app.example.com/dashboard/{project}/monitors/{web})",
            seeded.monitor,
            project = seeded.project,
        )
    );
    for said in &together {
        assert_eq!(said.say_together_as, seeded.offline.to_string());
        assert_eq!(said.message.author_user_id, Some(seeded.user.to_string()));
    }
    Ok(())
}
