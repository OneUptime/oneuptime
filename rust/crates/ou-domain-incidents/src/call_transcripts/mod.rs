//! The transcripts of incidents' video calls (Node's `Server/Utils/VideoCall/Transcripts` and
//! `Server/Utils/AI/CallSummary`).
//!
//! A transcript is asked of the meeting's provider once the call is over ([`fetch`]), or added
//! by a person. It is kept on the call, and OneUptime AI reads it ([`reading`]): what it read is
//! kept beside it and posted to the incident's feed and channels. All of it is taken back -
//! transcript, reading, feed entry and messages - when a person asks, or when the sign-in it was
//! read through is removed ([`removal`]).

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessaging, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::state::{AiDraftProvider, DomainError};

pub mod feed;
pub mod fetch;
pub mod posts;
pub mod providers;
pub mod reading;
pub mod removal;
pub mod schedule;
pub mod text;

use providers::TranscriptProviders;
use reading::ReadingStart;
use text::PreparedTranscript;

/// `transcriptSource` of a transcript the meeting's provider gave.
pub const PROVIDER_SOURCE: &str = "Provider";

/// `transcriptSource` of a transcript a person added.
pub const UPLOAD_SOURCE: &str = "Upload";

/// An access token of the sign-in, or the app, a connection starts calls with.
#[derive(Clone, Default)]
pub struct ConnectionToken {
    /// The token.
    pub access_token: String,
    /// Where Zoom takes this account's requests, when its sign-in said.
    pub api_base_url: Option<String>,
}

impl fmt::Debug for ConnectionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionToken")
            .field("access_token", &"[REDACTED]")
            .field("api_base_url", &self.api_base_url)
            .finish()
    }
}

/// Why a connection gave no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// The provider refused it, or the connection cannot be signed in with any more: why.
    Refused(String),
    /// The provider did not answer.
    NoAnswer(String),
}

/// Where a connection's tokens come from: the server's store of video call sign-ins, which
/// renews them.
#[async_trait]
pub trait ConnectionTokens: Send + Sync {
    /// A token of the connection that works now.
    async fn token(&self, connection_id: Uuid) -> Result<ConnectionToken, TokenError>;
}

/// What works on the transcripts of incidents' calls.
#[derive(Clone)]
pub struct CallTranscripts {
    pool: PgPool,
    service: Arc<PgService>,
    ai: Arc<dyn AiDraftProvider>,
    tokens: Arc<dyn ConnectionTokens>,
    providers: TranscriptProviders,
    feeds: RecordFeeds,
    posts: WorkspaceBotPosts,
}

impl fmt::Debug for CallTranscripts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallTranscripts")
            .field("ai", &self.ai)
            .field("providers", &self.providers)
            .finish_non_exhaustive()
    }
}

/// Where the app puts its [`CallTranscripts`] once it is built: the hooks of incidents' calls,
/// which take back what was posted of a call that is deleted, are registered before there is one.
#[derive(Debug, Clone, Default)]
pub struct CallTranscriptsRelay(Arc<OnceLock<CallTranscripts>>);

impl CallTranscriptsRelay {
    /// Puts `transcripts` here; `false` when some were put here before, which stay.
    pub fn fill(&self, transcripts: CallTranscripts) -> bool {
        self.0.set(transcripts).is_ok()
    }

    /// What was put here, once it was.
    pub fn get(&self) -> Option<&CallTranscripts> {
        self.0.get()
    }
}

/// What the work on transcripts goes through besides the database.
pub struct CallTranscriptParts {
    /// The AI that reads a transcript.
    pub ai: Arc<dyn AiDraftProvider>,
    /// The connections' tokens.
    pub tokens: Arc<dyn ConnectionTokens>,
    /// The meetings' providers.
    pub providers: TranscriptProviders,
    /// What posts to an incident's channels.
    pub messaging: Arc<dyn WorkspaceMessaging>,
    /// What deletes the posts there.
    pub posts: WorkspaceBotPosts,
}

impl fmt::Debug for CallTranscriptParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallTranscriptParts")
            .finish_non_exhaustive()
    }
}

/// A transcript to keep, and where it came from.
#[derive(Debug)]
pub struct TranscriptToSave<'a> {
    /// The transcript.
    pub prepared: &'a PreparedTranscript,
    /// [`PROVIDER_SOURCE`] or [`UPLOAD_SOURCE`].
    pub source: &'static str,
    /// Who added it: nobody when OneUptime did by itself.
    pub user_id: Option<&'a str>,
    /// The sign-in it was read through.
    pub sign_in_account_id: Option<&'a str>,
}

/// An incident's call, as the work on its transcript reads it.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub id: Uuid,
    pub project_id: Uuid,
    pub incident_id: Uuid,
    pub provider: String,
    pub title: Option<String>,
    pub connection_id: Option<Uuid>,
    pub connection_name: Option<String>,
    pub external_meeting_id: Option<String>,
    pub external_calendar_event_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub transcript_info: Option<Value>,
    pub transcript_source: Option<String>,
    pub transcript_added_at: Option<DateTime<Utc>>,
    pub transcript_sign_in_account_id: Option<String>,
    pub next_fetch_at: Option<DateTime<Utc>>,
    pub summary: Option<Value>,
    pub summary_status: Option<String>,
    pub summary_posts: Option<Value>,
}

/// A call's columns, as [`Call`] reads them. What follows says which calls.
pub(crate) const SELECT_CALLS: &str = r#"SELECT c."_id", c."projectId", c."incidentId",
       c."provider", c."title", c."videoCallConnectionId",
       (SELECT v."name" FROM "VideoCallConnection" v
        WHERE v."_id" = c."videoCallConnectionId" AND v."deletedAt" IS NULL) AS "connectionName",
       c."externalMeetingId", c."externalCalendarEventId", c."createdAt", c."transcriptInfo",
       c."transcriptSource", c."transcriptAddedAt", c."transcriptSignInAccountId",
       c."transcriptFetchNextAttemptAt", c."callSummary", c."callSummaryStatus",
       c."callSummaryPosts"
   FROM "IncidentVideoCall" c
   WHERE c."deletedAt" IS NULL"#;

impl Call {
    pub(crate) fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            incident_id: row.try_get("incidentId")?,
            provider: row.try_get::<Option<_>, _>("provider")?.unwrap_or_default(),
            title: row.try_get("title")?,
            connection_id: row.try_get("videoCallConnectionId")?,
            connection_name: row.try_get("connectionName")?,
            external_meeting_id: row.try_get("externalMeetingId")?,
            external_calendar_event_id: row.try_get("externalCalendarEventId")?,
            created_at: row.try_get("createdAt")?,
            transcript_info: row.try_get("transcriptInfo")?,
            transcript_source: row.try_get("transcriptSource")?,
            transcript_added_at: row.try_get("transcriptAddedAt")?,
            transcript_sign_in_account_id: row.try_get("transcriptSignInAccountId")?,
            next_fetch_at: row.try_get("transcriptFetchNextAttemptAt")?,
            summary: row.try_get("callSummary")?,
            summary_status: row.try_get("callSummaryStatus")?,
            summary_posts: row.try_get("callSummaryPosts")?,
        })
    }

    /// What people call it.
    pub(crate) fn label(&self) -> String {
        feed::call_label(
            &self.provider,
            self.title.as_deref(),
            self.connection_name.as_deref(),
        )
    }
}

pub(crate) fn failed(error: impl fmt::Display) -> DomainError {
    DomainError::Internal(format!("Database error: {error}"))
}

impl CallTranscripts {
    /// The work on the calls of `pool`, whose records are written through `service`.
    pub fn new(pool: PgPool, service: Arc<PgService>, parts: CallTranscriptParts) -> Self {
        Self {
            pool,
            service,
            ai: parts.ai,
            tokens: parts.tokens,
            providers: parts.providers,
            feeds: RecordFeeds::new(DashboardUrl::default(), parts.messaging),
            posts: parts.posts,
        }
    }

    pub(crate) async fn call(&self, call_id: Uuid) -> Result<Option<Call>, DomainError> {
        let query = format!(r#"{SELECT_CALLS} AND c."_id" = $1"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(call_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(Call::read).transpose().map_err(failed)
    }

    /// Keeps a transcript on a call, in place of any it had, has OneUptime AI read it, and says
    /// in the incident's feed that it is there (`IncidentCallTranscriptSave.save`).
    pub async fn save(
        &self,
        call_id: Uuid,
        save: &TranscriptToSave<'_>,
    ) -> Result<ReadingStart, DomainError> {
        let call = self
            .call(call_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Video call not found.".to_string()))?;
        sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcript" = $2, "transcriptSource" = $3, "transcriptInfo" = $4,
                   "transcriptAddedAt" = $5, "transcriptAddedByUserId" = $6,
                   "transcriptSignInAccountId" = COALESCE($7, "transcriptSignInAccountId"),
                   "callSummary" = NULL, "callSummaryStatus" = NULL,
                   "callSummaryStatusMessage" = NULL, "callSummaryUpdatedAt" = NULL,
                   "rootCauseSuggestionStatus" = NULL, "rootCauseSuggestionReviewedAt" = NULL,
                   "rootCauseSuggestionReviewedByUserId" = NULL,
                   "transcriptFetchStatus" = NULL, "transcriptFetchReason" = NULL,
                   "transcriptFetchNextAttemptAt" = NULL,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .bind(&save.prepared.stored)
        .bind(save.source)
        .bind(save.prepared.info.to_json())
        .bind(Utc::now().trunc_subsecs(3))
        .bind(save.user_id.and_then(|id| Uuid::parse_str(id).ok()))
        .bind(save.sign_in_account_id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        // Said before what is read in it.
        let said = feed::transcript_added(&call.provider, save);
        let event = IncidentFeedEventType::VIDEO_CALL_TRANSCRIPT_ADDED;
        self.say_in_feed(&call, event, feed::ADDED_COLOR, &said, save.user_id)
            .await;
        self.start_reading(call_id, save.user_id).await
    }

    /// Writes an entry in the feed of a call's incident. One that cannot be written is logged.
    pub(crate) async fn say_in_feed(
        &self,
        call: &Call,
        event: IncidentFeedEventType,
        color: &str,
        markdown: &str,
        user_id: Option<&str>,
    ) {
        let record = WorkspaceRecord::new(
            call.project_id.to_string(),
            WorkspaceEventType::Incident,
            call.incident_id.to_string(),
        );
        let mut entry = RecordEntry::new(event.as_str(), markdown).color(color);
        if let Some(user_id) = user_id {
            entry = entry.by_user(user_id);
        }
        let _ = self.feeds.write(&self.service, &record, entry).await;
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::providers::Asker;
    use super::ConnectionToken;

    #[test]
    fn call_transcript_tokens_redact_access_token_in_debug() {
        let token = ConnectionToken {
            access_token: "zoom-access-secret-21434".to_string(),
            api_base_url: Some("https://api.zoom.us/v2".to_string()),
        };
        let token_dbg = format!("{token:?}");
        assert!(token_dbg.contains("access_token: \"[REDACTED]\""));
        assert!(!token_dbg.contains("zoom-access-secret-21434"));

        let asker = Asker {
            access_token: "teams-access-secret-21434".to_string(),
            api_base_url: Some("https://api.zoom.us/v2".to_string()),
            is_sign_in: true,
            granted_scope: Some("cloud_recording:read".to_string()),
            connected_account: Some("ops@example.com".to_string()),
            organizer_user_id: "org-1".to_string(),
        };
        let asker_dbg = format!("{asker:?}");
        assert!(asker_dbg.contains("access_token: \"[REDACTED]\""));
        assert!(!asker_dbg.contains("teams-access-secret-21434"));
    }
}
