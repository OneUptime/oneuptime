//! Provider traits and reference implementations (AI drafts, call transcripts, notifications, holidays).

use super::*;
#[cfg(any(test, feature = "testing"))]
use crate::draft_prompts::template_of;
use crate::readiness::PersonReadiness;
use crate::schedule_math::HolidayDates;
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::InteractionProps;
#[cfg(any(test, feature = "testing"))]
use ou_workers::external_calendars::CalendarReadError;
use ou_workers::external_calendars::CalendarReadFailure;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Provider Traits (AI, Transcripts, Notifications)
// ============================================================================

/// Structured output of summarizing a video call transcript (`IncidentCallSummary`, #14087).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSummaryOutput {
    /// Structured `CallSummary` v1 JSON with verbatim transcript-line citations.
    pub summary: serde_json::Value,
    /// Short summary text (first finding or root cause).
    pub summary_text: String,
    /// Suggested root cause text ONLY when `rootCause.outcome == "Suggested"` with citations.
    pub suggested_root_cause: Option<String>,
}

/// What "Generate with AI" drafts, and of which kind of record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftKind {
    /// An incident's postmortem (`IncidentAPI.generatePostmortemFromAI`).
    IncidentPostmortem,
    /// An incident's public or internal note (`IncidentAPI.generateNoteFromAI`).
    IncidentNote(NoteAudience),
    /// An incident episode's postmortem (`IncidentEpisodeAPI.generatePostmortemFromAI`).
    EpisodePostmortem,
    /// An alert's internal note (`AlertAPI.generateNoteFromAI`): alerts have no public notes.
    AlertNote,
    /// A scheduled maintenance event's public or internal note
    /// (`ScheduledMaintenanceAPI.generateNoteFromAI`).
    ScheduledMaintenanceNote(NoteAudience),
}

impl DraftKind {
    /// Whether the draft is a postmortem, not a note.
    pub fn is_postmortem(self) -> bool {
        matches!(self, Self::IncidentPostmortem | Self::EpisodePostmortem)
    }

    /// The note's audience as the Dashboard names it ("public", "internal"); `None` for a
    /// postmortem.
    #[cfg(any(test, feature = "testing"))]
    pub fn note_type(self) -> Option<&'static str> {
        match self {
            Self::IncidentNote(audience) | Self::ScheduledMaintenanceNote(audience) => {
                Some(audience.as_str())
            }
            Self::AlertNote => Some(NoteAudience::Internal.as_str()),
            Self::IncidentPostmortem | Self::EpisodePostmortem => None,
        }
    }
}

/// A draft "Generate with AI" asks for: of which record, in which project, for whom. The
/// route has found the record and checked that the caller may have it drafted; the provider
/// reads what the draft is written from, the record's notes as `reader` may read them.
#[derive(Debug, Clone)]
pub struct DraftRequest {
    /// The record's project.
    pub project_id: String,
    /// What is drafted.
    pub kind: DraftKind,
    /// The record's ID.
    pub record_id: String,
    /// The record's title.
    pub record_title: String,
    /// The template to fill in, as the Dashboard sent it.
    pub template: Option<String>,
    /// Who the draft is for: the caller, or OneUptime for a draft nobody asked for.
    pub reader: InteractionProps,
    /// The LLM provider a postmortem rule picks; the project's own without one.
    pub llm_provider_id: Option<Uuid>,
}

/// Request passed to [`AiDraftProvider::start_code_task_for_caller`] when starting a
/// postmortem action item AI code task (`POST /api/incident-postmortem-action-item/start-code-task`,
/// `#16598`).
#[derive(Clone)]
pub struct StartCodeTaskRequest {
    /// Owning project UUID.
    pub project_id: String,
    /// Target `IncidentPostmortemActionItem` UUID.
    pub action_item_id: String,
    /// Requested output kind (`"PullRequest"` or `"Test"`).
    pub kind: String,
    /// Target `CodeRepository` UUID.
    pub repository_id: String,
    /// Optional caller instructions appended to the prompt.
    pub instructions: Option<String>,
    /// Signed-in user ID starting the task (recorded on `AIRun.userId` and `IncidentFeed.userId`).
    pub user_id: Option<String>,
    /// Whether SaaS billing enforcement (`BILLING_ENABLED`) is active on this server.
    pub is_billing_enabled: bool,
    /// Whether to enforce full `CodeTaskGate` readiness checks (connected repo, LLM provider/credits,
    /// daily usage limits, online Runner). True for HTTP API calls; false for legacy direct unit calls.
    pub enforce_gate: bool,
    /// Shared cache backend (used for Valkey-backed daily AI usage counters when available).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Authenticated caller permissions used when building Code task context snapshots and
    /// enforcing repository/record visibility (`None` falls back to root for legacy direct calls).
    pub caller_props: Option<InteractionProps>,
}

impl fmt::Debug for StartCodeTaskRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartCodeTaskRequest")
            .field("project_id", &self.project_id)
            .field("action_item_id", &self.action_item_id)
            .field("kind", &self.kind)
            .field("repository_id", &self.repository_id)
            .field("user_id", &self.user_id)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("enforce_gate", &self.enforce_gate)
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

/// Pluggable AI generation provider (postmortem drafts, notes, call summaries, code tasks).
#[async_trait]
pub trait AiDraftProvider: Send + Sync + fmt::Debug {
    /// Drafts a postmortem or a note (Markdown) of a record from what is recorded on it: the
    /// record, its state timeline, its notes and the rest Node's context builders read. What the
    /// model wrote loads no picture and hides no address, on a page or in the editor its reader
    /// goes on with it in (`FeedMarkdown::ai_written_for_editor`).
    async fn generate_draft(&self, request: &DraftRequest) -> Result<String, DomainError>;

    /// Summarizes a video call transcript into structured cited `CallSummary` v1 JSON,
    /// optionally suggesting a root cause only when supported by transcript citations; for
    /// `user_id`, when a person asked.
    async fn summarize_call_transcript(
        &self,
        project_id: &str,
        call_id: &str,
        transcript: &str,
        user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError>;

    /// Starts an AI code task (`PullRequest` or `Test`) for a postmortem action item.
    async fn start_code_task(
        &self,
        project_id: &str,
        action_item_id: &str,
        kind: &str,
        repository_id: &str,
        instructions: Option<&str>,
    ) -> Result<String, DomainError>;

    /// Starts an AI code task with full caller context, `CodeTaskGate` readiness enforcement,
    /// `CarriedRecords` privacy, and `IncidentFeed` recording (`#16598`).
    async fn start_code_task_for_caller(
        &self,
        request: &StartCodeTaskRequest,
    ) -> Result<String, DomainError> {
        self.start_code_task(
            &request.project_id,
            &request.action_item_id,
            &request.kind,
            &request.repository_id,
            request.instructions.as_deref(),
        )
        .await
    }
}

/// Deterministic reference AI draft provider, for tests: its drafts are fixed text, and a
/// code task it starts is no task.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default)]
pub struct ReferenceAiDraftProvider;

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl AiDraftProvider for ReferenceAiDraftProvider {
    async fn generate_draft(&self, request: &DraftRequest) -> Result<String, DomainError> {
        let title = &request.record_title;
        let template = template_of(request.template.as_deref());
        match request.kind.note_type() {
            None => {
                let tmpl = template.unwrap_or("Standard Postmortem");
                Ok(format!(
                    "# Postmortem: {title}\n\nTemplate: {tmpl}\n\n## Summary\nAutomated draft generated for {title}."
                ))
            }
            Some(note_type) => {
                let tmpl = template.unwrap_or("Default");
                Ok(format!("AI {note_type} note ({tmpl}) for {title}."))
            }
        }
    }

    async fn summarize_call_transcript(
        &self,
        _project_id: &str,
        call_id: &str,
        transcript: &str,
        _user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError> {
        crate::live_ai::reference_call_summary(call_id, transcript)
    }

    async fn start_code_task(
        &self,
        _project_id: &str,
        _action_item_id: &str,
        _kind: &str,
        _repository_id: &str,
        _instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        Ok(Uuid::new_v4().to_string())
    }
}

/// What OneUptime AI answers for a project with no LLM provider to ask (Node's
/// `AIService.executeWithLogging`): a 400.
#[cfg(any(test, feature = "testing"))]
pub const NO_LLM_PROVIDER_MESSAGE: &str = "No LLM provider configured for this project. Please configure an LLM provider in Project Settings > AI > LLM Providers.";

/// What an AI code task answers for a project with no LLM provider to ask (Node's
/// `CodeFixReadiness.getLlmProviderCheck`, refused through `CodeTaskGate`): a 400.
#[cfg(any(test, feature = "testing"))]
pub const CODE_TASK_NO_LLM_PROVIDER_MESSAGE: &str = "AI fix tasks need an LLM provider. Add one in Project Settings > AI > LLM Providers. Self-hosted instances can alternatively set the GLOBAL_LLM_PROVIDER_* environment variables to register a global provider for every project.";

/// The AI provider of a project that has no LLM provider, for tests: every draft, call summary
/// and code task is refused, in the words and with the status that OneUptime AI refuses them.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredAiDraftProvider;

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl AiDraftProvider for UnconfiguredAiDraftProvider {
    async fn generate_draft(&self, _request: &DraftRequest) -> Result<String, DomainError> {
        Err(DomainError::BadData(NO_LLM_PROVIDER_MESSAGE.to_string()))
    }

    async fn summarize_call_transcript(
        &self,
        _project_id: &str,
        _call_id: &str,
        _transcript: &str,
        _user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError> {
        Err(DomainError::BadData(NO_LLM_PROVIDER_MESSAGE.to_string()))
    }

    async fn start_code_task(
        &self,
        _project_id: &str,
        _action_item_id: &str,
        _kind: &str,
        _repository_id: &str,
        _instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        Err(DomainError::BadData(
            CODE_TASK_NO_LLM_PROVIDER_MESSAGE.to_string(),
        ))
    }
}

/// Outcome of reading a call transcript from an external provider (Zoom / Google Meet / Teams).
/// Result of asking a meeting provider for a call's transcript, for tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderTranscriptResult {
    /// Transcript retrieved from provider.
    Found {
        /// Transcript lines/text.
        text: String,
        /// Format (`"vtt"`, `"srt"`, `"txt"`).
        format: String,
    },
    /// Transcript unavailable from provider.
    Unavailable {
        /// Machine-readable reason.
        reason: String,
        /// User-facing explanation.
        message: String,
    },
}

/// Pluggable external video call transcript fetcher, for tests.
#[cfg(any(test, feature = "testing"))]
#[async_trait]
pub trait TranscriptProvider: Send + Sync + fmt::Debug {
    /// Attempts to fetch a transcript from the call's external provider.
    async fn fetch_from_provider(
        &self,
        project_id: &str,
        call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError>;
}

/// Reference in-memory transcript provider, for tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default)]
pub struct ReferenceTranscriptProvider {
    transcripts: RwLock<HashMap<String, ProviderTranscriptResult>>,
}

#[cfg(any(test, feature = "testing"))]
impl ReferenceTranscriptProvider {
    /// Registers a provider response for `call_id`.
    pub fn set_response(&self, call_id: impl Into<String>, response: ProviderTranscriptResult) {
        self.transcripts
            .write()
            .insert(call_id.into().to_lowercase(), response);
    }
}

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl TranscriptProvider for ReferenceTranscriptProvider {
    async fn fetch_from_provider(
        &self,
        _project_id: &str,
        call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        if let Some(res) = self.transcripts.read().get(&call.id.to_lowercase()) {
            return Ok(res.clone());
        }
        Ok(ProviderTranscriptResult::Unavailable {
            reason: "NotReady".to_string(),
            message: format!("No transcript is available from {} yet.", call.provider),
        })
    }
}

/// Why the transcript of a call is not read from its provider on a server that cannot ask
/// meeting providers yet (Node's `VideoCallTranscriptUnavailableReason.NotSupported`).
#[cfg(any(test, feature = "testing"))]
pub const TRANSCRIPT_NOT_ASKED_REASON: &str = "NotSupported";

/// What the person is told when a call's transcript is not read from its provider: that it
/// is not, and to add it themselves, as Node ends each of its `NotSupported` answers.
#[cfg(any(test, feature = "testing"))]
pub const TRANSCRIPT_NOT_ASKED_MESSAGE: &str =
    "OneUptime cannot ask the provider for this call's transcript. Add the transcript yourself.";

/// A transcript provider that asks no meeting provider, for tests: no transcript is read, and
/// the person is told to add it themselves.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredTranscriptProvider;

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl TranscriptProvider for UnconfiguredTranscriptProvider {
    async fn fetch_from_provider(
        &self,
        _project_id: &str,
        _call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        Ok(ProviderTranscriptResult::Unavailable {
            reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
            message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
        })
    }
}

/// Recorded outbound dispatch event for assertions and auditing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchedNotification {
    /// Kind (`"page"`, `"setupReminder"`, `"holidayRefresh"`).
    pub kind: String,
    /// Project UUID.
    pub project_id: String,
    /// Target user or resource UUID.
    pub target_id: String,
    /// Summary message.
    pub message: String,
}

/// Outcome of dispatching an on-call page to one responder (`#14414` Finding 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchPageOutcome {
    /// At least one notification went out immediately.
    Sent,
    /// No notification went out immediately because the person's first rule is delayed
    /// (`notifyAfterMinutes > 0`): the page is `Executing` and counts as reached so the level
    /// waits its escalation time instead of skipping to level 2.
    WaitingForDelayedRules,
    /// A read or a write failed before anything went out. The page stays open, and the job
    /// that runs every minute starts it again: until then the level is paging this person.
    StartsLater,
    /// Nothing goes out to this person, and trying again would not change that. The dispatcher
    /// wrote why in the log when it knows.
    NotSent,
}

impl DispatchPageOutcome {
    /// Whether the responder counts as reached at this escalation level
    /// (`OnCallEmptyLevel.isOnCallPageLineReached`).
    pub fn is_reached(self) -> bool {
        self != Self::NotSent
    }
}

/// Pluggable notification & external calendar refresh dispatcher.
#[async_trait]
pub trait NotificationDispatcher: Send + Sync + fmt::Debug {
    /// Dispatches an on-call page to `user_id` for an execution log.
    /// Returns `Ok(true)` if delivered, `Ok(false)` if delivery failed across channels.
    /// After an error the page stays open: it is started again.
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError>;

    /// Dispatches an on-call page and distinguishes immediate delivery (`Sent`), pending delayed
    /// notification rules (`WaitingForDelayedRules`), a start that failed and is made again
    /// (`StartsLater`), and a page that reaches nobody (`NotSent`).
    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let delivered = self
            .dispatch_page(project_id, execution_log_id, user_id, message)
            .await?;
        Ok(if delivered {
            DispatchPageOutcome::Sent
        } else {
            DispatchPageOutcome::NotSent
        })
    }

    /// Emails `person` what is missing from their notification setup in the project.
    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        person: &PersonReadiness,
    ) -> Result<(), DomainError>;

    /// Notifies `target_user_id` by email that an administrator (`actor_user_id`) changed
    /// their on-call notification rules (`UserNotificationRuleAdminService.recordAdminRuleChange`,
    /// `#16605`).
    async fn dispatch_admin_notification_rule_change(
        &self,
        _project_id: &str,
        _actor_user_id: &str,
        _target_user_id: &str,
        _action: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Reads a holiday calendar's link: the holidays it gives, or why it could not be read.
    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure>;
}

type HolidayResponseMap = HashMap<String, Result<Vec<HolidayDates>, CalendarReadFailure>>;

/// Reference dispatcher recording all dispatches and supporting simulated failures, for
/// tests: it sends nothing.
#[derive(Debug, Default)]
pub struct RecordingNotificationDispatcher {
    sent: RwLock<Vec<DispatchedNotification>>,
    undeliverable_users: RwLock<HashSet<String>>,
    delayed_users: RwLock<HashSet<String>>,
    error_users: RwLock<HashMap<String, String>>,
    failed_reminder_users: RwLock<HashSet<String>>,
    holiday_responses: RwLock<HolidayResponseMap>,
    pages: Option<Arc<dyn OnCallStore>>,
}

/// What the recording dispatcher says when it is handed a page that is not written yet: a
/// page goes to the dispatcher only once its row is there, for its rules to claim their runs
/// on (Node's order, `UserNotificationRuleService.startUserNotificationRulesExecution`).
pub const PAGE_NOT_WRITTEN_MESSAGE: &str =
    "The page was handed to the dispatcher before it was written.";

impl RecordingNotificationDispatcher {
    /// A recording dispatcher that also does with each page what a pager does: it finds the
    /// person's page in the run in `store` - written already, or the dispatch is an error -
    /// and writes the page's one notification on it, a push, sent or not as the page went.
    #[cfg(any(test, feature = "testing"))]
    pub fn paging_through(store: Arc<dyn OnCallStore>) -> Self {
        Self {
            pages: Some(store),
            ..Self::default()
        }
    }

    /// Returns all recorded outbound dispatches.
    #[cfg(any(test, feature = "testing"))]
    pub fn sent(&self) -> Vec<DispatchedNotification> {
        self.sent.read().clone()
    }

    /// Marks `user_id` as undeliverable on page dispatch.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_user_undeliverable(&self, user_id: impl Into<String>, undeliverable: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.undeliverable_users.write();
        if undeliverable {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Marks `user_id` as having only delayed notification rules (`WaitingForDelayedRules`).
    #[cfg(any(test, feature = "testing"))]
    pub fn set_user_delayed_only(&self, user_id: impl Into<String>, delayed: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.delayed_users.write();
        if delayed {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Marks `user_id` as returning a hard dispatch error (simulating DB/transport error).
    #[cfg(any(test, feature = "testing"))]
    pub fn set_user_dispatch_error(&self, user_id: impl Into<String>, error: Option<String>) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.error_users.write();
        match error {
            Some(msg) => {
                guard.insert(key, msg);
            }
            None => {
                guard.remove(&key);
            }
        }
    }

    /// Marks `user_id` as failing setup reminder mail delivery.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_reminder_failure(&self, user_id: impl Into<String>, fails: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.failed_reminder_users.write();
        if fails {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Configures a canned holiday refresh result for `calendar_id`.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_holiday_refresh(
        &self,
        calendar_id: impl Into<String>,
        res: Result<Vec<HolidayDates>, CalendarReadFailure>,
    ) {
        self.holiday_responses
            .write()
            .insert(calendar_id.into().to_lowercase(), res);
    }
}

#[async_trait]
impl NotificationDispatcher for RecordingNotificationDispatcher {
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError> {
        let outcome = self
            .dispatch_page_outcome(project_id, execution_log_id, user_id, message)
            .await?;
        Ok(outcome == DispatchPageOutcome::Sent)
    }

    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let lower = user_id.to_lowercase();
        if let Some(err_msg) = self.error_users.read().get(&lower).cloned() {
            return Err(DomainError::ServiceUnavailable(err_msg));
        }
        if self.delayed_users.read().contains(&lower) {
            if let Some(store) = &self.pages {
                if let Some(mut page) = store
                    .list_pages_of_run(execution_log_id)
                    .await?
                    .into_iter()
                    .find(|p| {
                        p.user_id.eq_ignore_ascii_case(user_id)
                            && p.status
                                == crate::escalation::UserNotificationExecutionStatus::Scheduled
                    })
                {
                    page.status = crate::escalation::UserNotificationExecutionStatus::Executing;
                    page.status_message =
                        Some("Waiting for scheduled notification rules.".to_string());
                    store.upsert_user_on_call_log(page).await?;
                }
            }
            return Ok(DispatchPageOutcome::WaitingForDelayedRules);
        }
        let delivered = !self.undeliverable_users.read().contains(&lower);
        if let Some(store) = &self.pages {
            // The page this dispatch is for: the person's page in the run that has no
            // notification yet, a scheduled one first.
            let messages = store.list_notifications_of_run(execution_log_id).await?;
            let page = store
                .list_pages_of_run(execution_log_id)
                .await?
                .into_iter()
                .filter(|page| {
                    page.user_id.eq_ignore_ascii_case(user_id)
                        && !messages
                            .iter()
                            .any(|m| m.user_on_call_log_id.eq_ignore_ascii_case(&page.id))
                })
                .min_by_key(|page| {
                    page.status != crate::escalation::UserNotificationExecutionStatus::Scheduled
                })
                .ok_or_else(|| DomainError::Failed(PAGE_NOT_WRITTEN_MESSAGE.to_string()))?;
            store
                .upsert_user_on_call_log_timeline(crate::escalation::UserOnCallLogTimelineRecord {
                    id: Uuid::now_v7().to_string(),
                    project_id: page.project_id,
                    user_id: page.user_id,
                    execution_log_id: page.execution_log_id,
                    user_on_call_log_id: page.id,
                    channel: "Push".to_string(),
                    status: if delivered { "Sent" } else { "Error" }.to_string(),
                    status_message: message.to_string(),
                    is_observer: false,
                    acknowledged_at: None,
                    created_at: page.created_at,
                })
                .await?;
        }
        if !delivered {
            return Ok(DispatchPageOutcome::NotSent);
        }
        self.sent.write().push(DispatchedNotification {
            kind: "page".to_string(),
            project_id: project_id.to_lowercase(),
            target_id: lower,
            message: format!("[{execution_log_id}] {message}"),
        });
        Ok(DispatchPageOutcome::Sent)
    }

    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        person: &PersonReadiness,
    ) -> Result<(), DomainError> {
        let lower = person.user_id.to_lowercase();
        if self.failed_reminder_users.read().contains(&lower) {
            return Err(DomainError::ServiceUnavailable(
                "SMTP delivery failed".to_string(),
            ));
        }
        self.sent.write().push(DispatchedNotification {
            kind: "setupReminder".to_string(),
            project_id: project_id.to_lowercase(),
            target_id: lower,
            message: person.reasons.join("; "),
        });
        Ok(())
    }

    async fn dispatch_admin_notification_rule_change(
        &self,
        project_id: &str,
        actor_user_id: &str,
        target_user_id: &str,
        action: &str,
    ) -> Result<(), DomainError> {
        self.sent.write().push(DispatchedNotification {
            kind: "adminRuleChange".to_string(),
            project_id: project_id.to_lowercase(),
            target_id: target_user_id.to_lowercase(),
            message: format!("actor={actor_user_id} action={action}"),
        });
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        let key = calendar.id.to_lowercase();
        self.sent.write().push(DispatchedNotification {
            kind: "holidayRefresh".to_string(),
            project_id: calendar.project_id.to_lowercase(),
            target_id: key.clone(),
            message: format!("Refreshing calendar {}", calendar.name),
        });
        let canned = self.holiday_responses.read().get(&key).cloned();
        canned.unwrap_or_else(|| Ok(calendar.holidays.clone()))
    }
}

/// What a setup reminder that could not be sent answers (Node's
/// `OnCallSetupReminderService`, `SetupReminderOutcome.Failed`).
pub const SETUP_REMINDER_NOT_SENT_MESSAGE: &str = "We could not send this reminder. Nothing was delivered - try again, and check the notification settings for this install if it keeps failing.";

/// A dispatcher that delivers nothing and keeps nothing, for tests: each page is not delivered,
/// so the page and the run's line for it end as errors and its level moves on at once; a setup
/// reminder is not sent; and a holiday calendar's link is not read.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct UndeliveredNotificationDispatcher;

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl NotificationDispatcher for UndeliveredNotificationDispatcher {
    async fn dispatch_page(
        &self,
        _project_id: &str,
        _execution_log_id: &str,
        _user_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn dispatch_setup_reminder(
        &self,
        _project_id: &str,
        _person: &PersonReadiness,
    ) -> Result<(), DomainError> {
        Err(DomainError::ServiceUnavailable(
            SETUP_REMINDER_NOT_SENT_MESSAGE.to_string(),
        ))
    }

    async fn refresh_holiday_calendar(
        &self,
        _calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        Err(CalendarReadError::Unreachable.into())
    }
}
