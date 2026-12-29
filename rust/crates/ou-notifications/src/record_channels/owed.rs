//! What is asked for in the chats and cannot be done yet, as the project's connections, its rules
//! or the record cannot be read for a moment. It is left to a job ([`OWED_POSTS_JOB`]), which does
//! it as soon as it can, and tries it for about half an hour ([`TRIES_OF_OWED_POSTS`]). What is
//! owed to one record waits in one job, in the order it was asked for ([`super::held`]). A message
//! that could not be posted in all that time is in Notification Logs as not sent, with the reason.
//!
//! The job queue is in the same database. Until it takes what is owed, that waits on this server.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::job_with_record::next_turn;
use ou_db_pg::workspace_messaging::{
    DescriptionToPost, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessageOfMany, WorkspaceMessagesOfMany, WorkspaceRecord, WorkspaceType,
    OWED_POSTS_JOB, RECORD_FOLLOW_UP_QUEUE, TRIES_OF_OWED_POSTS,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::again::until_it_works;
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use super::held::{self, Next};
use super::log::{self, Action, Entry};
use super::message_json::{self, kinds_json, kinds_of};
use super::post::{log_text, own_words};
use super::reads::{Unread, WAITING};
use super::RecordChannels;
use crate::workspace_bot_posts::PostBlock;

/// The most that waits on one server for the job queue to take it.
const MOST_WAITING_HERE: usize = 10_000;

/// How often the job queue is asked to take one thing: for about an hour.
const MOST_TRIES_HERE: usize = 120;

/// How long the job queue is left alone after each try to give it something in a row; the last for
/// every one after.
const WAITS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

/// Why people are invited, as it is kept.
const REASONS: [(WorkspaceInviteReason, &str); 3] = [
    (WorkspaceInviteReason::Owners, "Owners"),
    (WorkspaceInviteReason::Roles, "Roles"),
    (WorkspaceInviteReason::OnCall, "OnCall"),
];

/// Something asked for in the chats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Owed {
    /// A message about a record.
    Message(Box<WorkspaceMessage>),
    /// A message whose remaining destinations were deferred after a workspace rate limit,
    /// skipping channels already posted to (`skip_channel_ids`) (#21685).
    RetryAfter {
        message: Box<WorkspaceMessage>,
        skip_channel_ids: Vec<(WorkspaceType, String)>,
        retries: u32,
    },
    /// Messages about the many records one change moved.
    Together(WorkspaceMessagesOfMany),
    /// A record's last message, in the channels that a rule archives then.
    Archive {
        record: WorkspaceRecord,
        markdown: String,
    },
    /// People who joined a record, to be invited to its channels.
    Invite {
        record: WorkspaceRecord,
        people: Vec<Uuid>,
        reason: WorkspaceInviteReason,
    },
    /// The members of teams that own a record now, to be invited to its channels.
    InviteTeams {
        record: WorkspaceRecord,
        team_ids: Vec<Uuid>,
    },
    /// Channels for rules that now match a record, deferred when the record's channel lock was
    /// busy and retried until opened (#21687).
    OpenChannels { record: WorkspaceRecord },
}

fn record_json(record: &WorkspaceRecord) -> Value {
    json!({
        "projectId": record.project_id,
        "eventType": record.event_type.as_str(),
        "recordId": record.id,
    })
}

fn record_of(json: &Value) -> Option<WorkspaceRecord> {
    let text = |key: &str| json.get(key).and_then(Value::as_str);
    Some(WorkspaceRecord::new(
        text("projectId")?,
        WorkspaceEventType::from_value(text("eventType")?)?,
        text("recordId")?,
    ))
}

fn ids_of(json: Option<&Value>) -> Vec<Uuid> {
    let ids = json.and_then(Value::as_array).into_iter().flatten();
    ids.filter_map(|id| Uuid::try_parse(id.as_str()?).ok())
        .collect()
}

fn together_json(told: &WorkspaceMessagesOfMany) -> Value {
    let messages: Vec<Value> = told
        .messages
        .iter()
        .map(|one| {
            json!({
                "message": message_json::to_json(&one.message),
                "sayTogetherAs": one.say_together_as,
                "heading": one.heading,
                "line": one.line,
            })
        })
        .collect();
    let heard = told.except_where_heard.as_ref();
    json!({
        "messages": messages,
        "sharedChannelsOnly": told.shared_channels_only,
        "exceptWhereHeard": heard.map(|(record, kinds)| json!({
            "record": record_json(record),
            "updateKinds": kinds_json(kinds),
        })),
        "skipsRecordsNotAnnounced": told.skips_records_not_announced,
    })
}

fn together_of(json: &Value) -> Option<WorkspaceMessagesOfMany> {
    let is_on = |key: &str| json.get(key).and_then(Value::as_bool) == Some(true);
    let one = |json: &Value| {
        let text = |key: &str| Some(json.get(key)?.as_str()?.to_string());
        Some(WorkspaceMessageOfMany {
            message: message_json::from_json(json.get("message")?)?,
            say_together_as: text("sayTogetherAs")?,
            heading: text("heading")?,
            line: text("line")?,
        })
    };
    let messages = json.get("messages")?.as_array()?;
    let heard = json
        .get("exceptWhereHeard")
        .filter(|heard| !heard.is_null());
    Some(WorkspaceMessagesOfMany {
        messages: messages.iter().filter_map(one).collect(),
        shared_channels_only: is_on("sharedChannelsOnly"),
        except_where_heard: match heard {
            Some(heard) => Some((
                record_of(heard.get("record")?)?,
                kinds_of(heard.get("updateKinds")).unwrap_or_default(),
            )),
            None => None,
        },
        skips_records_not_announced: is_on("skipsRecordsNotAnnounced"),
    })
}

impl Owed {
    /// As it waits. A message is kept as one that waits for its record's Created card is.
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Message(message) => message_json::to_json(message),
            Self::RetryAfter {
                message,
                skip_channel_ids,
                retries,
            } => json!({
                "retryAfter": {
                    "message": message_json::to_json(message),
                    "skipChannelIds": skip_channel_ids
                        .iter()
                        .map(|(ws, cid)| json!([ws.as_str(), cid]))
                        .collect::<Vec<_>>(),
                    "retries": retries,
                }
            }),
            Self::Together(told) => json!({ "together": together_json(told) }),
            Self::Archive { record, markdown } => {
                json!({ "archive": record_json(record), "markdown": markdown })
            }
            Self::Invite {
                record,
                people,
                reason,
            } => {
                let kept = REASONS.iter().find(|(known, _)| known == reason);
                json!({
                    "invite": record_json(record),
                    "people": people,
                    "reason": kept.map(|(_, name)| name),
                })
            }
            Self::InviteTeams { record, team_ids } => {
                json!({ "inviteTeams": record_json(record), "teamIds": team_ids })
            }
            Self::OpenChannels { record } => {
                json!({ "openChannels": record_json(record) })
            }
        }
    }

    /// What [`Self::to_json`] wrote; none when it does not say what is asked for.
    pub(crate) fn from_json(json: &Value) -> Option<Self> {
        let text = |key: &str| json.get(key).and_then(Value::as_str);
        if let Some(retry) = json.get("retryAfter") {
            let message = message_json::from_json(retry.get("message")?)?;
            let skip_channel_ids = retry
                .get("skipChannelIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|pair| {
                    let arr = pair.as_array()?;
                    let ws = WorkspaceType::from_value(arr.first()?.as_str()?)?;
                    let cid = arr.get(1)?.as_str()?.to_owned();
                    Some((ws, cid))
                })
                .collect();
            let retries = retry
                .get("retries")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            return Some(Self::RetryAfter {
                message: Box::new(message),
                skip_channel_ids,
                retries,
            });
        }
        if let Some(told) = json.get("together") {
            return together_of(told).map(Self::Together);
        }
        if let Some(record) = json.get("archive") {
            return Some(Self::Archive {
                record: record_of(record)?,
                markdown: text("markdown")?.to_string(),
            });
        }
        if let Some(record) = json.get("invite") {
            let reason = text("reason")?;
            let (reason, _) = REASONS.into_iter().find(|(_, name)| *name == reason)?;
            return Some(Self::Invite {
                record: record_of(record)?,
                people: ids_of(json.get("people")),
                reason,
            });
        }
        if let Some(record) = json.get("inviteTeams") {
            return Some(Self::InviteTeams {
                record: record_of(record)?,
                team_ids: ids_of(json.get("teamIds")),
            });
        }
        if let Some(record) = json.get("openChannels") {
            return Some(Self::OpenChannels {
                record: record_of(record)?,
            });
        }
        message_json::from_json(json).map(|message| Self::Message(Box::new(message)))
    }

    /// The record it is asked for; none for messages about many.
    fn record(&self) -> Option<&WorkspaceRecord> {
        match self {
            Self::Message(message) | Self::RetryAfter { message, .. } => Some(&message.record),
            Self::Together(_) => None,
            Self::Archive { record, .. }
            | Self::Invite { record, .. }
            | Self::InviteTeams { record, .. }
            | Self::OpenChannels { record } => Some(record),
        }
    }

    /// The project it is asked for in.
    fn project_id(&self) -> Option<&str> {
        let record = match self {
            Self::Together(told) => told.messages.first().map(|one| &one.message.record),
            _ => self.record(),
        };
        record.map(|record| record.project_id.as_str())
    }

    /// The lines it may join while something waits in them.
    fn lines(&self) -> Vec<String> {
        match self {
            Self::Message(message) | Self::RetryAfter { message, .. } => {
                held::lines_of(&message.record)
            }
            _ => self.record().map(held::owed_line).into_iter().collect(),
        }
    }

    /// It as it is left to a job.
    fn left_to_job(&self) -> Left {
        let line = self.record().map_or_else(
            || format!("workspace-posts-owed:{}", Uuid::new_v4()),
            held::owed_line,
        );
        let mut waiting = self.to_json();
        waiting[held::WAITS_AS] = json!(Uuid::new_v4());
        let mut job = EnqueueJob::new(
            RECORD_FOLLOW_UP_QUEUE,
            json!({
                "jobName": OWED_POSTS_JOB,
                "data": { "line": line, "projectId": self.project_id() },
                "held": [waiting],
            }),
        );
        job.max_attempts = TRIES_OF_OWED_POSTS;
        job.idempotency_key = Some(line);
        Left {
            lines: self.lines(),
            waiting,
            job,
        }
    }
}

/// What is left to a job.
#[derive(Debug, Clone)]
struct Left {
    /// The lines it may join while something waits in them.
    lines: Vec<String>,
    /// What it adds to one.
    waiting: Value,
    /// The job that does it when nothing waits in any of them.
    job: EnqueueJob,
}

/// What waits on this server for the job queue to take it, in the order it was asked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaitingHere(Arc<Mutex<Line>>);

#[derive(Debug, Default)]
struct Line {
    left: VecDeque<Left>,
    /// Whether a task gives them to the job queue, the first first.
    is_on_its_way: bool,
}

impl RecordChannels {
    /// Leaves `owed` to a job, as it cannot be done yet, for `why`.
    pub(crate) fn owe(&self, owed: &Owed, why: &Unread) {
        tracing::warn!(
            record_id = owed.record().map(|record| record.id.as_str()),
            %why,
            "what was asked for in a chat cannot be done yet: a job does it as soon as it can"
        );
        self.leave_to_job(owed.left_to_job());
    }

    /// Schedules `owed` on `WorkspacePostsOwed` after `delay` (e.g. a Slack `Retry-After`
    /// window) without sleeping inside the current worker slot (#21685).
    pub(crate) fn owe_after(&self, owed: &Owed, delay: Duration, why: &Unread) {
        tracing::warn!(
            record_id = owed.record().map(|record| record.id.as_str()),
            delay_secs = delay.as_secs(),
            %why,
            "deferring rate-limited workspace post to WorkspacePostsOwed"
        );
        let mut left = owed.left_to_job();
        left.job.delay = delay;
        // Use a dedicated delayed job so this retry honours `Retry-After` without getting
        // immediately drained by an active line running right now.
        let key = format!("workspace-posts-retry:{}", Uuid::new_v4());
        left.lines.clear();
        left.job.idempotency_key = Some(key.clone());
        if let Some(data) = left
            .job
            .payload
            .get_mut("data")
            .and_then(Value::as_object_mut)
        {
            data.insert("line".into(), json!(key));
        }
        self.leave_to_job(left);
    }

    /// Whether `owed` waits behind what is to be done for its record first, to be done in its
    /// turn: behind its Created card, or what could not be done when it was asked for. So does one
    /// of which this cannot be told.
    pub(crate) async fn waits_in_line(&self, owed: &Owed) -> bool {
        let left = owed.left_to_job();
        if !owed
            .record()
            .is_some_and(|record| self.is_owed_here(record))
        {
            match held::join(&self.pool, &left.lines, &left.waiting).await {
                Ok(has_joined) => return has_joined,
                Err(error) => tracing::warn!(
                    record_id = owed.record().map(|record| record.id.as_str()),
                    %error,
                    "what a record's chats are to be told first could not be read: a job goes on from there"
                ),
            }
        }
        self.leave_to_job(left);
        true
    }

    /// Has a job draw the message of an on-call run, which could not be drawn now.
    pub(crate) fn draw_run_later(&self, run_id: Uuid) {
        let mut job = EnqueueJob::new(
            RECORD_FOLLOW_UP_QUEUE,
            json!({ "jobName": OWED_POSTS_JOB, "data": { "runId": run_id } }),
        );
        job.max_attempts = TRIES_OF_OWED_POSTS;
        // One that waits draws the run as it is by then.
        job.waiting_dedup_key = Some(format!("on-call-run-message:{run_id}"));
        self.leave_to_job(Left {
            lines: Vec::new(),
            waiting: Value::Null,
            job,
        });
    }

    /// Whether something asked for `record` waits on this server for the job queue to take it.
    fn is_owed_here(&self, record: &WorkspaceRecord) -> bool {
        let here = self.owed.0.lock();
        if here.left.is_empty() {
            return false;
        }
        let line = held::owed_line(record);
        here.left.iter().any(|left| left.lines.contains(&line))
    }

    fn leave_to_job(&self, left: Left) {
        {
            let mut here = self.owed.0.lock();
            if here.left.len() >= MOST_WAITING_HERE {
                tracing::error!(
                    most = MOST_WAITING_HERE,
                    "the job queue takes nothing, and too much waits for it: what was asked for in a chat is given up"
                );
                return;
            }
            here.left.push_back(left);
            if std::mem::replace(&mut here.is_on_its_way, true) {
                return;
            }
        }
        let this = self.clone();
        ou_runtime::requests::spawn(async move { this.give_to_queue().await });
    }

    /// Gives what waits here to the job queue, the first first, until nothing does.
    async fn give_to_queue(&self) {
        let mut failed = 0;
        loop {
            let first = {
                let mut here = self.owed.0.lock();
                let first = here.left.front().cloned();
                here.is_on_its_way = first.is_some();
                first
            };
            let Some(first) = first else {
                return;
            };
            match self.queue(&first).await {
                Ok(true) => {
                    self.owed.0.lock().left.pop_front();
                    failed = 0;
                    continue;
                }
                // The job of its line is just coming to its end.
                Ok(false) => {}
                Err(error) if self.pool.is_closed() => {
                    tracing::error!(%error, "what was asked for in a chat is lost: this server ends");
                    self.owed.0.lock().is_on_its_way = false;
                    return;
                }
                Err(error) => tracing::warn!(
                    %error,
                    "the job queue cannot take what is owed to a chat yet: it is asked again"
                ),
            }
            let wait = WAITS.get(failed).or(WAITS.last()).copied();
            tokio::time::sleep(wait.unwrap_or_default()).await;
            failed += 1;
            if failed >= MOST_TRIES_HERE {
                tracing::error!(
                    line = first.job.idempotency_key.as_deref(),
                    "the job queue did not take what was asked for in a chat for an hour: it is given up"
                );
                self.owed.0.lock().left.pop_front();
                failed = 0;
            }
        }
    }

    /// Adds `left` to the line it belongs to, or queues its job. `false` when neither can be done
    /// yet.
    async fn queue(&self, left: &Left) -> Result<bool, String> {
        let has_joined = !left.lines.is_empty()
            && held::join(&self.pool, &left.lines, &left.waiting)
                .await
                .map_err(|error| error.to_string())?;
        if has_joined {
            return Ok(true);
        }
        let mut job = left.job.clone();
        let turn = self.turn_of(&job).await;
        job.priority = turn.map_err(|error| error.to_string())?;
        let queued = PgJobQueue::new(self.pool.clone()).enqueue(&job).await;
        Ok(queued.map_err(|error| error.to_string())?.is_some())
    }

    /// When the job has its turn: the projects' jobs of that queue take turns.
    async fn turn_of(&self, job: &EnqueueJob) -> Result<i32, sqlx::Error> {
        let mut connection = self.pool.acquire().await?;
        next_turn(&mut connection, &job.queue, &job.payload).await
    }

    /// Does `owed` now, or leaves it to a job when it cannot be done yet. A record's channels are
    /// archived after what waits to be posted in them.
    pub(crate) async fn do_or_owe(&self, owed: Owed) {
        if matches!(owed, Owed::Archive { .. }) && self.waits_in_line(&owed).await {
            return;
        }
        if let Some((left, why)) = self.do_owed(&owed).await {
            self.owe(&left, &why);
        }
    }

    /// Does what waits in the job `line` names, in its order, until nothing does. It fails at the
    /// first that cannot be done yet, which goes on waiting with all behind it. On the job's last
    /// run (`is_last_try`) that one is given up, and the rest is done.
    pub(crate) async fn do_line(&self, line: &str, is_last_try: bool) -> Result<(), Unread> {
        loop {
            let first = held::next(&self.pool, line).await;
            let first = match first.map_err(Unread::of(WAITING))? {
                Next::Nothing => return Ok(()),
                Next::Waiting(first) => first,
            };
            let left = match &first {
                Some(owed) => self.do_owed(owed).await,
                None => None,
            };
            match left {
                Some((left, why)) if is_last_try => self.give_up(&left, &why).await,
                Some((left, why)) => {
                    if first.as_ref() != Some(&left) {
                        let rest = left.to_json();
                        until_it_works("keeping what is still owed to a chat", || {
                            held::leave(&self.pool, line, &rest)
                        })
                        .await
                        .map_err(Unread::of(WAITING))?;
                    }
                    return Err(why);
                }
                None => {}
            }
            // It went out: that has to be written, or it would go out again.
            until_it_works("keeping what a chat was told", || {
                held::take(&self.pool, line)
            })
            .await
            .map_err(Unread::of(WAITING))?;
        }
    }

    /// Does `owed` as far as it can be done now: what is left of it, and why; none when all of it
    /// was done.
    async fn do_owed(&self, owed: &Owed) -> Option<(Owed, Unread)> {
        let done = match owed {
            Owed::Message(message) => self.post_held(message).await,
            Owed::RetryAfter {
                message,
                skip_channel_ids,
                retries,
            } => self
                .post_retry(message, skip_channel_ids, *retries)
                .await
                .map(|_| ()),
            Owed::Together(told) => {
                let (rest, why) = self.tell_together(told).await?;
                return Some((Owed::Together(rest), why));
            }
            Owed::Archive { record, markdown } => self.archive_now(record, markdown).await,
            Owed::Invite {
                record,
                people,
                reason,
            } => self.invite_joined_now(record, people, *reason).await,
            Owed::InviteTeams { record, team_ids } => self.invite_teams_now(record, team_ids).await,
            Owed::OpenChannels { record } => self.open_for_rules_that_now_match_now(record).await,
        };
        done.err().map(|why| (owed.clone(), why))
    }

    /// Says that `owed` could not be done: of a message, in Notification Logs.
    async fn give_up(&self, owed: &Owed, why: &Unread) {
        tracing::error!(
            record_id = owed.record().map(|record| record.id.as_str()),
            %why,
            "what was asked for in a chat could not be done in all its job's runs"
        );
        match owed {
            Owed::Message(message) | Owed::RetryAfter { message, .. } => {
                self.note_not_sent(message, why).await
            }
            Owed::Together(told) => {
                for one in &told.messages {
                    self.note_not_sent(&one.message, why).await;
                }
            }
            Owed::Archive { record, markdown } if !markdown.trim().is_empty() => {
                let last = WorkspaceMessage::new(record.clone(), markdown.clone());
                self.note_not_sent(&last, why).await;
            }
            Owed::OpenChannels { record } => {
                self.note_channels_not_opened(record, why).await;
            }
            _ => {}
        }
    }

    /// Writes in Notification Logs that a message was not sent and why, once for each workspace
    /// the project is connected to.
    pub(crate) async fn note_not_sent(&self, message: &WorkspaceMessage, why: &Unread) {
        let record = &message.record;
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let connected: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT DISTINCT "workspaceType" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await;
        let connected = connected.unwrap_or_else(|error| {
            tracing::error!(
                record_id = %record.id,
                %error,
                %why,
                "that a message about a record was not sent could not be written in Notification Logs"
            );
            Vec::new()
        });
        let error = why.for_people();
        for workspace in WorkspaceType::ALL {
            if !connected.iter().any(|name| name == workspace.as_str()) {
                continue;
            }
            let (markdown, mentions) = own_words(message, workspace, DescriptionToPost::Full);
            let said = log_text(&[PostBlock::Markdown(markdown.to_string())], mentions);
            let mut entry = Entry::new(record, workspace, Action::SendMessage, "", "");
            entry.message = Some(&said);
            entry.user_id = message.author_user_id.as_deref();
            entry.error = Some(&error);
            log::write(&self.pool, entry).await;
        }
    }

    /// Writes in Notification Logs that a record's deferred channel creation exhausted retries
    /// (#21687).
    async fn note_channels_not_opened(&self, record: &WorkspaceRecord, why: &Unread) {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let connected: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "workspaceType" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let error = why.for_people();
        for workspace in WorkspaceType::ALL {
            if !connected.iter().any(|name| name == workspace.as_str()) {
                continue;
            }
            let mut entry = Entry::new(record, workspace, Action::CreateChannel, "", "");
            entry.error = Some(&error);
            log::write(&self.pool, entry).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::WorkspaceUpdateKind;

    #[test]
    fn what_is_owed_is_read_back_as_it_was_kept() {
        let record = |id: &str| WorkspaceRecord::new("p", WorkspaceEventType::Alert, id);
        let one = |id: &str| WorkspaceMessageOfMany {
            message: WorkspaceMessage::new(record(id), "Resolved."),
            say_together_as: "resolved".to_string(),
            heading: "{count} alerts were resolved:".to_string(),
            line: format!("[Alert {id}](https://example.com/{id})"),
        };
        let told = WorkspaceMessagesOfMany {
            messages: vec![one("a"), one("b")],
            shared_channels_only: true,
            except_where_heard: Some((record("e"), vec![WorkspaceUpdateKind::StateChanges])),
            skips_records_not_announced: false,
        };
        let person = Uuid::from_u128(7);
        let asked = [
            Owed::Message(Box::new(WorkspaceMessage::new(
                record("a"),
                "Acknowledged.",
            ))),
            Owed::RetryAfter {
                message: Box::new(WorkspaceMessage::new(record("a"), "Deferred.")),
                skip_channel_ids: vec![(WorkspaceType::Slack, "C_OPS".to_owned())],
                retries: 2,
            },
            Owed::Together(told.clone()),
            Owed::Together(WorkspaceMessagesOfMany {
                except_where_heard: None,
                skips_records_not_announced: true,
                ..told
            }),
            Owed::Archive {
                record: record("a"),
                markdown: String::new(),
            },
            Owed::Invite {
                record: record("a"),
                people: vec![person],
                reason: WorkspaceInviteReason::OnCall,
            },
            Owed::InviteTeams {
                record: record("a"),
                team_ids: vec![person],
            },
            Owed::OpenChannels {
                record: record("a"),
            },
        ];
        for owed in asked {
            assert_eq!(Owed::from_json(&owed.to_json()), Some(owed));
        }
        assert_eq!(Owed::from_json(&json!({ "archive": {} })), None);
        assert_eq!(Owed::from_json(&json!({})), None);
    }

    #[test]
    fn what_is_owed_to_a_record_waits_in_one_job() {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Incident, "AB-1");
        let message = Owed::Message(Box::new(WorkspaceMessage::new(record.clone(), "Moved.")));
        let archive = Owed::Archive {
            record,
            markdown: "Resolved.".to_string(),
        };
        let line = "workspace-posts-owed:Incident:ab-1".to_string();
        for owed in [&message, &archive] {
            let left = owed.left_to_job();
            assert_eq!(left.job.idempotency_key.as_ref(), Some(&line));
            assert_eq!(left.job.max_attempts, TRIES_OF_OWED_POSTS);
            let told = json!({ "line": line, "projectId": "p" });
            assert_eq!(left.job.payload["data"], told);
            assert_eq!(left.job.payload["held"], json!([left.waiting]));
            assert_eq!(Owed::from_json(&left.waiting).as_ref(), Some(owed));
        }
        // A message waits for its record's Created card too.
        assert_eq!(
            message.lines(),
            [
                "record-created-follow-up:Incident:ab-1".to_string(),
                line.clone()
            ]
        );
        assert_eq!(archive.lines(), [line]);
        // Messages about many records are no one's.
        let together = Owed::Together(WorkspaceMessagesOfMany::default());
        assert!(together.lines().is_empty());
        assert_ne!(
            together.left_to_job().job.idempotency_key,
            together.left_to_job().job.idempotency_key
        );
    }
}
