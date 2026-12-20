//! Wave 4 Escalation Chain Execution Engine (`OnCallDutyPolicyExecutionLogService` &
//! `OnCallEscalationAdvance`).
//!
//! Enforces:
//! - Run state machine: `Waiting -> Scheduled -> Started -> Executing ->
//!   ExecutionCompleted | ExecutionCompletedNoOneNotified | Error`.
//! - Atomic CAS `claim_escalation_advance` (+ rollback on pre-page failure) so concurrent
//!   worker ticks, pass-ons, and undelivered callbacks move the run at most once.
//! - Immediate skip on empty level (nobody on call / all away / passed on) AND immediate
//!   advance when all notifications at a level fail delivery within the current pass.
//! - Off-hours hold (`Waiting`) until earliest targeted schedule's next active hour when
//!   no one is reachable during off hours.
//! - Dynamic next-level resolution from current policy rules after the run's current place
//!   (surviving mid-run level edits/deletes), explicit target level pass-on marking skipped
//!   levels on the timeline, and policy repeat passes (`repeat_policy_if_no_one_acknowledges`).
//! - Merged pages (`UserNotificationExecutionStatus::AlreadyPaged`): concurrent pages to the
//!   same user for the same record suppress duplicate notifications, and promote to active
//!   paging if the primary page ends unacknowledged.
//! - Observer `seen` records acknowledgement-free viewing (NEVER acknowledges the record).

use crate::paging_feed::run_text::run_record_handled_message;
use crate::schedule_math::{
    working_hours_next_start, LayerInput, ScheduleResolution, UserOverrideRecord,
};
use crate::state::{
    DomainClock, DomainError, EscalationRuleRecord, NotificationDispatcher, OnCallPolicyRecord,
    OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage, OnCallScheduleRecord, OnCallStore,
};
use chrono::{DateTime, Duration, Utc};
use ou_delivery_ledger::timing::{self, PageStartMoment, ScheduledSendMoment};
use ou_notifications::rules::{
    get_on_call_page_merged_line, OnCallPageCoverKind, OnCallPageCoverName,
};
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

pub mod direct_page;

pub use direct_page::{
    DirectPageAbout, DirectPageNotPaged, DirectPageNotPagedReason, DirectPageOutcome,
    DirectPagePaged, DirectPageRequest, DirectPageRun, DirectPageTargets, DirectPageWorkflow,
};

/// Triggered record kind for an escalation execution run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriggeredRecordKind {
    /// Incident record.
    Incident,
    /// Alert record.
    Alert,
    /// Incident Episode record.
    IncidentEpisode,
    /// Alert Episode record.
    AlertEpisode,
    /// Manual test page or fire drill.
    TestPage,
}

impl TriggeredRecordKind {
    /// Parses the record type a page route names, exactly as `OnCallPageRecordType` spells it
    /// (`isOnCallPageRecordType`): a test page is no record a page route names.
    pub fn from_route_slug(raw: &str) -> Result<Self, DomainError> {
        match raw {
            "incident" => Ok(Self::Incident),
            "alert" => Ok(Self::Alert),
            "incident-episode" => Ok(Self::IncidentEpisode),
            "alert-episode" => Ok(Self::AlertEpisode),
            _ => Err(DomainError::BadData(
                "Unknown record type. Use one of: incident, alert, incident-episode, alert-episode."
                    .to_string(),
            )),
        }
    }

    /// Canonical kebab-case route slug.
    pub fn as_slug(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident-episode",
            Self::AlertEpisode => "alert-episode",
            Self::TestPage => "test-page",
        }
    }
}

/// Execution run lifecycle state (`OnCallDutyPolicyStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallDutyPolicyStatus {
    /// Held waiting for policy working hours or off-hours schedule activation.
    Waiting,
    /// Queued for execution.
    Scheduled,
    /// Claimed and starting.
    Started,
    /// Actively executing escalation rules.
    Executing,
    /// Completed (acknowledged or exhausted after notifying >= 1 user).
    #[serde(rename = "Execution Completed")]
    ExecutionCompleted,
    /// Completed with nobody reachable across a full pass.
    #[serde(rename = "Execution Completed - No One Notified")]
    ExecutionCompletedNoOneNotified,
    /// Failed with an execution error.
    Error,
}

impl OnCallDutyPolicyStatus {
    /// Returns `true` when this run is in a terminal state.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::ExecutionCompleted | Self::ExecutionCompletedNoOneNotified | Self::Error
        )
    }

    /// Whether a run in this state is still paging (`PAGING_RUN_STATUSES`,
    /// `OnCallPagePassOn.ts`): not one that waits for its hours, nor one that ended.
    pub fn is_paging(self) -> bool {
        matches!(self, Self::Scheduled | Self::Started | Self::Executing)
    }
}

/// Execution state of one person's page, a `UserOnCallLog` row, stored and sent in Node's
/// words (`UserNotificationExecutionStatus.ts`). An acknowledged page is `Completed` with its
/// `acknowledged_at` set, as Node keeps it; a page none of whose notifications could be
/// delivered is `Error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserNotificationExecutionStatus {
    /// Page queued.
    Scheduled,
    /// Page starting.
    Started,
    /// Actively paging the person across their notification rules.
    Executing,
    /// Every notification went out (or the page was acknowledged: `acknowledged_at`).
    Completed,
    /// The page could not be delivered.
    Error,
    /// The person passed the page on to another escalation level.
    #[serde(rename = "Passed On")]
    PassedOn,
    /// Suppressed because the same person already has an open page for this record.
    #[serde(rename = "Already Paged")]
    AlreadyPaged,
}

impl UserNotificationExecutionStatus {
    /// Whether a page in this state is still going out to its person
    /// (`SENDING_PAGE_STATUSES`, `OnCallPagePassOn.ts`).
    pub fn is_sending(self) -> bool {
        matches!(
            self,
            Self::Scheduled | Self::Started | Self::Executing | Self::AlreadyPaged
        )
    }
}

/// The status message of a page its person passed on, and of the run's line saying so
/// (`ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE`, `Types/OnCallDutyPolicy/OnCallPagePassOn.ts`).
pub const PASSED_ON_STATUS_MESSAGE: &str = "Escalated: could not take this page.";

/// The line of a level that names nobody, passed at once
/// (`ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE`, `OnCallEmptyLevel.ts`).
pub const LEVEL_HAS_NO_RESPONDERS_MESSAGE: &str =
    "This level has no responders, so the policy moved on at once.";

/// The line of a level that names somebody but could page nobody, passed at once
/// (`ON_CALL_LEVEL_PAGED_NOBODY_TIMELINE_MESSAGE`).
pub const LEVEL_PAGED_NOBODY_MESSAGE: &str =
    "Nobody at this level could be paged, so the policy moved on at once.";

/// The level's own line, once every page it sent was reported undelivered
/// (`ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE`, `OnCallUndeliveredLevel.ts`).
pub const LEVEL_NOT_DELIVERED_MESSAGE: &str =
    "No page at this level was delivered, so the policy moved on at once.";

/// What a run's status message starts with while it pages a level: from just before its first
/// person is paged until the last one is. Read by [`crate::policy_runs::undelivered_level`]:
/// a page refused as it was sent is not the level's last.
pub const PAGING_LEVEL_MESSAGE_START: &str = "Paging level ";

/// A run's status message while it waits out a level none of whose pages was delivered, no
/// level after it having anybody to page.
const NOBODY_LATER_PAGED_MESSAGE: &str =
    "Nobody at a later level could be paged. Waiting before it goes on.";

/// A level none of whose pages was delivered, as its run moves on from it at once
/// (`OnCallNotDeliveredLevel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotDeliveredLevel {
    /// The level.
    pub rule_id: String,
    /// When its own wait would have run out.
    pub wait_ends_at: DateTime<Utc>,
}

/// How a run that reached nobody at all ends (`ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE`,
/// `OnCallDutyPolicyRunEnding.ts`).
pub const RUN_NOBODY_NOTIFIED_MESSAGE: &str = "Execution completed, but no one was notified: no escalation rule of this policy had anybody to page. This policy's owners should add responders to its escalation rules, or check who is on call in its schedules.";

/// How a run ends that went through everything it had to page with nobody acknowledging: a
/// policy's run past its last rule, and a direct page whose pages are over
/// (`ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE`, `OnCallDutyPolicyRunEnding.ts`).
pub const RUN_WENT_THROUGH_EVERY_RULE_MESSAGE: &str = "Execution completed.";

/// The line of a level passed over for a later one picked to page
/// (`ON_CALL_LEVEL_SKIPPED_BY_ESCALATION_TIMELINE_MESSAGE`).
pub const LEVEL_SKIPPED_BY_ESCALATION_MESSAGE: &str =
    "Skipped: the page was escalated past this level.";

/// The run's line for somebody it is paging now, written before their page goes out
/// (`SENDING_NOTIFICATION_TO_USER_TIMELINE_MESSAGE`, `OnCallPageLine.ts`).
pub const SENDING_NOTIFICATION_TO_USER_MESSAGE: &str = "Sending notification to user.";

/// The run's line once notifications have been sent/scheduled for a paged responder
/// (`ON_CALL_PAGE_SENT_STATUS_MESSAGE`, `OnCallPageChannel.ts`).
pub const ON_CALL_PAGE_SENT_STATUS_MESSAGE: &str = "Alert Sent";

/// The status message of a page as it is written, before its rules run
/// (`UserNotificationRuleService.startUserNotificationRulesExecution`).
pub const PAGE_SCHEDULED_MESSAGE: &str = "Scheduled";

/// The words of a page's status, as Node writes it in `status` (and in `statusMessage`
/// where the page has none of its own).
pub fn page_status_text(status: UserNotificationExecutionStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|text| text.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The policy a merged page's line names when its name is not known
/// (`ON_CALL_PAGE_MERGE_UNNAMED_POLICY`, `OnCallPageMerge.ts`).
pub const MERGED_PAGE_UNNAMED_POLICY: &str = "another on-call policy";

/// The line of a page merged into the person's open page from another policy's run, on the
/// run's timeline: "Already paged about this by Payments, so not paged again."
/// (`getOnCallPageMergedMessage`, `OnCallPageMerge.ts`).
pub fn merged_page_message(policy_name: Option<&str>) -> String {
    let name = policy_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(MERGED_PAGE_UNNAMED_POLICY);
    format!("Already paged about this by {name}, so not paged again.")
}

/// One `OnCallDutyPolicyExecutionLog` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLogRecord {
    /// Execution log UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Policy UUID.
    pub on_call_duty_policy_id: String,
    /// Triggered record kind.
    pub record_kind: TriggeredRecordKind,
    /// Triggered record UUID.
    pub record_id: String,
    /// Human-readable reason / title.
    pub trigger_title: String,
    /// Current run status.
    pub status: OnCallDutyPolicyStatus,
    /// Human-readable status message.
    pub status_message: String,
    /// Order of the last executed escalation rule (0 before first rule).
    pub last_executed_escalation_rule_order: i32,
    /// ID of the last executed escalation rule.
    pub last_executed_escalation_rule_id: Option<String>,
    /// Timestamp of the last executed escalation rule (CAS token for `claim_escalation_advance`).
    pub last_escalation_rule_executed_at: Option<DateTime<Utc>>,
    /// The wait of the level the run is on, copied onto the run as the level started
    /// (`executeNextEscalationRuleInMinutes`): editing the rule later changes the next wait,
    /// not this one.
    #[serde(default)]
    pub execute_next_escalation_rule_in_minutes: i64,
    /// Number of full repeat passes already executed (0 = initial pass).
    pub executed_policy_repeats: u32,
    /// Number of distinct notifications sent in this run.
    pub user_notification_event_count: u32,
    /// Optional timestamp until which the run is held in `Waiting` (off-hours).
    pub wait_until: Option<DateTime<Utc>>,
    /// User who acknowledged this run (if any).
    pub acknowledged_by_user_id: Option<String>,
    /// Timestamp of acknowledgement.
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Users who have explicitly passed on during this run.
    #[serde(default)]
    pub passed_on_user_ids: Vec<String>,
    /// Whether this execution is a test page / fire drill.
    #[serde(default)]
    pub is_test_page: bool,
    /// Who started the run by hand - who sent a test page, or started a fire drill
    /// (`createdByUserId`, which `OnCallTestPageService.assertMayReadResult` reads). None for a
    /// run a record started.
    #[serde(default)]
    pub started_by_user_id: Option<String>,
    /// Whether a test page / fire drill walks every escalation level (`testPageWalksEscalation`, `#13876`).
    #[serde(default)]
    pub walks_escalation: bool,
    /// Whether this run pages responders strictly as observers (`isObserverPage`, `#13876`).
    #[serde(default)]
    pub is_observer_page: bool,
    /// The workflow whose step started the run (`triggeredByWorkflowId`): none for a run a
    /// record, a person or OneUptime itself started.
    #[serde(default)]
    pub triggered_by_workflow_id: Option<String>,
    /// That workflow's name as the run started (`triggeredByWorkflowName`): what the run's
    /// feed entries, its chat message and a page merged into its own say paged.
    #[serde(default)]
    pub triggered_by_workflow_name: Option<String>,
}

/// One `OnCallDutyPolicyExecutionLogTimeline` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLogTimelineRecord {
    /// Row UUID.
    pub id: String,
    /// Parent execution log UUID.
    pub execution_log_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Policy UUID.
    pub on_call_duty_policy_id: String,
    /// Escalation rule UUID (if associated with a rule).
    pub escalation_rule_id: Option<String>,
    /// Escalation rule order.
    pub escalation_rule_order: Option<i32>,
    /// Optional alerted user UUID.
    pub alerted_user_id: Option<String>,
    /// The team the person was paged as a member of, or the team the line says has nobody
    /// (`userBelongsToTeamId`).
    #[serde(default)]
    pub team_id: Option<String>,
    /// The schedule the person is on call in when that is why they were paged, or the
    /// schedule the line says has nobody on call (`onCallDutyScheduleId`).
    #[serde(default)]
    pub schedule_id: Option<String>,
    /// Whom the person covers, when a user override sent the page to them
    /// (`overridedByUserId`).
    #[serde(default)]
    pub overrided_by_user_id: Option<String>,
    /// Timeline event status, in Node's words (`OnCalDutyExecutionLogTimelineStatus.ts`):
    /// `"Skipped"`, `"Started"`, `"Executing"`, `"Successfully Acknowledged"`,
    /// `"Notification Sent"`, `"Error"`, `"Passed On"`, `"Already Paged"`.
    pub status: String,
    /// Human-readable detail message.
    pub status_message: String,
    /// Whether this level was explicitly skipped (e.g. jump-to-level pass-on or empty level).
    pub is_skipped: bool,
    /// Timestamp.
    pub created_at: DateTime<Utc>,
}

/// One `UserOnCallLog` row representing paging one user for an execution log.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserOnCallLogRecord {
    /// Row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Paged user UUID.
    pub user_id: String,
    /// Parent execution log UUID.
    pub execution_log_id: String,
    /// Escalation rule UUID.
    pub escalation_rule_id: Option<String>,
    /// Triggered record kind.
    pub record_kind: TriggeredRecordKind,
    /// Triggered record UUID.
    pub record_id: String,
    /// Current user page status.
    pub status: UserNotificationExecutionStatus,
    /// If `AlreadyPaged`, points to the active primary `UserOnCallLog` UUID.
    pub merged_into_user_on_call_log_id: Option<String>,
    /// What the page says of its status (`statusMessage`), in Node's words where it has its
    /// own: "Scheduled" as it is written, the policy already paging the person for a merged
    /// page, why it was passed on. `None` as it is written says the status itself; it is
    /// read back as what was written.
    #[serde(default)]
    pub status_message: Option<String>,
    /// Whether this page was explicitly marked seen by an observer (does NOT ack record).
    #[serde(default)]
    pub seen_at: Option<DateTime<Utc>>,
    /// When the person acknowledged this page (`UserOnCallLog.acknowledgedAt`).
    #[serde(default)]
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last update timestamp.
    pub updated_at: DateTime<Utc>,
}

/// One `UserOnCallLogTimeline` row (single channel attempt, e.g., SMS/Call/Push/Email).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserOnCallLogTimelineRecord {
    /// Row UUID (`itemId` in DTMF/ack/pass-on URLs).
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Paged user UUID.
    pub user_id: String,
    /// Parent execution log UUID.
    pub execution_log_id: String,
    /// Parent `UserOnCallLog` UUID.
    pub user_on_call_log_id: String,
    /// Notification channel (`"Call"`, `"SMS"`, `"Push"`, `"Email"`, `"Slack"`, etc.).
    pub channel: String,
    /// Delivery status, in Node's words (`UserNotificationStatus.ts`): `"Sending"`, `"Sent"`,
    /// `"Acknowledged"`, `"Error"`, `"Skipped"`, `"Passed On"`, `"Not Answered"`.
    pub status: String,
    /// Optional status message.
    pub status_message: String,
    /// Whether this item belongs to an observer-only page (seen never acknowledges record).
    #[serde(default)]
    pub is_observer: bool,
    /// Timestamp of acknowledgement (if any).
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Request to start executing an on-call duty policy.
#[derive(Debug, Clone)]
pub struct StartExecutionRequest {
    /// Project UUID.
    pub project_id: String,
    /// Policy UUID.
    pub on_call_duty_policy_id: String,
    /// Triggered record kind.
    pub record_kind: TriggeredRecordKind,
    /// Triggered record UUID.
    pub record_id: String,
    /// Trigger title / summary.
    pub trigger_title: String,
    /// Whether this is a test page / fire drill.
    pub is_test_page: bool,
}

/// Outcome of a single escalation advance attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceOutcome {
    /// Execution log UUID.
    pub execution_log_id: String,
    /// Whether the caller won the atomic CAS advance claim.
    pub claimed: bool,
    /// Resulting execution status.
    pub status: OnCallDutyPolicyStatus,
    /// Executed escalation rule ID (if a level executed).
    pub executed_rule_id: Option<String>,
    /// Newly paged user IDs (excluding `AlreadyPaged` merged duplicates).
    pub paged_user_ids: Vec<String>,
    /// User IDs whose page was merged as `AlreadyPaged`.
    pub merged_user_ids: Vec<String>,
    /// Level IDs skipped during this advance.
    pub skipped_rule_ids: Vec<String>,
    /// Optional off-hours hold timestamp.
    pub wait_until: Option<DateTime<Utc>>,
}

/// Why a page could not be passed on (`OnCallPassOnRefusal`,
/// `Types/OnCallDutyPolicy/OnCallPagePassOn.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassOnRefusal {
    /// Somebody took it: the run, or a page of the person's in it, was acknowledged.
    RecordAcknowledged,
    /// The person passed this page on already.
    AlreadyPassedOn,
    /// The page is over: its run stopped paging and none of the person's notifications is
    /// still going out - or it is a test page, which is acknowledged, never escalated.
    PageOver,
    /// The person is not being paged about it.
    NotPaged,
    /// The level picked to page is not one passing on may page any more.
    LevelNotAvailable,
}

impl PassOnRefusal {
    /// The refusal as the person reads it (`getOnCallPassOnRefusalSentence`).
    pub fn sentence(self) -> &'static str {
        match self {
            Self::RecordAcknowledged => {
                "It is already acknowledged, so there is nothing to escalate."
            }
            Self::AlreadyPassedOn => {
                "You escalated it already, so you will not be paged again for it."
            }
            Self::PageOver => "This page is over: the on-call policy has stopped paging.",
            Self::NotPaged => "You are not being paged about this right now.",
            Self::LevelNotAvailable => "The policy's levels have changed, so nothing was escalated. Escalate again to pick a level.",
        }
    }
}

/// What passing a page on comes to, or would (`OnCallPassOnOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassOnOutcomeKind {
    /// The next level - or the one picked - is paged now.
    NextRulePaged,
    /// There is no level after the person's: the policy starts again from its first.
    PolicyStartedAgain,
    /// Nobody is left to page: the run ends, or had ended.
    PagingStopped,
    /// Somebody else on the person's level is still paged: the run waits for them.
    OthersStillPaged,
    /// The run moved past the person's level already, and goes on as it is.
    AlreadyEscalated,
}

/// A level passing on may page (`OnCallPassOnLevelChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOnLevelChoice {
    /// The level's escalation rule.
    pub escalation_rule_id: String,
    /// Its place.
    pub order: i32,
    /// Its name.
    pub name: String,
}

/// Escalation rule identity carried on [`PassOnResult`] (`OnCallPassOnRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOnRuleInfo {
    /// Escalation rule order (1-based).
    pub order: i32,
    /// Escalation rule name (may be empty).
    #[serde(default)]
    pub name: String,
}

/// What passing on came to, or would (`OnCallPassOnResult`, including target level, paged
/// responder names, still-paged names, and next escalation time, `#13929`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOnResult {
    /// What it came to.
    pub outcome: PassOnOutcomeKind,
    /// True when this says what passing on WOULD do: nothing was changed.
    pub is_preview: bool,
    /// A preview that pages a level now: every level after the person's, the next first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub level_choices: Vec<PassOnLevelChoice>,
    /// Target or active escalation level (`NextRulePaged`, `PolicyStartedAgain`, `AlreadyEscalated`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<PassOnRuleInfo>,
    /// Total escalation levels in the policy (for `"Level {order} of {count}"`).
    #[serde(default)]
    pub rule_count: usize,
    /// Display names of people paged on the target level (`NextRulePaged`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paged_names: Vec<String>,
    /// Display names of people still being paged on this level (`OthersStillPaged`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub still_paged_names: Vec<String>,
    /// Next escalation rule after the current level (for `OthersStillPaged`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_rule: Option<PassOnRuleInfo>,
    /// When the policy escalates next if nobody acknowledges (for `OthersStillPaged`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step_at: Option<DateTime<Utc>>,
    /// Whether this run is a direct page (no policy levels).
    #[serde(default)]
    pub is_direct_page: bool,
    /// Name of the on-call policy (`""` for a direct page, `OnCallPassOnResult.policyName`).
    #[serde(default)]
    pub policy_name: String,
}

impl Default for PassOnResult {
    fn default() -> Self {
        Self {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_preview: false,
            level_choices: Vec::new(),
            rule: None,
            rule_count: 0,
            paged_names: Vec::new(),
            still_paged_names: Vec::new(),
            next_rule: None,
            next_step_at: None,
            is_direct_page: false,
            policy_name: String::new(),
        }
    }
}

/// Builds a human-readable English sentence describing [`PassOnResult`] (`getOnCallPassOnSentence`,
/// `OnCallPagePassOn.ts`).
pub fn pass_on_result_sentence(result: &PassOnResult) -> String {
    let level_label = |rule: Option<&PassOnRuleInfo>| -> String {
        match rule {
            Some(r) if r.order > 0 => {
                let count = result.rule_count.max(usize::try_from(r.order).unwrap_or(1));
                let place = format!("Level {} of {count}", r.order);
                let name = r.name.trim();
                let default_name = format!("Level {}", r.order);
                if name.is_empty() || name.eq_ignore_ascii_case(&default_name) {
                    place
                } else {
                    format!("{name} ({place})")
                }
            }
            _ => "the next level".to_string(),
        }
    };
    let join_names = |names: &[String]| -> String {
        match names {
            [] => String::new(),
            [one] => one.clone(),
            [init @ .., last] => format!("{} and {last}", init.join(", ")),
        }
    };
    match (result.outcome, result.is_preview) {
        (PassOnOutcomeKind::NextRulePaged, true) => format!(
            "This will immediately page {}, without waiting.",
            level_label(result.rule.as_ref())
        ),
        (PassOnOutcomeKind::NextRulePaged, false) => {
            let label = level_label(result.rule.as_ref());
            if result.paged_names.is_empty() {
                format!("Escalated. Paging {label} now.")
            } else {
                format!(
                    "Escalated. Paging {} ({label}) now.",
                    join_names(&result.paged_names)
                )
            }
        }
        (PassOnOutcomeKind::PolicyStartedAgain, true) => {
            "This will start the policy again from its first level immediately.".to_string()
        }
        (PassOnOutcomeKind::PolicyStartedAgain, false) => {
            "Escalated. Starting the policy again from its first level now.".to_string()
        }
        (PassOnOutcomeKind::OthersStillPaged, true) => {
            if result.still_paged_names.is_empty() {
                "Others on this level are still being paged, so the policy will wait for them."
                    .to_string()
            } else {
                format!(
                    "{} will keep being paged on this level.",
                    join_names(&result.still_paged_names)
                )
            }
        }
        (PassOnOutcomeKind::OthersStillPaged, false) => {
            if result.still_paged_names.is_empty() {
                "Escalated. Others on this level are still being paged.".to_string()
            } else {
                format!(
                    "Escalated. {} will keep being paged on this level.",
                    join_names(&result.still_paged_names)
                )
            }
        }
        (PassOnOutcomeKind::AlreadyEscalated, true) => {
            "This page has already escalated to a later level.".to_string()
        }
        (PassOnOutcomeKind::AlreadyEscalated, false) => {
            "You will not be paged again for this. The policy has already moved on.".to_string()
        }
        (PassOnOutcomeKind::PagingStopped, true) => {
            "Nobody else is left to page on this policy.".to_string()
        }
        (PassOnOutcomeKind::PagingStopped, false) => {
            "Escalated. Nobody else is left to page on this policy.".to_string()
        }
    }
}

/// What passing one page on answers (`OnCallPassOnAnswer`): done, with what came of it, or
/// refused, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOnOutcome {
    /// The run of the page, when there is one to name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_log_id: Option<String>,
    /// Whether the page was passed on.
    pub passed_on: bool,
    /// What came of it, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<PassOnResult>,
    /// Why it was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<PassOnRefusal>,
    /// The refusal as the person reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentence: Option<String>,
    /// How the run moved, when passing on moved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance: Option<AdvanceOutcome>,
}

impl PassOnOutcome {
    /// A page that was not passed on, and why.
    pub fn refused(execution_log_id: Option<&str>, refusal: PassOnRefusal) -> Self {
        Self {
            execution_log_id: execution_log_id.map(str::to_string),
            passed_on: false,
            result: None,
            refusal: Some(refusal),
            sentence: Some(refusal.sentence().to_string()),
            advance: None,
        }
    }
}

/// Result of an observer `seen` operation (explicitly never acknowledges the underlying record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenOutcome {
    /// Number of open observer pages marked as seen (`OnCallObserverPageSeenAnswer.seen`).
    pub seen: usize,
    /// Record kind.
    pub record_kind: TriggeredRecordKind,
    /// Record UUID.
    pub record_id: String,
    /// User UUID who marked the page seen.
    pub user_id: String,
    /// Timestamp marked seen.
    pub seen_at: DateTime<Utc>,
    /// Always `false`: observer `seen` NEVER acknowledges the underlying record.
    pub acknowledged_record: bool,
}

/// One person a run pages, and what sent the page to them (`startUserNotificationRuleExecution`).
#[derive(Debug)]
pub(crate) struct PersonToPage<'a> {
    /// Who is paged.
    pub(crate) user_id: String,
    /// The level paging them; none for a direct page.
    pub(crate) rule: Option<&'a EscalationRuleRecord>,
    /// The team they are paged as a member of.
    pub(crate) team_id: Option<String>,
    /// The schedule they are on call in, when that is why they are paged.
    pub(crate) schedule_id: Option<String>,
    /// Whom they cover, when a user override sent the page to them.
    pub(crate) covering_for_user_id: Option<String>,
}

/// What paging one person came to ([`EscalationEngine::page_person`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PersonPaged {
    /// Their page went out, or waits for their delayed rules.
    Reached,
    /// Merged into their open page from another run, which pages them already.
    Merged {
        /// That run.
        cover_execution_log_id: String,
    },
    /// Nothing could go out: their line and page say so.
    NotSent,
}

/// Core Wave 4 Escalation Chain Execution Engine.
#[derive(Debug)]
pub struct EscalationEngine {
    oncall_store: Arc<dyn OnCallStore>,
    dispatcher: Arc<dyn NotificationDispatcher>,
    clock: Arc<dyn DomainClock>,
}

/// How working-hours holds are decided when starting or scheduling an execution.
#[derive(Debug, Clone, Copy)]
enum RuleHoldMode {
    /// Inspect all enabled project on-call rules targeting the policy (default).
    InspectPolicyRules,
    /// Use an explicit hold already computed from the specific rules that matched the record.
    Explicit(Option<DateTime<Utc>>),
}

/// The layers of `schedule` as the resolution reads them: each layer's people in their turn
/// order, its holidays (only from a calendar of the schedule's own project: another
/// project's holidays are not this schedule's to keep, nor to show), and the schedule's
/// time zone where the layer names none.
pub async fn schedule_layer_inputs(
    store: &dyn OnCallStore,
    schedule: &OnCallScheduleRecord,
) -> Result<Vec<LayerInput>, DomainError> {
    let mut out = Vec::with_capacity(schedule.layers.len());
    for layer in &schedule.layers {
        let mut users = layer.layer_users.clone();
        users.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        let user_ids: Vec<String> = users.into_iter().map(|u| u.user_id).collect();
        let holidays = if let Some(cal_id) = layer.holiday_calendar_id.as_deref() {
            store
                .get_holiday_calendar(cal_id)
                .await?
                .filter(|c| c.project_id.eq_ignore_ascii_case(&schedule.project_id))
                .map(|c| c.holidays)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut config = layer.config.clone();
        if config.timezone.is_none() {
            config.timezone = schedule.timezone.clone();
        }
        out.push(LayerInput {
            layer_id: layer.id.clone(),
            priority: layer.order,
            users: user_ids,
            config,
            holidays,
        });
    }
    Ok(out)
}

impl EscalationEngine {
    /// Creates a new escalation engine wired to `oncall_store`, `dispatcher`, and `clock`.
    pub fn new(
        oncall_store: Arc<dyn OnCallStore>,
        dispatcher: Arc<dyn NotificationDispatcher>,
        clock: Arc<dyn DomainClock>,
    ) -> Self {
        Self {
            oncall_store,
            dispatcher,
            clock,
        }
    }

    /// Builds `LayerInput` descriptors from a stored `OnCallScheduleRecord` + holiday calendars.
    pub async fn build_layer_inputs(
        &self,
        schedule: &OnCallScheduleRecord,
    ) -> Result<Vec<LayerInput>, DomainError> {
        schedule_layer_inputs(self.oncall_store.as_ref(), schedule).await
    }

    /// Resolves the target users for a single escalation rule at `now`, along with the earliest
    /// off-hours resumption time (if any targeted schedule is currently in off-hours).
    pub async fn resolve_rule_targets(
        &self,
        policy: &OnCallPolicyRecord,
        rule: &EscalationRuleRecord,
        overrides: &[UserOverrideRecord],
        passed_on_users: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, Option<DateTime<Utc>>), DomainError> {
        let mut targets: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut earliest_off_hours_end: Option<DateTime<Utc>> = None;

        // Helper to push non-passed-on, cover-aware user (direct/team targets also honor covers/skips).
        let push_target = |uid: String, targets: &mut Vec<String>, seen: &mut HashSet<String>| {
            let norm = uid.to_lowercase();
            if !passed_on_users.contains(&norm) && seen.insert(norm.clone()) {
                targets.push(norm);
            }
        };

        // 1. Direct users (apply named cover / skip override if active).
        for uid in &rule.user_ids {
            let resolved = resolve_direct_user_override(uid, overrides, &policy.id, now);
            if let Some(u) = resolved {
                push_target(u, &mut targets, &mut seen);
            }
        }

        // 2. Teams.
        for tid in &rule.team_ids {
            if let Some(team) = self.oncall_store.get_team(tid).await? {
                for uid in &team.member_user_ids {
                    let resolved = resolve_direct_user_override(uid, overrides, &policy.id, now);
                    if let Some(u) = resolved {
                        push_target(u, &mut targets, &mut seen);
                    }
                }
            }
        }

        // 3. On-call schedules (current on-call person).
        for sid in &rule.schedule_ids {
            if let Some(sched) = self.oncall_store.get_schedule(sid).await? {
                let layer_inputs = self.build_layer_inputs(&sched).await?;
                if let Some(uid) = ScheduleResolution::current_on_call_user(
                    &layer_inputs,
                    overrides,
                    Some(&policy.id),
                    now,
                ) {
                    push_target(uid, &mut targets, &mut seen);
                } else if sched.covers_only_active_hours {
                    let next_active = sched.roster_off_hours_until.or_else(|| {
                        ScheduleResolution::next_active_start_after(
                            &layer_inputs,
                            overrides,
                            Some(&policy.id),
                            now,
                            Duration::days(14),
                        )
                    });
                    if let Some(na) = next_active.filter(|t| *t > now) {
                        earliest_off_hours_end = Some(match earliest_off_hours_end {
                            Some(cur) => cur.min(na),
                            None => na,
                        });
                    }
                }
            }
        }

        // 4. Next-in-rotation schedules.
        for sid in &rule.next_in_rotation_schedule_ids {
            if let Some(sched) = self.oncall_store.get_schedule(sid).await? {
                let layer_inputs = self.build_layer_inputs(&sched).await?;
                if let Some(uid) = ScheduleResolution::next_in_rotation_user(
                    &layer_inputs,
                    overrides,
                    Some(&policy.id),
                    now,
                ) {
                    push_target(uid, &mut targets, &mut seen);
                }
            }
        }

        // Filter targets to accepted project members (`TeamMember.hasAcceptedInvitation = TRUE`,
        // `#14414` Finding 4c) so removed/uninvited users are never paged.
        if !targets.is_empty() {
            if let Some(accepted) = self
                .oncall_store
                .find_accepted_project_member_ids(&policy.project_id, &targets)
                .await?
            {
                targets.retain(|uid| accepted.contains(&uid.to_lowercase()));
            }
        }

        Ok((targets, earliest_off_hours_end))
    }

    /// Evaluates one on-call rule's working-hours hold at `now` (`OnCallRulePagingHoldUtil.getHold`).
    ///
    /// Returns `Ok(Some(paging_starts_at))` when `rule.when_to_page == WorkingHours` and `now` is
    /// outside the rule's working hours (or on a holiday in its `working_hours_holiday_calendar_id`),
    /// and `Ok(None)` when the rule pages right away (inside working hours, `RightAway`, or hours
    /// that never open).
    pub async fn compute_rule_paging_hold(
        &self,
        rule: &OnCallRuleRecord,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        if rule.when_to_page != OnCallRuleWhenToPage::WorkingHours {
            return Ok(None);
        }
        let Some(ref wh) = rule.working_hours else {
            tracing::warn!(
                rule_id = %rule.id,
                "On-call rule pages only during working hours, but has no working hours set. Paging right away."
            );
            return Ok(None);
        };
        let holidays = match rule.working_hours_holiday_calendar_id.as_deref() {
            Some(cal_id) => self
                .oncall_store
                .get_holiday_calendar(cal_id)
                .await?
                .map(|c| c.holidays)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let Some(next_start) =
            working_hours_next_start(wh, rule.working_hours_timezone.as_deref(), &holidays, now)
        else {
            tracing::warn!(
                rule_id = %rule.id,
                "On-call rule pages only during working hours, but its working hours never begin. Paging right away."
            );
            return Ok(None);
        };
        if next_start <= now {
            return Ok(None);
        }
        Ok(Some(next_start))
    }

    /// Combines holds across all enabled on-call rules of `record_kind` in `project_id` that
    /// target `policy_id` (`OnCallRulePagingHoldUtil`): `Right Away` wins over any hold, and
    /// among held rules the earliest `paging_starts_at` wins. Returns `Ok(None)` if no enabled
    /// rule targets the policy or if any targeting rule pages right away.
    pub async fn compute_policy_rule_paging_hold(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        policy_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        let Some(rule_kind) = OnCallRuleKind::from_record_kind(record_kind) else {
            return Ok(None);
        };
        let rules = self
            .oncall_store
            .list_on_call_rules_for_policy(project_id, rule_kind, policy_id)
            .await?;
        if rules.is_empty() {
            return Ok(None);
        }
        let mut earliest_hold: Option<DateTime<Utc>> = None;
        for rule in &rules {
            match self.compute_rule_paging_hold(rule, now).await? {
                None => return Ok(None),
                Some(hold_until) => {
                    earliest_hold = Some(match earliest_hold {
                        Some(prev) => prev.min(hold_until),
                        None => hold_until,
                    });
                }
            }
        }
        Ok(earliest_hold)
    }

    /// Builds and persists the initial `ExecutionLogRecord` (`Waiting` when held until working
    /// hours, otherwise `Scheduled`). Shared by [`Self::start_execution_with_options`] and
    /// [`Self::schedule_execution_with_options`].
    async fn prepare_execution_log(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        is_observer_page: bool,
        hold_mode: RuleHoldMode,
        scheduled_wait_until: Option<DateTime<Utc>>,
    ) -> Result<(ExecutionLogRecord, Option<DateTime<Utc>>), DomainError> {
        let now = self.clock.now();
        let policy = self
            .oncall_store
            .get_policy(&req.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;

        // Check on-call rule working hours restriction (never holds test pages).
        let hold_until = if req.is_test_page {
            None
        } else {
            match hold_mode {
                RuleHoldMode::InspectPolicyRules => {
                    self.compute_policy_rule_paging_hold(
                        &req.project_id,
                        req.record_kind,
                        &policy.id,
                        now,
                    )
                    .await?
                }
                RuleHoldMode::Explicit(until) => until.filter(|at| *at > now),
            }
        };

        let (status, status_message, wait_until) = match hold_until {
            Some(until) => (
                OnCallDutyPolicyStatus::Waiting,
                "Held until working hours start.".to_string(),
                Some(until),
            ),
            None => (
                OnCallDutyPolicyStatus::Scheduled,
                "Scheduled for execution.".to_string(),
                scheduled_wait_until,
            ),
        };

        let log = ExecutionLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: req.project_id.to_lowercase(),
            on_call_duty_policy_id: policy.id,
            record_kind: req.record_kind,
            record_id: req.record_id.to_lowercase(),
            trigger_title: req.trigger_title,
            status,
            status_message,
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: req.is_test_page,
            started_by_user_id: None,
            walks_escalation: req.is_test_page && walks_escalation && hold_until.is_none(),
            is_observer_page,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
        };
        self.oncall_store.upsert_execution_log(log.clone()).await?;
        Ok((log, hold_until))
    }

    /// Schedules a policy execution for `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`
    /// without dispatching notifications inline: writes `Waiting` (with `wait_until = hold_until`)
    /// when held until working hours, or `Scheduled` (with `wait_until = Some(now)` so the worker
    /// promotes it to `Executing` and pages Level 1 immediately with the live notification
    /// dispatcher).
    pub async fn schedule_execution(
        &self,
        req: StartExecutionRequest,
    ) -> Result<ExecutionLogRecord, DomainError> {
        self.schedule_execution_with_options(req, false).await
    }

    /// Schedules a policy execution with an explicit `is_observer_page` flag, evaluating project
    /// on-call rule working-hours holds for the policy.
    pub async fn schedule_execution_with_options(
        &self,
        req: StartExecutionRequest,
        is_observer_page: bool,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let now = self.clock.now();
        let (log, _) = self
            .prepare_execution_log(
                req,
                false,
                is_observer_page,
                RuleHoldMode::InspectPolicyRules,
                Some(now),
            )
            .await?;
        Ok(log)
    }

    /// Schedules a policy execution with an explicit `hold_until` already computed from the
    /// specific on-call rules that matched the record (`None` pages immediately, `Some(until)`
    /// holds in `Waiting` until `until`).
    pub async fn schedule_execution_with_hold(
        &self,
        req: StartExecutionRequest,
        is_observer_page: bool,
        hold_until: Option<DateTime<Utc>>,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let now = self.clock.now();
        let (log, _) = self
            .prepare_execution_log(
                req,
                false,
                is_observer_page,
                RuleHoldMode::Explicit(hold_until),
                Some(now),
            )
            .await?;
        Ok(log)
    }

    /// Starts a new policy execution run:
    /// - Evaluates working-hours holds from the record kind's on-call rules
    ///   (`IncidentOnCallRule`, `AlertOnCallRule`, `IncidentEpisodeOnCallRule`,
    ///   `AlertEpisodeOnCallRule`) including each rule's `workingHoursHolidayCalendarId`:
    ///   outside working hours (or on a holiday), holds in `Waiting` until working hours begin.
    ///   Hours that never begin hold nothing — the run pages right away, as
    ///   `OnCallRulePagingHold.getHold` does: a page held for hours that never come is lost.
    /// - Otherwise transitions `Scheduled -> Started -> Executing` and executes the first
    ///   reachable level immediately.
    pub async fn start_execution(
        &self,
        req: StartExecutionRequest,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        self.start_execution_with_options(req, false, false).await
    }

    /// Starts a policy execution with explicit `walks_escalation` (for test pages / fire drills,
    /// `#13876`) and `is_observer_page` flags.
    pub async fn start_execution_with_options(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        is_observer_page: bool,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        let (mut log, hold_until) = self
            .prepare_execution_log(
                req,
                walks_escalation,
                is_observer_page,
                RuleHoldMode::InspectPolicyRules,
                None,
            )
            .await?;

        if let Some(until) = hold_until {
            let outcome = AdvanceOutcome {
                execution_log_id: log.id.clone(),
                claimed: true,
                status: log.status,
                executed_rule_id: None,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: Some(until),
            };
            return Ok((log, outcome));
        }

        // Scheduled -> Started -> Executing.
        log.status = OnCallDutyPolicyStatus::Started;
        log.status_message = "Execution started.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        log.status = OnCallDutyPolicyStatus::Executing;
        log.status_message = "Executing escalation rules.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        let page_start = timing::current_page_start()
            .unwrap_or_else(|| timing::start_page(None, self.clock.now()));
        let outcome =
            timing::run_in_page_start(page_start, self.advance_execution(&log.id, None, true))
                .await?;
        let updated = self
            .oncall_store
            .get_execution_log(&log.id)
            .await?
            .unwrap_or(log);
        Ok((updated, outcome))
    }

    /// Wakes a `Waiting` execution whose `wait_until <= now` and advances it.
    pub async fn wake_waiting_execution(
        &self,
        execution_log_id: &str,
    ) -> Result<AdvanceOutcome, DomainError> {
        let now = self.clock.now();
        let mut log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;
        if log.status != OnCallDutyPolicyStatus::Waiting
            || log.wait_until.is_some_and(|until| now < until)
        {
            return Ok(unclaimed(log));
        }
        let wait_until = log.wait_until;
        log.status = OnCallDutyPolicyStatus::Executing;
        log.wait_until = None;
        log.status_message = "Resumed from off-hours hold.".to_string();
        self.oncall_store.upsert_execution_log(log).await?;
        let page_start = timing::current_page_start().unwrap_or_else(|| PageStartMoment {
            started_at: timing::get_due_moment(wait_until, now),
            start: PageStartKind::PageStarted,
        });
        timing::run_in_page_start(
            page_start,
            self.advance_execution(execution_log_id, None, true),
        )
        .await
    }

    /// Atomically moves an `Executing` run on from the level it is on, as
    /// `OnCallEscalationAdvance.advance` does: to its next level - or the later level
    /// `target_rule_id` picks, the levels before it skipped - past every level that pages
    /// nobody, to its first level again when its pass reached somebody and its policy repeats,
    /// and otherwise to its end.
    ///
    /// - Claimed with `claim_escalation_advance`, so concurrent callers move it at most once.
    /// - Unless `immediate`, the wait of the level it is on - copied onto the run as the level
    ///   started - must have run out.
    /// - A level pages nobody when nobody is on call, everybody is away or passed the page
    ///   on, or no page of it could go out; it gets its line and is passed at once.
    /// - A pass that reached nobody is not repeated: the run waits for the first of its
    ///   schedules to begin its on-call hours (never a test page, which says what a page does
    ///   now), or ends - `ExecutionCompletedNoOneNotified` when it reached nobody at all.
    pub async fn advance_execution(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.advance(execution_log_id, target_rule_id, immediate, None)
            .await
    }

    /// Moves a run on at once from `level`, none of whose pages was delivered
    /// (`OnCallEscalationAdvance.advance` with its `notDeliveredLevel`): only from the level
    /// the run is on - never a test page's - and only when a later level is left in this pass,
    /// so the policy never starts again, or ends, sooner than it would have. The level says so
    /// in its line. Past later levels that page nobody, the run waits until the level's own
    /// wait would have run out.
    ///
    /// A move that fails before its next level started gives its claim back, so the run waits
    /// out what was left of the level's wait, and not all of it again.
    pub async fn advance_from_undelivered(
        &self,
        execution_log_id: &str,
        level: &NotDeliveredLevel,
    ) -> Result<AdvanceOutcome, DomainError> {
        let before = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;
        let moved = timing::run_as_scheduled_send(
            ScheduledSendMoment {
                due_at: self.clock.now(),
                schedule: SendSchedule::Escalation,
            },
            self.advance(execution_log_id, None, true, Some(level)),
        )
        .await;
        if moved.is_err() {
            self.give_back_move_from(&before).await;
        }
        moved
    }

    /// Gives back the claim of a move that failed while the run is still on the level it was
    /// on `before` (`giveBackMoveOnClaim`).
    async fn give_back_move_from(&self, before: &ExecutionLogRecord) {
        let was_at = before.last_escalation_rule_executed_at;
        let given_back = match self.oncall_store.get_execution_log(&before.id).await {
            Ok(Some(now)) => match now.last_escalation_rule_executed_at {
                Some(claimed_at)
                    if was_at != Some(claimed_at)
                        && now.last_executed_escalation_rule_id
                            == before.last_executed_escalation_rule_id =>
                {
                    self.oncall_store
                        .give_back_escalation_advance(&before.id, claimed_at, was_at)
                        .await
                        .map(|_| ())
                }
                _ => Ok(()),
            },
            Ok(None) => Ok(()),
            Err(err) => Err(err),
        };
        if let Err(err) = given_back {
            tracing::error!(run_id = %before.id, error = %err, "Could not give back the claim to move an on-call run on; it waits out its level again");
        }
    }

    /// [`Self::advance_execution`], or [`Self::advance_from_undelivered`] with the level none
    /// of whose pages was delivered.
    async fn advance(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
        not_delivered: Option<&NotDeliveredLevel>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let now = self.clock.now();
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        if log.status != OnCallDutyPolicyStatus::Executing {
            return Ok(unclaimed(log));
        }
        let wait = Duration::minutes(log.execute_next_escalation_rule_in_minutes.max(0));
        if !immediate
            && log
                .last_escalation_rule_executed_at
                .is_some_and(|last_at| now < last_at + wait)
        {
            return Ok(unclaimed(log));
        }

        let policy = self
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;
        let rules = self.oncall_store.list_escalation_rules(&policy.id).await?;
        if let Some(level) = not_delivered {
            let is_on_it = log
                .last_executed_escalation_rule_id
                .as_deref()
                .is_some_and(|on| on.eq_ignore_ascii_case(&level.rule_id));
            let is_last = next_rules_after(
                &rules,
                log.last_executed_escalation_rule_order,
                log.last_executed_escalation_rule_id.as_deref(),
            )
            .is_empty();
            if !is_on_it || is_last || log.is_test_page {
                return Ok(unclaimed(log));
            }
        }

        // Atomic CAS claim on `last_escalation_rule_executed_at`.
        let prev_at = log.last_escalation_rule_executed_at;
        let default_due_at =
            timing::get_due_moment(Some(prev_at.unwrap_or(log.created_at) + wait), now);
        // Guarantee a strictly fresh claim timestamp if the clock didn't move yet.
        let claim_at = match prev_at {
            Some(prev) if now <= prev => prev + Duration::milliseconds(1),
            _ => now,
        };
        if !self
            .oncall_store
            .claim_escalation_advance(&log.id, prev_at, claim_at)
            .await?
        {
            let latest = self.oncall_store.get_execution_log(&log.id).await?;
            return Ok(unclaimed(latest.unwrap_or(log)));
        }
        let mut cur_log = log;
        cur_log.last_escalation_rule_executed_at = Some(claim_at);
        // The level none of whose pages was delivered says so, before the next: best-effort,
        // the next is paged regardless.
        let undelivered = not_delivered.and_then(|level| {
            rules
                .iter()
                .find(|rule| rule.id.eq_ignore_ascii_case(&level.rule_id))
        });
        if let Some(rule) = undelivered {
            if let Err(err) = self
                .add_level_line(&cur_log, rule, LEVEL_NOT_DELIVERED_MESSAGE, now)
                .await
            {
                tracing::error!(run_id = %cur_log.id, error = %err, "Could not write that no page of an on-call level was delivered");
            }
        }

        let overrides: Vec<UserOverrideRecord> = self
            .oncall_store
            .list_overrides(&cur_log.project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect();
        let passed_on_set: HashSet<String> = cur_log
            .passed_on_user_ids
            .iter()
            .map(|u| u.to_lowercase())
            .collect();

        let mut skipped_rule_ids: Vec<String> = Vec::new();
        let mut earliest_off_hours: Option<DateTime<Utc>> = None;
        // Whether the pass the run is in has reached anybody (`hasPassReachedAnybody`): the
        // level it is on did, when it is on one, and every level passed here reached nobody.
        let mut pass_reached = cur_log.last_executed_escalation_rule_id.is_some();

        // The levels after the run's place (`OnCallRunLevel`), surviving mid-run edits.
        // A test page with `walks_escalation == false` (#13876) only pages its first reachable
        // level; once that level's wait expires it settles cleanly to ExecutionCompleted without
        // escalating to later levels.
        let mut candidates: Vec<EscalationRuleRecord> = if cur_log.is_test_page
            && !cur_log.walks_escalation
            && cur_log.last_executed_escalation_rule_id.is_some()
        {
            Vec::new()
        } else {
            next_rules_after(
                &rules,
                cur_log.last_executed_escalation_rule_order,
                cur_log.last_executed_escalation_rule_id.as_deref(),
            )
        };

        // A level picked by the person passing on: the later levels before it are skipped,
        // each with its line. One that is not a later level any more is no pick, and the run
        // moves on to its next level (`OnCallEscalationAdvance.findLaterLevel`).
        if let Some(pos) = target_rule_id.and_then(|target| {
            candidates
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(target))
        }) {
            for skipped in candidates.drain(..pos) {
                self.add_level_line(&cur_log, &skipped, LEVEL_SKIPPED_BY_ESCALATION_MESSAGE, now)
                    .await?;
                skipped_rule_ids.push(skipped.id);
            }
        }

        let mut is_policy_repeat = false;
        loop {
            for rule in candidates {
                let (targets, off_hours_end) = self
                    .resolve_rule_targets(&policy, &rule, &overrides, &passed_on_set, now)
                    .await?;
                if let Some(oh) = off_hours_end {
                    earliest_off_hours = Some(earliest_off_hours.map_or(oh, |cur| cur.min(oh)));
                }
                // Checkpoint current level before paging so a crash mid-level resumes cleanly (#14414 F2).
                cur_log.last_executed_escalation_rule_order = rule.order;
                cur_log.last_executed_escalation_rule_id = Some(rule.id.clone());
                cur_log.status_message = format!("{PAGING_LEVEL_MESSAGE_START}'{}'.", rule.name);
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;

                let (paged_user_ids, merged_user_ids) = if timing::current_page_start().is_some() {
                    self.page_level(&mut cur_log, &rule, targets, now).await?
                } else if is_policy_repeat {
                    let due_at =
                        timing::current_scheduled_send().map_or(default_due_at, |send| send.due_at);
                    timing::run_as_scheduled_send(
                        ScheduledSendMoment {
                            due_at,
                            schedule: SendSchedule::PolicyRepeat,
                        },
                        self.page_level(&mut cur_log, &rule, targets, now),
                    )
                    .await?
                } else if timing::current_scheduled_send().is_some() {
                    self.page_level(&mut cur_log, &rule, targets, now).await?
                } else {
                    timing::run_as_scheduled_send(
                        ScheduledSendMoment {
                            due_at: default_due_at,
                            schedule: SendSchedule::Escalation,
                        },
                        self.page_level(&mut cur_log, &rule, targets, now),
                    )
                    .await?
                };

                if paged_user_ids.is_empty() && merged_user_ids.is_empty() {
                    // Nobody at this level could be paged: passed at once, with its line.
                    let message = if names_anybody(&rule) {
                        LEVEL_PAGED_NOBODY_MESSAGE
                    } else {
                        LEVEL_HAS_NO_RESPONDERS_MESSAGE
                    };
                    self.add_level_line(&cur_log, &rule, message, now).await?;
                    skipped_rule_ids.push(rule.id);
                    continue;
                }

                // Cap test-page escalation waits at 2 minutes (`TEST_PAGE_MAX_ESCALATE_AFTER_MINUTES`, #14414 F4i).
                cur_log.execute_next_escalation_rule_in_minutes = if cur_log.is_test_page {
                    rule.escalate_after_in_minutes.min(2)
                } else {
                    rule.escalate_after_in_minutes
                };
                cur_log.status_message = format!("Executed level '{}'.", rule.name);
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;
                return Ok(AdvanceOutcome {
                    execution_log_id: cur_log.id,
                    claimed: true,
                    status: cur_log.status,
                    executed_rule_id: Some(rule.id),
                    paged_user_ids,
                    merged_user_ids,
                    skipped_rule_ids,
                    wait_until: None,
                });
            }
            // From a level none of whose pages was delivered, past levels that paged nobody, to
            // the end of the pass: the run goes on from here when that level's own wait would
            // have run out, as it would have.
            if let Some(level) = not_delivered {
                cur_log.execute_next_escalation_rule_in_minutes =
                    whole_minutes_until(claim_at, level.wait_ends_at);
                cur_log.status_message = NOBODY_LATER_PAGED_MESSAGE.to_string();
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;
                return Ok(AdvanceOutcome {
                    execution_log_id: cur_log.id,
                    claimed: true,
                    status: cur_log.status,
                    executed_rule_id: None,
                    paged_user_ids: Vec::new(),
                    merged_user_ids: Vec::new(),
                    skipped_rule_ids,
                    wait_until: None,
                });
            }
            // The end of the pass: one that reached somebody starts again, while the policy
            // repeats; one that reached nobody is not repeated. Test pages never repeat.
            if !pass_reached
                || rules.is_empty()
                || cur_log.is_test_page
                || !may_repeat(&policy, &cur_log)
            {
                break;
            }
            cur_log.executed_policy_repeats += 1;
            is_policy_repeat = true;
            pass_reached = false;
            candidates = rules.clone();
        }

        // A pass that reached nobody waits for the on-call hours of its schedules to begin.
        if let Some(hold_until) =
            earliest_off_hours.filter(|_| !pass_reached && !cur_log.is_test_page)
        {
            cur_log.status = OnCallDutyPolicyStatus::Waiting;
            cur_log.wait_until = Some(hold_until);
            cur_log.last_executed_escalation_rule_order = 0;
            cur_log.last_executed_escalation_rule_id = None;
            cur_log.status_message =
                "Targeted schedule is in off-hours; holding until active hours.".to_string();
        } else {
            let (status, message) = self.ending_of(&cur_log).await?;
            cur_log.status = status;
            cur_log.status_message = message.to_string();
        }
        self.oncall_store
            .upsert_execution_log(cur_log.clone())
            .await?;

        Ok(AdvanceOutcome {
            execution_log_id: cur_log.id,
            claimed: true,
            status: cur_log.status,
            executed_rule_id: None,
            paged_user_ids: Vec::new(),
            merged_user_ids: Vec::new(),
            skipped_rule_ids,
            wait_until: cur_log.wait_until,
        })
    }

    /// Pages each of a level's `targets` in Node's order (`startRuleExecution`), and answers who
    /// was paged and whose page was merged.
    ///
    /// For each person the run's line that pages them is written first, then their page
    /// (`UserOnCallLog`), each as Node writes it, and only then is the page handed to the
    /// dispatcher, which finds it and runs the person's rules that are due: each rule claims
    /// its run on the page and writes its own notification. A person's open page about the
    /// same record from another run stands for this one: the page here is merged into it
    /// (`OnCallPageMerge.findCovers`), never into one of this run's own pages, never for a
    /// test page, and sends nothing. A page the dispatcher could not send did not go out
    /// (`isOnCallPageLineReached`): the person is not counted as paged.
    async fn page_level(
        &self,
        log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        targets: Vec<String>,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let mut paged_user_ids = Vec::new();
        let mut merged_user_ids = Vec::new();
        let existing_user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        // Skip users who already have a non-error page created during THIS invocation of this
        // level (`created_at >= level_started_at`) so resuming after a mid-level crash never
        // double-pages, while a later policy repeat pass still re-pages cleanly (#14414 Finding 2).
        let level_started_at = log.last_escalation_rule_executed_at.unwrap_or(now);
        let already_paged_this_level: HashSet<String> = existing_user_logs
            .iter()
            .filter(|ul| {
                ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                    && ul
                        .escalation_rule_id
                        .as_deref()
                        .is_some_and(|r| r.eq_ignore_ascii_case(&rule.id))
                    && ul.created_at >= level_started_at
                    && ul.status != UserNotificationExecutionStatus::Error
            })
            .map(|ul| ul.user_id.to_lowercase())
            .collect();

        for uid in targets {
            if already_paged_this_level.contains(&uid.to_lowercase()) {
                paged_user_ids.push(uid);
                continue;
            }
            let cover = if log.is_test_page {
                None
            } else {
                open_page_about_run_record(log, &uid, &existing_user_logs)
            };
            let person = PersonToPage {
                user_id: uid.clone(),
                rule: Some(rule),
                team_id: None,
                schedule_id: None,
                covering_for_user_id: None,
            };
            match self.page_person(log, person, cover, now).await? {
                PersonPaged::Reached => paged_user_ids.push(uid),
                PersonPaged::Merged { .. } => merged_user_ids.push(uid),
                PersonPaged::NotSent => {}
            }
        }
        // Record `firstPagedAt` on the Incident/Alert/Episode once the first real page goes out
        // (`#14414` Finding 4h).
        if !log.is_test_page
            && !log.is_observer_page
            && (!paged_user_ids.is_empty() || !merged_user_ids.is_empty())
        {
            let _ = self
                .oncall_store
                .record_first_paged_at(log.record_kind, &log.record_id, now)
                .await;
        }
        Ok((paged_user_ids, merged_user_ids))
    }

    /// Pages one person for `log` as Node's `startUserNotificationRuleExecution` does, for a
    /// level (`person.rule`) or a direct page (none).
    ///
    /// The run's line that pages them is written first, then their page (`UserOnCallLog`,
    /// naming that line), and only then is the page handed to the dispatcher, which finds it
    /// and runs the person's notification rules that are due: each rule claims its run on the
    /// page and writes its own notification. With `cover` - their open page about the same
    /// record from another run - the page is merged into it: both say which run is paging
    /// them already, and nothing is sent. A page the dispatcher could not send did not go out
    /// (`isOnCallPageLineReached`): its line and page end in error, saying so.
    pub(crate) async fn page_person(
        &self,
        log: &mut ExecutionLogRecord,
        person: PersonToPage<'_>,
        cover: Option<&UserOnCallLogRecord>,
        now: DateTime<Utc>,
    ) -> Result<PersonPaged, DomainError> {
        let uid = person.user_id;
        // What the line and the page say: a merged page says, on both, which policy is
        // paging the person already (`recordMergedPage`); any other is sending, and
        // scheduled (`startUserNotificationRulesExecution`).
        let (status, page_message, line_status, line_message) = match cover {
            Some(primary) => {
                let merged = self.merged_line_of(primary).await?;
                (
                    UserNotificationExecutionStatus::AlreadyPaged,
                    merged.clone(),
                    "Already Paged",
                    merged,
                )
            }
            None => (
                UserNotificationExecutionStatus::Scheduled,
                PAGE_SCHEDULED_MESSAGE.to_string(),
                "Executing",
                SENDING_NOTIFICATION_TO_USER_MESSAGE.to_string(),
            ),
        };
        // The run's line comes first: a page names the line that paged the person
        // (`UserOnCallLog.onCallDutyPolicyExecutionLogTimelineId`).
        let line_id = Uuid::new_v4().to_string();
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: line_id.clone(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                escalation_rule_order: person.rule.map(|rule| rule.order),
                alerted_user_id: Some(uid.clone()),
                team_id: person.team_id,
                schedule_id: person.schedule_id,
                overrided_by_user_id: person.covering_for_user_id,
                status: line_status.to_string(),
                status_message: line_message,
                is_skipped: false,
                created_at: now,
            })
            .await?;
        let user_log_id = Uuid::new_v4().to_string();
        self.oncall_store
            .upsert_user_on_call_log(UserOnCallLogRecord {
                id: user_log_id.clone(),
                project_id: log.project_id.clone(),
                user_id: uid.clone(),
                execution_log_id: log.id.clone(),
                escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                record_kind: log.record_kind,
                record_id: log.record_id.clone(),
                status,
                merged_into_user_on_call_log_id: cover.map(|primary| primary.id.clone()),
                status_message: Some(page_message),
                seen_at: None,
                acknowledged_at: None,
                created_at: now,
                updated_at: now,
            })
            .await?;
        if let Some(primary) = cover {
            return Ok(PersonPaged::Merged {
                cover_execution_log_id: primary.execution_log_id.clone(),
            });
        }
        // Where the page went, in what its line says when it could not go out.
        let on_level = person
            .rule
            .map(|rule| format!(" on level '{}'", rule.name))
            .unwrap_or_default();
        // Per-person failure isolation (`#14414` Finding 2) + delayed-rule reachability
        // (`#14414` Finding 5): one unreachable/erroring responder NEVER aborts paging
        // the remaining responders, and a responder whose first rule is delayed
        // (`WaitingForDelayedRules`) counts as reached!
        let not_sent = match self
            .dispatcher
            .dispatch_page_outcome(&log.project_id, &log.id, &uid, &log.trigger_title)
            .await
        {
            Ok(outcome) if outcome.is_reached() => {
                // Transition the run's timeline row from `"Executing"` -> `"Notification Sent"`
                // matching Node's `UserOnCallLogService.onCreateSuccess` unless the dispatcher
                // already wrote a more specific status/message.
                let already_updated = self
                    .oncall_store
                    .list_execution_log_timelines(&log.id)
                    .await?
                    .into_iter()
                    .find(|row| row.id.eq_ignore_ascii_case(&line_id))
                    .is_some_and(|row| row.status != "Executing");
                if !already_updated {
                    self.oncall_store
                        .set_execution_log_timeline_status(
                            &line_id,
                            "Notification Sent",
                            ON_CALL_PAGE_SENT_STATUS_MESSAGE,
                        )
                        .await?;
                }
                log.user_notification_event_count += 1;
                return Ok(PersonPaged::Reached);
            }
            Ok(_) => format!("The page to this person{on_level} could not go out."),
            Err(err) => {
                tracing::error!(
                    execution_log_id = %log.id,
                    user_id = %uid,
                    error = %err,
                    "Per-person page dispatch failed; recording error and paging the others"
                );
                format!("The page to this person{on_level} failed: {err}")
            }
        };
        if let Err(err) = self
            .end_page_not_sent(&user_log_id, &line_id, &not_sent, now)
            .await
        {
            tracing::error!(
                execution_log_id = %log.id,
                user_id = %uid,
                error = %err,
                "Could not write that a page did not go out"
            );
        }
        Ok(PersonPaged::NotSent)
    }

    /// The line of a page merged into `primary`, naming who is paging the person already
    /// (`getOnCallPageMergedLine`): the policy whose run it is, or the workflow whose step paged
    /// them directly.
    async fn merged_line_of(&self, primary: &UserOnCallLogRecord) -> Result<String, DomainError> {
        let run = self
            .oncall_store
            .get_execution_log(&primary.execution_log_id)
            .await?;
        let workflow_name = run
            .as_ref()
            .filter(|run| run.on_call_duty_policy_id.trim().is_empty())
            .and_then(|run| run.triggered_by_workflow_name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = workflow_name {
            return Ok(get_on_call_page_merged_line(&OnCallPageCoverName {
                kind: OnCallPageCoverKind::WorkflowPage,
                name: Some(name.to_string()),
            }));
        }
        let policy_id = run
            .map(|run| run.on_call_duty_policy_id)
            .unwrap_or_default();
        let policy = self.oncall_store.get_policy(&policy_id).await?;
        Ok(merged_page_message(
            policy.as_ref().map(|policy| policy.name.as_str()),
        ))
    }

    /// Ends a page the dispatcher could not send, when the dispatcher wrote nothing about it -
    /// the page is still as it was written: the page and the run's line that paged the person
    /// are errors, saying `message`, so the page is over and its line reached nobody
    /// (`isOnCallPageLineReached`). A dispatcher that wrote what became of the page is left
    /// to have said so.
    pub(crate) async fn end_page_not_sent(
        &self,
        user_log_id: &str,
        line_id: &str,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let untouched = self
            .oncall_store
            .get_user_on_call_log(user_log_id)
            .await?
            .filter(|page| page.status == UserNotificationExecutionStatus::Scheduled);
        if let Some(mut page) = untouched {
            page.status = UserNotificationExecutionStatus::Error;
            page.status_message = Some(message.to_string());
            page.updated_at = now;
            self.oncall_store.upsert_user_on_call_log(page).await?;
            self.oncall_store
                .set_execution_log_timeline_status(line_id, "Error", message)
                .await?;
        }
        Ok(())
    }

    /// Writes the line of a level the run passed without paging it.
    async fn add_level_line(
        &self,
        log: &ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: Some(rule.id.clone()),
                escalation_rule_order: Some(rule.order),
                alerted_user_id: None,
                team_id: None,
                schedule_id: None,
                overrided_by_user_id: None,
                status: "Skipped".to_string(),
                status_message: message.to_string(),
                is_skipped: true,
                created_at: now,
            })
            .await
    }

    /// How a run that went through every level ends (`OnCallEscalationAdvance.endAfterEveryRule`):
    /// as one that reached nobody when no line of it reached anybody, else completed - in a
    /// test's words for a test page, and saying so when everybody it reached passed it on.
    async fn ending_of(
        &self,
        log: &ExecutionLogRecord,
    ) -> Result<(OnCallDutyPolicyStatus, &'static str), DomainError> {
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let reached: Vec<(String, &str)> = lines
            .iter()
            .filter(|line| line.status != "Skipped" && line.status != "Error")
            .filter_map(|line| {
                Some((
                    line.alerted_user_id.as_deref()?.to_lowercase(),
                    line.status.as_str(),
                ))
            })
            .collect();
        if reached.is_empty() {
            return Ok((
                OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified,
                RUN_NOBODY_NOTIFIED_MESSAGE,
            ));
        }
        let passed_on: HashSet<&str> = reached
            .iter()
            .filter(|(_, status)| *status == "Passed On")
            .map(|(user, _)| user.as_str())
            .collect();
        let message = if reached
            .iter()
            .all(|(user, _)| passed_on.contains(user.as_str()))
        {
            "Execution completed: everybody it paged escalated it."
        } else if log.is_test_page {
            "Test ended: it went through every escalation level and nobody acknowledged it."
        } else {
            RUN_WENT_THROUGH_EVERY_RULE_MESSAGE
        };
        Ok((OnCallDutyPolicyStatus::ExecutionCompleted, message))
    }

    /// Acknowledges an active page/execution by `user_id`, transitioning the execution log
    /// to `ExecutionCompleted` and updating the user's active `UserOnCallLog` rows.
    pub async fn acknowledge_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let now = self.clock.now();
        let mut log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        let should_complete_run = !log.status.is_terminal()
            || (log.status == OnCallDutyPolicyStatus::ExecutionCompleted
                && log.acknowledged_at.is_none());
        let uid_lower = user_id.to_lowercase();

        // 1. Write the person's acknowledgement line first so the record's feed tells who
        //    acknowledged the page before saying the policy stopped paging, matching Node — and
        //    before `UserOnCallLogTimeline` is marked Acknowledged so web acknowledgements do not
        //    falsely claim a notification channel (while keypad calls already marked their call
        //    timeline Acknowledged before calling here).
        if should_complete_run {
            self.oncall_store
                .add_execution_log_timeline(ExecutionLogTimelineRecord {
                    id: Uuid::new_v4().to_string(),
                    execution_log_id: log.id.clone(),
                    project_id: log.project_id.clone(),
                    on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                    escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                    escalation_rule_order: Some(log.last_executed_escalation_rule_order),
                    alerted_user_id: Some(uid_lower.clone()),
                    team_id: None,
                    schedule_id: None,
                    overrided_by_user_id: None,
                    status: "Successfully Acknowledged".to_string(),
                    status_message: "Page acknowledged.".to_string(),
                    is_skipped: false,
                    created_at: now,
                })
                .await?;
        }

        // 2. Mark the user's open pages and notification timelines as completed/acknowledged.
        let user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        for mut ul in user_logs {
            let same_run = ul.execution_log_id.eq_ignore_ascii_case(&log.id);
            let merged_same_record = !log.is_test_page
                && ul.status == UserNotificationExecutionStatus::AlreadyPaged
                && ul.record_kind == log.record_kind
                && ul.record_id.eq_ignore_ascii_case(&log.record_id);
            if (same_run || merged_same_record) && ul.user_id.eq_ignore_ascii_case(user_id) {
                ul.status = UserNotificationExecutionStatus::Completed;
                ul.status_message = None;
                ul.acknowledged_at = Some(now);
                ul.updated_at = now;
                self.oncall_store.upsert_user_on_call_log(ul).await?;
            }
        }

        let timelines = self
            .oncall_store
            .list_user_on_call_log_timelines(&log.project_id)
            .await?;
        for mut tl in timelines {
            if tl.execution_log_id.eq_ignore_ascii_case(&log.id)
                && tl.user_id.eq_ignore_ascii_case(user_id)
                && !tl.is_observer
            {
                tl.status = "Acknowledged".to_string();
                tl.acknowledged_at = Some(now);
                self.oncall_store
                    .upsert_user_on_call_log_timeline(tl)
                    .await?;
            }
        }

        // 3. Complete the execution log AFTER the acknowledgement entry so the feed shows the
        //    person acknowledging first, then "stopped paging because the <record> is
        //    acknowledged or resolved." matching Node (#15932).
        if should_complete_run {
            let record_noun = if log.is_test_page {
                None
            } else {
                match log.record_kind {
                    TriggeredRecordKind::Incident => Some("incident"),
                    TriggeredRecordKind::Alert => Some("alert"),
                    TriggeredRecordKind::IncidentEpisode => Some("incident episode"),
                    TriggeredRecordKind::AlertEpisode => Some("alert episode"),
                    TriggeredRecordKind::TestPage => None,
                }
            };
            let status_message = match record_noun {
                Some(noun) => run_record_handled_message(noun),
                None => {
                    let display_name = self
                        .oncall_store
                        .resolve_user_display_names(
                            &log.project_id,
                            std::slice::from_ref(&uid_lower),
                        )
                        .await
                        .ok()
                        .and_then(|mut map| map.remove(&uid_lower))
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| uid_lower.clone());
                    format!("Acknowledged by {display_name}.")
                }
            };
            log.status = OnCallDutyPolicyStatus::ExecutionCompleted;
            log.acknowledged_by_user_id = Some(uid_lower);
            log.acknowledged_at = Some(now);
            log.status_message = status_message;
            self.oncall_store.upsert_execution_log(log.clone()).await?;
        }

        // Acknowledge the underlying Incident/Alert/Episode (`#14415` Finding 6) AND arm the
        // acknowledgement timeout clock (`#14414` Finding 6) for non-test, non-observer runs.
        if !log.is_test_page && !log.is_observer_page {
            let _ = self
                .oncall_store
                .acknowledge_triggered_record(
                    &log.project_id,
                    log.record_kind,
                    &log.record_id,
                    user_id,
                    now,
                )
                .await;
            let _ = self
                .oncall_store
                .start_ack_timeout_on_page_acknowledged(&log.id, now)
                .await;
        }

        Ok(log)
    }

    /// Passes `user_id`'s page in a run on, as `OnCallPagePassOn.passOn` does, and says what
    /// came of it - or why it could not (`PassOnRefusal`).
    ///
    /// Only the person's own open pages in the run are passed on. A level picked to page
    /// (`target_rule_id`) that escalating cannot page is refused before anything changes.
    /// The run then moves on only when nobody else on the person's level is still paged and
    /// the run is still on that level: to the next level (or the one picked), to its first
    /// level again when the policy repeats, or to its end.
    pub async fn pass_on_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
        target_rule_id: Option<&str>,
    ) -> Result<PassOnOutcome, DomainError> {
        let now = self.clock.now();
        let uid = user_id.to_lowercase();
        let (mut log, open_logs) = match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok(state) => state,
            Err(refusal) => return Ok(PassOnOutcome::refused(Some(execution_log_id), refusal)),
        };
        let prediction = self.predict_pass_on(&log, &uid, false).await?;

        // The level picked: refused when escalating pages a level now and it is not one of
        // the levels it may page; the next level is no pick at all.
        let mut picked: Option<&str> = None;
        if let (Some(target), PassOnOutcomeKind::NextRulePaged) =
            (target_rule_id, prediction.outcome)
        {
            match prediction
                .level_choices
                .iter()
                .position(|choice| choice.escalation_rule_id.eq_ignore_ascii_case(target))
            {
                None => {
                    return Ok(PassOnOutcome::refused(
                        Some(&log.id),
                        PassOnRefusal::LevelNotAvailable,
                    ))
                }
                Some(0) => {}
                Some(_) => picked = Some(target),
            }
        }

        if !log.passed_on_user_ids.contains(&uid) {
            log.passed_on_user_ids.push(uid.clone());
            self.oncall_store.upsert_execution_log(log.clone()).await?;
        }
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                escalation_rule_order: Some(log.last_executed_escalation_rule_order),
                alerted_user_id: Some(uid.clone()),
                team_id: None,
                schedule_id: None,
                overrided_by_user_id: None,
                status: "Passed On".to_string(),
                status_message: PASSED_ON_STATUS_MESSAGE.to_string(),
                is_skipped: false,
                created_at: now,
            })
            .await?;
        for mut ul in open_logs {
            let ul_id = ul.id.clone();
            ul.status = UserNotificationExecutionStatus::PassedOn;
            ul.status_message = Some(PASSED_ON_STATUS_MESSAGE.to_string());
            ul.updated_at = now;
            self.oncall_store
                .upsert_user_on_call_log(ul.clone())
                .await?;
            // Atomically mark pending notification timeline items as "Passed On" (`PASS_ON_MOVES_ON_FROM`
            // in Node's `OnCallNotificationStatus.ts`: never overwrites "Acknowledged" or "Skipped", #13929).
            self.oncall_store
                .transition_user_on_call_log_timelines_status(
                    &ul_id,
                    &["Sending", "Sent", "Error", "Not Answered"],
                    "Passed On",
                    PASSED_ON_STATUS_MESSAGE,
                )
                .await?;
            self.promote_merged_pages_of(&log.project_id, &ul.id)
                .await?;
        }

        // Carried out as `OnCallPagePassOn.carryOut`: the run waits for whoever is still on
        // its level, goes on as it is when it moved past the person's, and otherwise moves.
        let moves = match prediction.outcome {
            PassOnOutcomeKind::OthersStillPaged | PassOnOutcomeKind::AlreadyEscalated => false,
            _ => log.status.is_paging(),
        };
        let mut final_result = PassOnResult {
            is_preview: false,
            level_choices: Vec::new(),
            ..prediction
        };
        let mut advance = None;
        if moves {
            let moved = timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at: now,
                    schedule: SendSchedule::Escalation,
                },
                self.advance_execution(&log.id, picked, true),
            )
            .await?;
            let after_log = self.oncall_store.get_execution_log(&log.id).await?;
            let rules = self
                .oncall_store
                .list_escalation_rules(&log.on_call_duty_policy_id)
                .await?;
            final_result.rule_count = rules.len();
            final_result.outcome = if !moved.status.is_paging() {
                PassOnOutcomeKind::PagingStopped
            } else if !moved.claimed {
                PassOnOutcomeKind::AlreadyEscalated
            } else if after_log
                .as_ref()
                .is_some_and(|after| after.executed_policy_repeats > log.executed_policy_repeats)
            {
                PassOnOutcomeKind::PolicyStartedAgain
            } else {
                PassOnOutcomeKind::NextRulePaged
            };
            let active_rule_id = moved.executed_rule_id.as_deref().or_else(|| {
                after_log
                    .as_ref()
                    .and_then(|a| a.last_executed_escalation_rule_id.as_deref())
            });
            final_result.rule = active_rule_id
                .and_then(|rid| rules.iter().find(|r| r.id.eq_ignore_ascii_case(rid)))
                .map(|r| PassOnRuleInfo {
                    order: r.order,
                    name: r.name.clone(),
                });
            if !moved.paged_user_ids.is_empty() {
                let name_map = self
                    .oncall_store
                    .resolve_user_display_names(&log.project_id, &moved.paged_user_ids)
                    .await
                    .unwrap_or_default();
                let mut paged_names: Vec<String> = moved
                    .paged_user_ids
                    .iter()
                    .filter_map(|u| name_map.get(&u.to_lowercase()).cloned())
                    .collect();
                paged_names.sort();
                paged_names.dedup();
                final_result.paged_names = paged_names;
            }
            advance = Some(moved);
        }
        let sentence = pass_on_result_sentence(&final_result);
        Ok(PassOnOutcome {
            execution_log_id: Some(log.id),
            passed_on: true,
            result: Some(final_result),
            refusal: None,
            sentence: Some(sentence),
            advance,
        })
    }

    /// What passing `user_id`'s page in a run on would do, changing nothing
    /// (`OnCallPagePassOn.getPreview`); `None` when there is nothing of theirs to pass on.
    pub async fn pass_on_preview(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<Option<PassOnResult>, DomainError> {
        let uid = user_id.to_lowercase();
        match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok((log, _)) => Ok(Some(self.predict_pass_on(&log, &uid, true).await?)),
            Err(_) => Ok(None),
        }
    }

    /// Preview of passing on a page that preserves the exact [`PassOnRefusal`] when refused
    /// (used by the HTML `pass-on-page` renderer, `#13876`).
    pub async fn pass_on_preview_outcome(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<PassOnOutcome, DomainError> {
        let uid = user_id.to_lowercase();
        match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok((log, _)) => {
                let result = self.predict_pass_on(&log, &uid, true).await?;
                let sentence = pass_on_result_sentence(&result);
                Ok(PassOnOutcome {
                    execution_log_id: Some(log.id),
                    passed_on: false,
                    result: Some(result),
                    refusal: None,
                    sentence: Some(sentence),
                    advance: None,
                })
            }
            Err(refusal) => Ok(PassOnOutcome::refused(Some(execution_log_id), refusal)),
        }
    }

    /// The run and the person's open pages in it, or why there is nothing to pass on
    /// (`OnCallPagePassOn.readState`).
    async fn read_pass_on_state(
        &self,
        execution_log_id: &str,
        uid: &str,
    ) -> Result<Result<(ExecutionLogRecord, Vec<UserOnCallLogRecord>), PassOnRefusal>, DomainError>
    {
        let Some(log) = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
        else {
            return Ok(Err(PassOnRefusal::NotPaged));
        };
        // A test page is acknowledged, never escalated.
        if log.is_test_page {
            return Ok(Err(PassOnRefusal::PageOver));
        }
        let logs: Vec<UserOnCallLogRecord> = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?
            .into_iter()
            .filter(|ul| {
                ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                    && ul.user_id.eq_ignore_ascii_case(uid)
            })
            .collect();
        if logs.is_empty() {
            return Ok(Err(PassOnRefusal::NotPaged));
        }
        // Somebody took it. Node reads the record's own state too, which the engine does not
        // hold; the run is taken once anybody acknowledges it.
        if log.acknowledged_at.is_some() || logs.iter().any(|ul| ul.acknowledged_at.is_some()) {
            return Ok(Err(PassOnRefusal::RecordAcknowledged));
        }
        let (open_logs, closed_logs): (Vec<_>, Vec<_>) = logs.into_iter().partition(|ul| {
            !matches!(
                ul.status,
                UserNotificationExecutionStatus::PassedOn | UserNotificationExecutionStatus::Error
            )
        });
        if open_logs.is_empty() {
            let passed_on = closed_logs
                .iter()
                .any(|ul| ul.status == UserNotificationExecutionStatus::PassedOn);
            return Ok(Err(if passed_on {
                PassOnRefusal::AlreadyPassedOn
            } else {
                PassOnRefusal::PageOver
            }));
        }
        // A run that stopped paging, with none of their notifications still going out.
        if !log.status.is_paging() && !open_logs.iter().any(|ul| ul.status.is_sending()) {
            return Ok(Err(PassOnRefusal::PageOver));
        }
        Ok(Ok((log, open_logs)))
    }

    /// What passing the person's page on comes to as things stand, with their page counted
    /// as passed on (`OnCallPagePassOn.predict`).
    async fn predict_pass_on(
        &self,
        log: &ExecutionLogRecord,
        uid: &str,
        is_preview: bool,
    ) -> Result<PassOnResult, DomainError> {
        let mut result = PassOnResult {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_preview,
            ..PassOnResult::default()
        };
        if !log.status.is_paging() {
            return Ok(result);
        }
        let rules = self
            .oncall_store
            .list_escalation_rules(&log.on_call_duty_policy_id)
            .await?;
        let policy = if log.on_call_duty_policy_id.trim().is_empty() {
            None
        } else {
            self.oncall_store
                .get_policy(&log.on_call_duty_policy_id)
                .await?
        };
        result.policy_name = policy.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        result.rule_count = rules.len();
        result.is_direct_page = log.on_call_duty_policy_id.trim().is_empty() || rules.is_empty();
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let mut passed_on: HashSet<String> = lines
            .iter()
            .filter(|line| line.status == "Passed On")
            .filter_map(|line| line.alerted_user_id.as_deref())
            .map(str::to_lowercase)
            .collect();
        passed_on.insert(uid.to_string());
        let current = log
            .last_executed_escalation_rule_id
            .as_deref()
            .unwrap_or_default();
        // The lines of the level the run is on that say who is still on the page.
        let on_level: Vec<(&str, &str)> = lines
            .iter()
            .filter(|line| {
                line.escalation_rule_id
                    .as_deref()
                    .is_some_and(|rule| rule.eq_ignore_ascii_case(current))
            })
            .filter_map(|line| Some((line.alerted_user_id.as_deref()?, line.status.as_str())))
            .collect();
        // Not paged by the level the run is on: the run has moved past the person's level.
        if !on_level.iter().any(|(user, status)| {
            user.eq_ignore_ascii_case(uid) && (is_still_on_page(status) || *status == "Passed On")
        }) {
            result.outcome = PassOnOutcomeKind::AlreadyEscalated;
            result.rule = rules
                .iter()
                .find(|r| r.id.eq_ignore_ascii_case(current))
                .map(|r| PassOnRuleInfo {
                    order: r.order,
                    name: r.name.clone(),
                });
            return Ok(result);
        }
        let still_ids: Vec<String> = on_level
            .iter()
            .filter(|(user, status)| {
                is_still_on_page(status) && !passed_on.contains(&user.to_lowercase())
            })
            .map(|(user, _)| (*user).to_lowercase())
            .collect();
        if !still_ids.is_empty() {
            result.outcome = PassOnOutcomeKind::OthersStillPaged;
            let name_map = self
                .oncall_store
                .resolve_user_display_names(&log.project_id, &still_ids)
                .await
                .unwrap_or_default();
            let mut names: Vec<String> = still_ids
                .iter()
                .filter_map(|u| name_map.get(u).cloned())
                .collect();
            names.sort();
            names.dedup();
            result.still_paged_names = names;
            let later = next_rules_after(
                &rules,
                log.last_executed_escalation_rule_order,
                log.last_executed_escalation_rule_id.as_deref(),
            );
            result.next_rule = later.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
            if log.execute_next_escalation_rule_in_minutes > 0 {
                if let Some(last_at) = log.last_escalation_rule_executed_at {
                    result.next_step_at = Some(
                        last_at + Duration::minutes(log.execute_next_escalation_rule_in_minutes),
                    );
                }
            }
            return Ok(result);
        }
        let later = next_rules_after(
            &rules,
            log.last_executed_escalation_rule_order,
            log.last_executed_escalation_rule_id.as_deref(),
        );
        if !later.is_empty() {
            result.outcome = PassOnOutcomeKind::NextRulePaged;
            result.rule = later.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
            result.level_choices = later
                .into_iter()
                .map(|rule| PassOnLevelChoice {
                    escalation_rule_id: rule.id,
                    order: rule.order,
                    name: rule.name,
                })
                .collect();
            return Ok(result);
        }
        let policy = self
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?;
        if policy.is_some_and(|policy| may_repeat(&policy, log)) {
            result.outcome = PassOnOutcomeKind::PolicyStartedAgain;
            result.rule = rules.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
        }
        Ok(result)
    }

    /// Ends a primary `UserOnCallLog` as `Completed` (unacknowledged) and promotes any
    /// `AlreadyPaged` merged pages waiting on it to active paging!
    pub async fn complete_primary_page_unacknowledged(
        &self,
        project_id: &str,
        primary_user_on_call_log_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let now = self.clock.now();
        let mut primary = self
            .oncall_store
            .get_user_on_call_log(primary_user_on_call_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("User on-call log not found.".to_string()))?;
        primary.status = UserNotificationExecutionStatus::Completed;
        primary.status_message = None;
        primary.updated_at = now;
        self.oncall_store
            .upsert_user_on_call_log(primary.clone())
            .await?;
        self.promote_merged_pages_of(project_id, &primary.id).await
    }

    /// Promotes any `AlreadyPaged` logs merged into `primary_log_id` into active paging.
    async fn promote_merged_pages_of(
        &self,
        project_id: &str,
        primary_log_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let now = self.clock.now();
        let all = self.oncall_store.list_user_on_call_logs(project_id).await?;
        let mut promoted = Vec::new();
        for mut ul in all {
            if ul.status == UserNotificationExecutionStatus::AlreadyPaged
                && ul
                    .merged_into_user_on_call_log_id
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(primary_log_id))
            {
                ul.status = UserNotificationExecutionStatus::Executing;
                ul.status_message = None;
                ul.merged_into_user_on_call_log_id = None;
                ul.updated_at = now;
                self.oncall_store
                    .upsert_user_on_call_log(ul.clone())
                    .await?;

                let _ = self
                    .dispatcher
                    .dispatch_page(
                        project_id,
                        &ul.execution_log_id,
                        &ul.user_id,
                        &format!(
                            "Promoted On-Call Page for {} {}",
                            ul.record_kind.as_slug(),
                            ul.record_id
                        ),
                    )
                    .await?;
                promoted.push(ul.id);
            }
        }
        Ok(promoted)
    }

    /// Marks open observer pages as `seen` for `(project_id, record_kind, record_id, user_id)`
    /// (`OnCallObserverPageSeen`).
    ///
    /// Strictly filters to runs with `is_observer_page == true` so responder pages are never
    /// affected, stops the observer's notifications, and explicitly NEVER acknowledges the
    /// underlying record!
    pub async fn mark_observer_seen(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<SeenOutcome, DomainError> {
        let now = self.clock.now();
        let uid = user_id.to_lowercase();
        let rid = record_id.to_lowercase();
        let profiles = self
            .oncall_store
            .resolve_user_profiles(project_id, std::slice::from_ref(&uid))
            .await
            .unwrap_or_default();
        let who = profiles
            .get(&uid)
            .map(|p| {
                let n = p.name.as_deref().unwrap_or("").trim();
                let e = p.email.as_deref().unwrap_or("").trim();
                if !n.is_empty() && !e.is_empty() {
                    format!("{n} ({e})")
                } else if !n.is_empty() {
                    n.to_string()
                } else if !e.is_empty() {
                    e.to_string()
                } else {
                    "somebody".to_string()
                }
            })
            .unwrap_or_else(|| "somebody".to_string());
        let kind_noun = match record_kind {
            TriggeredRecordKind::Incident => "incident",
            TriggeredRecordKind::Alert => "alert",
            TriggeredRecordKind::IncidentEpisode => "incident episode",
            TriggeredRecordKind::AlertEpisode => "alert episode",
            TriggeredRecordKind::TestPage => "test page",
        };
        let seen_msg = format!(
            "Seen by {who}, paged as an observer. The {kind_noun} is not acknowledged by this."
        );

        let logs = self.oncall_store.list_user_on_call_logs(project_id).await?;
        let mut seen_run_ids: HashSet<String> = HashSet::new();
        for mut ul in logs {
            if ul.record_kind != record_kind
                || !ul.record_id.eq_ignore_ascii_case(&rid)
                || !ul.user_id.eq_ignore_ascii_case(&uid)
                || ul.seen_at.is_some()
            {
                continue;
            }
            let Some(mut run) = self
                .oncall_store
                .get_execution_log(&ul.execution_log_id)
                .await?
            else {
                continue;
            };
            if !run.is_observer_page || !run.status.is_paging() {
                continue;
            }
            ul.seen_at = Some(now);
            ul.status = UserNotificationExecutionStatus::Completed;
            ul.status_message = Some(seen_msg.clone());
            ul.updated_at = now;
            self.oncall_store.upsert_user_on_call_log(ul).await?;

            if seen_run_ids.insert(run.id.to_lowercase()) {
                run.status = OnCallDutyPolicyStatus::ExecutionCompleted;
                run.status_message = seen_msg.clone();
                // Observer "Mark as seen" NEVER sets acknowledged_at / acknowledged_by_user_id.
                self.oncall_store.upsert_execution_log(run).await?;
            }
        }
        Ok(SeenOutcome {
            seen: seen_run_ids.len(),
            record_kind,
            record_id: rid,
            user_id: uid,
            seen_at: now,
            acknowledged_record: false,
        })
    }
}

/// The person's open page about the run's record from another run, the first written
/// (`OnCallPageMerge.findCovers`): the page a page of theirs in `run` is merged into. Never one
/// of the run's own pages.
pub(crate) fn open_page_about_run_record<'a>(
    run: &ExecutionLogRecord,
    user_id: &str,
    pages: &'a [UserOnCallLogRecord],
) -> Option<&'a UserOnCallLogRecord> {
    pages
        .iter()
        .filter(|page| {
            !page.execution_log_id.eq_ignore_ascii_case(&run.id)
                && page.user_id.eq_ignore_ascii_case(user_id)
                && page.record_kind == run.record_kind
                && page.record_id.eq_ignore_ascii_case(&run.record_id)
                && matches!(
                    page.status,
                    UserNotificationExecutionStatus::Scheduled
                        | UserNotificationExecutionStatus::Started
                        | UserNotificationExecutionStatus::Executing
                )
        })
        .min_by_key(|page| page.created_at)
}

/// Resolves direct user / team member override at `now`.
fn resolve_direct_user_override(
    user_id: &str,
    overrides: &[UserOverrideRecord],
    policy_id: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    let best = overrides
        .iter()
        .filter(|ov| {
            ov.ends_at > ov.starts_at
                && ov.applies_to_policy(Some(policy_id))
                && ov.override_user_id.eq_ignore_ascii_case(user_id)
                && ov.starts_at <= now
                && now < ov.ends_at
        })
        .min_by_key(|ov| (ov.precedence(), ov.starts_at));

    match best {
        None => Some(user_id.to_lowercase()),
        Some(ov) if ov.is_skip() => None,
        Some(ov) => ov
            .route_alerts_to_user_id
            .as_ref()
            .map(|u| u.to_lowercase()),
    }
}

/// Whether a run line says its person was reached and may still take the page
/// (`STILL_ON_THE_PAGE_LINE_STATUSES`, `OnCallPagePassOn.ts`).
fn is_still_on_page(status: &str) -> bool {
    matches!(
        status,
        "Started" | "Executing" | "Notification Sent" | "Already Paged"
    )
}

/// Whether a run's policy starts again once the run has gone through every level: what its
/// Repeat Policy says - and never for a test page, which walks the levels once
/// (`OnCallEscalationAdvance.getRepeatsAllowed`).
fn may_repeat(policy: &OnCallPolicyRecord, log: &ExecutionLogRecord) -> bool {
    !log.is_test_page
        && policy.repeat_policy_if_no_one_acknowledges
        && log.executed_policy_repeats < policy.repeat_policy_if_no_one_acknowledges_no_of_times
}

/// Whether a level names anybody to page: a person, a team or a schedule
/// (`getOnCallEmptyLevelTimelineMessage`'s `namesAnybody`).
fn names_anybody(rule: &EscalationRuleRecord) -> bool {
    !(rule.user_ids.is_empty()
        && rule.team_ids.is_empty()
        && rule.schedule_ids.is_empty()
        && rule.next_in_rotation_schedule_ids.is_empty())
}

/// An advance that did not move the run: where it stands.
fn unclaimed(log: ExecutionLogRecord) -> AdvanceOutcome {
    AdvanceOutcome {
        execution_log_id: log.id,
        claimed: false,
        status: log.status,
        executed_rule_id: log.last_executed_escalation_rule_id,
        paged_user_ids: Vec::new(),
        merged_user_ids: Vec::new(),
        skipped_rule_ids: Vec::new(),
        wait_until: log.wait_until,
    }
}

/// The wait, in whole minutes from `started_at`, that runs out at `until` or at the first whole
/// minute after it (`getOnCallEscalationWaitInMinutesUntil`); none for a moment past.
fn whole_minutes_until(started_at: DateTime<Utc>, until: DateTime<Utc>) -> i64 {
    let millis = (until - started_at).num_milliseconds().max(0);
    millis / 60_000 + i64::from(millis % 60_000 > 0)
}

/// The levels after a run's place, first to last (`getOnCallRunLaterLevels`): the ones that
/// come after its level in the policy's order now - wherever that level was moved to - or,
/// its level deleted, the ones at its recorded place and later; all of them before it
/// started any. `sorted_rules` are in order, by place then id.
fn next_rules_after(
    sorted_rules: &[EscalationRuleRecord],
    last_order: i32,
    last_rule_id: Option<&str>,
) -> Vec<EscalationRuleRecord> {
    match last_rule_id.and_then(|id| {
        sorted_rules
            .iter()
            .position(|r| r.id.eq_ignore_ascii_case(id))
    }) {
        Some(pos) => sorted_rules[pos + 1..].to_vec(),
        None => sorted_rules
            .iter()
            .filter(|r| r.order >= last_order)
            .cloned()
            .collect(),
    }
}
