//! The jobs that tell the chats what they could not be told when it happened, as the database did
//! not answer (#18848). On a fresh copy of the schema (`OU_TEST_PG_URL`; skipped without it).

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, ChannelMembersNotAdded, NewRecordPost, PlaybookApproval,
    WaitingPosts, WorkspaceChannelNameSource, WorkspaceChannelsCreated, WorkspaceEventType,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, OWED_POSTS_JOB,
    RECORD_FOLLOW_UP_QUEUE, TRIES_OF_OWED_POSTS,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workers::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer, RECORD_CREATED_FOLLOW_UP_JOB,
};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, RecordOnCallPolicyStarter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Chats that can be told of a new record only once they were asked `fails` times.
#[derive(Debug, Default)]
struct Chats {
    fails: Mutex<u32>,
    /// Each time they were to be told of a new record: whether it was the last.
    announced: Mutex<Vec<bool>>,
    /// The lines that were gone through, by the record or the key, each with whether it was the
    /// last time.
    lines: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl WorkspaceMessaging for Chats {
    async fn announce_record(&self, new: &NewRecordPost<'_>) -> Result<(), String> {
        self.announced.lock().push(new.is_last_try);
        let mut fails = self.fails.lock();
        if *fails == 0 {
            return Ok(());
        }
        *fails -= 1;
        Err("the database does not answer".to_string())
    }

    async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        is_last_try: bool,
    ) -> Result<(), String> {
        let line = match waiting {
            WaitingPosts::OfNewRecord(record) => record.id.clone(),
            WaitingPosts::Owed(line) => line.to_string(),
        };
        self.lines.lock().push((line, is_last_try));
        Ok(())
    }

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

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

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

/// Pages nobody, and says which runs' messages it was asked to draw.
#[derive(Debug, Default)]
struct Runs(Mutex<Vec<Uuid>>);

#[async_trait]
impl RecordOnCallPolicyStarter for Runs {
    async fn start_policies_for_record(&self, _: &str, _: Uuid, _: Uuid) -> Result<(), String> {
        Ok(())
    }

    async fn page_for_change(&self, _: &Value) -> Result<(), String> {
        Ok(())
    }

    async fn go_on_with_declared_alerts(&self, _: &Value) -> Result<(), String> {
        Ok(())
    }

    async fn is_paged_by_episode(&self, _: Uuid, _: Uuid) -> Result<bool, String> {
        Ok(false)
    }

    async fn leave_paging_to_episode(&self, _: Uuid, _: Uuid) -> Result<(), String> {
        Ok(())
    }

    async fn draw_runs_of_record(&self, _: &str, _: Uuid) -> Result<(), String> {
        Ok(())
    }

    async fn draw_run(&self, run_id: Uuid) -> Result<(), String> {
        self.0.lock().push(run_id);
        Ok(())
    }
}

fn deps(pool: &PgPool, chats: &Arc<Chats>) -> ExecutorDeps {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
    let cache = Arc::new(LocalCacheBackend::new(100));
    ExecutorDeps::new(pool.clone(), service, cache)
        .with_workspace_messaging(Arc::clone(chats) as Arc<dyn WorkspaceMessaging>)
}

/// A new incident.
async fn incident(pool: &PgPool) -> TestResult<WorkspaceRecord> {
    let [project, state, severity, id] = [(); 4].map(|()| Uuid::new_v4());
    for (sql, ids) in [
        (
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2::text)"#,
            vec![project, project],
        ),
        (
            r#"INSERT INTO "IncidentState"
                   ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Identified', 'identified', '#ff0000', 1)"#,
            vec![state, project],
        ),
        (
            r#"INSERT INTO "IncidentSeverity"
                   ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
            vec![severity, project],
        ),
        (
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, 'Checkout is down', $1::text, $3, $4)"#,
            vec![id, project, state, severity],
        ),
    ] {
        let mut query = sqlx::query(sql);
        for id in ids {
            query = query.bind(id);
        }
        query.execute(pool).await?;
    }
    Ok(WorkspaceRecord::new(
        project.to_string(),
        WorkspaceEventType::Incident,
        id.to_string(),
    ))
}

async fn run(
    consumer: &RecordCreatedFollowUpConsumer,
    payload: Value,
    (attempt, most): (i32, i32),
) -> Result<(), HandlerError> {
    let queue = QueueName::RecordCreatedFollowUp;
    let name = RECORD_CREATED_FOLLOW_UP_JOB;
    let context = WorkerJobContext::new(name, queue, payload, JobDeadline::none());
    consumer.run(context.with_attempt(attempt, most)).await
}

/// The job of a new record gets more runs when its chats could not be told, and what was said of
/// the record waits until they were. Its last run lets that go all the same.
#[tokio::test]
async fn the_job_of_a_new_incident_runs_until_its_chats_are_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chats = Arc::new(Chats {
        fails: Mutex::new(2),
        ..Chats::default()
    });
    let kind = FollowUpHandlerKind::RecordCreated;
    let consumer = RecordCreatedFollowUpConsumer::new(deps(&pool, &chats), kind);
    let record = incident(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "max_attempts", "idempotency_key")
           VALUES ($1, '{"jobName": "RecordCreatedFollowUp"}', 'running', 5, $2)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(record_created_follow_up_key(&record).ok_or("no key")?)
    .execute(&pool)
    .await?;
    let job = || async {
        sqlx::query_as::<_, (i32, Option<String>)>(
            r#"SELECT "max_attempts", "payload"->>'isCreatedPosted' FROM "ou_jobs""#,
        )
        .fetch_one(&pool)
        .await
    };
    let payload = json!({ "recordType": "Incident", "recordId": record.id, "isQuiet": false });
    let most = TRIES_OF_OWED_POSTS;

    // The fifth run was the last there was.
    assert!(run(&consumer, payload.clone(), (5, 5)).await.is_err());
    assert_eq!(job().await?, (most, None));
    assert!(run(&consumer, payload.clone(), (6, most)).await.is_err());
    assert!(chats.lines.lock().is_empty());
    run(&consumer, payload.clone(), (7, most)).await?;
    assert_eq!(job().await?, (most, Some("true".to_string())));
    assert_eq!(*chats.announced.lock(), [false, false, false]);
    assert_eq!(*chats.lines.lock(), [(record.id.clone(), false)]);

    *chats.fails.lock() = 1;
    assert!(run(&consumer, payload, (most, most)).await.is_err());
    assert_eq!(chats.announced.lock().last(), Some(&true));
    assert_eq!(chats.lines.lock().last(), Some(&(record.id.clone(), true)));
    Ok(())
}

/// What is owed to the chats is done by a job of its own: what waits in it is gone through, and
/// the message of an on-call run is drawn.
#[tokio::test]
async fn what_is_owed_to_the_chats_is_done_by_a_job() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (chats, runs) = (Arc::new(Chats::default()), Arc::new(Runs::default()));
    let deps = deps(&pool, &chats)
        .with_on_call_policy_starter(Arc::clone(&runs) as Arc<dyn RecordOnCallPolicyStarter>);
    let consumer = RecordCreatedFollowUpConsumer::new(deps, FollowUpHandlerKind::OwedPosts);
    let owed = |data: Value| json!({ "jobName": OWED_POSTS_JOB, "data": data });

    let line = "workspace-posts-owed:Incident:1";
    let payload = owed(json!({ "line": line }));
    run(&consumer, payload.clone(), (1, 40)).await?;
    run(&consumer, payload, (40, 40)).await?;
    let gone_through = [(line.to_string(), false), (line.to_string(), true)];
    assert_eq!(*chats.lines.lock(), gone_through);

    let id = Uuid::new_v4();
    run(&consumer, owed(json!({ "runId": id })), (1, 40)).await?;
    assert_eq!(*runs.0.lock(), [id]);
    assert_eq!(chats.lines.lock().len(), 2);
    Ok(())
}
