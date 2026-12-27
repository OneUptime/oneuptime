//! A new record's follow-up job (Node's `RecordCreatedFollowUp`): it opens the record's Slack,
//! Microsoft Teams, Mattermost and Matrix channels, posts its Created message in them, and then
//! what was said about the record meanwhile.
//!
//! The job of an incident, an alert, an episode, a maintenance event and a monitor is queued with
//! the record itself, in one write ([`job_of_create`]), and holds what its create needs to go on
//! ([`CreateToGoOnWith`]). While the create's steps run they hold the job back ([`keep`]), so that
//! the owners and roles they add wait for the Created message; once they are done, and the workflows
//! that listen for a new record have started, the create lets it go ([`let_go_when_done`]). Where the
//! server stops in between, the job runs by itself after [`HELD_FOR_AT_MOST_SECONDS`] and does first
//! what the create had left to do. So it does, a few seconds later, where a step of the create
//! failed.
//!
//! The job of other records is queued as their create begins its work ([`hold`]).

use ou_db_pg::hooks::{CreateBy, OnCreate};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::props::InteractionProps;
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use ou_runtime::own_telemetry::with_queueing_trace;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::borrow::Cow;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// The job's name.
pub const RECORD_CREATED_FOLLOW_UP_JOB: &str = "RecordCreatedFollowUp";

/// How long a record's create may hold its job back.
const HELD_FOR_AT_MOST_SECONDS: u32 = 45;

/// How often a create, or a change, whose steps still run says so, and how often it may: steps that
/// take longer than ten minutes are stuck, and the job goes on with them.
const KEPT_EVERY: Duration = Duration::from_secs(15);
const KEPT_AT_MOST_TIMES: u32 = 40;

/// How soon the job goes on with a create a step failed of: what the step needs may not have
/// answered for a moment.
const GOES_ON_AFTER_SECONDS: u32 = 5;

/// What the workers listen on for jobs that are ready.
const JOBS_AVAILABLE: &str = "ou_jobs_available";

/// Where a job's data keeps what its create needs to go on.
pub const CREATE_TO_GO_ON_WITH: &str = "create";

/// Where a job's data says that no channel hears of the record by itself. Beside a create that is
/// yet to be gone on with, and in what that create had handed on: that it is one of long ago, of
/// which no workflow hears either.
pub const IS_QUIET: &str = "isQuiet";

/// What a create keeps in its `miscDataProps` while its project's privacy rules could not be read:
/// until they are, the record is private and no channel hears of it.
pub const PRIVACY_RULES_UNREAD: &str = "arePrivacyRulesUnread";

/// What the job keeps in the `miscDataProps` of a create it goes on with for the last time: a
/// step that fails now is not done any more, and none waits for it.
pub const IS_LAST_TRY: &str = "isLastTry";

/// What a job keeps of the create of its record until the create's steps are done.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateToGoOnWith {
    /// Who created the record.
    pub props: InteractionProps,
    /// What the create carried beside the record.
    #[serde(default)]
    pub misc_data_props: Map<String, Value>,
    /// What the hook that queued the job had handed on to its later steps.
    #[serde(default)]
    pub handed_on: Value,
}

fn payload(record: &WorkspaceRecord) -> Value {
    json!({
        "jobName": RECORD_CREATED_FOLLOW_UP_JOB,
        "data": {
            "recordType": record.event_type.table(),
            "recordId": record.id,
            "projectId": record.project_id,
        },
    })
}

/// The job a create queues with its record ([`ou_db_pg::hooks::OnCreate::job`]), which goes on
/// with the create, as `create_by` and `handed_on` leave it, should the server stop. None for a
/// kind that has no channels of its own.
pub fn job_of_create(
    record: &WorkspaceRecord,
    create_by: &CreateBy,
    handed_on: Value,
) -> Option<JobWithRecord> {
    let idempotency_key = record_created_follow_up_key(record)?;
    let mut payload = payload(record);
    payload["data"][CREATE_TO_GO_ON_WITH] = json!(CreateToGoOnWith {
        props: create_by.props.clone(),
        misc_data_props: create_by.misc_data_props.clone(),
        handed_on,
    });
    Some(JobWithRecord {
        queue: RECORD_FOLLOW_UP_QUEUE,
        idempotency_key,
        payload,
        held_for: Duration::from_secs(u64::from(HELD_FOR_AT_MOST_SECONDS)),
    })
}

/// A record's job, held back for as long as this is kept.
#[derive(Debug)]
#[must_use = "the job is held back only while this is kept"]
pub struct KeptFollowUp(Option<JoinHandle<()>>);

impl Drop for KeptFollowUp {
    fn drop(&mut self) {
        if let Some(keeping) = self.0.take() {
            keeping.abort();
        }
    }
}

/// Holds a new record's job back while its create's steps run: every [`KEPT_EVERY`] the job's
/// time is put off again. Ends with the server, and then the job runs.
pub fn keep(pool: Option<&PgPool>, record: &WorkspaceRecord) -> KeptFollowUp {
    let (Some(pool), Some(key)) = (pool, record_created_follow_up_key(record)) else {
        return KeptFollowUp(None);
    };
    let held_for = Duration::from_secs(u64::from(HELD_FOR_AT_MOST_SECONDS));
    hold_back(pool, RECORD_FOLLOW_UP_QUEUE, key, held_for)
}

/// [`keep`], for a `job` that goes on with something else than a new record.
pub fn keep_job(pool: &PgPool, job: &JobWithRecord) -> KeptFollowUp {
    hold_back(pool, job.queue, job.idempotency_key.clone(), job.held_for)
}

fn hold_back(pool: &PgPool, queue: &'static str, key: String, held_for: Duration) -> KeptFollowUp {
    let pool = pool.clone();
    KeptFollowUp(Some(ou_runtime::requests::spawn(async move {
        for _ in 0..KEPT_AT_MOST_TIMES {
            tokio::time::sleep(KEPT_EVERY).await;
            let put_off = sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "available_at" = NOW() + make_interval(secs => $3), "updated_at" = NOW()
                   WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
            )
            .bind(queue)
            .bind(&key)
            .bind(held_for.as_secs_f64())
            .execute(&pool)
            .await;
            if let Err(error) = put_off {
                tracing::debug!(job = %key, %error, "a record's follow-up job could not be held back");
            }
        }
        tracing::warn!(
            job = %key,
            "The steps that follow a new or changed record take longer than ten minutes: its follow-up job goes on with them."
        );
    })))
}

/// What a create's hooks carry to its `on_create_end` once its steps are done, for
/// [`let_go_when_done`].
#[derive(Debug)]
pub struct StepsDone {
    /// Holds the job back until then.
    pub kept: KeptFollowUp,
    /// Whether no channel hears of the record by itself ([`let_go`]).
    pub is_quiet: bool,
}

/// Lets a new record's job go at the end of its create, when its steps came to their end: its
/// creator is one of its owners by now, whom the project's rules may ask for. Where a step was
/// left, the job keeps the create and goes on with it.
pub async fn let_go_when_done(
    pool: Option<&PgPool>,
    record: &WorkspaceRecord,
    on_create: &mut OnCreate,
) {
    let Some(done) = on_create.carry_forward.take::<StepsDone>() else {
        return;
    };
    if on_create.steps_left.are_any() {
        go_on_soon(pool, record).await;
    } else {
        let_go(pool, record, done.is_quiet).await;
    }
}

/// Lets a new record's job go on with its create in a moment. One that runs already does so when
/// it runs again.
async fn go_on_soon(pool: Option<&PgPool>, record: &WorkspaceRecord) {
    let (Some(pool), Some(key)) = (pool, record_created_follow_up_key(record)) else {
        return;
    };
    let told = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "available_at" = LEAST("available_at", NOW() + make_interval(secs => $3)),
               "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .bind(f64::from(GOES_ON_AFTER_SECONDS))
    .execute(pool)
    .await;
    if let Err(error) = told {
        tracing::warn!(
            record_id = %record.id,
            %error,
            "a new record's follow-up job goes on with its create once it is held back no longer"
        );
    }
}

/// Keeps in a new record's job what its create carries beside the record by now (`misc`), so that
/// the job goes on from there. One that has let go of the create stays as it is.
pub async fn keep_misc_data(pool: &PgPool, record: &WorkspaceRecord, misc: &Map<String, Value>) {
    let Some(key) = record_created_follow_up_key(record) else {
        return;
    };
    let kept = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = jsonb_set("payload", '{data,create,miscDataProps}', $3),
               "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
             AND "payload" #> '{data,create}' IS NOT NULL"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .bind(json!(misc))
    .execute(pool)
    .await;
    if let Err(error) = kept {
        tracing::warn!(
            record_id = %record.id,
            %error,
            "what is known of a new record by now could not be kept in its follow-up job"
        );
    }
}

/// Adds `ids` to the list `name` in the `miscDataProps` that a new record's job keeps for its
/// create, so that the job goes on from there. One that has let go of the create stays as it is.
pub async fn keep_ids(pool: &PgPool, record: &WorkspaceRecord, name: &str, ids: &[Uuid]) {
    let Some(key) = record_created_follow_up_key(record) else {
        return;
    };
    let kept = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = jsonb_set(
                   "payload",
                   ARRAY['data', 'create', 'miscDataProps', $3::text],
                   COALESCE(
                       "payload" #> ARRAY['data', 'create', 'miscDataProps', $3::text],
                       '[]'::jsonb
                   ) || $4::jsonb
               ),
               "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
             AND "payload" #> '{data,create}' IS NOT NULL"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .bind(name)
    .bind(json!(ids))
    .execute(pool)
    .await;
    if let Err(error) = kept {
        tracing::warn!(
            record_id = %record.id,
            name,
            %error,
            "what a new record's create is about to do could not be kept in its follow-up job"
        );
    }
}

/// Whether the privacy rules of a new record are still to be read: its create, or its follow-up
/// job, asks them again ([`PRIVACY_RULES_UNREAD`]).
pub async fn are_privacy_rules_unread(
    pool: &PgPool,
    record: &WorkspaceRecord,
) -> Result<bool, sqlx::Error> {
    let Some(key) = record_created_follow_up_key(record) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
                 AND "payload" #> ARRAY['data', 'create', 'miscDataProps', $3::text] IS NOT NULL
           )"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .bind(PRIVACY_RULES_UNREAD)
    .fetch_one(pool)
    .await
}

/// The held follow-up job for a new record, for [`ou_db_pg::hooks::OnCreate::job`] so it is
/// written in the same transaction as the record's INSERT, before any creator-owner row is written.
pub fn hold_job(record: &WorkspaceRecord) -> Option<JobWithRecord> {
    let idempotency_key = record_created_follow_up_key(record)?;
    Some(JobWithRecord {
        queue: RECORD_FOLLOW_UP_QUEUE,
        idempotency_key,
        payload: payload(record),
        held_for: Duration::from_secs(u64::from(HELD_FOR_AT_MOST_SECONDS)),
    })
}

/// Queues a new record's follow-up job, to run once [`let_go`] says its create is done: until its
/// Created message is out, every other message about the record waits for it.
pub async fn hold(pool: Option<&PgPool>, record: &WorkspaceRecord) {
    let (Some(pool), Some(job)) = (pool, hold_job(record)) else {
        return;
    };
    if let Err(error) = queue(pool, &job).await {
        tracing::warn!(
            record_id = %record.id,
            error = %error,
            "a new record's follow-up job could not be queued yet"
        );
    }
}

async fn queue(pool: &PgPool, job: &JobWithRecord) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    job.queue_on(&mut conn).await
}

/// Lets a new record's follow-up job run now that its create is done, queueing it if it is not.
/// `is_quiet` for one no channel hears of by itself: an alert whose grouping rule tells of its
/// episode instead. The job's data then names the record alone, which says that nothing is left
/// of its create.
pub async fn let_go(pool: Option<&PgPool>, record: &WorkspaceRecord, is_quiet: bool) {
    let (Some(pool), Some(key)) = (pool, record_created_follow_up_key(record)) else {
        return;
    };
    if let Err(error) = try_let_go(pool, &key, record, is_quiet).await {
        // Unit test databases built from the schema alone have no job table.
        tracing::warn!(
            record_id = %record.id,
            error = %error,
            "a new record's follow-up job could not be queued: its channels are not opened"
        );
    }
}

async fn try_let_go(
    pool: &PgPool,
    key: &str,
    record: &WorkspaceRecord,
    is_quiet: bool,
) -> Result<(), sqlx::Error> {
    let mut payload = payload(record);
    payload["data"]["isQuiet"] = json!(is_quiet);
    let held = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "available_at" = LEAST("available_at", NOW()), "updated_at" = NOW(),
               "payload" = "payload" || $3
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(key)
    .bind(&*with_queueing_trace(Cow::Borrowed(&payload)))
    .execute(pool)
    .await?;
    if held.rows_affected() == 0 {
        // Not held: queued now, unless it has run already, for a create that took too long.
        let has_run: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "ou_jobs" WHERE "queue" = $1 AND "idempotency_key" = $2
               )"#,
        )
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .bind(key)
        .fetch_one(pool)
        .await?;
        if !has_run {
            let job = JobWithRecord {
                queue: RECORD_FOLLOW_UP_QUEUE,
                idempotency_key: key.to_string(),
                payload,
                held_for: Duration::ZERO,
            };
            queue(pool, &job).await?;
        }
    }
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(JOBS_AVAILABLE)
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::WorkspaceEventType;

    #[test]
    fn the_job_names_its_record_by_its_table() {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::AlertEpisode, "AB-1");
        let key = record_created_follow_up_key(&record).unwrap_or_default();
        assert_eq!(key, "record-created-follow-up:AlertEpisode:ab-1");
        assert_eq!(
            payload(&record)["data"],
            json!({ "recordType": "AlertEpisode", "recordId": "AB-1", "projectId": "p" })
        );
    }

    /// What the job keeps of a create is what the create had: who made the record, and what it
    /// carried beside it.
    #[test]
    fn the_job_keeps_what_its_create_needs_to_go_on() -> Result<(), Box<dyn std::error::Error>> {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Incident, "ab-1");
        let mut create_by = CreateBy::new(
            Map::new(),
            InteractionProps::for_user("u".to_string(), Some("p".to_string())),
        );
        create_by
            .misc_data_props
            .insert("ownerTeams".to_string(), json!(["t"]));
        let job = job_of_create(&record, &create_by, json!({ "memberIds": ["m"] }))
            .ok_or("an incident has a job")?;
        let kept: CreateToGoOnWith =
            serde_json::from_value(job.payload["data"][CREATE_TO_GO_ON_WITH].clone())?;
        assert_eq!(kept.props, create_by.props);
        assert_eq!(kept.misc_data_props["ownerTeams"], json!(["t"]));
        assert_eq!(kept.handed_on["memberIds"], json!(["m"]));
        assert_eq!(
            Some(job.idempotency_key),
            record_created_follow_up_key(&record)
        );
        Ok(())
    }
}
