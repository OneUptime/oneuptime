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
//! - Merged pages (`UserNotificationExecutionStatus::AlreadyPaged`): somebody whose page about
//!   the record from another run is open is not sent a second one. The job that looks after
//!   people's pages has the merged page answered with the open one, or take over from it.
//! - Observer `seen` records acknowledgement-free viewing (NEVER acknowledges the record).

use crate::paging_feed::run_text::PAGE_AGAIN_MESSAGE_START;
use crate::policy_runs::execute_pending::RecordLifecycleState;
use crate::policy_runs::page_endings::{ends_only_by_answer, RunOrigin};
use crate::policy_runs::run_wait::{PagingHold, WaitsFor};
use crate::schedule_math::{
    working_hours_next_start, LayerInput, ScheduleResolution, UserOverrideRecord,
};
use crate::state::{
    DomainClock, DomainError, EscalationRuleRecord, NotificationDispatcher, OnCallPolicyRecord,
    OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage, OnCallScheduleRecord, OnCallStore,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::on_call_run_feed::{
    ON_CALL_RUN_EXECUTION_STARTED_MESSAGE, ON_CALL_RUN_SCHEDULED_MESSAGE,
};
use ou_delivery_ledger::timing::{self, PageStartMoment, ScheduledSendMoment};
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

pub mod direct_page;
#[cfg(test)]
mod direct_page_and_exec_tests;
#[cfg(test)]
mod log_lines_tests;
mod targets;
mod tested_kind;

pub use direct_page::{
    DirectPageAbout, DirectPageAsk, DirectPageNotPaged, DirectPageNotPagedReason,
    DirectPageOutcome, DirectPagePaged, DirectPageRequest, DirectPageRun, DirectPageTargets,
    DirectPageWorkflow,
};
pub use tested_kind::TestedKind;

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

    /// What it is called inside a sentence.
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident episode",
            Self::AlertEpisode => "alert episode",
            Self::TestPage => "test page",
        }
    }

    /// What it is called at the start of a line, as a label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "Incident Episode",
            Self::AlertEpisode => "Alert Episode",
            Self::TestPage => "Test page",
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

    /// Whether the person of a page in this state may still answer it, while nobody has: its
    /// notifications go out, or have all gone out and its run still pages
    /// (`OnCallPageMerge.isOpen`).
    pub(crate) fn is_open(self, is_run_paging: bool) -> bool {
        match self {
            Self::Scheduled | Self::Started | Self::Executing => true,
            Self::Completed => is_run_paging,
            Self::Error | Self::PassedOn | Self::AlreadyPaged => false,
        }
    }
}

/// The status message of a page its person passed on, and of the run's line saying so
/// (`ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE`, `Types/OnCallDutyPolicy/OnCallPagePassOn.ts`).
pub const PASSED_ON_STATUS_MESSAGE: &str = "Escalated: could not take this page.";

/// What a notification moves on from when its person passes the page on from it: whatever its send
/// or its provider wrote, and never an answer (`PASS_ON_MOVES_ON_FROM` in Node's
/// `OnCallNotificationStatus.ts`, #13929).
pub(crate) const PASS_ON_MOVES_ON_FROM: [&str; 4] = ["Sending", "Sent", "Error", "Not Answered"];

/// What a notification says that its person passed the page on from
/// (`ON_CALL_PAGE_PASSED_ON_DELIVERY_MESSAGE`).
pub(crate) const PASSED_ON_FROM_MESSAGE: &str = "Escalated from this notification.";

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
/// a page refused as it was sent is not the level's last. Behind it, a page again goes on saying
/// why it pages.
pub const PAGING_LEVEL_MESSAGE_START: &str = "Paging level ";

/// A run's status message while it waits out a level none of whose pages was delivered, no
/// level after it having anybody to page.
pub(crate) const NOBODY_LATER_PAGED_MESSAGE: &str =
    "Nobody at a later level could be paged. Waiting before it goes on.";

/// A level that has nobody left whom a page of it can reach, as its run moves on from it at once
/// (`OnCallNotDeliveredLevel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotDeliveredLevel {
    /// Where the run stood when the level's pages were read. A run that is somewhere else by now
    /// was moved on by somebody else.
    pub place: RunPlace,
    /// Whether somebody there escalated their page. The level does not say then that none of its
    /// pages was delivered.
    pub is_escalated: bool,
}

/// What a run says once its first level was paged, there and on every level after it
/// (`ON_CALL_RUN_FIRST_LEVEL_PAGED_MESSAGE`, `OnCallRunStart.ts`).
const RUN_FIRST_LEVEL_PAGED_MESSAGE: &str = "First escalation rule executed...";

/// How a run ends whose levels had nobody to page (`ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE`,
/// `OnCallDutyPolicyRunEnding.ts`).
pub const RUN_NOBODY_NOTIFIED_MESSAGE: &str = "Execution completed, but no one was notified: no escalation rule of this policy had anybody to page. This policy's owners should add responders to its escalation rules, or check who is on call in its schedules.";

/// How a run ends whose levels had somebody to page, and reached none of them: they are away, or
/// nothing gets to them (`ON_CALL_POLICY_RUN_NOBODY_REACHED_MESSAGE`).
pub const RUN_NOBODY_REACHED_MESSAGE: &str = "Execution completed, but no one was notified: nobody this policy pages could be reached. Each person's line says why.";

/// How a run of a policy without a single level ends
/// (`ON_CALL_POLICY_HAS_NO_ESCALATION_RULES_MESSAGE`, `OnCallPageLine.ts`).
pub(crate) const POLICY_HAS_NO_ESCALATION_RULES_MESSAGE: &str =
    "No Escalation Rules in Policy. Please add escalation rules to this policy.";

/// How a run ends that went through everything it had to page with nobody acknowledging: a
/// policy's run past its last rule, and a direct page whose pages are over
/// (`ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE`, `OnCallDutyPolicyRunEnding.ts`).
pub const RUN_WENT_THROUGH_EVERY_RULE_MESSAGE: &str = "Execution completed.";

/// How long a test page waits for an answer before it ends
/// (`ON_CALL_TEST_PAGE_ANSWER_WINDOW_IN_MINUTES`, `OnCallTestPage.ts`).
pub(crate) const TEST_PAGE_ANSWER_MINUTES: i64 = 15;

/// The run of a test page to one person, once it went out (`getOnCallTestPagePagingMessage(1)`).
pub(crate) const TEST_PAGE_SENT_TO_ONE_MESSAGE: &str =
    "Test page sent to 1 person. Waiting for them to acknowledge it.";

/// How a test page to one person ends that could not be sent
/// (`ON_CALL_TEST_PAGE_NOBODY_PAGED_MESSAGE`).
pub(crate) const TEST_PAGE_REACHED_NOBODY_MESSAGE: &str =
    "Test page reached nobody. Each person's line says why.";

/// The run of a test page, once the first level was paged
/// (`ON_CALL_TEST_PAGE_FIRST_LEVEL_PAGED_MESSAGE`).
const TEST_PAGE_SENT_TO_FIRST_LEVEL_MESSAGE: &str =
    "Test page sent to the first escalation level. Waiting for somebody to acknowledge it.";

/// How a test of the first level alone ends that reached nobody there
/// (`ON_CALL_TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE`).
pub(crate) const TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE: &str =
    "Test ended: the first escalation level reached nobody. Each person's line says why.";

/// How a test page ends that nobody answered in time
/// (`ON_CALL_TEST_PAGE_ENDED_UNANSWERED_MESSAGE`).
pub(crate) const TEST_PAGE_ENDED_UNANSWERED_MESSAGE: &str =
    "Test ended: nobody acknowledged it within 15 minutes.";

/// How a test of every level ends that nobody acknowledged
/// (`ON_CALL_TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE`).
pub(crate) const TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE: &str =
    "Test ended: it went through every escalation level and nobody acknowledged it.";

/// What a page says that nothing came of, of a level called `level_name` when a level paged them.
pub(crate) fn page_not_sent_message(level_name: Option<&str>) -> String {
    let on_level = level_name.map(|name| format!(" on level '{name}'"));
    format!(
        "The page to this person{} could not go out.",
        on_level.unwrap_or_default()
    )
}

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

/// The status message of a test page that went out (`ON_CALL_TEST_PAGE_RULES_RAN_MESSAGE`).
pub const TEST_PAGE_RULES_RAN_MESSAGE: &str =
    "Test page: every rule for this severity ran at once.";

/// The status message of a page as it is written, before its rules run: the sentence of a run
/// that is about to start.
pub const PAGE_SCHEDULED_MESSAGE: &str = ON_CALL_RUN_SCHEDULED_MESSAGE;

/// The words of a page's status, as Node writes it in `status` (and in `statusMessage`
/// where the page has none of its own).
pub fn page_status_text(status: UserNotificationExecutionStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|text| text.as_str().map(str::to_string))
        .unwrap_or_default()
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
    /// Human-readable reason / title. Empty for a test page, which is about no record.
    pub trigger_title: String,
    /// Current run status.
    pub status: OnCallDutyPolicyStatus,
    /// Human-readable status message.
    pub status_message: String,
    /// The place of the level the run is on: 0 while it has begun none, for which the database
    /// keeps no place.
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
    /// Until when the run waits, or, once it started after a wait, when it began to page
    /// (`pagingStartsAt`).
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
    /// What a test page stands in for, as [`TestedKind`] writes it
    /// (`OnCallDutyPolicyExecutionLog.testPageRecordKind`).
    #[serde(default)]
    pub test_page_record_kind: Option<String>,
    /// Optional `IncidentSeverity` or `AlertSeverity` UUID a test page stands in for
    /// (`OnCallDutyPolicyExecutionLog.testPageSeverityId`).
    #[serde(default)]
    pub test_page_severity_id: Option<String>,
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
    /// The person who started the run (`triggeredByUserId`): none for a run a record or
    /// OneUptime itself started.
    #[serde(default)]
    pub triggered_by_user_id: Option<String>,
    /// Which page again after an acknowledgement the run is (`pageAgainNumber`); 0 for a run
    /// that is none.
    #[serde(default)]
    pub page_again_number: i32,
}

/// Where a run stands in its escalation. Whoever ends it or moves it on changes this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlace {
    /// Its status.
    pub status: OnCallDutyPolicyStatus,
    /// The level it is on; none before its first.
    pub rule_id: Option<String>,
    /// When that level started, or was claimed.
    pub since: Option<DateTime<Utc>>,
}

impl RunPlace {
    /// Where a run stands that was just taken to be started, as the database answers it: its
    /// level, if it has been on one, and when that started.
    pub(crate) fn taken((rule_id, since): (Option<Uuid>, Option<DateTime<Utc>>)) -> Self {
        Self {
            status: OnCallDutyPolicyStatus::Executing,
            rule_id: rule_id.map(|id| id.to_string()),
            since,
        }
    }
}

impl ExecutionLogRecord {
    /// Whether the run goes on when somebody acknowledges its record, until one of the people
    /// it paged answers it (`isOnCallPageEndedOnlyByAnAnswer`).
    pub(crate) fn ends_only_by_answer(&self) -> bool {
        ends_only_by_answer(RunOrigin {
            page_again_number: self.page_again_number,
            is_observer_page: self.is_observer_page,
            is_started_by_person: self.triggered_by_user_id.is_some(),
            is_started_by_workflow: self.triggered_by_workflow_id.is_some(),
        })
    }

    /// Whether the run is over now that its record is `state`, answered or not
    /// (`OnCallPagePassOn.isRecordAcknowledged`): there is nothing left to escalate.
    pub(crate) fn is_over_with(&self, state: RecordLifecycleState) -> bool {
        match state {
            RecordLifecycleState::Open => false,
            RecordLifecycleState::Acknowledged => !self.ends_only_by_answer(),
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted => true,
        }
    }

    /// The place of the level the run is on, which it keeps when that level is deleted. None
    /// while it has begun no level (`hasOnCallRunStartedALevel`).
    pub(crate) fn level_order(&self) -> Option<i32> {
        let order = self.last_executed_escalation_rule_order;
        (order != 0 || self.last_executed_escalation_rule_id.is_some()).then_some(order)
    }

    /// Where the run stands.
    pub fn place(&self) -> RunPlace {
        RunPlace {
            status: self.status,
            rule_id: self
                .last_executed_escalation_rule_id
                .as_deref()
                .map(str::to_lowercase),
            since: self.last_escalation_rule_executed_at,
        }
    }

    /// Whether it tests the first level of its policy alone (#13876). It pages no other level:
    /// whoever sends it is shown the people of that one.
    fn tests_first_level_only(&self) -> bool {
        self.is_test_page && !self.walks_escalation
    }

    /// Why it pages again, for a page again: "Paging again (1 of 5): ...". It says so on every
    /// level, on its own or behind the level it is paging.
    fn page_again_line(&self) -> Option<String> {
        let start = self.status_message.rfind(PAGE_AGAIN_MESSAGE_START)?;
        (self.page_again_number > 0).then(|| self.status_message[start..].to_string())
    }

    /// Whether its level is being paged, or stopped part way: whoever does that, or goes on with
    /// it, says so when it is done.
    fn is_paging_a_level(&self) -> bool {
        self.last_executed_escalation_rule_id.is_some()
            && self.status_message.starts_with(PAGING_LEVEL_MESSAGE_START)
    }

    /// Until when the run waits, while it does.
    fn waits_until(&self) -> Option<DateTime<Utc>> {
        self.wait_until
            .filter(|_| self.status == OnCallDutyPolicyStatus::Waiting)
    }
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
    /// Whether the line is about the next person in the schedule's rotation, and not about its
    /// on-call person (`isNextInRotation`).
    #[serde(default)]
    pub is_next_in_rotation: bool,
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

impl UserOnCallLogRecord {
    /// Whether it is a page of `user_id` in `run`, or in any run about the record `run` pages
    /// about.
    pub fn is_of_person_in(&self, run: &ExecutionLogRecord, user_id: &str) -> bool {
        self.user_id.eq_ignore_ascii_case(user_id)
            && (self.execution_log_id.eq_ignore_ascii_case(&run.id)
                || (!run.is_test_page
                    && self.record_kind == run.record_kind
                    && self.record_id.eq_ignore_ascii_case(&run.record_id)))
    }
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

/// What a run that only tests a policy stands in for, and who sent it.
#[derive(Debug, Clone)]
pub struct TestRun {
    pub kind: TestedKind,
    pub severity_id: Option<String>,
    pub sent_by_user_id: Option<String>,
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
    /// Somebody took it: answered the page, or took its record.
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
    /// The person is paged as an observer: others respond, and theirs is only to know of it.
    ObserverPage,
}

impl PassOnRefusal {
    /// The refusal as the person reads it, naming neither the record nor who acknowledged it.
    pub(crate) fn sentence(self) -> &'static str {
        match self {
            Self::RecordAcknowledged => {
                "It is already acknowledged, so there is nothing to escalate."
            }
            Self::AlreadyPassedOn => {
                "You escalated it already, so this policy will not page you again for it."
            }
            Self::PageOver => "This page is over: the on-call policy has stopped paging.",
            Self::NotPaged => "You are not being paged about this right now.",
            Self::LevelNotAvailable => "The policy's levels have changed, so nothing was escalated. Escalate again to pick a level.",
            Self::ObserverPage => "You're paged as an observer, so there is nothing to escalate.",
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
    /// The people paged on the target level (`NextRulePaged`), by name. Always a list: the
    /// Dashboard counts them.
    #[serde(default)]
    pub paged_names: Vec<String>,
    /// The people still being paged on this level (`OthersStillPaged`), by name. Always a list.
    #[serde(default)]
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
    /// Who acknowledged the record, when that is why it was not and somebody is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_by_name: Option<String>,
    /// All of it as the person reads it ([`PassOnWords::answer`]), for whoever shows it as it is.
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
            acknowledged_by_name: None,
            sentence: None,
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

/// One person a run pages (`startUserNotificationRuleExecution`).
#[derive(Debug)]
pub(crate) struct PersonToPage<'a> {
    /// Who is paged, and what sent the page to them.
    pub(crate) target: TargetPerson,
    /// The level paging them; none for a direct page.
    pub(crate) rule: Option<&'a EscalationRuleRecord>,
    /// When the level paging them started: a page of it they have had since is this one. None
    /// for a direct page.
    pub(crate) level_started_at: Option<DateTime<Utc>>,
    /// The line the level wrote for them before its paging stopped part way, with no page
    /// behind it yet: this page is that line's.
    pub(crate) line_id: Option<String>,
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
    /// The run ended before their page was written: nobody else of it is paged.
    RunOver,
}

/// Core Wave 4 Escalation Chain Execution Engine.
pub struct EscalationEngine {
    oncall_store: Arc<dyn OnCallStore>,
    dispatcher: Arc<dyn NotificationDispatcher>,
    clock: Arc<dyn DomainClock>,
    /// Where a move and a level are marked while they are under way, for the job that goes on
    /// with what stopped part way.
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for EscalationEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EscalationEngine")
            .field("oncall_store", &self.oncall_store)
            .field("dispatcher", &self.dispatcher)
            .field("clock", &self.clock)
            .finish_non_exhaustive()
    }
}

/// How a run's hold is decided when it is started or scheduled.
#[derive(Debug, Clone)]
enum RuleHoldMode {
    /// Inspect all enabled project on-call rules targeting the policy (default).
    InspectPolicyRules,
    /// Use an explicit hold already computed from the specific rules that matched the record.
    Explicit(Option<PagingHold>),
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

mod actions;
mod execution;
mod level_wait;
mod pass_on_words;

use actions::*;
pub(crate) use actions::{AnsweredPage, TakenBefore, RECORD_LEFT_OPEN_MESSAGE};
pub(crate) use level_wait::{minutes_waited, LevelWait};
pub use pass_on_words::{pass_on_refusal, PassOnReader, PassOnWords};
use targets::{NamedTargets, PagedThrough, SkipReason, SkippedTarget, TargetPerson, TargetStep};
pub(crate) use targets::{
    EMPTY_TEAM_LINE, NOBODY_NEXT_IN_ROTATION_LINE, NOBODY_ON_CALL_IN_SCHEDULE_LINE,
    NOT_A_PROJECT_MEMBER_LINE,
};
