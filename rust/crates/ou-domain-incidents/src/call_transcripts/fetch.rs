//! A call's transcript got by OneUptime itself, once the call is over (Node's
//! `IncidentCallTranscriptFetch.ts` and `VideoCallTranscriptReader.ts`): for a project that
//! records and transcribes its incidents' calls.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow as Record};
use ou_runtime::job_failures::one_failed;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::providers::{Asker, NoAnswer, TranscriptRead, UnavailableReason};
use super::schedule::{next_fetch_at, STOPPED, WAITING};
use super::text;
use super::{
    failed, Call, CallTranscripts, TokenError, TranscriptToSave, PROVIDER_SOURCE, SELECT_CALLS,
};
use crate::state::DomainError;

/// The most calls asked about in one run.
const MAX_CALLS_PER_RUN: i64 = 50;

/// How long a call taken by one server is left alone by the others: longer than asking about it
/// takes.
const CLAIM_HOLD: Duration = Duration::minutes(10);

/// What became of one call that was due (`CallTranscriptFetchOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchOutcome {
    /// Its transcript is there now.
    Found,
    /// It is asked about again later.
    Waiting,
    /// It is asked about no more.
    Stopped,
    /// Another server took it, or it has a transcript.
    Skipped,
    /// The project stopped recording its calls.
    TurnedOff,
}

/// A provider's answer about a call, and the sign-in that asked.
#[derive(Debug)]
pub struct CallRead {
    /// The answer.
    pub read: TranscriptRead,
    /// The account signed in, when a person's sign-in asked.
    pub sign_in_account_id: Option<String>,
}

/// Whether a call's provider can be asked for its transcript at all
/// (`canReadVideoCallTranscriptFromProvider`): one OneUptime started, whose meeting it knows -
/// and, for Microsoft Teams, that is on a calendar.
pub fn can_be_read(
    provider: &str,
    has_connection: bool,
    external_meeting_id: Option<&str>,
    external_calendar_event_id: Option<&str>,
) -> bool {
    let has = |id: Option<&str>| id.is_some_and(|id| !id.is_empty());
    has_connection
        && has(external_meeting_id)
        && match provider {
            "Zoom" | "GoogleMeet" => true,
            "MicrosoftTeams" => has(external_calendar_event_id),
            _ => false,
        }
}

fn not_supported(provider: &str) -> TranscriptRead {
    let message = match provider {
        "MicrosoftTeams" => "Microsoft Teams lets apps read the transcripts only of meetings on a calendar, and OneUptime started this one without putting it on its organizer's calendar. In Teams, open the meeting's Recap, download the transcript as a .vtt file, and add it here.",
        "SlackHuddle" => "Slack has no way for apps to read a huddle's transcript. Copy it from the huddle's notes in Slack and add it here.",
        _ => "OneUptime did not start this meeting, so it cannot ask the provider for its transcript. Add the transcript yourself.",
    };
    TranscriptRead::Unavailable {
        reason: UnavailableReason::NotSupported,
        message: message.to_string(),
    }
}

/// A JSON column: an object, or one kept as text.
fn object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(object)) => object.clone(),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
        _ => Map::new(),
    }
}

fn text_of(record: &Map<String, Value>, key: &str) -> Option<String> {
    let text = record.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

impl CallTranscripts {
    /// Asks about every call that is due (`fetchDue`), the longest due first, for as long as
    /// there is time. One that fails is logged, and asked about again once its claim is over.
    pub async fn fetch_due(
        &self,
        now: DateTime<Utc>,
        has_time_left: impl Fn() -> bool,
    ) -> Result<Vec<FetchOutcome>, DomainError> {
        let query = format!(
            r#"{SELECT_CALLS} AND c."transcriptFetchStatus" = $1
                 AND c."transcriptFetchNextAttemptAt" <= $2
               ORDER BY c."transcriptFetchNextAttemptAt" ASC LIMIT $3"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(WAITING)
            .bind(now)
            .bind(MAX_CALLS_PER_RUN)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let mut outcomes = Vec::new();
        for row in &rows {
            if !has_time_left() {
                break;
            }
            let call = Call::read(row).map_err(failed)?;
            match self.fetch_one(&call, now).await {
                Ok(outcome) => outcomes.push(outcome),
                Err(error) => {
                    tracing::error!(
                        project_id = %call.project_id,
                        incident_id = %call.incident_id,
                        %error,
                        "Could not get an incident call's transcript; trying again later"
                    );
                    one_failed("call transcripts", &error);
                }
            }
        }
        Ok(outcomes)
    }

    async fn fetch_one(
        &self,
        call: &Call,
        now: DateTime<Utc>,
    ) -> Result<FetchOutcome, DomainError> {
        // One server asks about a call: whoever moves its next time first.
        let claimed = sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcriptFetchNextAttemptAt" = $4, "updatedAt" = now()
               WHERE "_id" = $1 AND "transcriptFetchStatus" = $2
                 AND "transcriptFetchNextAttemptAt" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(call.id)
        .bind(WAITING)
        .bind(call.next_fetch_at)
        .bind(now + CLAIM_HOLD)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            return Ok(FetchOutcome::Skipped);
        }
        // A person added one, which is kept.
        if call.transcript_added_at.is_some() {
            self.stop_waiting(call.id).await?;
            return Ok(FetchOutcome::Skipped);
        }
        if !self.records_calls(call.project_id).await? {
            self.stop_waiting(call.id).await?;
            return Ok(FetchOutcome::TurnedOff);
        }
        let (read, sign_in_account_id) = match self.read_from_provider(call, now).await {
            Ok(CallRead {
                read,
                sign_in_account_id,
            }) => (read, sign_in_account_id),
            Err(NoAnswer(error)) => {
                tracing::warn!(
                    project_id = %call.project_id,
                    incident_id = %call.incident_id,
                    error,
                    "The provider did not answer for an incident call's transcript; asking again later"
                );
                return self.record_answer(call, now, None).await;
            }
        };
        let (lines, format) = match read {
            TranscriptRead::Found { lines, format } => (lines, format),
            TranscriptRead::Unavailable { reason, .. } => {
                return self.record_answer(call, now, Some(reason)).await;
            }
        };
        let Ok(prepared) = text::prepare_lines(&lines, format, None) else {
            // No words in it, or too many: asking again gives the same.
            let reason = UnavailableReason::NotTranscribed;
            self.write_answer(call.id, now, Some(reason), None).await?;
            return Ok(FetchOutcome::Stopped);
        };
        // A person may have added one, or removed the call, while the provider was asked.
        let taken = sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcriptFetchStatus" = NULL, "transcriptFetchReason" = NULL,
                   "transcriptFetchNextAttemptAt" = NULL, "transcriptFetchCheckedAt" = $3,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "transcriptFetchStatus" = $2
                 AND "transcriptAddedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(call.id)
        .bind(WAITING)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if taken.rows_affected() == 0 {
            return Ok(FetchOutcome::Skipped);
        }
        let save = TranscriptToSave {
            prepared: &prepared,
            source: PROVIDER_SOURCE,
            user_id: None,
            sign_in_account_id: sign_in_account_id.as_deref(),
        };
        self.save(call.id, &save).await?;
        Ok(FetchOutcome::Found)
    }

    /// Asks the provider that held a call for its transcript, for a person who is waiting.
    pub async fn ask_provider(
        &self,
        call_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<CallRead, DomainError> {
        let call = self
            .call(call_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Video call not found.".to_string()))?;
        self.read_from_provider(&call, now)
            .await
            .map_err(|NoAnswer(error)| DomainError::ServiceUnavailable(error))
    }

    /// Asks the provider that held a call for its transcript (`VideoCallTranscriptReader.read`).
    pub(crate) async fn read_from_provider(
        &self,
        call: &Call,
        now: DateTime<Utc>,
    ) -> Result<CallRead, NoAnswer> {
        let unavailable = |reason, message: &str| CallRead {
            read: TranscriptRead::Unavailable {
                reason,
                message: message.to_string(),
            },
            sign_in_account_id: None,
        };
        let meeting_id = call.external_meeting_id.as_deref().unwrap_or_default();
        let connection_id = call.connection_id.filter(|_| {
            can_be_read(
                &call.provider,
                true,
                Some(meeting_id),
                call.external_calendar_event_id.as_deref(),
            )
        });
        let Some(connection_id) = connection_id else {
            return Ok(CallRead {
                read: not_supported(&call.provider),
                sign_in_account_id: None,
            });
        };
        let Some(connection) = self.connection(connection_id, call.project_id).await? else {
            return Ok(unavailable(
                UnavailableReason::NotSupported,
                "The connection that started this call no longer exists, so OneUptime cannot ask the provider for its transcript. Add the transcript yourself.",
            ));
        };
        let token = match self.tokens.token(connection_id).await {
            Ok(token) => token,
            Err(TokenError::NoAnswer(error)) => return Err(NoAnswer(error)),
            Err(TokenError::Refused(reason)) => {
                return Ok(unavailable(UnavailableReason::ConnectionProblem, &reason));
            }
        };
        let is_sign_in = text_of(&connection, "authMethod").as_deref() == Some("OAuth");
        let sign_in = |key: &str| text_of(&connection, key).filter(|_| is_sign_in);
        let config = object(connection.get("config"));
        let secrets = object(connection.get("secrets"));
        let asker = Asker {
            access_token: token.access_token,
            api_base_url: token.api_base_url,
            is_sign_in,
            granted_scope: text_of(&secrets, "scope").filter(|_| is_sign_in),
            connected_account: text_of(&connection, "connectedAccount"),
            organizer_user_id: text_of(&config, "organizerUserId").unwrap_or_default(),
        };
        let providers = &self.providers;
        let read = match text_of(&connection, "provider").as_deref() {
            Some("Zoom") => providers.read_zoom(&asker, meeting_id).await?,
            Some("GoogleMeet") => providers.read_google_meet(&asker, meeting_id, now).await?,
            Some("MicrosoftTeams") => {
                let started = Some(call.created_at);
                providers
                    .read_microsoft_teams(&asker, meeting_id, started, now)
                    .await?
            }
            _ => not_supported(&call.provider),
        };
        Ok(CallRead {
            read,
            sign_in_account_id: sign_in("connectedAccountId"),
        })
    }

    /// The connection, its secrets decrypted; none when the project has no such connection.
    async fn connection(
        &self,
        connection_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<Record>, NoAnswer> {
        let unread = |error: String| NoAnswer(format!("The connection could not be read: {error}"));
        let table = find_table("VideoCallConnection")
            .ok_or_else(|| unread("the server has no table of connections.".to_string()))?;
        let connection = self
            .service
            .find_one_by_id(table, connection_id, None, &InteractionProps::root())
            .await
            .map_err(|error| unread(error.to_string()))?;
        let project_id = project_id.to_string();
        Ok(connection.filter(|connection| {
            connection.get("projectId").and_then(Value::as_str) == Some(&project_id)
        }))
    }

    /// Whether the project records and transcribes its incidents' calls
    /// (`IncidentCallRecordingSetting.isOn`).
    async fn records_calls(&self, project_id: Uuid) -> Result<bool, DomainError> {
        let is_on: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "recordAndTranscribeIncidentCalls" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(is_on.flatten().unwrap_or(false))
    }

    /// Keeps an answer that was no transcript - or no answer - and when to ask again
    /// (`recordAnswer`).
    async fn record_answer(
        &self,
        call: &Call,
        now: DateTime<Utc>,
        reason: Option<UnavailableReason>,
    ) -> Result<FetchOutcome, DomainError> {
        let next = next_fetch_at(call.created_at, now, reason);
        self.write_answer(call.id, now, reason, next).await?;
        Ok(if next.is_some() {
            FetchOutcome::Waiting
        } else {
            FetchOutcome::Stopped
        })
    }

    async fn write_answer(
        &self,
        call_id: Uuid,
        now: DateTime<Utc>,
        reason: Option<UnavailableReason>,
        next: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcriptFetchStatus" = $2,
                   "transcriptFetchReason" = COALESCE($3, "transcriptFetchReason"),
                   "transcriptFetchCheckedAt" = $4, "transcriptFetchNextAttemptAt" = $5,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .bind(if next.is_some() { WAITING } else { STOPPED })
        .bind(reason.map(UnavailableReason::as_str))
        .bind(now)
        .bind(next)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Asks about a call no more, with nothing to say about it
    /// (`IncidentVideoCallTranscriptWrite.noFetch`).
    async fn stop_waiting(&self, call_id: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "transcriptFetchStatus" = NULL, "transcriptFetchReason" = NULL,
                   "transcriptFetchNextAttemptAt" = NULL,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(call_id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }
}
