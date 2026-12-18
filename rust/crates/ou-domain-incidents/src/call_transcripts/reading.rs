//! A call's transcript read by OneUptime AI (Node's `IncidentCallSummary.ts` and
//! `IncidentCallSummaryFeed.ts`): started in the background, kept on the call when it ends, and
//! posted to the incident's feed and channels.
//!
//! A call has one reading at a time: starting another one replaces it, and a reading that was
//! replaced keeps and posts nothing when it ends.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::AI_DISABLED_MESSAGE;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_model_hooks::incident_feed::{
    post_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::posts::CallSummaryPost;
use super::text::{utf16_len, utf16_prefix, TranscriptInfo};
use super::{failed, feed, Call, CallTranscripts, PROVIDER_SOURCE};
use crate::live_ai::CallSummaryV1;
use crate::state::DomainError;

/// The most characters kept of why a reading failed, or was not started.
const MAX_STATUS_MESSAGE_LENGTH: usize = 490;

/// What asking OneUptime AI to read a transcript did (`CallSummaryStart`).
#[derive(Debug)]
pub struct ReadingStart {
    /// `callSummaryStatus` now: `Pending`, or `Skipped` when the project has AI off.
    pub status: &'static str,
    /// Why it was skipped.
    pub message: Option<String>,
    /// The reading, going on in the background.
    pub reading: Option<JoinHandle<()>>,
}

impl CallTranscripts {
    /// Has OneUptime AI read a call's transcript, in the background, for `user_id` when a person
    /// asked (`IncidentCallSummary.start`).
    pub async fn start_reading(
        &self,
        call_id: Uuid,
        user_id: Option<&str>,
    ) -> Result<ReadingStart, DomainError> {
        let found: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "projectId", "transcript" FROM "IncidentVideoCall"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((project_id, transcript)) = found else {
            return Err(DomainError::BadData("Video call not found.".to_string()));
        };
        let Some(transcript) = transcript.filter(|text| !text.trim().is_empty()) else {
            return Err(DomainError::BadData(
                "This call has no transcript to read.".to_string(),
            ));
        };
        if !self.is_ai_on(project_id).await? {
            let message = AI_DISABLED_MESSAGE.to_string();
            self.mark_reading(call_id, "Skipped", None, Some(&message))
                .await?;
            return Ok(ReadingStart {
                status: "Skipped",
                message: Some(message),
                reading: None,
            });
        }
        let run_id = Uuid::new_v4().to_string();
        self.mark_reading(call_id, "Pending", Some(&run_id), None)
            .await?;
        let (work, user_id) = (self.clone(), user_id.map(str::to_string));
        let reading = tokio::spawn(async move {
            let read = work.read(call_id, &run_id, &transcript, user_id.as_deref());
            if let Err(error) = read.await {
                tracing::error!(%project_id, %call_id, %error, "Could not keep what OneUptime AI read in a call");
            }
        });
        Ok(ReadingStart {
            status: "Pending",
            message: None,
            reading: Some(reading),
        })
    }

    async fn is_ai_on(&self, project_id: Uuid) -> Result<bool, DomainError> {
        let is_on: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(is_on.is_some_and(|is_on| is_on != Some(false)))
    }

    /// Starts a call's reading over: what an earlier one read, and suggested, is gone.
    async fn mark_reading(
        &self,
        call_id: Uuid,
        status: &str,
        run_id: Option<&str>,
        message: Option<&str>,
    ) -> Result<(), DomainError> {
        sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "callSummary" = $2, "callSummaryStatus" = $3, "callSummaryStatusMessage" = $4,
                   "callSummaryUpdatedAt" = now(), "rootCauseSuggestionStatus" = NULL,
                   "rootCauseSuggestionReviewedAt" = NULL,
                   "rootCauseSuggestionReviewedByUserId" = NULL,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .bind(run_id.map(|run_id| json!({ "runId": run_id })))
        .bind(status)
        .bind(message)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// One reading, to its end (`IncidentCallSummary.run`).
    async fn read(
        &self,
        call_id: Uuid,
        run_id: &str,
        transcript: &str,
        user_id: Option<&str>,
    ) -> Result<(), DomainError> {
        let Some(call) = self.call(call_id).await? else {
            return Ok(());
        };
        let current = call.summary.as_ref().and_then(|s| s.get("runId"));
        if current.and_then(Value::as_str) != Some(run_id) {
            return Ok(());
        }
        let (project, id) = (call.project_id.to_string(), call.id.to_string());
        let read = self
            .ai
            .summarize_call_transcript(&project, &id, transcript, user_id)
            .await
            .and_then(|read| {
                serde_json::from_value::<CallSummaryV1>(read.summary)
                    .map_err(|error| DomainError::Internal(error.to_string()))
            });
        let summary = match read {
            Ok(mut summary) => {
                summary.run_id = run_id.to_string();
                summary.generated_at = now_text();
                summary
            }
            Err(error) => {
                tracing::warn!(%project, incident_id = %call.incident_id, %error, "OneUptime AI could not read a call's transcript");
                let marker = json!({ "runId": run_id });
                let message = status_message(&error);
                self.end_reading(call_id, run_id, &marker, "Failed", Some(&message), None)
                    .await?;
                return Ok(());
            }
        };
        let kept = serde_json::to_value(&summary).map_err(failed)?;
        let suggestion = (summary.root_cause.outcome == "Suggested").then_some("Suggested");
        let is_current = self
            .end_reading(call_id, run_id, &kept, "Ready", None, suggestion)
            .await?;
        if is_current {
            self.post_reading(&call, &summary).await;
        }
        Ok(())
    }

    /// Keeps how a reading ended, unless another one replaced it (`writeReadingIfCurrent`).
    async fn end_reading(
        &self,
        call_id: Uuid,
        run_id: &str,
        summary: &Value,
        status: &str,
        message: Option<&str>,
        suggestion: Option<&str>,
    ) -> Result<bool, DomainError> {
        let kept = sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "callSummary" = $3, "callSummaryStatus" = $4, "callSummaryStatusMessage" = $5,
                   "callSummaryUpdatedAt" = now(), "rootCauseSuggestionStatus" = $6,
                   "rootCauseSuggestionReviewedAt" = NULL,
                   "rootCauseSuggestionReviewedByUserId" = NULL,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "callSummary" ->> 'runId' = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .bind(run_id)
        .bind(summary)
        .bind(status)
        .bind(message)
        .bind(suggestion)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(kept.rows_affected() > 0)
    }

    /// Posts what was read to the incident's feed and channels, and keeps on the call where it
    /// is, to take it back by (`postAndKeep`). A post that cannot be kept - its transcript is
    /// gone, or was replaced - is taken back at once.
    async fn post_reading(&self, call: &Call, summary: &CallSummaryV1) {
        let post = self.post_summary(call, summary).await;
        let kept = match call.transcript_added_at {
            Some(added_at) => self.keep_post(call.id, added_at, &post).await,
            None => Ok(false),
        };
        match kept {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                tracing::error!(project_id = %call.project_id, incident_id = %call.incident_id, %error, "Could not keep where what OneUptime AI read in a call was posted; deleting the post");
            }
        }
        self.delete_posts(call, &[post]).await;
    }

    async fn post_summary(&self, call: &Call, summary: &CallSummaryV1) -> CallSummaryPost {
        let is_providers = call.transcript_source.as_deref() == Some(PROVIDER_SOURCE);
        let mut post = CallSummaryPost {
            posted_at: now_text(),
            sign_in_account_id: call
                .transcript_sign_in_account_id
                .clone()
                .filter(|id| is_providers && !id.is_empty()),
            ..CallSummaryPost::default()
        };
        let (project, incident) = (call.project_id.to_string(), call.incident_id.to_string());
        let markdown = reading_markdown(call, summary);
        let item = IncidentFeedItem::new(
            &incident,
            &project,
            IncidentFeedEventType::VIDEO_CALL_SUMMARY,
            markdown.clone(),
        )
        .display_color(feed::READING_COLOR);
        let Some(posted) = post_incident_feed_item(&self.service, item).await else {
            return post;
        };
        post.feed_id = Some(posted.feed_id);
        let record = WorkspaceRecord::new(project, WorkspaceEventType::Incident, incident);
        let mut message = WorkspaceMessage::new(record, markdown);
        message.update_kinds = Some(vec![WorkspaceUpdateKind::Ai]);
        post.messages = self.messaging.post_message(&message).await;
        post
    }

    async fn keep_post(
        &self,
        call_id: Uuid,
        transcript_added_at: DateTime<Utc>,
        post: &CallSummaryPost,
    ) -> Result<bool, DomainError> {
        let kept = sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "callSummaryPosts" = jsonb_build_object('posts',
                       COALESCE("callSummaryPosts" -> 'posts', '[]'::jsonb) || $3::jsonb),
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "transcriptAddedAt" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .bind(transcript_added_at)
        .bind(json!([post.to_json()]))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(kept.rows_affected() > 0)
    }
}

/// What the feed says was read in a call.
pub(crate) fn reading_markdown(call: &Call, summary: &CallSummaryV1) -> String {
    let info = call
        .transcript_info
        .as_ref()
        .and_then(TranscriptInfo::from_json);
    feed::reading(&call.label(), summary, info.as_ref())
}

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Why a reading failed, as a call keeps it (`getErrorMessage`).
fn status_message(error: &DomainError) -> String {
    let message = error.to_string();
    if message.trim().is_empty() {
        return "OneUptime AI could not read the transcript.".to_string();
    }
    if utf16_len(&message) > MAX_STATUS_MESSAGE_LENGTH {
        let shown = utf16_prefix(&message, MAX_STATUS_MESSAGE_LENGTH - 1);
        return format!("{shown}…");
    }
    message
}
