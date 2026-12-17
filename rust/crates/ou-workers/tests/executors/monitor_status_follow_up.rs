//! `MonitorStatusTimeline:FollowUpStatusChanges`: a monitor's status change is filed in its
//! feed as Node files it, and posted to the monitor's Slack, Microsoft Teams and Mattermost
//! channels led by whoever made it.

use crate::fixtures::{deps, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const JOB: &str = "MonitorStatusTimeline:FollowUpStatusChanges";

/// The messages posted to records' channels.
#[derive(Debug, Default)]
struct Channels {
    posted: Mutex<Vec<WorkspaceMessage>>,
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

    async fn post_messages_together(&self, _messages: &[WorkspaceMessageOfMany]) {}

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

    fn refresh_on_call_policy_run_message(&self, _execution_log_id: &str) {}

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
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
             (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'API *prod*', $2, 'Website', $3) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("api-{}", Uuid::new_v4().simple()))
    .bind(offline)
    .fetch_one(pool)
    .await?;
    Ok(Seeded {
        project,
        monitor,
        user,
        offline,
    })
}

/// A status change of the seeded monitor to Offline, made by `user` at `at`.
async fn status_change(
    pool: &PgPool,
    seeded: &Seeded,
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
    .bind(seeded.monitor)
    .bind(seeded.offline)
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

/// Runs the job as the worker does, for the job data `data`.
async fn run(
    deps: &ExecutorDeps,
    data: Value,
) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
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
    let feed: Vec<(
        String,
        String,
        Option<String>,
        String,
        Option<Uuid>,
        Option<DateTime<Utc>>,
    )> = sqlx::query_as(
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
