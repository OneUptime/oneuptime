//! The follow-up queue of records (`QueueName::RecordCreatedFollowUp`, Node's
//! `RecordCreatedFollowUpRun`): what a new record, or a change of one, still needs once its write
//! has answered. Its jobs:
//!
//! - `RecordCreatedFollowUp`, for a new record: whatever its create had left to do when its server
//!   stopped, or a step of it failed; its on-call policies' pages; then its Slack, Microsoft Teams,
//!   Mattermost and Matrix channels, opened as the project's rules say, with its Created message
//!   first and what was said of it meanwhile after it. It is run again until the chats were told,
//!   more often than another job is.
//! - `RecordStateChangeFollowUp`: a state change whose writer could not wait for a workspace, such
//!   as a monitor's evaluation, written in its record's feed and posted in its channels.
//! - `RecordStateChangeSteps`: whatever a state change of a record sets off - the end of its pages,
//!   the records that follow it, its SLA, its reminders - when the server that wrote the change
//!   stopped, or a step of it failed.
//! - `EpisodeMembersAddedPost`: the records added to an episode at once, or by its grouping rule
//!   within ten seconds, in one entry.
//! - `RecordChangedPaging`: the on-call pages that a change of a record starts, and an incident's
//!   SLA and a record's reminders by what it is now, where the server that wrote the change did not
//!   get to all of them.
//! - `DeclaredAlertsFollowUp`: the alerts an incident was declared from, acknowledged as whoever
//!   declared it asked, where the server that did so did not get to all of them.
//! - `WorkspacePostsOwed`: what was asked for in the chats and could not be done then, as what it
//!   goes by could not be read.
//! - `RecordLineOwed`: a line that a change of a record owes its feed, and the line's message in the
//!   record's channels, where the server that made the change did not get to them.
//! - `RecordVideoCalls`: the video calls that the project's rules ask for on an incident or an
//!   alert, new or changed, so that nobody waits for Zoom, Google or Microsoft. One at a time for
//!   each record: the next one finds the calls of the one before.

use crate::bullmq_cutover::kept_creates::create_kept_by_node;
use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::interfaces::LuaInterface;
use ou_db_pg::hooks::CreateBy;
use ou_db_pg::job_with_record::{next_turn, take_gathered};
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, NewRecordPost, WaitingPosts, WorkspaceChannelNameSource,
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessaging,
    WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE, TRIES_OF_OWED_POSTS,
};
use ou_db_pg::{find_table, InteractionProps, PgRow};
use ou_delivery_ledger::as_last_attempt;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_model_hooks::created_entries::created_entry;
use ou_model_hooks::feed_posts::{entry_message, EntryAuthor};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::record_follow_up::{
    are_privacy_rules_unread, CreateToGoOnWith, CREATE_TO_GO_ON_WITH, IS_LAST_TRY, IS_QUIET,
};
use ou_model_hooks::state_changes::{RecordStates, StateChangePost};
use ou_model_hooks::DashboardUrl;
use ou_runtime::again::until_it_works;
use ou_schema_ir::PgTableDescriptor;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

/// Job name for post-create follow-up work on incidents, alerts, episodes, maintenance events,
/// monitors and on-call policies.
pub const RECORD_CREATED_FOLLOW_UP_JOB: &str =
    ou_model_hooks::record_follow_up::RECORD_CREATED_FOLLOW_UP_JOB;
/// Job name for deferred state-change feed/workspace posting.
pub const RECORD_STATE_CHANGE_FOLLOW_UP_JOB: &str = "RecordStateChangeFollowUp";
/// Job name for what a state change of a record sets off.
pub const RECORD_STATE_CHANGE_STEPS_JOB: &str = "RecordStateChangeSteps";
/// Job name for consolidated episode member-added feed posting.
pub const EPISODE_MEMBERS_ADDED_POST_JOB: &str = "EpisodeMembersAddedPost";
/// Job name for the on-call pages that a change of a record starts, its SLA and its reminders.
pub const RECORD_CHANGED_PAGING_JOB: &str = "RecordChangedPaging";
/// Job name for the alerts an incident was declared from, which are acknowledged behind it.
pub const DECLARED_ALERTS_FOLLOW_UP_JOB: &str = "DeclaredAlertsFollowUp";
/// Job name for a line that a change of a record owes its feed.
pub const RECORD_LINE_OWED_JOB: &str = ou_model_hooks::owed_lines::RECORD_LINE_OWED_JOB;
/// Job name for the video calls that the project's rules ask for on an incident or an alert.
pub const RECORD_VIDEO_CALLS_JOB: &str = "RecordVideoCalls";

const STATE_CHANGE_LINE_PREFIX: &str = "record-state-change-follow-up:line:";
const EPISODE_MEMBERS_LINE_PREFIX: &str = "episode-members-added-post:line:";
const ZRANGE_LUA: &str = "return redis.call('ZRANGE', KEYS[1], 0, tonumber(ARGV[1]))";
const ZREM_LUA: &str = "return redis.call('ZREM', KEYS[1], unpack(ARGV))";

/// Which handler variant on `QueueName::RecordCreatedFollowUp` to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpHandlerKind {
    /// Post-create follow-up (`RecordCreatedFollowUp`).
    RecordCreated,
    /// Deferred state-change feed posting (`RecordStateChangeFollowUp`).
    RecordStateChange,
    /// What a state change of a record sets off (`RecordStateChangeSteps`).
    RecordStateChangeSteps,
    /// Consolidated episode member-added feed posting (`EpisodeMembersAddedPost`).
    EpisodeMembersAdded,
    /// The on-call pages that a change of a record starts, its SLA and its reminders
    /// (`RecordChangedPaging`).
    RecordChanged,
    /// The alerts an incident was declared from (`DeclaredAlertsFollowUp`).
    DeclaredAlerts,
    /// What is still owed to the chats (`WorkspacePostsOwed`).
    OwedPosts,
    /// A line that a change of a record owes its feed (`RecordLineOwed`).
    OwedLine,
    /// The video calls that the project's rules ask for (`RecordVideoCalls`).
    RecordVideoCalls,
}

/// The runs the job of a new record has for all but what its chats are told.
const TRIES_OF_ITS_CREATE: i32 = 5;

/// How the job of a new record is run this time.
#[derive(Debug, Clone, Copy)]
struct ThisRun {
    /// Whether its Created message is out already.
    is_created_posted: bool,
    /// Whether all but what its chats are told is done for the last time.
    is_last_try: bool,
    /// Whether what they are told is, too.
    is_last_for_chats: bool,
}

impl ThisRun {
    fn of(ctx: &WorkerJobContext) -> Self {
        Self {
            is_created_posted: ctx.payload.get(IS_CREATED_POSTED) == Some(&json!(true)),
            is_last_try: ctx.attempt >= ctx.max_attempts.min(TRIES_OF_ITS_CREATE),
            is_last_for_chats: ctx.attempt >= TRIES_OF_OWED_POSTS,
        }
    }
}

/// Queue consumer for `QueueName::RecordCreatedFollowUp`.
#[derive(Debug, Clone)]
pub struct RecordCreatedFollowUpConsumer {
    deps: ExecutorDeps,
    kind: FollowUpHandlerKind,
    feeds: RecordFeeds,
    /// What opens a record's channels and posts in them: the server's workspace messaging.
    messaging: Arc<dyn WorkspaceMessaging>,
}

impl RecordCreatedFollowUpConsumer {
    /// Creates a consumer for `kind` backed by `deps`.
    pub fn new(deps: ExecutorDeps, kind: FollowUpHandlerKind) -> Self {
        let messaging: Arc<dyn WorkspaceMessaging> = Arc::clone(&deps.workspace_messaging);
        let feeds = RecordFeeds::new(DashboardUrl::from_env(&deps.env), Arc::clone(&messaging));
        Self {
            deps,
            kind,
            feeds,
            messaging,
        }
    }
}

#[async_trait]
impl WorkerJobHandler for RecordCreatedFollowUpConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        if ctx.is_last_attempt() {
            as_last_attempt(self.follow_up(&ctx)).await
        } else {
            self.follow_up(&ctx).await
        }
    }
}

impl RecordCreatedFollowUpConsumer {
    async fn follow_up(&self, ctx: &WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        match self.kind {
            FollowUpHandlerKind::RecordCreated => {
                self.follow_up_created(data, ThisRun::of(ctx)).await
            }
            FollowUpHandlerKind::RecordStateChange => self.post_state_changes(data).await,
            FollowUpHandlerKind::RecordStateChangeSteps => {
                self.go_on_with_state_change(data, ctx.is_last_attempt())
                    .await
            }
            FollowUpHandlerKind::EpisodeMembersAdded => {
                // What a grouping rule adds from here on is the next job's.
                let gathered = take_gathered(&self.deps.pool, RECORD_FOLLOW_UP_QUEUE, &ctx.payload)
                    .await
                    .map_err(failed)?;
                match gathered {
                    Some(payload) => {
                        self.post_members_added(unwrap_data(&payload), ctx.attempt > 1)
                            .await
                    }
                    None => Ok(()),
                }
            }
            FollowUpHandlerKind::RecordChanged => match &self.deps.on_call_policy_starter {
                Some(starter) => starter
                    .page_for_change(data)
                    .await
                    .map_err(HandlerError::Failed),
                None => Ok(()),
            },
            FollowUpHandlerKind::DeclaredAlerts => match &self.deps.on_call_policy_starter {
                Some(starter) => {
                    let moved = starter.go_on_with_declared_alerts(data).await;
                    moved.map_err(HandlerError::Failed)
                }
                None => Ok(()),
            },
            FollowUpHandlerKind::OwedPosts => {
                self.do_what_is_owed(data, ctx.is_last_attempt()).await
            }
            FollowUpHandlerKind::OwedLine => {
                let written = self.feeds.write_owed_line(&self.deps.service, data).await;
                written.map_err(failed)
            }
            FollowUpHandlerKind::RecordVideoCalls => self.start_video_calls(data).await,
        }
    }
}

/// Has a job start the video calls that the project's rules ask for on `record`, an incident or an
/// alert that is new or has changed. There is none where no rule of the project asks for one.
pub async fn queue_video_calls(pool: &PgPool, record: &WorkspaceRecord) -> Result<(), JobError> {
    let mut connection = pool.acquire().await?;
    let is_one_asked_for: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "WorkspaceNotificationRule"
               WHERE "projectId" = $1::uuid AND "eventType" = $2 AND "deletedAt" IS NULL
                   AND "notificationRule"->>'shouldStartVideoCall' = 'true')"#,
    )
    .bind(&record.project_id)
    .bind(record.event_type.as_str())
    .fetch_one(&mut *connection)
    .await?;
    if !is_one_asked_for {
        return Ok(());
    }
    let record_id = record.id.to_ascii_lowercase();
    let mut job = EnqueueJob::new(
        RECORD_FOLLOW_UP_QUEUE,
        json!({
            "jobName": RECORD_VIDEO_CALLS_JOB,
            "data": {
                "recordType": record.event_type.table(),
                "recordId": record_id,
                "projectId": record.project_id,
            },
        }),
    );
    job.waiting_dedup_key = Some(format!("record-video-calls:{record_id}"));
    // It is tried as long as what else a record's chats are owed.
    job.max_attempts = TRIES_OF_OWED_POSTS;
    job.priority = next_turn(&mut connection, &job.queue, &job.payload).await?;
    drop(connection);
    PgJobQueue::new(pool.clone()).enqueue(&job).await?;
    Ok(())
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

fn parse_uuid(data: &Value, keys: &[&str]) -> Option<Uuid> {
    for key in keys {
        if let Some(id) = data
            .get(*key)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            return Some(id);
        }
    }
    None
}

/// What a job's payload says once its record's Created message is out, so that the job run again
/// does not post it twice.
const IS_CREATED_POSTED: &str = "isCreatedPosted";

/// The state timeline of a kind of record its create writes the first row of.
struct Timeline {
    table: &'static str,
    record_column: &'static str,
    state_column: &'static str,
    /// The record's column of the state it is in.
    current_state: &'static str,
    /// Whether status pages' subscribers hear of its rows.
    has_subscribers: bool,
}

const fn timeline_of(record: WorkspaceEventType) -> Option<Timeline> {
    match record {
        WorkspaceEventType::Incident => Some(Timeline {
            table: "IncidentStateTimeline",
            record_column: "incidentId",
            state_column: "incidentStateId",
            current_state: "currentIncidentStateId",
            has_subscribers: true,
        }),
        WorkspaceEventType::Alert => Some(Timeline {
            table: "AlertStateTimeline",
            record_column: "alertId",
            state_column: "alertStateId",
            current_state: "currentAlertStateId",
            has_subscribers: false,
        }),
        WorkspaceEventType::IncidentEpisode => Some(Timeline {
            table: "IncidentEpisodeStateTimeline",
            record_column: "incidentEpisodeId",
            state_column: "incidentStateId",
            current_state: "currentIncidentStateId",
            has_subscribers: true,
        }),
        WorkspaceEventType::AlertEpisode => Some(Timeline {
            table: "AlertEpisodeStateTimeline",
            record_column: "alertEpisodeId",
            state_column: "alertStateId",
            current_state: "currentAlertStateId",
            has_subscribers: false,
        }),
        _ => None,
    }
}

/// The column a kind of record's number is in; none for one that goes by its name.
const fn number_column(record: WorkspaceEventType) -> Option<&'static str> {
    match record {
        WorkspaceEventType::Incident => Some("incidentNumber"),
        WorkspaceEventType::Alert => Some("alertNumber"),
        WorkspaceEventType::IncidentEpisode | WorkspaceEventType::AlertEpisode => {
            Some("episodeNumber")
        }
        WorkspaceEventType::ScheduledMaintenance => Some("scheduledMaintenanceNumber"),
        _ => None,
    }
}

fn text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Whether the job of a kind of record is queued with the record and goes on with its create.
const fn goes_on_with_create(record: WorkspaceEventType) -> bool {
    timeline_of(record).is_some()
        || matches!(
            record,
            WorkspaceEventType::ScheduledMaintenance | WorkspaceEventType::Monitor
        )
}

/// Who created a record whose job does not say, as its row has it: OneUptime itself, an API key or
/// a person, without what they may do. A step that needs their permission is left out.
pub(crate) fn creator_of(row: &PgRow, project_id: &str) -> InteractionProps {
    let user_id = text(row, "createdByUserId");
    let actor = (
        text(row, "createdByActorType"),
        text(row, "createdByActorId"),
    );
    match (actor, user_id) {
        ((Some("System"), _), user_id) => InteractionProps {
            user_id: user_id.map(str::to_string),
            ..InteractionProps::root()
        },
        ((None, _), None) => InteractionProps::root(),
        ((Some("ApiKey"), Some(key_id)), _) => {
            InteractionProps::for_api_key(project_id, key_id, None::<String>)
        }
        (_, Some(user_id)) => InteractionProps::for_user(user_id, Some(project_id)),
        (_, None) => InteractionProps {
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::public()
        },
    }
}

/// The create a job keeps, and what it had handed on.
fn create_by_of(kept: CreateToGoOnWith) -> (CreateBy, Value) {
    let mut create_by = CreateBy::new(PgRow::new(), kept.props);
    create_by.misc_data_props = kept.misc_data_props;
    (create_by, kept.handed_on)
}

/// `create_by` as a job goes on with it, for the last time if `is_last_try`: the request that made
/// it is over.
fn after_its_request(mut create_by: CreateBy, is_last_try: bool) -> CreateBy {
    create_by.props.request_id = None;
    if is_last_try {
        let misc = &mut create_by.misc_data_props;
        misc.insert(IS_LAST_TRY.to_string(), json!(true));
    }
    create_by
}

/// What a record's channels are named from.
fn name_source(record: WorkspaceEventType, row: &PgRow) -> WorkspaceChannelNameSource {
    match number_column(record) {
        Some(number) => WorkspaceChannelNameSource::Numbered {
            number: row.get(number).and_then(Value::as_i64).unwrap_or_default(),
            number_with_prefix: text(row, &format!("{number}WithPrefix")).map(str::to_string),
        },
        None => WorkspaceChannelNameSource::Named {
            name: text(row, "name").unwrap_or_default().to_string(),
        },
    }
}

impl RecordCreatedFollowUpConsumer {
    async fn follow_up_created(&self, data: &Value, this_run: ThisRun) -> Result<(), HandlerError> {
        let kind = data
            .get("recordType")
            .and_then(Value::as_str)
            .and_then(WorkspaceEventType::from_table);
        let id_keys = [
            "recordId",
            "incidentId",
            "alertId",
            "incidentEpisodeId",
            "alertEpisodeId",
        ];
        let (Some(kind), Some(id)) = (kind, parse_uuid(data, &id_keys)) else {
            return Ok(());
        };
        let mut are_chats_told = false;
        let done = self
            .follow_up_record(kind, id, data, this_run, &mut are_chats_told)
            .await;
        if done.is_err() && !are_chats_told {
            self.run_until_chats_are_told(kind, id).await;
        }
        done
    }

    /// Gives the job of a new record, which runs now, the runs it takes to tell its chats when the
    /// database does not answer for a while.
    async fn run_until_chats_are_told(&self, kind: WorkspaceEventType, id: Uuid) {
        let record = WorkspaceRecord::new("", kind, id.to_string());
        let Some(key) = record_created_follow_up_key(&record) else {
            return;
        };
        let given = until_it_works("giving the job of a new record more runs", || {
            sqlx::query(
                r#"UPDATE "ou_jobs" SET "max_attempts" = GREATEST("max_attempts", $3)
                   WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'running'"#,
            )
            .bind(RECORD_FOLLOW_UP_QUEUE)
            .bind(key.clone())
            .bind(TRIES_OF_OWED_POSTS)
            .execute(&self.deps.pool)
        });
        if let Err(error) = given.await {
            tracing::error!(record_id = %id, %error, "the job of a new record got no more runs");
        }
    }

    /// Does what a new record still needs, each part whether or not another fails.
    async fn follow_up_record(
        &self,
        kind: WorkspaceEventType,
        id: Uuid,
        data: &Value,
        this_run: ThisRun,
        are_chats_told: &mut bool,
    ) -> Result<(), HandlerError> {
        let Some(mut row) = self.read(kind, id).await? else {
            return Ok(());
        };
        let project_id = text(&row, "projectId").unwrap_or_default();
        let record = WorkspaceRecord::new(project_id, kind, id.to_string());
        // One part that fails is run again; the others are not kept from the record.
        let mut created = Ok(());
        let is_told_quiet = data.get(IS_QUIET).and_then(Value::as_bool);
        // One that keeps the create beside it has yet to go on with that.
        let has_ended = data.get(CREATE_TO_GO_ON_WITH).is_none();
        let is_quiet = match is_told_quiet.filter(|_| has_ended) {
            Some(is_quiet) => is_quiet,
            // The create ended before it said so. It says so when it comes to its end now.
            None => {
                let mut said = None;
                if goes_on_with_create(kind) {
                    created = self
                        .go_on_with_create(&record, id, &row, data, this_run.is_last_try)
                        .await;
                    let Some(as_it_is_now) = self.read(kind, id).await? else {
                        return Ok(());
                    };
                    row = as_it_is_now;
                    said = self.what_the_create_said(&record).await?;
                }
                match said {
                    Some(is_quiet) => is_quiet,
                    None => self.is_paged_by_episode(&record).await?,
                }
            }
        };
        let is_quiet = is_quiet || is_told_quiet == Some(true);

        let written = self.write_what_is_missing(&record, &row).await;
        let paged = self.start_on_call_policies(&record, is_quiet).await;
        let told = async {
            let is_privacy_open = !this_run.is_last_try
                && are_privacy_rules_unread(&self.deps.pool, &record)
                    .await
                    .map_err(failed)?;
            if is_privacy_open {
                return Err(HandlerError::Failed(
                    "no channel hears of a new record whose privacy rules could not be read yet"
                        .to_string(),
                ));
            }
            self.tell_channels(&record, &row, is_quiet, this_run).await
        };
        let told = told.await;
        *are_chats_told = told.is_ok();
        created.and(written).and(paged).and(told)
    }

    /// Does what a record's create had left to do when its server stopped, or a step of it failed,
    /// as whoever created it (`PgService::finish_create`).
    async fn go_on_with_create(
        &self,
        record: &WorkspaceRecord,
        id: Uuid,
        row: &PgRow,
        data: &Value,
        is_last_try: bool,
    ) -> Result<(), HandlerError> {
        let Some(table) = record.event_type.table().and_then(find_table) else {
            return Ok(());
        };
        let kept = data.get(CREATE_TO_GO_ON_WITH).and_then(|create| {
            CreateToGoOnWith::deserialize(create)
                .inspect_err(|error| {
                    tracing::error!(
                        record_id = %record.id,
                        %error,
                        "what the job of a new record keeps of its create could not be read"
                    );
                })
                .ok()
        });
        let (create_by, handed_on) = match kept {
            Some(kept) => create_by_of(kept),
            None => create_kept_by_node(
                data.get("context").unwrap_or(&Value::Null),
                creator_of(row, &record.project_id),
            ),
        };
        tracing::warn!(
            record_type = table.table_name,
            record_id = %record.id,
            "the create of a record ended before its steps were done: they are done now"
        );
        let create_by = after_its_request(create_by, is_last_try);
        // A Node.js release started the workflows of a new record as it wrote it, before this job.
        // A create of long ago starts none.
        let is_of_long_ago = data.get(IS_QUIET) == Some(&json!(true));
        let starts_workflows = data.get(CREATE_TO_GO_ON_WITH).is_some() && !is_of_long_ago;
        self.go_on(table, id, (create_by, handed_on), starts_workflows)
            .await
    }

    /// Does what a state change of a record sets off, and was not done when its server wrote it, by
    /// the line it added to the record's timeline. A line that is gone sets off nothing.
    async fn go_on_with_state_change(
        &self,
        data: &Value,
        is_last_try: bool,
    ) -> Result<(), HandlerError> {
        let timeline = data.get("timeline").and_then(Value::as_str);
        let (Some(timeline), Some(line_id)) =
            (timeline.and_then(find_table), parse_uuid(data, &["lineId"]))
        else {
            return Err(HandlerError::Failed(
                "the job of a state change does not say of which".to_string(),
            ));
        };
        let kept = data.get(CREATE_TO_GO_ON_WITH).unwrap_or(&Value::Null);
        let kept = CreateToGoOnWith::deserialize(kept).map_err(failed)?;
        let (create_by, handed_on) = create_by_of(kept);
        tracing::warn!(
            timeline = timeline.table_name,
            %line_id,
            "a state change ended before all it sets off was done: the rest is done now"
        );
        let create_by = after_its_request(create_by, is_last_try);
        self.go_on(timeline, line_id, (create_by, handed_on), true)
            .await
    }

    async fn go_on(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        (create_by, handed_on): (CreateBy, Value),
        starts_workflows: bool,
    ) -> Result<(), HandlerError> {
        let service = &self.deps.service;
        let went_on = if starts_workflows {
            service.finish_create(table, id, create_by, handed_on).await
        } else {
            service
                .go_on_with_create(table, id, create_by, handed_on)
                .await
        };
        went_on.map(|_| ()).map_err(failed)
    }

    /// Whether the record is quiet, as its create wrote in the running job when it came to its end
    /// (`record_follow_up::let_go`).
    async fn what_the_create_said(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<Option<bool>, HandlerError> {
        let Some(key) = record_created_follow_up_key(record) else {
            return Ok(None);
        };
        let said: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT ("payload"->'data'->>'isQuiet')::boolean FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'running'"#,
        )
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .bind(&key)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(failed)?;
        Ok(said.flatten())
    }

    async fn read(
        &self,
        kind: WorkspaceEventType,
        id: Uuid,
    ) -> Result<Option<PgRow>, HandlerError> {
        let Some(table) = kind.table().and_then(find_table) else {
            return Ok(None);
        };
        let mut columns = vec!["projectId".to_string()];
        columns.extend(
            number_column(kind)
                .into_iter()
                .flat_map(|number| [number.to_string(), format!("{number}WithPrefix")]),
        );
        columns.extend(timeline_of(kind).map(|timeline| timeline.current_state.to_string()));
        columns.extend(
            [
                "name",
                "isPrivate",
                "createdByUserId",
                "createdByActorType",
                "createdByActorId",
            ]
            .map(str::to_string),
        );
        let select: Map<String, Value> = columns
            .into_iter()
            .filter(|column| table.find_column(column).is_some())
            .map(|column| (column, json!(true)))
            .collect();
        let found = self
            .deps
            .service
            .find_by(
                table,
                Map::from_iter([("_id".to_string(), json!(id))]),
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(failed)?;
        Ok(found.rows.into_iter().next())
    }

    /// Writes a new record's first state and what its feed opens with, where its create could not.
    async fn write_what_is_missing(
        &self,
        record: &WorkspaceRecord,
        row: &PgRow,
    ) -> Result<(), HandlerError> {
        self.write_first_state(record, row).await?;
        // The creates of the others write it before their job is queued.
        if !goes_on_with_create(record.event_type) {
            return Ok(());
        }
        let service = &self.deps.service;
        let is_written = self.feeds.has_created_entry(service, record).await;
        if !is_written.map_err(failed)? {
            self.feeds
                .write_created(service, record, &InteractionProps::root())
                .await;
        }
        Ok(())
    }

    async fn write_first_state(
        &self,
        record: &WorkspaceRecord,
        row: &PgRow,
    ) -> Result<(), HandlerError> {
        let (Some(timeline), Ok(id)) =
            (timeline_of(record.event_type), Uuid::parse_str(&record.id))
        else {
            return Ok(());
        };
        let Timeline {
            table,
            record_column,
            state_column,
            current_state,
            has_subscribers,
        } = timeline;
        let project_id = Uuid::parse_str(&record.project_id).map_err(failed)?;
        let has_state: bool = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "{table}" WHERE "{record_column}" = $1 AND "deletedAt" IS NULL
               )"#
        )))
        .bind(id)
        .fetch_one(&self.deps.pool)
        .await
        .map_err(failed)?;
        let state_id = text(row, current_state).and_then(|id| Uuid::parse_str(id).ok());
        if let (false, Some(state_id)) = (has_state, state_id) {
            let (columns, values) = if has_subscribers {
                (
                    r#", "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus""#,
                    ", FALSE, 'Skipped'",
                )
            } else {
                ("", "")
            };
            let state_row = Uuid::now_v7();
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "{record_column}",
                       "{state_column}", "startsAt", "isOwnerNotified",
                       "createdByActorType"{columns})
                   VALUES ($1, 1, $2, $3, $4, $5, FALSE, 'System'{values})"#
            )))
            .bind(state_row)
            .bind(project_id)
            .bind(id)
            .bind(state_id)
            .bind(Utc::now())
            .execute(&self.deps.pool)
            .await
            .map_err(failed)?;
            self.deps.service.announce_insert(table, &[state_row]).await;
        }
        Ok(())
    }

    /// Whether an alert's grouping rule pages for its episode instead of the alert.
    async fn is_paged_by_episode(&self, record: &WorkspaceRecord) -> Result<bool, HandlerError> {
        let (WorkspaceEventType::Alert, Some(starter)) =
            (record.event_type, &self.deps.on_call_policy_starter)
        else {
            return Ok(false);
        };
        let project_id = Uuid::parse_str(&record.project_id).map_err(failed)?;
        let id = Uuid::parse_str(&record.id).map_err(failed)?;
        starter
            .is_paged_by_episode(project_id, id)
            .await
            .map_err(HandlerError::Failed)
    }

    /// Starts the on-call policies of a new record its create did not: none of an alert whose
    /// grouping rule pages for its episode instead (`is_quiet`).
    async fn start_on_call_policies(
        &self,
        record: &WorkspaceRecord,
        is_quiet: bool,
    ) -> Result<(), HandlerError> {
        let (Some(starter), Some(_), Some(table)) = (
            &self.deps.on_call_policy_starter,
            timeline_of(record.event_type),
            record.event_type.table(),
        ) else {
            return Ok(());
        };
        let project_id = Uuid::parse_str(&record.project_id).map_err(failed)?;
        let id = Uuid::parse_str(&record.id).map_err(failed)?;
        let started = if is_quiet {
            starter.leave_paging_to_episode(project_id, id).await
        } else {
            starter
                .start_policies_for_record(table, project_id, id)
                .await
        };
        started.map_err(HandlerError::Failed)
    }

    /// Tells a new record's chats of it, and then what was said about it meanwhile. When what that
    /// goes by cannot be read, nothing more is done, for the job to go on there when it runs again.
    /// Its last run does the rest all the same.
    async fn tell_channels(
        &self,
        record: &WorkspaceRecord,
        row: &PgRow,
        is_quiet: bool,
        this_run: ThisRun,
    ) -> Result<(), HandlerError> {
        let messaging = &self.messaging;
        let is_last_try = this_run.is_last_for_chats;
        let is_resolved = self.is_resolved(record, row).await;
        let announced = match &is_resolved {
            Ok(_) if is_quiet || this_run.is_created_posted => Ok(()),
            Ok(is_resolved) => self.announce(record, row, *is_resolved, is_last_try).await,
            Err(error) => Err(error.clone()),
        };
        if announced.is_err() && !is_last_try {
            return announced;
        }
        let waiting = WaitingPosts::OfNewRecord(record);
        let posted = messaging.post_waiting(waiting, is_last_try).await;
        posted.map_err(HandlerError::Failed)?;
        self.draw_on_call_runs(record).await?;
        // Video calls requested by matching workspace notification rules, after the record's
        // channels, Created card, and held messages (Node's `IncidentService.followUpCreated` /
        // `AlertService.followUpCreated`, #15694). No call for resolved or quiet records.
        if !is_quiet
            && is_resolved == Ok(false)
            && matches!(
                record.event_type,
                WorkspaceEventType::Incident | WorkspaceEventType::Alert
            )
        {
            queue_video_calls(&self.deps.pool, record)
                .await
                .map_err(failed)?;
        }
        announced
    }

    /// Opens a new record's channels, and posts its Created message in them and everywhere its
    /// rules say. One that is resolved by now opens no channel: its resolve archived those it had,
    /// and one opened now would stay.
    async fn announce(
        &self,
        record: &WorkspaceRecord,
        row: &PgRow,
        is_resolved: bool,
        is_last_try: bool,
    ) -> Result<(), HandlerError> {
        let created = self.created_message(record).await?;
        let name = name_source(record.event_type, row);
        let new = NewRecordPost {
            record,
            channels_named_from: (!is_resolved).then_some(&name),
            is_private: row.get("isPrivate") == Some(&json!(true)),
            created: created.as_ref(),
            is_last_try,
        };
        let announced = self.messaging.announce_record(&new).await;
        announced.map_err(HandlerError::Failed)?;
        if created.is_some() {
            self.note_created_posted(record).await?;
        }
        Ok(())
    }

    /// Starts the video calls that the project's rules ask for on a record, unless it is resolved.
    /// When what that goes by cannot be read it fails, for the job to be run again.
    async fn start_video_calls(&self, data: &Value) -> Result<(), HandlerError> {
        let kind = data
            .get("recordType")
            .and_then(Value::as_str)
            .and_then(WorkspaceEventType::from_table);
        let (Some(kind), Some(id)) = (kind, parse_uuid(data, &["recordId"])) else {
            return Ok(());
        };
        let Some(row) = self.read(kind, id).await? else {
            return Ok(());
        };
        let project_id = text(&row, "projectId").unwrap_or_default();
        let record = WorkspaceRecord::new(project_id, kind, id.to_string());
        if self.is_resolved(&record, &row).await? {
            return Ok(());
        }
        let started = self.messaging.start_video_calls_for_record(&record).await;
        started.map_err(HandlerError::Failed)
    }

    /// The message that says what a new record is, with its card.
    async fn created_message(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<Option<WorkspaceMessage>, HandlerError> {
        let created = created_entry(
            &self.deps.service,
            &self.feeds.dashboard_url,
            record.event_type,
            &record.id,
        )
        .await
        .map_err(failed)?;
        Ok(created.map(|created| {
            let mut message = entry_message(
                record.clone(),
                created.event_type,
                created.markdown,
                EntryAuthor::default(),
            );
            message.less_description = created.less_description;
            message.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
            message.announces_record = true;
            message
        }))
    }

    /// Does what was asked for in the chats and could not be done then: the message of an on-call
    /// run is drawn, or what waits in the job is posted.
    async fn do_what_is_owed(&self, data: &Value, is_last_try: bool) -> Result<(), HandlerError> {
        if let Some(run_id) = parse_uuid(data, &["runId"]) {
            return match &self.deps.on_call_policy_starter {
                Some(starter) => starter.draw_run(run_id).await.map_err(HandlerError::Failed),
                None => Ok(()),
            };
        }
        let Some(line) = data.get("line").and_then(Value::as_str) else {
            return Ok(());
        };
        let waiting = WaitingPosts::Owed(line);
        let done = self.messaging.post_waiting(waiting, is_last_try).await;
        done.map_err(HandlerError::Failed)
    }

    /// Draws the messages of the runs that page about a record: they waited for its own.
    async fn draw_on_call_runs(&self, record: &WorkspaceRecord) -> Result<(), HandlerError> {
        let (Some(starter), Some(table)) =
            (&self.deps.on_call_policy_starter, record.event_type.table())
        else {
            return Ok(());
        };
        let id = Uuid::parse_str(&record.id).map_err(failed)?;
        starter
            .draw_runs_of_record(table, id)
            .await
            .map_err(HandlerError::Failed)
    }

    /// Whether a record with states is in a resolved one.
    async fn is_resolved(
        &self,
        record: &WorkspaceRecord,
        row: &PgRow,
    ) -> Result<bool, HandlerError> {
        let Some(state_id) =
            timeline_of(record.event_type).and_then(|timeline| text(row, timeline.current_state))
        else {
            return Ok(false);
        };
        let states = RecordStates::read(&self.deps.service, record).await;
        let states = states.map_err(failed)?;
        Ok(states.get(state_id).is_some_and(|state| state.is_complete))
    }

    async fn note_created_posted(&self, record: &WorkspaceRecord) -> Result<(), HandlerError> {
        let Some(key) = record_created_follow_up_key(record) else {
            return Ok(());
        };
        let noted = until_it_works("keeping that a record's Created message is out", || {
            sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "payload" = jsonb_set("payload", ARRAY[$3], 'true'::jsonb)
                   WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'running'"#,
            )
            .bind(RECORD_FOLLOW_UP_QUEUE)
            .bind(key.clone())
            .bind(IS_CREATED_POSTED)
            .execute(&self.deps.pool)
        });
        noted.await.map_err(failed)?;
        Ok(())
    }

    /// Writes the state changes a record waits to be told of, and posts them in its channels: the
    /// job's own, and those a server before this version left in the record's line in Valkey.
    async fn post_state_changes(&self, data: &Value) -> Result<(), HandlerError> {
        let kind = data
            .get("recordType")
            .and_then(Value::as_str)
            .and_then(WorkspaceEventType::from_table);
        let (Some(kind), Some(id)) = (
            kind,
            parse_uuid(data, &["recordId", "incidentId", "alertId"]),
        ) else {
            return Ok(());
        };
        let Some(row) = self.read(kind, id).await? else {
            return Ok(());
        };
        let record = WorkspaceRecord::new(
            text(&row, "projectId").unwrap_or_default(),
            kind,
            id.to_string(),
        );
        let table = kind.table().unwrap_or_default();
        let line = format!("{STATE_CHANGE_LINE_PREFIX}{table}:{id}");
        let waiting = self.first_in_line(&line, "99").await;
        let posts = waiting
            .iter()
            .filter_map(|member| serde_json::from_str::<Value>(member).ok())
            .map(|member| member.get("post").cloned().unwrap_or(member))
            .chain(data.get("post").cloned());
        for post in posts {
            if let Some(post) = StateChangePost::from_json(&post) {
                self.feeds
                    .post_state_change(&self.deps.service, &record, post)
                    .await;
            }
        }
        self.take_off_line(&line, waiting).await;
        Ok(())
    }

    /// Tells an episode and its channels which records were added to it: the job's own, and those a
    /// server before this version left in the episode's line in Valkey. Those that a person, the
    /// API or a workflow added are told of it here too, each in its own feed, where a grouping rule
    /// said it as it added them.
    async fn post_members_added(
        &self,
        data: &Value,
        is_another_try: bool,
    ) -> Result<(), HandlerError> {
        let (kind, member_type) = match data
            .get("memberType")
            .or_else(|| data.get("recordType"))
            .and_then(Value::as_str)
        {
            Some("Incident" | "IncidentEpisode") => {
                (WorkspaceEventType::IncidentEpisode, "Incident")
            }
            _ => (WorkspaceEventType::AlertEpisode, "Alert"),
        };
        let id_keys = [
            "episodeId",
            "incidentEpisodeId",
            "alertEpisodeId",
            "recordId",
        ];
        let Some(id) = parse_uuid(data, &id_keys) else {
            return Ok(());
        };
        let Some(row) = self.read(kind, id).await? else {
            return Ok(());
        };
        let line = format!("{EPISODE_MEMBERS_LINE_PREFIX}{member_type}:{id}");
        let waiting = self.first_in_line(&line, "999").await;
        let mut members = waiting.clone();
        for member in data
            .get("recordIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !members
                .iter()
                .any(|known| known.eq_ignore_ascii_case(member))
            {
                members.push(member.to_string());
            }
        }
        let episode = WorkspaceRecord::new(
            text(&row, "projectId").unwrap_or_default(),
            kind,
            id.to_string(),
        );
        let service = &self.deps.service;
        let first_added_at = data
            .get("firstAddedAt")
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        if first_added_at.is_none() && data.get("recordIds").is_some() {
            let added_by = data.get("addedByUserId").and_then(Value::as_str);
            let root = InteractionProps::root();
            self.feeds
                .tell_members_added(service, &episode, &members, added_by, &root)
                .await;
        } else {
            self.feeds
                .tell_members_gathered(service, &episode, &members, first_added_at, is_another_try)
                .await
                .map_err(failed)?;
        }
        self.take_off_line(&line, waiting).await;
        Ok(())
    }

    async fn first_in_line(&self, line: &str, last: &str) -> Vec<String> {
        match &self.deps.valkey {
            Some(valkey) => valkey
                .client()
                .eval(ZRANGE_LUA, vec![line], vec![last])
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    async fn take_off_line(&self, line: &str, members: Vec<String>) {
        if let Some(valkey) = self.deps.valkey.as_ref().filter(|_| !members.is_empty()) {
            let _: Result<i64, _> = valkey.client().eval(ZREM_LUA, vec![line], members).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::seed_row;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};

    /// The create that is gone on with is of whoever made the record, by the words a record has
    /// for them, Node's too.
    #[test]
    fn the_creator_of_a_record_is_whom_its_row_names() {
        let id = || Uuid::new_v4().to_string();
        let project_id = id();
        for creator in [
            InteractionProps::root(),
            InteractionProps::for_api_key(&project_id, id(), None::<String>),
            InteractionProps::for_user(id(), Some(&project_id)),
        ] {
            let named = creator.record_actor();
            let row = Map::from_iter([
                (
                    "createdByActorType".to_string(),
                    json!(named.as_ref().map(|actor| actor.kind.as_str())),
                ),
                (
                    "createdByActorId".to_string(),
                    json!(named.as_ref().and_then(|actor| actor.actor_id.clone())),
                ),
                ("createdByUserId".to_string(), json!(creator.user_id)),
            ]);
            assert_eq!(creator_of(&row, &project_id).record_actor(), named);
        }
    }

    #[tokio::test]
    async fn live_pg_record_created_state_change_and_episode_members_follow_up(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helper branches.
        let wrapped =
            json!({ "jobName": "RecordCreatedFollowUp", "data": { "recordType": "Incident" } });
        assert_eq!(unwrap_data(&wrapped)["recordType"], "Incident");
        assert!(timeline_of(WorkspaceEventType::Incident).is_some());
        assert!(timeline_of(WorkspaceEventType::Alert).is_some());
        assert!(timeline_of(WorkspaceEventType::IncidentEpisode).is_some());
        assert!(timeline_of(WorkspaceEventType::AlertEpisode).is_some());
        assert!(timeline_of(WorkspaceEventType::ScheduledMaintenance).is_none());
        assert_eq!(
            number_column(WorkspaceEventType::ScheduledMaintenance),
            Some("scheduledMaintenanceNumber")
        );
        let mut named_row = Map::new();
        named_row.insert("name".into(), json!("API Monitor"));
        assert!(matches!(
            name_source(WorkspaceEventType::Monitor, &named_row),
            WorkspaceChannelNameSource::Named { ref name } if name == "API Monitor"
        ));

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(64)) as Arc<dyn CacheBackend>,
        );

        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "FU", "slug": "fu" }),
        )
        .await?;
        let inc_sev = Uuid::new_v4();
        seed_row(&pool, &pid_str, "IncidentSeverity", json!({ "_id": inc_sev, "name": "Sev1", "slug": "sev1", "color": "#ef4444", "order": 1 })).await?;
        let inc_st = Uuid::new_v4();
        seed_row(&pool, &pid_str, "IncidentState", json!({ "_id": inc_st, "name": "Created", "slug": "created", "color": "#ef4444", "order": 1, "isCreatedState": true })).await?;
        let alert_sev = Uuid::new_v4();
        seed_row(&pool, &pid_str, "AlertSeverity", json!({ "_id": alert_sev, "name": "Sev1", "slug": "sev1", "color": "#ef4444", "order": 1 })).await?;
        let alert_st = Uuid::new_v4();
        seed_row(&pool, &pid_str, "AlertState", json!({ "_id": alert_st, "name": "Created", "color": "#ef4444", "order": 1, "isCreatedState": true })).await?;

        let inc_id = Uuid::new_v4();
        seed_row(&pool, &pid_str, "Incident", json!({ "_id": inc_id, "title": "Inc 1", "incidentNumber": 1, "incidentSeverityId": inc_sev, "currentIncidentStateId": inc_st })).await?;
        let alert_id = Uuid::new_v4();
        seed_row(&pool, &pid_str, "Alert", json!({ "_id": alert_id, "title": "Alert 1", "alertNumber": 1, "alertSeverityId": alert_sev, "currentAlertStateId": alert_st })).await?;
        let ep_id = Uuid::new_v4();
        seed_row(&pool, &pid_str, "IncidentEpisode", json!({ "_id": ep_id, "title": "Ep 1", "episodeNumber": 1, "incidentSeverityId": inc_sev, "currentIncidentStateId": inc_st })).await?;
        let aep_id = Uuid::new_v4();
        seed_row(&pool, &pid_str, "AlertEpisode", json!({ "_id": aep_id, "title": "AEp 1", "episodeNumber": 1, "alertSeverityId": alert_sev, "currentAlertStateId": alert_st })).await?;

        let created_consumer =
            RecordCreatedFollowUpConsumer::new(deps.clone(), FollowUpHandlerKind::RecordCreated);
        // Invalid / missing IDs are no-ops.
        created_consumer
            .run(WorkerJobContext::new(
                RECORD_CREATED_FOLLOW_UP_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({}),
                JobDeadline::none(),
            ))
            .await?;
        created_consumer
            .run(WorkerJobContext::new(
                RECORD_CREATED_FOLLOW_UP_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({ "recordType": "Incident", "recordId": Uuid::new_v4() }),
                JobDeadline::none(),
            ))
            .await?;

        // Run follow-up for Incident, Alert, IncidentEpisode, AlertEpisode -> backfills missing first state timeline rows!
        for (rtype, rid) in [
            ("Incident", inc_id),
            ("Alert", alert_id),
            ("IncidentEpisode", ep_id),
            ("AlertEpisode", aep_id),
        ] {
            created_consumer
                .run(WorkerJobContext::new(
                    RECORD_CREATED_FOLLOW_UP_JOB,
                    QueueName::RecordCreatedFollowUp,
                    json!({ "jobName": RECORD_CREATED_FOLLOW_UP_JOB, "data": { "recordType": rtype, "recordId": rid } }),
                    JobDeadline::none(),
                ))
                .await?;
        }
        let inc_tl_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
        )
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(inc_tl_count, 1);
        let alert_tl_count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertStateTimeline" WHERE "alertId" = $1"#)
                .bind(alert_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(alert_tl_count, 1);

        // Quiet + already posted run skips channel opening & Created card cleanly.
        created_consumer
            .run(WorkerJobContext::new(
                RECORD_CREATED_FOLLOW_UP_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({ "recordType": "Incident", "recordId": inc_id, "isQuiet": true, "isCreatedPosted": true }),
                JobDeadline::none(),
            ))
            .await?;

        // RecordStateChange consumer (missing + valid Incident).
        let sc_consumer = RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordStateChange,
        );
        sc_consumer
            .run(WorkerJobContext::new(
                RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({}),
                JobDeadline::none(),
            ))
            .await?;
        sc_consumer
            .run(WorkerJobContext::new(
                RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({ "recordType": "Incident", "recordId": inc_id }),
                JobDeadline::none(),
            ))
            .await?;

        // EpisodeMembersAdded consumer (IncidentEpisode + AlertEpisode + missing).
        let ep_consumer =
            RecordCreatedFollowUpConsumer::new(deps, FollowUpHandlerKind::EpisodeMembersAdded);
        ep_consumer
            .run(WorkerJobContext::new(
                EPISODE_MEMBERS_ADDED_POST_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({}),
                JobDeadline::none(),
            ))
            .await?;
        ep_consumer
            .run(WorkerJobContext::new(
                EPISODE_MEMBERS_ADDED_POST_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({ "memberType": "Incident", "episodeId": ep_id, "recordIds": [inc_id.to_string(), inc_id.to_string()] }),
                JobDeadline::none(),
            ))
            .await?;
        ep_consumer
            .run(WorkerJobContext::new(
                EPISODE_MEMBERS_ADDED_POST_JOB,
                QueueName::RecordCreatedFollowUp,
                json!({ "memberType": "Alert", "alertEpisodeId": aep_id, "recordIds": [alert_id.to_string()] }),
                JobDeadline::none(),
            ))
            .await?;
        Ok(())
    }
}
