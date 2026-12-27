//! A call's transcript taken back, with all that came of it (Node's
//! `IncidentCallTranscriptRemoval.ts` and `IncidentVideoCallService.takeTranscriptForRemoval`):
//! the transcript, what OneUptime AI read in it, and its posts in the incident's feed and
//! channels - when a person asks, or when OneUptime is removed from the account it was read
//! through, whose data it may not keep.

use ou_db_pg::workspace_messaging::{WorkspacePostedMessage, WorkspaceType};
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_notifications::workspace_posted_messages::{
    forget_logged_text, MessageDeletion, MessageNotDeleted,
};
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::feed::{self, RemovalReason};
use super::posts::{self, CallSummaryPost};
use super::reading::reading_markdown;
use super::{failed, Call, CallTranscripts, PROVIDER_SOURCE, SELECT_CALLS};
use crate::live_ai::CallSummaryV1;
use crate::state::DomainError;

/// The most calls of removed sign-ins done in one run.
const MAX_CALLS_PER_RUN: i64 = 100;

/// The most entries and messages looked for of a reading posted before its posts were kept.
const MAX_UNTRACKED_POSTS: i64 = 50;

/// What a deleted message says in the project's log of posts from then on.
const FORGOTTEN_MESSAGE_NOTE: &str =
    "What OneUptime AI read in a call's transcript. Removed with the transcript.";

/// What a person is told their removal did (`TranscriptRemovalOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovalOutcome {
    /// Whether there was anything to remove.
    pub removed: bool,
    /// The channels with a message OneUptime could not delete.
    pub messages_left_in: Vec<String>,
    /// Whether there may be messages OneUptime does not know of: it was read before OneUptime
    /// kept where it posts.
    pub may_have_messages_left: bool,
}

/// What was taken off a call, to be taken back elsewhere (`TakenTranscript`).
struct Taken {
    /// The call, as it was.
    call: Call,
    removed_transcript: bool,
    posts: Vec<CallSummaryPost>,
    /// Whether it was read before OneUptime kept where it posts.
    untracked_reading: bool,
}

impl Taken {
    fn is_nothing(&self) -> bool {
        !self.removed_transcript && self.posts.is_empty()
    }
}

/// A call about to be deleted, as it was, whose transcript - or what OneUptime AI read in one -
/// goes with it (`IncidentVideoCallService.onBeforeDelete`'s `callsWithTranscripts`).
#[derive(Debug, Clone)]
pub struct DeletedCall(Call);

impl DeletedCall {
    /// The call's id.
    pub fn id(&self) -> Uuid {
        self.0.id
    }
}

/// The calls of `ids` that have a transcript, or posts of what was read in one, as they are now:
/// read before they are deleted, for what was posted of them to be taken back once they are.
pub async fn calls_with_transcripts(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<Vec<DeletedCall>, DomainError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = format!(
        r#"{SELECT_CALLS} AND c."_id" = ANY($1)
             AND (c."transcriptAddedAt" IS NOT NULL
                  OR (c."callSummaryPosts" IS NOT NULL AND c."callSummaryPosts" <> 'null'::jsonb))"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    rows.iter()
        .map(|row| Call::read(row).map(DeletedCall))
        .collect::<Result<_, _>>()
        .map_err(failed)
}

impl CallTranscripts {
    /// Takes a call's transcript back for a person, `user_id` (`removeByPerson`).
    pub async fn remove_by_person(
        &self,
        call_id: Uuid,
        user_id: Option<&str>,
    ) -> Result<RemovalOutcome, DomainError> {
        let Some(taken) = self.take(call_id, None).await?.filter(|t| !t.is_nothing()) else {
            return Ok(RemovalOutcome::default());
        };
        let not_deleted = self.take_back(&taken).await;
        self.announce_removal(&taken, RemovalReason::Person, user_id)
            .await;
        let left: Vec<WorkspacePostedMessage> =
            not_deleted.into_iter().map(|left| left.message).collect();
        Ok(RemovalOutcome {
            removed: true,
            messages_left_in: posts::describe_places(&left),
            may_have_messages_left: taken.untracked_reading
                && self.has_connected_workspace(taken.call.project_id).await,
        })
    }

    /// A call deleted (`takeBackDeletedCall`): its transcript went with its row, so what OneUptime
    /// AI read in it goes too - its entries in the incident's feed and its messages in the
    /// incident's channels - and the feed says who removed the call, with its transcript. Never
    /// fails: the call is gone either way, and what could not be taken back is logged.
    pub async fn take_back_deleted_call(&self, call: &DeletedCall, user_id: Option<&str>) {
        let call = call.0.clone();
        let kept = call.summary_posts.clone().unwrap_or_default();
        let had_transcript = call.transcript_added_at.is_some();
        let is_read = call.summary_status.as_deref() == Some("Ready");
        let taken = Taken {
            removed_transcript: had_transcript,
            posts: posts::read(&kept),
            untracked_reading: had_transcript && is_read && !posts::is_kept(&kept),
            call,
        };
        self.take_back(&taken).await;
        self.announce_removal(&taken, RemovalReason::CallDeleted, user_id)
            .await;
    }

    /// Takes back what was read through sign-ins that were removed
    /// (`removeForRemovedSignIns`), the longest removed first, for as long as there is time.
    /// A call stays marked until it is done, so one that fails is done on a later run. Returns
    /// how many calls were done.
    pub async fn remove_for_removed_sign_ins(
        &self,
        has_time_left: impl Fn() -> bool,
    ) -> Result<u64, DomainError> {
        let calls: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "transcriptSignInAccountId" FROM "IncidentVideoCall"
               WHERE "transcriptSignInRemovedAt" IS NOT NULL AND "deletedAt" IS NULL
               ORDER BY "transcriptSignInRemovedAt" ASC LIMIT $1"#,
        )
        .bind(MAX_CALLS_PER_RUN)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut done = 0;
        for (call_id, account_id) in calls {
            if !has_time_left() {
                break;
            }
            let account_id = account_id.unwrap_or_default();
            match self.remove_for_removed_sign_in(call_id, &account_id).await {
                Ok(()) => done += 1,
                Err(error) => {
                    tracing::error!(
                        %call_id,
                        %error,
                        "Could not delete what was read through a removed sign-in from an incident call; trying again on the next run"
                    );
                    one_failed("call transcripts", &error);
                }
            }
        }
        Ok(done)
    }

    async fn remove_for_removed_sign_in(
        &self,
        call_id: Uuid,
        account_id: &str,
    ) -> Result<(), DomainError> {
        let taken = self.take(call_id, Some(account_id)).await?;
        if let Some(taken) = taken.filter(|taken| !taken.is_nothing()) {
            self.take_back(&taken).await;
            self.announce_removal(&taken, RemovalReason::SignInRemoved, None)
                .await;
        }
        Ok(())
    }

    /// Takes a transcript and its reading off a call, in one step, with the list of where they
    /// were posted: everything, or what was read through the sign-in `account_id`.
    async fn take(
        &self,
        call_id: Uuid,
        account_id: Option<&str>,
    ) -> Result<Option<Taken>, DomainError> {
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        let query = format!(r#"{SELECT_CALLS} AND c."_id" = $1 FOR UPDATE OF c"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(call_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(failed)?;
        let Some(call) = row.as_ref().map(Call::read).transpose().map_err(failed)? else {
            return Ok(None);
        };
        let kept = call.summary_posts.clone().unwrap_or_default();
        let sign_in = call.transcript_sign_in_account_id.as_deref();
        let has_transcript = call.transcript_added_at.is_some();
        let is_providers = call.transcript_source.as_deref() == Some(PROVIDER_SOURCE);
        let (removed_transcript, taken_posts, posts_left) = match account_id {
            None => (has_transcript, posts::read(&kept), Vec::new()),
            Some(account_id) => {
                let (through, rest) = posts::split_by_sign_in(posts::read(&kept), account_id);
                let is_through = is_providers && sign_in == Some(account_id);
                (has_transcript && is_through, through, rest)
            }
        };
        let clears_sign_in = match (account_id, sign_in) {
            (Some(account_id), Some(sign_in)) if !sign_in.is_empty() => sign_in == account_id,
            _ => true,
        };
        sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcript" = CASE WHEN $2 THEN NULL ELSE "transcript" END,
                   "transcriptSource" = CASE WHEN $2 THEN NULL ELSE "transcriptSource" END,
                   "transcriptInfo" = CASE WHEN $2 THEN NULL ELSE "transcriptInfo" END,
                   "transcriptAddedAt" = CASE WHEN $2 THEN NULL ELSE "transcriptAddedAt" END,
                   "transcriptAddedByUserId" =
                       CASE WHEN $2 THEN NULL ELSE "transcriptAddedByUserId" END,
                   "callSummary" = CASE WHEN $2 THEN NULL ELSE "callSummary" END,
                   "callSummaryStatus" = CASE WHEN $2 THEN NULL ELSE "callSummaryStatus" END,
                   "callSummaryStatusMessage" =
                       CASE WHEN $2 THEN NULL ELSE "callSummaryStatusMessage" END,
                   "callSummaryUpdatedAt" =
                       CASE WHEN $2 THEN NULL ELSE "callSummaryUpdatedAt" END,
                   "rootCauseSuggestionStatus" =
                       CASE WHEN $2 THEN NULL ELSE "rootCauseSuggestionStatus" END,
                   "rootCauseSuggestionReviewedAt" =
                       CASE WHEN $2 THEN NULL ELSE "rootCauseSuggestionReviewedAt" END,
                   "rootCauseSuggestionReviewedByUserId" =
                       CASE WHEN $2 THEN NULL ELSE "rootCauseSuggestionReviewedByUserId" END,
                   "callSummaryPosts" = $3,
                   "transcriptSignInAccountId" =
                       CASE WHEN $4 THEN NULL ELSE "transcriptSignInAccountId" END,
                   "transcriptSignInRemovedAt" = NULL,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(call_id)
        .bind(removed_transcript)
        .bind(posts::to_value(&posts_left))
        .bind(clears_sign_in)
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        transaction.commit().await.map_err(failed)?;
        let is_read = call.summary_status.as_deref() == Some("Ready");
        Ok(Some(Taken {
            removed_transcript,
            posts: taken_posts,
            untracked_reading: removed_transcript && is_read && !posts::is_kept(&kept),
            call,
        }))
    }

    /// Takes back what was posted of it, and says what could not be.
    async fn take_back(&self, taken: &Taken) -> Vec<MessageNotDeleted> {
        let mut not_deleted = self
            .delete_posts(&taken.call, &taken.posts)
            .await
            .not_deleted;
        if taken.untracked_reading {
            match self.untracked_post(&taken.call).await {
                Ok(posts) => {
                    let deletion = self.delete_posts(&taken.call, &posts).await;
                    not_deleted.extend(deletion.not_deleted);
                }
                Err(error) => {
                    tracing::error!(project_id = %taken.call.project_id, incident_id = %taken.call.incident_id, %error, "Could not look for where what OneUptime AI read in a call was posted");
                }
            }
        }
        not_deleted
    }

    /// Deletes posts of what was read in a call: their entries in the incident's feed, and their
    /// messages in its channels, whose words the log of posts forgets (`deletePosts`).
    pub(crate) async fn delete_posts(
        &self,
        call: &Call,
        posts: &[CallSummaryPost],
    ) -> MessageDeletion {
        let feed_ids = posts.iter().filter_map(|post| post.feed_id.as_deref());
        for feed_id in feed_ids.filter(|id| Uuid::parse_str(id).is_ok()) {
            if let Err(error) = self.delete_feed_entry(call, feed_id).await {
                tracing::error!(project_id = %call.project_id, incident_id = %call.incident_id, %error, "Could not delete what OneUptime AI read in a call from the incident's feed");
                one_failed("feed entries", &error);
            }
        }
        let messages: Vec<WorkspacePostedMessage> = posts
            .iter()
            .flat_map(|post| post.messages.clone())
            .collect();
        if messages.is_empty() {
            return MessageDeletion::default();
        }
        let deletion = self.posts.delete_messages(call.project_id, &messages).await;
        forget_logged_text(
            &self.pool,
            call.project_id,
            &deletion,
            FORGOTTEN_MESSAGE_NOTE,
        )
        .await;
        deletion
    }

    async fn delete_feed_entry(&self, call: &Call, feed_id: &str) -> Result<(), DomainError> {
        let table = find_table("IncidentFeed").ok_or_else(|| failed("no IncidentFeed table"))?;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(feed_id));
        query.insert("projectId".to_string(), json!(call.project_id.to_string()));
        query.insert(
            "incidentId".to_string(),
            json!(call.incident_id.to_string()),
        );
        query.insert(
            "incidentFeedEventType".to_string(),
            json!(IncidentFeedEventType::VIDEO_CALL_SUMMARY.as_str()),
        );
        let delete_by = DeleteBy::new(query, InteractionProps::root());
        let deleted = self.service.delete_by(table, delete_by).await;
        deleted.map(drop).map_err(failed)
    }

    /// Where a reading was posted that was posted before its posts were kept: the feed's entries,
    /// and the messages the log of posts has, that say the same (`takeBackUntrackedReading`).
    async fn untracked_post(&self, call: &Call) -> Result<Vec<CallSummaryPost>, DomainError> {
        let summary = call.summary.clone().unwrap_or_default();
        let Ok(summary) = serde_json::from_value::<CallSummaryV1>(summary) else {
            return Ok(Vec::new());
        };
        let markdown = reading_markdown(call, &summary);
        let feed_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentFeed"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "incidentFeedEventType" = $3
                 AND "feedInfoInMarkdown" = $4 AND "deletedAt" IS NULL LIMIT $5"#,
        )
        .bind(call.project_id)
        .bind(call.incident_id)
        .bind(IncidentFeedEventType::VIDEO_CALL_SUMMARY.as_str())
        .bind(&markdown)
        .bind(MAX_UNTRACKED_POSTS)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let logs = sqlx::query(
            r#"SELECT "workspaceType", "channelId", "channelName", "threadId"
               FROM "WorkspaceNotificationLog"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "actionType" = 'SendMessage'
                 AND "status" = 'Success' AND "message" = $3 AND "threadId" IS NOT NULL
                 AND "deletedAt" IS NULL LIMIT $4"#,
        )
        .bind(call.project_id)
        .bind(call.incident_id)
        .bind(markdown.trim())
        .bind(MAX_UNTRACKED_POSTS)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut found: Vec<CallSummaryPost> = feed_ids
            .into_iter()
            .map(|feed_id| CallSummaryPost {
                feed_id: Some(feed_id.to_string()),
                ..CallSummaryPost::default()
            })
            .collect();
        found.push(CallSummaryPost {
            messages: logs.iter().filter_map(logged_message).collect(),
            ..CallSummaryPost::default()
        });
        Ok(found)
    }

    async fn announce_removal(&self, taken: &Taken, reason: RemovalReason, user_id: Option<&str>) {
        let call = &taken.call;
        let markdown = feed::transcript_removed(
            &call.label(),
            &call.provider,
            reason,
            taken.removed_transcript,
        );
        let event = IncidentFeedEventType::VIDEO_CALL_TRANSCRIPT_REMOVED;
        self.say_in_feed(call, event, feed::REMOVED_COLOR, &markdown, user_id)
            .await;
    }

    /// Whether the project has a workspace connected, where a message may still be; so it is
    /// said when that cannot be told.
    async fn has_connected_workspace(&self, project_id: Uuid) -> bool {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "authToken" IS NOT NULL AND "authToken" <> ''
                 AND "deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(true)
    }
}

fn logged_message(log: &sqlx::postgres::PgRow) -> Option<WorkspacePostedMessage> {
    let text = |column: &str| {
        let text: Option<String> = log.try_get(column).ok()?;
        text.filter(|text| !text.is_empty())
    };
    let workspace_type = WorkspaceType::from_value(&text("workspaceType")?)?;
    let mut message =
        WorkspacePostedMessage::new(workspace_type, text("channelId")?, text("threadId")?);
    message.channel_name = text("channelName");
    Some(message)
}
