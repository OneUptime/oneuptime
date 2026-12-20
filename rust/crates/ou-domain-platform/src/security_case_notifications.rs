//! Telling people about security cases, as Node's `SecurityCase/SecurityCaseNotifications.ts`
//! does: the queueing its writers call, and the job that sends what they queued
//! (`SecurityCases:SendNotification`).
//!
//! Each notice goes through the notification settings every other event uses - email, SMS,
//! call, push, Telegram, Slack, Microsoft Teams and Mattermost messages to the person, webhooks -
//! as the person chose:
//!
//! - **PriorityReached**: a case opens, or rises, at the priority the person chose (High and
//!   above when they chose none), to everyone who can read it. Once per person: the case keeps
//!   the highest priority people were told about it at (`notifiedSecurityCasePriorityId`),
//!   claimed in one compare-and-set, so a rise is told only to the people whose priority it
//!   newly reaches.
//! - **Assigned**: a case is assigned to the person, or to a team they are on.
//! - **TargetAlert**: a case is about to miss a response target, or misses it
//!   (`security_case_targets`), told to the people on it - or, with nobody on it, to the people
//!   told about cases at its priority. Never held back.
//! - **TaskAssigned**: a task on a case is handed to the person.
//! - **AiHandedOff**: OneUptime AI handed the case to people, and why.
//! - **ApprovalRequested**: a playbook's step waits for somebody to approve it, asked of the
//!   people on the case who may approve it (when nobody on it may, of every member who may),
//!   never of the person whose run it is. Never held back. The approval, with its buttons, goes
//!   to the channels of the project's Security Case rules that want approvals.
//!
//! Each is also posted to the Slack and Microsoft Teams channels of the project's Security Case
//! rules that want it (by its update kind), and the case's feed says who was told
//! (`Notification`). Only people who can read the case are ever told - asked of the same check a
//! read of theirs goes through - nobody is told about what they did themselves, and nobody is
//! told about the setup test's case.
//!
//! Covers all 7 notification kinds (`PriorityReached` including end of OneUptime AI's hold,
//! `Assigned`, `ApprovalRequested` with email evidence and Slack/Microsoft Teams DM approval
//! buttons, `TargetAlert`, `TaskAssigned`, `StepRegressed`, and `AiHandedOff`) as well as
//! browser Web Push persistence (`requireInteraction`) and per-case replacement (`tag`).

use crate::security_block_destinations::find_for_project;
use crate::security_case_ai_hold_words::{
    build_ai_hold_alert_markdown, build_ai_hold_resolved_lines, build_ai_hold_resolved_markdown,
    describe_ai_hold_asked, describe_ai_hold_done, describe_ai_hold_done_line,
    describe_ai_hold_end, held_minutes, is_ai_hold_alerting, is_ai_hold_handed_off,
    is_response_step_of_kind, read_step_check_sentence_from_evidence, word_step_check_sentence,
    AiHoldAction, AiHoldBlock, DescribeAiHoldEndInput,
};
use crate::security_case_targets::{
    describe_target_duration, minutes_left, read_target, CaseTarget, PriorityTargets,
    TargetAlertKind, TargetMoments, TargetState,
};
use crate::security_case_values::{CaseValues, NotificationChoice, StateRow};
use crate::security_data_hooks::common::{holds_any_of, table, worker_job};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_signals::entities::{merge_security_entities, SecurityEntity};
use crate::security_signals::security_case_grouping_key;
use chrono::{DateTime, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::workspace_messaging::{
    PlaybookApproval, PlaybookApprovalDirectMessage, PlaybookApprovalEmailEvidence,
    WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::DbError;
use ou_jobs::EnqueueJob;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_model_hooks::feed::{
    member_name, team_name, user_text, FEED_NOBODY_NAMED, GRAY_500, RED_500, YELLOW_500,
};
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::parse_steps;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::playbook_approval::{
    acts_on_entities, undo_action_of, word_action_text, word_evidence_text, word_target_text,
    word_undo_text, ApprovalEvidence, ApprovalTargetView,
};
use ou_notifications::telephony_config::build_notification_sms;
use ou_security::mitre::describe_mitre_id;
use ou_workers::owner_words::{PUSH_DATA_VAR, PUSH_REQUIRE_INTERACTION_VAR, PUSH_TAG_VAR};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationDeliveryOptions, UserNotificationService, WorkspaceDirectMessageBlocks,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// The job that sends a queued notice (`SECURITY_CASE_NOTIFICATION_JOB`).
pub const SECURITY_CASE_NOTIFICATION_JOB: &str = "SecurityCases:SendNotification";

/// How long a new or raised case waits before people are told: long enough for what opened it
/// to finish around it, so one message describes the case as it stands
/// (`SECURITY_CASE_PRIORITY_NOTIFICATION_DELAY_MS`).
pub const PRIORITY_NOTIFICATION_DELAY: Duration = Duration::from_secs(15);

/// A case first told about this long after it opened says it rose, not that it is new
/// (`NEW_CASE_WINDOW_MS`).
const NEW_CASE_WINDOW_MS: i64 = 60 * 60 * 1000;

/// At most this many entities are named in a message; the rest are counted.
const ENTITY_NAME_LIMIT: usize = 10;

/// At most this many entities are listed in a case's summary (`SUMMARY_ENTITY_LIMIT`).
const SUMMARY_ENTITY_LIMIT: usize = 10;

/// The address the setup test's case is about (`SETUP_TEST_SOURCE_IP`).
pub const SETUP_TEST_SOURCE_IP: &str = "203.0.113.77";

/// `NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_OPENED: &str =
    "Send notification when a security case opens or rises to my chosen priority";
/// `NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_ASSIGNED: &str =
    "Send notification when a security case is assigned to me or to a team I am on";
/// `NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION`.
pub const EVENT_SECURITY_PLAYBOOK_APPROVAL: &str =
    "Send notification when a playbook step on a security case is waiting for my approval";
/// `NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_TARGET: &str =
    "Send notification when a security case is about to miss, or misses, a response target";
/// `NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_TASK_ASSIGNED: &str =
    "Send notification when a task on a security case is assigned to me";
/// `NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_STEP_REGRESSED: &str =
    "Send notification when a step of a security case I am on stops holding";
/// `NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION`.
pub const EVENT_SECURITY_CASE_AI_HANDED_OFF: &str =
    "Send notification when OneUptime AI hands a security case to people";

/// The settings a member is given, email and push on, before they are told
/// (`addSecurityCaseNotificationSettings`).
const SECURITY_CASE_EVENTS: [&str; 7] = [
    EVENT_SECURITY_CASE_OPENED,
    EVENT_SECURITY_CASE_ASSIGNED,
    EVENT_SECURITY_PLAYBOOK_APPROVAL,
    EVENT_SECURITY_CASE_TARGET,
    EVENT_SECURITY_CASE_TASK_ASSIGNED,
    EVENT_SECURITY_CASE_STEP_REGRESSED,
    EVENT_SECURITY_CASE_AI_HANDED_OFF,
];

/// `SecurityCaseFeedEventType.Notification`.
pub const EVENT_NOTIFICATION: &str = "Notification";

const SETTINGS_SENTENCE: &str = "Change these emails in User Settings > Notification Settings.";
const CALL_ENDING: &str =
    "To change these calls go to User Settings in the OneUptime Dashboard. Good bye.";

/// What a notice is (`SecurityCaseNotificationKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    /// A case at somebody's chosen priority.
    PriorityReached,
    /// A case assigned.
    Assigned,
    /// A playbook step waiting for approval.
    ApprovalRequested,
    /// A response target about to be missed, or missed.
    TargetAlert,
    /// A task handed to somebody.
    TaskAssigned,
    /// A Response Plan step that stopped holding.
    StepRegressed,
    /// OneUptime AI handed the case to people.
    AiHandedOff,
}

impl NotificationKind {
    const ALL: [Self; 7] = [
        Self::PriorityReached,
        Self::Assigned,
        Self::ApprovalRequested,
        Self::TargetAlert,
        Self::TaskAssigned,
        Self::StepRegressed,
        Self::AiHandedOff,
    ];

    /// As a job carries it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PriorityReached => "PriorityReached",
            Self::Assigned => "Assigned",
            Self::ApprovalRequested => "ApprovalRequested",
            Self::TargetAlert => "TargetAlert",
            Self::TaskAssigned => "TaskAssigned",
            Self::StepRegressed => "StepRegressed",
            Self::AiHandedOff => "AiHandedOff",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// Why OneUptime AI handed a case to people, in a sentence (`SECURITY_CASE_HAND_OFF_SENTENCES`).
pub fn hand_off_sentence(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "SteeringText" => {
            "Some of the case's data reads like instructions to an AI, so a person has to look at it."
        }
        "HighestPriority" => "The case is at your highest priority, so a person takes it.",
        "ProtectedTarget" => {
            "What its next step acts on is protected, so OneUptime AI will not touch it."
        }
        "BreakerTripped" => {
            "OneUptime AI has acted on its own as often as it may in an hour across your cases."
        }
        "AiOff" => "OneUptime AI is turned off for this project, or for security cases.",
        "NoLlmProvider" => "No LLM provider is set up for OneUptime AI.",
        "OutOfCredits" => "The project is out of AI credits, or reached its daily AI limit.",
        "ProductOff" => {
            "Security Events is switched off on this server, so OneUptime AI stopped working the case."
        }
        "NotLikelyMalicious" => {
            "OneUptime AI's triage could not tell whether the case is real, so a person decides."
        }
        "DidNotHold" => {
            "A step OneUptime AI took does not hold, and it will not try the same again blindly."
        }
        "StepFailed" => "A step OneUptime AI started did not finish.",
        "Declined" => "A person turned down or undid a step OneUptime AI took.",
        "OnlyPeopleCanDo" => "Everything left on the case is a person's to do.",
        "CannotTell" => "OneUptime AI could not tell what to do next.",
        "TakenOver" => "A person took the case over.",
        _ => return None,
    })
}

/// Whether a case's grouping key is the setup test's, whose case nobody is told about and whose
/// targets are never checked (`isSetupTestCase`).
pub fn is_setup_test_grouping_key(grouping_key: &str) -> bool {
    grouping_key == security_case_grouping_key(Some(SETUP_TEST_SOURCE_IP), "")
}

// ---------- Queueing: what the case's writers call ----------

/// A notice for the worker queue: `data`, due after `delay`, never two the same
/// (`SecurityCaseNotifications.enqueue`: a job id of its own each time).
fn notification_job(data: Value, delay: Duration) -> EnqueueJob {
    worker_job(SECURITY_CASE_NOTIFICATION_JOB, data, delay, None)
}

/// The case opened, or its priority went up: tell the people whose chosen priority it reaches,
/// a moment from now; `actor` opened or raised it, and is not told (`caseReachedPriority`).
pub fn case_reached_priority_job(
    project_id: &str,
    case_id: &str,
    actor: Option<&str>,
) -> EnqueueJob {
    let mut data = Map::new();
    data.insert(
        "kind".into(),
        json!(NotificationKind::PriorityReached.as_str()),
    );
    data.insert("projectId".into(), json!(project_id));
    data.insert("securityCaseId".into(), json!(case_id));
    if let Some(actor) = actor.filter(|actor| !actor.is_empty()) {
        data.insert("actorUserId".into(), json!(actor));
    }
    notification_job(Value::Object(data), PRIORITY_NOTIFICATION_DELAY)
}

/// OneUptime AI's hold of a new case's alerts ended (`SecurityCaseNotifications.aiHoldEnded`):
/// sends immediately (no rollup wait, since it already waited).
pub fn ai_hold_ended_job(project_id: &str, case_id: &str, actor: Option<&str>) -> EnqueueJob {
    let mut data = Map::new();
    data.insert(
        "kind".into(),
        json!(NotificationKind::PriorityReached.as_str()),
    );
    data.insert("projectId".into(), json!(project_id));
    data.insert("securityCaseId".into(), json!(case_id));
    if let Some(actor) = actor.filter(|actor| !actor.is_empty()) {
        data.insert("actorUserId".into(), json!(actor));
    }
    notification_job(Value::Object(data), Duration::ZERO)
}

/// The case was assigned to a user, a team, or both; `actor` made the change, `playbook_name`
/// when a playbook did. None when it was assigned to neither (`caseAssigned`).
pub fn case_assigned_job(
    project_id: &str,
    case_id: &str,
    user_id: Option<&str>,
    team_id: Option<&str>,
    actor: Option<&str>,
    playbook_name: Option<&str>,
) -> Option<EnqueueJob> {
    let user_id = user_id.filter(|id| !id.is_empty());
    let team_id = team_id.filter(|id| !id.is_empty());
    if user_id.is_none() && team_id.is_none() {
        return None;
    }
    let mut data = Map::new();
    data.insert("kind".into(), json!(NotificationKind::Assigned.as_str()));
    data.insert("projectId".into(), json!(project_id));
    data.insert("securityCaseId".into(), json!(case_id));
    for (key, value) in [
        ("userId", user_id),
        ("teamId", team_id),
        ("actorUserId", actor.filter(|a| !a.is_empty())),
        ("playbookName", playbook_name.filter(|n| !n.is_empty())),
    ] {
        if let Some(value) = value {
            data.insert(key.into(), json!(value));
        }
    }
    Some(notification_job(Value::Object(data), Duration::ZERO))
}

/// The task `task_id` was handed to `user_id` by `actor`; None when they took it themselves, whom
/// nobody has to tell (`taskAssigned`).
pub fn task_assigned_job(
    project_id: &str,
    case_id: &str,
    task_id: &str,
    user_id: &str,
    actor: Option<&str>,
) -> Option<EnqueueJob> {
    let actor = actor.filter(|actor| !actor.is_empty());
    if actor.is_some_and(|actor| actor.eq_ignore_ascii_case(user_id)) {
        return None;
    }
    let mut data = json!({
        "kind": NotificationKind::TaskAssigned.as_str(),
        "projectId": project_id,
        "securityCaseId": case_id,
        "taskId": task_id,
        "userId": user_id,
    });
    if let Some(actor) = actor {
        data["actorUserId"] = json!(actor);
    }
    Some(notification_job(data, Duration::ZERO))
}

/// A step of the playbook run `run_id` waits for somebody to approve it (`approvalRequested`).
pub fn approval_requested_job(project_id: Uuid, case_id: Uuid, run_id: Uuid) -> EnqueueJob {
    notification_job(
        json!({
            "kind": NotificationKind::ApprovalRequested.as_str(),
            "projectId": project_id.to_string(),
            "securityCaseId": case_id.to_string(),
            "runId": run_id.to_string(),
        }),
        Duration::ZERO,
    )
}

/// A case is about to miss a response target, or missed it (`targetAlert`).
pub fn target_alert_job(
    project_id: Uuid,
    case_id: Uuid,
    target: CaseTarget,
    kind: TargetAlertKind,
) -> EnqueueJob {
    notification_job(
        json!({
            "kind": NotificationKind::TargetAlert.as_str(),
            "projectId": project_id.to_string(),
            "securityCaseId": case_id.to_string(),
            "target": target.as_str(),
            "alertKind": kind.as_str(),
        }),
        Duration::ZERO,
    )
}

/// OneUptime AI handed a case to people (`SecurityCaseNotifications.aiHandedOff`).
pub fn ai_handed_off_job(project_id: Uuid, case_id: Uuid, reason: &str) -> EnqueueJob {
    notification_job(
        json!({
            "kind": NotificationKind::AiHandedOff.as_str(),
            "projectId": project_id.to_string(),
            "securityCaseId": case_id.to_string(),
            "reason": reason,
        }),
        Duration::ZERO,
    )
}

/// A Response Plan step that OneUptime verified stopped holding
/// (`SecurityCaseNotifications.stepRegressed`).
pub fn step_regressed_job(
    project_id: Uuid,
    case_id: Uuid,
    step_key: &str,
    step_title: &str,
) -> EnqueueJob {
    notification_job(
        json!({
            "kind": NotificationKind::StepRegressed.as_str(),
            "projectId": project_id.to_string(),
            "securityCaseId": case_id.to_string(),
            "stepKey": step_key,
            "stepTitle": step_title,
        }),
        Duration::ZERO,
    )
}

// ---------- The job ----------

/// What a run of the job did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRun {
    /// The people told.
    pub notified: Vec<Uuid>,
    /// What it did, in a sentence.
    pub summary: String,
}

impl NotificationRun {
    fn told(kind: NotificationKind, notified: Vec<Recipient>) -> Self {
        let count = notified.len();
        Self {
            notified: notified.into_iter().map(|r| r.user_id).collect(),
            summary: format!("{}: notified {}", kind.as_str(), people(count)),
        }
    }

    fn dropped(why: &str) -> Self {
        Self {
            notified: Vec::new(),
            summary: why.to_string(),
        }
    }
}

/// A job's own words, read back: an id (`readId`).
fn read_id(data: &Value, key: &str) -> Option<Uuid> {
    data.get(key)
        .and_then(Value::as_str)
        .and_then(|value| Uuid::try_parse(value).ok())
}

/// A job's own words, read back: text, when there is some (`readText`).
fn read_text<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// Sends one queued notice (`runJob`). A job without its project or case, or of a kind nobody
/// knows, is dropped, as Node drops it.
pub async fn run_job(deps: &ExecutorDeps, data: &Value) -> Result<NotificationRun, String> {
    let notifications = UserNotificationService::from_executor_deps(deps);
    run_job_with_notifications(deps, notifications, data).await
}

/// [`run_job`] with a caller-supplied [`UserNotificationService`] (so tests can point Slack,
/// Microsoft Teams, and Browser Web Push clients at local mock HTTP servers).
pub async fn run_job_with_notifications(
    deps: &ExecutorDeps,
    notifications: UserNotificationService,
    data: &Value,
) -> Result<NotificationRun, String> {
    let (Some(project_id), Some(case_id)) =
        (read_id(data, "projectId"), read_id(data, "securityCaseId"))
    else {
        tracing::warn!(
            "SecurityCaseNotifications: a notification job without its project or case was dropped."
        );
        return Ok(NotificationRun::dropped(
            "A notification job without its project or case was dropped.",
        ));
    };
    let Some(kind) = read_text(data, "kind").and_then(NotificationKind::from_value) else {
        let kind = data.get("kind").map(Value::to_string).unwrap_or_default();
        tracing::warn!(
            "SecurityCaseNotifications: a notification job of an unknown kind ({kind}) was dropped."
        );
        return Ok(NotificationRun::dropped(&format!(
            "A notification job of an unknown kind ({kind}) was dropped."
        )));
    };
    let notifier = Notifier::with_notifications(deps, notifications).await;
    let ids = CaseIds {
        project_id,
        case_id,
    };
    let notified = match kind {
        NotificationKind::PriorityReached => {
            notifier
                .notify_priority_reached(ids, read_id(data, "actorUserId"))
                .await?
        }
        NotificationKind::Assigned => {
            notifier
                .notify_assigned(
                    ids,
                    read_id(data, "userId"),
                    read_id(data, "teamId"),
                    read_id(data, "actorUserId"),
                    read_text(data, "playbookName"),
                )
                .await?
        }
        NotificationKind::TargetAlert => {
            let target = read_text(data, "target").and_then(CaseTarget::from_value);
            let alert = read_text(data, "alertKind").and_then(TargetAlertKind::from_value);
            match (target, alert) {
                (Some(target), Some(alert)) => {
                    notifier.notify_target_alert(ids, target, alert).await?
                }
                _ => Vec::new(),
            }
        }
        NotificationKind::TaskAssigned => {
            match (read_id(data, "taskId"), read_id(data, "userId")) {
                (Some(task_id), Some(user_id)) => {
                    notifier
                        .notify_task_assigned(ids, task_id, user_id, read_id(data, "actorUserId"))
                        .await?
                }
                _ => Vec::new(),
            }
        }
        NotificationKind::AiHandedOff => {
            match read_text(data, "reason").and_then(hand_off_sentence) {
                Some(reason) => notifier.notify_ai_handed_off(ids, reason).await?,
                None => Vec::new(),
            }
        }
        NotificationKind::ApprovalRequested => match read_id(data, "runId") {
            Some(run_id) => notifier.notify_approval_requested(ids, run_id).await?,
            None => Vec::new(),
        },
        NotificationKind::StepRegressed => {
            match (read_text(data, "stepKey"), read_text(data, "stepTitle")) {
                (Some(step_key), Some(step_title)) => {
                    notifier
                        .notify_step_regressed(ids, step_key, step_title)
                        .await?
                }
                _ => Vec::new(),
            }
        }
    };
    Ok(NotificationRun::told(kind, notified))
}

#[derive(Debug, Clone, Copy)]
struct CaseIds {
    project_id: Uuid,
    case_id: Uuid,
}

/// Somebody a notice may go to (`SecurityCaseRecipient`): their account as OneUptime read it,
/// which a line names them by, and their own time zone and clock.
#[derive(Debug, Clone)]
struct Recipient {
    user_id: Uuid,
    name: Option<String>,
    email: Option<String>,
    timezone: Option<String>,
    clock_format: Option<String>,
}

/// A person's setting for one event, as far as who is told reads it.
#[derive(Debug, Clone, Copy)]
struct Setting {
    minimum_priority_id: Option<Uuid>,
    has_channel_on: bool,
}

/// What every message about a case says about it (`SecurityCaseMessageFacts`).
#[derive(Debug, Clone)]
struct Facts {
    case_id: Uuid,
    project_id: Uuid,
    number: String,
    title: String,
    priority: String,
    priority_color: String,
    is_critical: bool,
    status: String,
    source: String,
    assignee: String,
    entities: Vec<SecurityEntity>,
    mitre_tactics: Vec<String>,
    detection_count: i64,
    project_name: String,
    url: String,
    description_html: String,
}

/// What one notice says, in every form a person may receive it (`SecurityCaseMessage`).
#[derive(Debug, Clone)]
struct Message {
    event_type: &'static str,
    subject: String,
    template: &'static str,
    email_vars: Map<String, Value>,
    sms: String,
    call: String,
    push_title: String,
    push_body: String,
    push_type: &'static str,
    require_interaction: bool,
    force_immediate: bool,
}

/// What a held case says when OneUptime AI's hold ends (`aiHold` arg of `buildPriorityReachedMessage`).
#[derive(Debug, Clone)]
struct AiHoldNotice {
    reason: String,
    done: Vec<String>,
}

/// A case as the job reads it (`readCase`).
#[derive(Debug, Clone)]
struct CaseRow {
    id: Uuid,
    project_id: Uuid,
    number: Option<String>,
    title: Option<String>,
    description: Option<String>,
    priority_id: Option<Uuid>,
    notified_priority_id: Option<Uuid>,
    status_id: Option<Uuid>,
    source: Option<String>,
    entities: Option<Value>,
    mitre_tactics: Option<Value>,
    detection_count: Option<i64>,
    assigned_to_user_id: Option<Uuid>,
    assigned_to_team_id: Option<Uuid>,
    grouping_key: Option<String>,
    created_at: Option<DateTime<Utc>>,
    moments: TargetMoments,
    ai_hold_outcome: Option<String>,
    ai_hold_ended_at: Option<DateTime<Utc>>,
    ai_hold_ended_by_user_id: Option<Uuid>,
    ai_hand_off_reason: Option<String>,
    ai_verdict: Option<String>,
    ai_took_case_at: Option<DateTime<Utc>>,
}

impl CaseRow {
    fn is_setup_test(&self) -> bool {
        self.grouping_key
            .as_deref()
            .is_some_and(is_setup_test_grouping_key)
    }
}

/// "1 person", "3 people".
fn people(count: usize) -> String {
    format!("{count} {}", if count == 1 { "person" } else { "people" })
}

/// "a1 (IP), a2 (Host), and 3 more": what a message names a case's entities by
/// (`describeEntities`).
fn describe_entities(entities: &[SecurityEntity]) -> String {
    let shown: Vec<String> = entities
        .iter()
        .take(ENTITY_NAME_LIMIT)
        .map(|entity| format!("{} ({})", entity.value, entity.entity_type))
        .collect();
    let more = entities.len().saturating_sub(shown.len());
    format!(
        "{}{}",
        shown.join(", "),
        if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        }
    )
}

/// The case's own rows of its emails (`getCaseEmailVars`).
fn case_email_vars(facts: &Facts) -> Map<String, Value> {
    let mut vars = Map::new();
    let mut set = |key: &str, value: String| {
        vars.insert(key.to_string(), Value::String(value));
    };
    set("caseNumber", facts.number.clone());
    set("caseTitle", facts.title.clone());
    set("casePriority", facts.priority.clone());
    set("caseStatus", facts.status.clone());
    set("caseSource", facts.source.clone());
    set("caseAssignee", facts.assignee.clone());
    set("caseEntities", describe_entities(&facts.entities));
    set(
        "caseMitreTactics",
        facts
            .mitre_tactics
            .iter()
            .map(|tactic| describe_mitre_id(tactic))
            .collect::<Vec<_>>()
            .join(", "),
    );
    set("caseDescription", facts.description_html.clone());
    set("caseViewLink", facts.url.clone());
    set("projectName", facts.project_name.clone());
    set("priorityBadgeText", facts.priority.clone());
    for (name, value) in
        ou_notifications::email_color::template_variables("priority", Some(&facts.priority_color))
    {
        vars.insert(name, Value::String(value));
    }
    vars
}

/// The case in a few lines, as the notices say it.
fn case_summary_markdown(facts: &Facts) -> MarkdownText {
    security_case_summary_markdown(&CaseSummary {
        number: &facts.number,
        title: &facts.title,
        url: &facts.url,
        priority: &facts.priority,
        status: &facts.status,
        assignee: (facts.assignee != "Unassigned").then_some(facts.assignee.as_str()),
        detection_count: facts.detection_count,
        entities: &facts.entities,
        mitre_tactics: &facts.mitre_tactics,
    })
}

/// A case, as its summary says it (`SecurityCaseSummaryInput`).
#[derive(Debug, Clone, Copy)]
pub struct CaseSummary<'a> {
    /// Its number, as the project writes it.
    pub number: &'a str,
    /// Its title.
    pub title: &'a str,
    /// Its page; empty for none.
    pub url: &'a str,
    /// Its priority, as the project names it.
    pub priority: &'a str,
    /// Its status, as the project names it.
    pub status: &'a str,
    /// Who it is assigned to, when anybody is.
    pub assignee: Option<&'a str>,
    /// How many detections it holds.
    pub detection_count: i64,
    /// The users, hosts and addresses it is about.
    pub entities: &'a [SecurityEntity],
    /// Its MITRE ATT&CK tactics.
    pub mitre_tactics: &'a [String],
}

/// The case in a few lines, for an email, a Slack or Teams post, or a note
/// (`securityCaseSummaryMarkdown`).
pub fn security_case_summary_markdown(facts: &CaseSummary<'_>) -> MarkdownText {
    let mut lines: Vec<MarkdownText> = Vec::new();
    lines.push(if facts.url.is_empty() {
        FeedMarkdown::builder()
            .lit("**")
            .text(facts.number)
            .lit("** ")
            .text(facts.title)
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("**[")
            .text(facts.number)
            .lit("](")
            .text(facts.url)
            .lit(")** ")
            .text(facts.title)
            .build()
    });
    let assigned = match facts.assignee {
        None => FeedMarkdown::as_markdown("Unassigned"),
        Some(assignee) => FeedMarkdown::builder()
            .lit("Assigned to **")
            .text(assignee)
            .lit("**")
            .build(),
    };
    lines.push(
        FeedMarkdown::builder()
            .lit("Priority **")
            .text(facts.priority)
            .lit("** · Status **")
            .text(facts.status)
            .lit("** · ")
            .markdown(&assigned)
            .build(),
    );
    let detections = format!(
        "{} detection{}",
        facts.detection_count,
        if facts.detection_count == 1 { "" } else { "s" }
    );
    lines.push(FeedMarkdown::builder().text(&detections).build());
    if !facts.entities.is_empty() {
        let shown: Vec<MarkdownText> = facts
            .entities
            .iter()
            .take(SUMMARY_ENTITY_LIMIT)
            .map(|entity| {
                let code = FeedMarkdown::code(&entity.value);
                FeedMarkdown::builder()
                    .markdown(&code)
                    .lit(" (")
                    .text(&entity.entity_type)
                    .lit(")")
                    .build()
            })
            .collect();
        let more = facts.entities.len().saturating_sub(shown.len());
        let args: Vec<MarkdownArg<'_>> = shown.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        let more_text = more.to_string();
        let line = if more > 0 {
            FeedMarkdown::builder()
                .lit("Entities: ")
                .markdown(&joined)
                .lit(", and ")
                .text(&more_text)
                .lit(" more")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("Entities: ")
                .markdown(&joined)
                .build()
        };
        lines.push(line);
    }
    if !facts.mitre_tactics.is_empty() {
        let described: Vec<String> = facts
            .mitre_tactics
            .iter()
            .map(|tactic| describe_mitre_id(tactic))
            .collect();
        let args: Vec<MarkdownArg<'_>> = described.iter().map(MarkdownArg::from).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        lines.push(
            FeedMarkdown::builder()
                .lit("MITRE ATT&CK: ")
                .markdown(&joined)
                .build(),
        );
    }
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n\n")
}

/// What happened, then the case in a few lines, for Slack and Microsoft Teams
/// (`buildChannelMarkdown`).
fn channel_markdown(headline: &MarkdownText, facts: &Facts) -> String {
    let summary = case_summary_markdown(facts);
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(headline),
            MarkdownArg::Markdown(&summary),
        ],
        "\n\n",
    )
    .into_string()
}

/// What people are told when a case opens at their priority, or rises to it
/// (`buildPriorityReachedMessage`).
fn priority_reached_message(
    facts: &Facts,
    is_new: bool,
    minimum: &NotificationChoice,
    ai_hold: Option<&AiHoldNotice>,
) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let headline = if is_new {
        format!("New {priority} security case {number}")
    } else {
        format!("Security case {number} is now {priority}")
    };
    let done_line = ai_hold
        .map(|hold| describe_ai_hold_done_line(&hold.done))
        .unwrap_or_default();
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("Security Case {number}: {title}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match ai_hold {
            Some(hold) => format!(
                "A new {priority} security case opened in {}. {}",
                facts.project_name, hold.reason
            ),
            None if is_new => format!(
                "A new {priority} security case opened in {}. Nobody may be on it yet.",
                facts.project_name
            ),
            None => format!(
                "This security case in {} is now {priority}.",
                facts.project_name
            ),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(format!(
            "You can see this project's security cases, and you are told about cases at your chosen priority: {}. Change it in User Settings > Notification Settings.",
            minimum.describe()
        )),
    );
    if let Some(hold) = ai_hold {
        vars.insert("aiHoldReason".into(), json!(hold.reason));
        if !done_line.is_empty() {
            vars.insert("aiHoldDone".into(), json!(done_line));
        }
    }
    Message {
        event_type: EVENT_SECURITY_CASE_OPENED,
        subject: if is_new {
            format!("[{number}] New {priority} security case: {title}")
        } else {
            format!("[{number}] Security case is now {priority}: {title}")
        },
        template: "SecurityCaseOpened.hbs",
        email_vars: vars,
        sms: build_notification_sms(&match ai_hold {
            Some(hold) => format!("New {priority} security case {number}: {title}. {}", hold.reason),
            None if is_new => format!("New {priority} security case {number}: {title}."),
            None => format!("Security case {number} is now {priority}: {title}."),
        }),
        call: match ai_hold {
            Some(hold) => format!(
                "This is a message from OneUptime. {headline}: {title}. {} Open OneUptime to look into it. {CALL_ENDING}",
                hold.reason
            ),
            None => format!(
                "This is a message from OneUptime. {headline}: {title}. Open OneUptime to look into it. {CALL_ENDING}"
            ),
        },
        push_title: headline,
        push_body: match ai_hold {
            Some(hold) => format!("{title}: {}", hold.reason),
            None => format!("{title} ({})", facts.project_name),
        },
        push_type: "security-case-opened",
        require_interaction: facts.is_critical,
        // A Critical case is never held back in an email rollup, nor one that waited for OneUptime AI.
        force_immediate: facts.is_critical || ai_hold.is_some(),
    }
}

/// What a person is told when a case is assigned to them, or to a team they are on
/// (`buildAssignedMessage`).
fn assigned_message(facts: &Facts, team_name: Option<&str>, assigned_by: Option<&str>) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let to_whom = team_name.unwrap_or("you");
    let assigned_to = team_name.map_or_else(
        || "you".to_string(),
        |team| format!("{team}, a team you are on"),
    );
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("Security Case {number}: {title}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match assigned_by {
            Some(by) => format!("{by} assigned this {priority} security case to {assigned_to}."),
            None => format!("This {priority} security case was assigned to {assigned_to}."),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(match team_name {
            Some(team) => format!(
                "You are on {team}, the team this case is assigned to. {SETTINGS_SENTENCE}"
            ),
            None => format!("This case was assigned to you. {SETTINGS_SENTENCE}"),
        }),
    );
    Message {
        event_type: EVENT_SECURITY_CASE_ASSIGNED,
        subject: format!("[{number}] Security case assigned to {to_whom}: {title}"),
        template: "SecurityCaseAssigned.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number} ({priority}) is assigned to {to_whom}: {title}."
        )),
        call: format!(
            "This is a message from OneUptime. Security case {number}, priority {priority}, is assigned to {to_whom}: {title}. {CALL_ENDING}"
        ),
        push_title: format!("Security case {number} assigned to {to_whom}"),
        push_body: format!("{priority}: {title}"),
        push_type: "security-case-assigned",
        require_interaction: facts.is_critical,
        force_immediate: facts.is_critical,
    }
}

/// Why a person hears about a target: on the case, or watching its priority
/// (`SecurityCaseTargetAudience`).
#[derive(Debug, Clone)]
struct TargetAudience {
    is_on_case: bool,
    team_name: Option<String>,
    minimum: Option<NotificationChoice>,
}

/// A target alert's own facts.
#[derive(Debug, Clone, Copy)]
struct TargetFacts {
    target: CaseTarget,
    alert: TargetAlertKind,
    due_at: DateTime<Utc>,
    target_in_minutes: Option<i64>,
    now: DateTime<Utc>,
}

/// "Acknowledge", "Contain": a target as a row of an email names it.
fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// What a person is told when a case is about to miss a response target, or misses it: which
/// target, how long it was, when it is due - in their own time zone, on their own clock - and
/// why they are the one told (`buildTargetAlertMessage`).
fn target_alert_message(
    facts: &Facts,
    target: &TargetFacts,
    audience: &TargetAudience,
    recipient: &Recipient,
) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let verb = target.target.verb();
    let is_missed = target.alert == TargetAlertKind::Missed;
    let target_duration = target.target_in_minutes.map(describe_target_duration);
    let time_left = describe_target_duration(minutes_left(target.due_at, target.now));
    let what = if is_missed {
        format!("missed its {verb} target")
    } else {
        format!("is about to miss its {verb} target")
    };
    let of_duration = target_duration
        .as_deref()
        .map(|duration| format!(" of {duration}"))
        .unwrap_or_default();
    let lead = match (target.target, is_missed) {
        (CaseTarget::Acknowledge, true) => format!(
            "Nobody has taken this {priority} security case on, and it missed its acknowledge target{of_duration}."
        ),
        (CaseTarget::Acknowledge, false) => format!(
            "Nobody has taken this {priority} security case on yet, and its acknowledge target is due in {time_left}."
        ),
        (CaseTarget::Contain, true) => format!(
            "This {priority} security case is not contained yet, and it missed its contain target{of_duration}."
        ),
        (CaseTarget::Contain, false) => format!(
            "This {priority} security case is not contained yet, and its contain target is due in {time_left}."
        ),
    };
    let reason = if audience.is_on_case {
        match &audience.team_name {
            Some(team) => {
                format!("You are on {team}, the team this case is assigned to. {SETTINGS_SENTENCE}")
            }
            None => format!("This case is assigned to you. {SETTINGS_SENTENCE}"),
        }
    } else {
        match &audience.minimum {
            Some(minimum) => format!(
                "Nobody is on this case yet, and you are told about cases at your chosen priority: {}. {SETTINGS_SENTENCE}",
                minimum.describe()
            ),
            None => format!(
                "Nobody is on this case yet, and you are told about cases at its priority. {SETTINGS_SENTENCE}"
            ),
        }
    };
    let zones: Vec<&str> = recipient.timezone.as_deref().into_iter().collect();
    let due_time = ou_workers::node_dates::dates_in_timezones(
        target.due_at,
        &zones,
        ou_workers::node_dates::prefers_twelve_hour(recipient.clock_format.as_deref()),
    )
    .join("<br/>");
    let mut vars = case_email_vars(facts);
    vars.insert("emailTitle".into(), json!(format!("{number} {what}")));
    vars.insert("leadSentence".into(), json!(lead));
    vars.insert("reasonSentence".into(), json!(reason));
    vars.insert(
        "targetText".into(),
        json!(match &target_duration {
            Some(duration) => format!("{} within {duration}", capitalize(verb)),
            None => capitalize(verb),
        }),
    );
    vars.insert("dueTime".into(), json!(due_time));
    Message {
        event_type: EVENT_SECURITY_CASE_TARGET,
        subject: if is_missed {
            format!("[{number}] Missed its {verb} target: {title}")
        } else {
            format!("[{number}] About to miss its {verb} target: {title}")
        },
        template: "SecurityCaseTargetDue.hbs",
        email_vars: vars,
        sms: build_notification_sms(&if is_missed {
            format!("Security case {number} ({priority}) missed its {verb} target: {title}.")
        } else {
            format!(
                "Security case {number} ({priority}) is about to miss its {verb} target, {time_left} left: {title}."
            )
        }),
        call: if is_missed {
            format!(
                "This is a message from OneUptime. Security case {number}, priority {priority}, missed its {verb} target: {title}. Open OneUptime to work it. {CALL_ENDING}"
            )
        } else {
            format!(
                "This is a message from OneUptime. Security case {number}, priority {priority}, is about to miss its {verb} target, with {time_left} left: {title}. Open OneUptime to work it. {CALL_ENDING}"
            )
        },
        push_title: format!("{number} {what}"),
        push_body: if is_missed {
            format!("{priority}: {title}")
        } else {
            format!("{time_left} left. {priority}: {title}")
        },
        push_type: "security-case-target",
        require_interaction: true,
        // A deadline: never held back.
        force_immediate: true,
    }
}

/// What a person is told when a task on a case is handed to them (`buildTaskAssignedMessage`).
fn task_assigned_message(
    facts: &Facts,
    task_title: &str,
    assigned_by: Option<&str>,
    tasks_url: &str,
) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert("caseViewLink".into(), json!(tasks_url));
    vars.insert(
        "emailTitle".into(),
        json!(format!("Task for you on {number}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match assigned_by {
            Some(by) => format!("{by} assigned you a task on this {priority} security case."),
            None => format!("You have a task on this {priority} security case."),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(format!(
            "A task on this case was assigned to you. {SETTINGS_SENTENCE}"
        )),
    );
    vars.insert("taskTitle".into(), json!(task_title));
    Message {
        event_type: EVENT_SECURITY_CASE_TASK_ASSIGNED,
        subject: format!("[{number}] Task for you: {task_title}"),
        template: "SecurityCaseTaskAssigned.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Task for you on security case {number}: {task_title}."
        )),
        call: format!(
            "This is a message from OneUptime. You have a task on security case {number}, priority {priority}: {task_title}. {CALL_ENDING}"
        ),
        push_title: format!("Task for you on {number}"),
        push_body: task_title.to_string(),
        push_type: "security-case-task-assigned",
        require_interaction: false,
        force_immediate: facts.is_critical,
    }
}

/// What a person is told when a step of a case's Response Plan that OneUptime saw done stops
/// holding (`buildStepRegressedMessage`).
fn step_regressed_message(
    facts: &Facts,
    line: &str,
    step_title: &str,
    is_on_case: bool,
) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("A step stopped holding on {number}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(format!(
            "A step of this {priority} security case's Response Plan that OneUptime saw done is not holding any more."
        )),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(if is_on_case {
            format!("You are on this case. {SETTINGS_SENTENCE}")
        } else {
            format!(
                "Nobody is on this case, and you are told about cases at its priority. {SETTINGS_SENTENCE}"
            )
        }),
    );
    vars.insert("evidenceLine".into(), json!(line));
    vars.insert("stepTitle".into(), json!(step_title));
    Message {
        event_type: EVENT_SECURITY_CASE_STEP_REGRESSED,
        subject: format!("[{number}] A step stopped holding: {line}"),
        template: "SecurityCaseStepRegressed.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number}: a step stopped holding. {line}"
        )),
        call: format!(
            "This is a message from OneUptime. A step of security case {number}, priority {priority}, stopped holding. {line} {CALL_ENDING}"
        ),
        push_title: format!("A step stopped holding on {number}"),
        push_body: line.to_string(),
        push_type: "security-case-step-regressed",
        require_interaction: facts.is_critical,
        force_immediate: true,
    }
}

/// "step 2 (Block the address)": the step of `steps` at `index`, as a notice names it - its
/// number alone when the run no longer has it (`describeStep`).
fn describe_step(steps: Option<&Value>, index: usize) -> String {
    let steps = parse_steps(steps, playbook_action).unwrap_or_default();
    match steps.get(index) {
        Some(step) => format!("step {} ({})", index + 1, step.action.title),
        None => format!("step {}", index + 1),
    }
}

/// How a run started, when no person started it, for the approval email's "Started" row
/// (`describeRunTrigger`).
fn describe_run_trigger(trigger: &str) -> &'static str {
    match trigger {
        "Case Opened" => "Automatically, when the case opened",
        "Detection Added" => "Automatically, for a new detection",
        "Triaged as Likely Malicious" => {
            "Automatically, when AI triage read the case as Likely Malicious"
        }
        "OneUptime AI" => "By OneUptime AI, which is working the case",
        "Automatic Response" => "Automatically, by an automatic response policy",
        _ => "By hand",
    }
}

/// A playbook's step that waits for somebody to approve it, as its notice says it.
#[derive(Debug, Clone)]
struct WaitingStep {
    /// "step 2 (Add tasks)".
    description: String,
    /// What the step does.
    title: String,
    playbook: String,
    started_by: String,
    /// What the step would act on.
    targets: Vec<String>,
    /// Where the email's button and the push open: the case's playbook runs.
    approval_url: String,
}

/// What a person who may approve a playbook's step is told when it waits for them: the run does
/// nothing until somebody approves or rejects it, so it is never held back. The email's button
/// opens the approval on the case and decides nothing: a mail scanner follows every link
/// (`buildApprovalRequestedMessage`).
fn approval_requested_message(
    facts: &Facts,
    waiting: &WaitingStep,
    evidence: Option<&PlaybookApprovalEmailEvidence>,
    is_on_case: bool,
    product: &str,
) -> Message {
    let number = &facts.number;
    let (step, playbook) = (&waiting.description, &waiting.playbook);
    let targets = waiting.targets.join(", ");
    let mut vars = case_email_vars(facts);
    let reason = if is_on_case {
        "You can approve playbook steps, and this case is assigned to you or to a team you are on."
    } else {
        "You can approve playbook steps, and nobody the case is assigned to can."
    };
    let step_targets = evidence
        .filter(|e| !e.targets.is_empty())
        .map(|e| e.targets.join("; "))
        .unwrap_or_else(|| targets.clone());
    let approval_action = evidence
        .map(|e| e.action.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| waiting.title.clone());
    let approval_left_alone = evidence
        .map(|e| e.left_alone.join("; "))
        .unwrap_or_default();
    let approval_evidence = evidence.map(|e| e.evidence.join(" ")).unwrap_or_default();
    let approval_undo = evidence
        .map(|e| e.undo.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Cannot be undone from {product}."));
    let approval_url = evidence
        .map(|e| e.approval_url.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| waiting.approval_url.clone());
    for (key, value) in [
        ("emailTitle", format!("Approval needed: {playbook}")),
        (
            "leadSentence",
            format!("Playbook {playbook} is waiting for someone to approve {step} on security case {number}. The run does nothing until somebody approves or rejects it on the case."),
        ),
        ("reasonSentence", format!("{reason} {SETTINGS_SENTENCE}")),
        ("playbookName", playbook.clone()),
        ("stepDescription", step.clone()),
        ("stepTargets", step_targets),
        ("startedBy", waiting.started_by.clone()),
        ("approvalAction", approval_action),
        ("approvalLeftAlone", approval_left_alone),
        ("approvalEvidence", approval_evidence),
        ("approvalUndo", approval_undo),
        ("caseViewLink", approval_url),
    ] {
        vars.insert(key.to_string(), Value::String(value));
    }
    let on = if targets.is_empty() {
        String::new()
    } else {
        format!(" on {targets}")
    };
    Message {
        event_type: EVENT_SECURITY_PLAYBOOK_APPROVAL,
        subject: format!("[{number}] Approval needed: {playbook}, {step}"),
        template: "SecurityPlaybookApprovalRequested.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Approval needed on security case {number}: playbook {playbook}, {step}{on}."
        )),
        call: format!(
            "This is a message from OneUptime. Playbook {playbook} is waiting for your approval on security case {number}: {}. {CALL_ENDING}",
            facts.title
        ),
        push_title: format!("Approval needed: {playbook}"),
        push_body: format!("{step} on {number}: {}", facts.title),
        push_type: "security-playbook-approval",
        require_interaction: true,
        // The run waits for them.
        force_immediate: true,
    }
}

/// What the people on a case - or, with nobody on it, those told about cases at its priority -
/// are told when OneUptime AI hands it to them (`buildAiHandedOffMessage`).
fn ai_handed_off_message(facts: &Facts, reason: &str, is_on_case: bool, ai_name: &str) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("{ai_name} handed {number} to people")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(format!(
            "{ai_name} was working this {priority} security case, and now a person has to."
        )),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(if is_on_case {
            format!("You are on this case. {SETTINGS_SENTENCE}")
        } else {
            format!(
                "Nobody is on this case, and you are told about cases at its priority. {SETTINGS_SENTENCE}"
            )
        }),
    );
    vars.insert("handOffReason".into(), json!(reason));
    Message {
        event_type: EVENT_SECURITY_CASE_AI_HANDED_OFF,
        subject: format!("[{number}] {ai_name} handed this case to people"),
        template: "SecurityCaseAiHandedOff.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number}: {ai_name} handed it to people. {reason}"
        )),
        call: format!(
            "This is a message from OneUptime. {ai_name} handed security case {number}, priority {priority}, to people. {reason} {CALL_ENDING}"
        ),
        push_title: format!("{ai_name} handed {number} to people"),
        push_body: reason.to_string(),
        push_type: "security-case-ai-handed-off",
        require_interaction: facts.is_critical,
        force_immediate: true,
    }
}

/// A sentence of the case's feed, with the text OneUptime places in it escaped
/// (`mdText`): `before` + `value` + `after`, and so on.
fn feed_line(parts: &[(&'static str, &str)], end: &'static str) -> String {
    let mut builder = FeedMarkdown::builder();
    for (literal, value) in parts {
        builder = builder.lit(literal).text(value);
    }
    builder.lit(end).build().into_string()
}

/// The job's reach: the database, the service the reads of people's own access go through, the
/// notification settings' delivery, and where the dashboard is.
struct Notifier<'a> {
    deps: &'a ExecutorDeps,
    notifications: UserNotificationService,
    dashboard: DashboardUrl,
    product: String,
    ai_name: String,
}

impl<'a> Notifier<'a> {
    async fn with_notifications(
        deps: &'a ExecutorDeps,
        notifications: UserNotificationService,
    ) -> Self {
        let product = deps
            .branding
            .product_name()
            .await
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "OneUptime".to_string());
        Self {
            deps,
            notifications,
            dashboard: DashboardUrl::from_env(&deps.env),
            ai_name: format!("{product} AI"),
            product,
        }
    }

    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    // ---------- A case at somebody's priority ----------

    async fn notify_priority_reached(
        &self,
        ids: CaseIds,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        // Held while OneUptime AI responds first: its end tells people, or does not.
        if case.ai_hold_outcome.as_deref() == Some("Holding") {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        // Its hold ended, and nobody was told about the case yet: as the end calls for.
        if case
            .ai_hold_outcome
            .as_deref()
            .is_some_and(|o| !o.is_empty())
            && case.notified_priority_id.is_none()
        {
            return self.notify_ai_hold_ended(&case, &values, actor).await;
        }
        let Some(priority) = values.priority(case.priority_id).cloned() else {
            return Ok(Vec::new());
        };
        if values.is_closed(case.status_id) {
            return Ok(Vec::new());
        }
        // A priority the project no longer has reads as nothing told yet.
        let notified_priority = values.priority(case.notified_priority_id).map(|p| p.id);
        if !values.is_more_urgent(Some(priority.id), notified_priority) {
            return Ok(Vec::new());
        }
        // Claimed in one compare-and-set from what was read: of two workers handed the same
        // rise, one tells people and the other finds nothing new.
        let claimed = sqlx::query(
            r#"UPDATE "SecurityCase" SET "notifiedSecurityCasePriorityId" = $2
               WHERE "_id" = $1 AND "notifiedSecurityCasePriorityId" IS NOT DISTINCT FROM $3"#,
        )
        .bind(case.id)
        .bind(priority.id)
        .bind(case.notified_priority_id)
        .execute(self.pool())
        .await
        .map_err(|e| format!("The case's notified priority could not be claimed: {e}"))?;
        if claimed.rows_affected() == 0 {
            return Ok(Vec::new());
        }
        // Told about at no priority yet: news of a case that just opened.
        let now = Utc::now();
        let is_new = case.notified_priority_id.is_none()
            && case
                .created_at
                .is_some_and(|created| (now - created).num_milliseconds() < NEW_CASE_WINDOW_MS);
        let facts = self.facts(&case, &values).await?;

        // Whose chosen priority the case reaches now, and not before.
        let members: Vec<Recipient> = self
            .project_members(ids.project_id)
            .await?
            .into_iter()
            .filter(|member| actor != Some(member.user_id))
            .collect();
        let settings = self
            .settings(ids.project_id, EVENT_SECURITY_CASE_OPENED, &members)
            .await?;
        let default_minimum = values.notification_minimum(None);
        let mut minimums: HashMap<Uuid, StateRow> = HashMap::new();
        let mut reached = Vec::new();
        for member in members {
            let setting = settings.get(&member.user_id);
            // Someone who switched every channel off is not asked about.
            if setting.is_some_and(|s| !s.has_channel_on) {
                continue;
            }
            let Some(minimum) =
                values.notification_minimum(setting.and_then(|s| s.minimum_priority_id))
            else {
                continue;
            };
            if values.reaches_notification_priority_now(
                Some(priority.id),
                notified_priority,
                Some(minimum.id),
            ) {
                minimums.insert(member.user_id, minimum);
                reached.push(member);
            }
        }
        let recipients = self.who_can_read(ids, reached, &[]).await;
        let notified = self
            .send_to_people(&facts, &recipients, None, None, None, |recipient| {
                let choice = minimums
                    .get(&recipient.user_id)
                    .or(default_minimum.as_ref())
                    .map_or_else(
                        || NotificationChoice {
                            name: priority.name.clone(),
                            kind: crate::security_case_values::NotificationChoiceKind::AndAbove,
                        },
                        |minimum| values.notification_choice(minimum),
                    );
                priority_reached_message(&facts, is_new, &choice, None)
            })
            .await;
        let count = people(notified.len());
        let feed = if is_new {
            feed_line(
                &[
                    ("🔔 Notified ", &count),
                    (" of this new **", &priority.name),
                ],
                "** case.",
            )
        } else {
            feed_line(
                &[
                    ("🔔 Notified ", &count),
                    (" that this case is now **", &priority.name),
                ],
                "**.",
            )
        };
        self.record_in_feed(&facts, &notified, &feed, GRAY_500)
            .await;
        let headline = if is_new {
            FeedMarkdown::builder()
                .lit("🛡️ **New ")
                .text(&priority.name)
                .lit(" security case**")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("🚩 **Security case is now ")
                .text(&priority.name)
                .lit("**")
                .build()
        };
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::PriorityReached],
            channel_markdown(&headline, &facts),
            if is_new {
                format!(
                    "New {} security case {}: {}",
                    priority.name, facts.number, facts.title
                )
            } else {
                format!(
                    "Security case {} is now {}: {}",
                    facts.number, priority.name, facts.title
                )
            },
        )
        .await;
        Ok(notified)
    }

    // ---------- End of OneUptime AI's hold of a case ----------

    async fn notify_ai_hold_ended(
        &self,
        case: &CaseRow,
        values: &CaseValues,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        let outcome = case.ai_hold_outcome.as_deref().unwrap_or_default();
        let Some(priority) = values.priority(case.priority_id).cloned() else {
            return Ok(Vec::new());
        };

        // Atomic CAS from NULL so only one worker announces the hold's end.
        let claimed = sqlx::query(
            r#"UPDATE "SecurityCase" SET "notifiedSecurityCasePriorityId" = $2
               WHERE "_id" = $1 AND "notifiedSecurityCasePriorityId" IS NULL"#,
        )
        .bind(case.id)
        .bind(priority.id)
        .execute(self.pool())
        .await
        .map_err(|e| format!("The held case's notified priority could not be claimed: {e}"))?;
        if claimed.rows_affected() == 0 {
            return Ok(Vec::new());
        }

        let ids = CaseIds {
            project_id: case.project_id,
            case_id: case.id,
        };
        let facts = self.facts(case, values).await?;
        let is_resolved = outcome == "Resolved";
        let work = self.read_ai_hold_work(ids, is_resolved).await;
        let is_closed = values.is_closed(case.status_id);

        if is_resolved {
            let until = if is_closed {
                case.moments.closed_at
            } else {
                case.moments.contained_at
            };
            let took_ms = until
                .zip(case.created_at)
                .map(|(end, start)| (end - start).num_milliseconds());
            let lines = build_ai_hold_resolved_lines(
                &self.ai_name,
                &facts.number,
                case.ai_took_case_at.is_some(),
                is_closed,
                took_ms,
                &work.blocks,
                &work.destinations,
                &work.actions,
                work.is_nothing_through,
            );
            let headline = build_ai_hold_resolved_markdown(&lines);
            self.post_to_channels(
                &facts,
                vec![WorkspaceUpdateKind::PriorityReached],
                channel_markdown(&headline, &facts),
                lines.headline,
            )
            .await;
            return Ok(Vec::new());
        }

        let person_name = match case.ai_hold_ended_by_user_id {
            Some(user_id) => self.actor_name(user_id).await?,
            None => None,
        };
        let asked = describe_ai_hold_asked(&work.actions);
        let reason = describe_ai_hold_end(&DescribeAiHoldEndInput {
            outcome,
            ai_name: &self.ai_name,
            hand_off_reason: case.ai_hand_off_reason.as_deref(),
            asked: (!asked.is_empty()).then_some(asked.as_str()),
            ai_verdict: case.ai_verdict.as_deref(),
            held_minutes: held_minutes(case.created_at, case.ai_hold_ended_at),
            priority_name: Some(&priority.name),
            person_name: person_name.as_deref(),
        });
        let done = describe_ai_hold_done(&work.actions);
        let notification_text = format!(
            "New {} security case {}: {}",
            priority.name, facts.number, facts.title
        );

        if outcome == "TakenByPerson" {
            let headline = FeedMarkdown::builder()
                .lit("🛡️ **New ")
                .text(&priority.name)
                .lit(" security case.** ")
                .text(&reason)
                .build();
            self.post_to_channels(
                &facts,
                vec![WorkspaceUpdateKind::PriorityReached],
                channel_markdown(&headline, &facts),
                notification_text,
            )
            .await;
            return Ok(Vec::new());
        }

        if !is_ai_hold_alerting(Some(outcome)) || is_closed {
            return Ok(Vec::new());
        }

        let is_handed_off = is_ai_hold_handed_off(Some(outcome));
        let mut not_to_tell = HashSet::new();
        if let Some(a) = actor {
            not_to_tell.insert(a);
        }
        if let Some(ended_by) = case.ai_hold_ended_by_user_id {
            not_to_tell.insert(ended_by);
        }

        let (watchers, minimums) = self
            .priority_watchers(ids.project_id, case.priority_id, values)
            .await?;
        let watcher_ids: HashSet<Uuid> = watchers.iter().map(|p| p.user_id).collect();
        let default_minimum = values.notification_minimum(None);
        let eligible_watchers: Vec<Recipient> = watchers
            .into_iter()
            .filter(|p| !not_to_tell.contains(&p.user_id))
            .collect();
        let watcher_recipients = self.who_can_read(ids, eligible_watchers, &[]).await;
        let ai_hold_notice = AiHoldNotice {
            reason: reason.clone(),
            done: done.clone(),
        };
        let notified = self
            .send_to_people(&facts, &watcher_recipients, None, None, None, |recipient| {
                let choice = minimums
                    .get(&recipient.user_id)
                    .or(default_minimum.as_ref())
                    .map_or_else(
                        || NotificationChoice {
                            name: priority.name.clone(),
                            kind: crate::security_case_values::NotificationChoiceKind::AndAbove,
                        },
                        |minimum| values.notification_choice(minimum),
                    );
                priority_reached_message(&facts, true, &choice, Some(&ai_hold_notice))
            })
            .await;

        let mut told_on_case = Vec::new();
        if is_handed_off {
            let on_case: Vec<Recipient> = self
                .people_on_case(case)
                .await?
                .into_iter()
                .filter(|p| !not_to_tell.contains(&p.user_id) && !watcher_ids.contains(&p.user_id))
                .collect();
            let on_case_recipients = self.who_can_read(ids, on_case, &[]).await;
            told_on_case = self
                .send_to_people(&facts, &on_case_recipients, None, None, None, |_| {
                    ai_handed_off_message(&facts, &reason, true, &self.ai_name)
                })
                .await;
        }

        let mut all_notified = notified;
        all_notified.extend(told_on_case);
        let count = people(all_notified.len());
        let feed = feed_line(
            &[
                ("🔔 Notified ", &count),
                (" of this new **", &priority.name),
                ("** case, which ", &self.ai_name),
            ],
            " held while it responded first.",
        );
        self.record_in_feed(&facts, &all_notified, &feed, YELLOW_500)
            .await;

        let update_kinds = if is_handed_off {
            vec![
                WorkspaceUpdateKind::PriorityReached,
                WorkspaceUpdateKind::Ai,
            ]
        } else {
            vec![WorkspaceUpdateKind::PriorityReached]
        };
        let headline = build_ai_hold_alert_markdown(&priority.name, &reason, &done);
        self.post_to_channels(
            &facts,
            update_kinds,
            channel_markdown(&headline, &facts),
            notification_text,
        )
        .await;

        Ok(all_notified)
    }

    async fn read_ai_hold_work(&self, ids: CaseIds, is_resolved: bool) -> AiHoldWork {
        const AI_HOLD_ACTIONS_LIMIT: i64 = 50;
        const AI_HOLD_BLOCKS_LIMIT: i64 = 20;
        const AI_HOLD_CHECKS_LIMIT: i64 = 50;

        let mut work = AiHoldWork::default();

        if let Ok(rows) = sqlx::query(
            r#"SELECT "kind", "status", "target", "evidence"
               FROM "SecurityCaseAiAction"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_ACTIONS_LIMIT)
        .fetch_all(self.pool())
        .await
        {
            for row in rows {
                let Some(kind) = row
                    .try_get::<Option<String>, _>("kind")
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(status) = row
                    .try_get::<Option<String>, _>("status")
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let evidence: Option<Value> = row.try_get("evidence").ok().flatten();
                let verdict = evidence
                    .as_ref()
                    .and_then(|e| e.get("verdict"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                work.actions.push(AiHoldAction {
                    kind,
                    status,
                    target: row
                        .try_get::<Option<String>, _>("target")
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty()),
                    verdict,
                });
            }
        }

        if !is_resolved {
            return work;
        }

        if let Ok(rows) = sqlx::query(
            r#"SELECT "value", "createdAt", "expiresAt"
               FROM "SecurityBlock"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_BLOCKS_LIMIT)
        .fetch_all(self.pool())
        .await
        {
            for row in rows {
                let Some(value) = row
                    .try_get::<Option<String>, _>("value")
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
                let expires_at: Option<DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
                work.blocks.push(AiHoldBlock {
                    value,
                    created_at,
                    is_until_lifted: expires_at.is_none(),
                    expires_at,
                });
            }
        }

        if !work.blocks.is_empty() {
            let found = find_for_project(&self.deps.service, ids.project_id).await;
            work.destinations = found.destinations.into_iter().map(|d| d.name).collect();
        }

        if let Ok(rows) = sqlx::query(
            r#"SELECT "stepKey", "state"
               FROM "SecurityCaseStepCheck"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_CHECKS_LIMIT)
        .fetch_all(self.pool())
        .await
        {
            let requests: Vec<String> = rows
                .into_iter()
                .filter_map(|row| {
                    let key = row.try_get::<Option<String>, _>("stepKey").ok().flatten()?;
                    if !is_response_step_of_kind(&key, "confirm:requests") {
                        return None;
                    }
                    Some(
                        row.try_get::<Option<String>, _>("state")
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                    )
                })
                .collect();
            work.is_nothing_through =
                !requests.is_empty() && requests.iter().all(|state| state == "Verified");
        }

        work
    }

    // ---------- A case assigned ----------

    async fn notify_assigned(
        &self,
        ids: CaseIds,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        actor: Option<Uuid>,
        playbook_name: Option<&str>,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        // Told only while it is still theirs: a case handed on again a moment later is the next
        // person's news.
        let user_id = user_id.filter(|id| case.assigned_to_user_id == Some(*id));
        let team_id = team_id.filter(|id| case.assigned_to_team_id == Some(*id));
        if user_id.is_none() && team_id.is_none() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let team = match team_id {
            Some(team_id) => Some(self.team_name(team_id).await?),
            None => None,
        };
        let assigned_by = match (playbook_name, actor) {
            (Some(playbook), _) => Some(format!("Playbook {playbook}")),
            (None, Some(actor)) => self.actor_name(actor).await?,
            (None, None) => None,
        };
        let mut by_user: Vec<(Recipient, bool)> = Vec::new();
        let mut put = |recipient: Recipient, via_team: bool| match by_user
            .iter_mut()
            .find(|(r, _)| r.user_id == recipient.user_id)
        {
            Some(entry) => *entry = (recipient, via_team),
            None => by_user.push((recipient, via_team)),
        };
        if let Some(team_id) = team_id {
            for member in self.team_members(ids.project_id, team_id).await? {
                put(member, true);
            }
        }
        if let Some(user_id) = user_id {
            if let Some(user) = self.user(user_id).await? {
                put(user, false);
            }
        }
        if let Some(actor) = actor {
            by_user.retain(|(r, _)| r.user_id != actor);
        }
        let via_team: HashSet<Uuid> = by_user
            .iter()
            .filter(|(_, via)| *via)
            .map(|(r, _)| r.user_id)
            .collect();
        let recipients = self
            .who_can_read(ids, by_user.into_iter().map(|(r, _)| r).collect(), &[])
            .await;
        let notified = self
            .send_to_people(&facts, &recipients, None, None, None, |recipient| {
                let team_name = team
                    .as_deref()
                    .filter(|_| via_team.contains(&recipient.user_id));
                assigned_message(&facts, team_name, assigned_by.as_deref())
            })
            .await;
        let count = people(notified.len());
        let feed = match &team {
            Some(team) => feed_line(
                &[
                    ("🔔 Notified ", &count),
                    (" that this case is assigned to them or to **", team),
                ],
                "**.",
            ),
            None => feed_line(
                &[("🔔 Notified ", &count)],
                " that this case is assigned to them.",
            ),
        };
        self.record_in_feed(&facts, &notified, &feed, GRAY_500)
            .await;
        let headline = FeedMarkdown::builder()
            .lit("👤 **Security case assigned to ")
            .text(&facts.assignee)
            .lit("**")
            .build();
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::Assigned],
            channel_markdown(&headline, &facts),
            format!(
                "Security case {} assigned to {}: {}",
                facts.number, facts.assignee, facts.title
            ),
        )
        .await;
        Ok(notified)
    }

    // ---------- A response target about to be missed, or missed ----------

    async fn notify_target_alert(
        &self,
        ids: CaseIds,
        target: CaseTarget,
        alert: TargetAlertKind,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let priority = PriorityTargets::of(values.priority(case.priority_id));
        let now = Utc::now();
        // Read again as it is now: a case taken on, contained or closed since the check, or
        // whose due time moved with its priority, is not news.
        let reading = read_target(&case.moments, target, &priority, now);
        let still_due = match alert {
            TargetAlertKind::Missed => reading.state == TargetState::Missed,
            TargetAlertKind::AtRisk => reading.state == TargetState::AtRisk,
        };
        let Some(due_at) = reading.due_at.filter(|_| still_due) else {
            return Ok(Vec::new());
        };
        let facts = self.facts(&case, &values).await?;

        // The people on the case: its assignee, and its team's members.
        let team = match case.assigned_to_team_id {
            Some(team_id) => Some(self.team_name(team_id).await?),
            None => None,
        };
        let mut via_team: HashSet<Uuid> = HashSet::new();
        let mut on_case: Vec<Recipient> = Vec::new();
        if let Some(team_id) = case.assigned_to_team_id {
            for member in self.team_members(ids.project_id, team_id).await? {
                via_team.insert(member.user_id);
                on_case.push(member);
            }
        }
        if let Some(user_id) = case.assigned_to_user_id {
            if let Some(assignee) = self.user(user_id).await? {
                via_team.remove(&assignee.user_id);
                on_case.push(assignee);
            }
        }
        let mut is_on_case = true;
        let mut minimums: HashMap<Uuid, StateRow> = HashMap::new();
        let recipients = if on_case.is_empty() {
            // Nobody on it: the people told about cases at its priority.
            is_on_case = false;
            let (watchers, chosen) = self
                .priority_watchers(ids.project_id, case.priority_id, &values)
                .await?;
            minimums = chosen;
            self.who_can_read(ids, watchers, &[]).await
        } else {
            self.who_can_read(ids, on_case, &[]).await
        };
        let target_facts = TargetFacts {
            target,
            alert,
            due_at,
            target_in_minutes: reading.target_in_minutes,
            now,
        };
        let notified = self
            .send_to_people(&facts, &recipients, None, None, None, |recipient| {
                let audience = TargetAudience {
                    is_on_case,
                    team_name: team
                        .clone()
                        .filter(|_| via_team.contains(&recipient.user_id)),
                    minimum: minimums
                        .get(&recipient.user_id)
                        .map(|minimum| values.notification_choice(minimum)),
                };
                target_alert_message(&facts, &target_facts, &audience, recipient)
            })
            .await;
        let verb = target.verb();
        let is_missed = alert == TargetAlertKind::Missed;
        let count = people(notified.len());
        let feed = if is_missed {
            feed_line(
                &[
                    ("🔔 Notified ", &count),
                    (" that this case missed its **", verb),
                ],
                "** target.",
            )
        } else {
            feed_line(
                &[
                    ("🔔 Notified ", &count),
                    (" that this case is about to miss its **", verb),
                ],
                "** target.",
            )
        };
        self.record_in_feed(
            &facts,
            &notified,
            &feed,
            if is_missed { RED_500 } else { YELLOW_500 },
        )
        .await;
        let time_left = describe_target_duration(minutes_left(due_at, now));
        let headline = if is_missed {
            FeedMarkdown::builder()
                .lit("🚨 **Security case missed its ")
                .text(verb)
                .lit(" target**")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("⏰ **Security case is about to miss its ")
                .text(verb)
                .lit(" target**: ")
                .text(&time_left)
                .lit(" left.")
                .build()
        };
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::ResponseTargets],
            channel_markdown(&headline, &facts),
            if is_missed {
                format!(
                    "Security case {} missed its {verb} target: {}",
                    facts.number, facts.title
                )
            } else {
                format!(
                    "Security case {} is about to miss its {verb} target: {}",
                    facts.number, facts.title
                )
            },
        )
        .await;
        Ok(notified)
    }

    /// The project's members told about cases at `priority_id`: whose chosen priority on their
    /// New Security Case setting it reaches, with that choice; anyone who switched every
    /// channel of it off is left out (`getPriorityWatchers`).
    async fn priority_watchers(
        &self,
        project_id: Uuid,
        priority_id: Option<Uuid>,
        values: &CaseValues,
    ) -> Result<(Vec<Recipient>, HashMap<Uuid, StateRow>), String> {
        let members = self.project_members(project_id).await?;
        let settings = self
            .settings(project_id, EVENT_SECURITY_CASE_OPENED, &members)
            .await?;
        let mut people = Vec::new();
        let mut minimums = HashMap::new();
        for member in members {
            let setting = settings.get(&member.user_id);
            if setting.is_some_and(|s| !s.has_channel_on) {
                continue;
            }
            let Some(minimum) =
                values.notification_minimum(setting.and_then(|s| s.minimum_priority_id))
            else {
                continue;
            };
            if values.is_at_least(priority_id, Some(minimum.id)) {
                minimums.insert(member.user_id, minimum);
                people.push(member);
            }
        }
        Ok((people, minimums))
    }

    // ---------- A task handed to somebody ----------

    async fn notify_task_assigned(
        &self,
        ids: CaseIds,
        task_id: Uuid,
        user_id: Uuid,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        if actor == Some(user_id) {
            return Ok(Vec::new());
        }
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let task = sqlx::query(
            r#"SELECT "title", "isDone", "assignedToUserId" FROM "SecurityCaseTask"
               WHERE "_id" = $1 AND "projectId" = $2 AND "securityCaseId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(task_id)
        .bind(ids.project_id)
        .bind(ids.case_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The task could not be read: {e}"))?;
        // Told only while it is still theirs and still to do.
        let Some(task) = task else {
            return Ok(Vec::new());
        };
        let is_done: bool = task
            .try_get::<Option<bool>, _>("isDone")
            .ok()
            .flatten()
            .unwrap_or(false);
        let assignee: Option<Uuid> = task.try_get("assignedToUserId").ok().flatten();
        if is_done || assignee != Some(user_id) {
            return Ok(Vec::new());
        }
        let Some(user) = self.user(user_id).await? else {
            return Ok(Vec::new());
        };
        let recipients = self.who_can_read(ids, vec![user], &[]).await;
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let assigned_by = match actor {
            Some(actor) => self.actor_name(actor).await?,
            None => None,
        };
        let task_title = task
            .try_get::<Option<String>, _>("title")
            .ok()
            .flatten()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "A task".to_string());
        // The case's Tasks page: where the email's button and the push open.
        let tasks_url = format!("{}/tasks", facts.url);
        let notified = self
            .send_to_people(&facts, &recipients, Some(&tasks_url), None, None, |_| {
                task_assigned_message(&facts, &task_title, assigned_by.as_deref(), &tasks_url)
            })
            .await;
        let count = people(notified.len());
        let feed = feed_line(
            &[("🔔 Notified ", &count), (" of the task **", &task_title)],
            "**.",
        );
        self.record_in_feed(&facts, &notified, &feed, GRAY_500)
            .await;
        Ok(notified)
    }

    // ---------- OneUptime AI handed the case to people ----------

    async fn notify_ai_handed_off(
        &self,
        ids: CaseIds,
        reason: &str,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let on_case = self.people_on_case(&case).await?;
        let is_on_case = !on_case.is_empty();
        let people_told = if is_on_case {
            on_case
        } else {
            self.priority_watchers(ids.project_id, case.priority_id, &values)
                .await?
                .0
        };
        let recipients = self.who_can_read(ids, people_told, &[]).await;
        let notified = self
            .send_to_people(&facts, &recipients, None, None, None, |_| {
                ai_handed_off_message(&facts, reason, is_on_case, &self.ai_name)
            })
            .await;
        let headline = FeedMarkdown::builder()
            .lit("🙋 **")
            .text(&self.ai_name)
            .lit(" handed this case to people.** ")
            .text(reason)
            .build();
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::Ai],
            channel_markdown(&headline, &facts),
            format!("{} handed {} to people", self.ai_name, facts.number),
        )
        .await;
        let count = people(notified.len());
        let feed = feed_line(
            &[("🔔 Notified ", &count), (" that ", &self.ai_name)],
            " handed this case to people.",
        );
        self.record_in_feed(&facts, &notified, &feed, YELLOW_500)
            .await;
        Ok(notified)
    }

    // ---------- A Response Plan step that stopped holding ----------

    async fn notify_step_regressed(
        &self,
        ids: CaseIds,
        step_key: &str,
        step_title: &str,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let check = sqlx::query(
            r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "stepKey" = $3
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(step_key)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The step check could not be read: {e}"))?;
        let Some(check) = check else {
            return Ok(Vec::new());
        };
        let state = check
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default();
        if state != "Regressed" {
            return Ok(Vec::new());
        }
        let raw_evidence: Option<Value> = check.try_get("evidence").ok().flatten();
        let Some(sentence) = read_step_check_sentence_from_evidence(raw_evidence.as_ref()) else {
            return Ok(Vec::new());
        };
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let on_case = self.people_on_case(&case).await?;
        let is_on_case = !on_case.is_empty();
        let people_told = if is_on_case {
            on_case
        } else {
            self.priority_watchers(ids.project_id, case.priority_id, &values)
                .await?
                .0
        };
        let recipients = self.who_can_read(ids, people_told, &[]).await;
        let notified = self
            .send_to_people(&facts, &recipients, None, None, None, |recipient| {
                let line = word_step_check_sentence(
                    &sentence,
                    recipient.timezone.as_deref(),
                    recipient.clock_format.as_deref(),
                );
                step_regressed_message(&facts, &line, step_title, is_on_case)
            })
            .await;
        let count = people(notified.len());
        let feed = feed_line(
            &[("🔔 Notified ", &count)],
            " that a step of this case stopped holding.",
        );
        self.record_in_feed(&facts, &notified, &feed, RED_500).await;
        Ok(notified)
    }

    // ---------- A playbook's step that waits for approval ----------

    /// Asks the people on the case who may approve a playbook's step to - or, when nobody on it
    /// may, every member who may - but never the person whose run it is, who is looking at it;
    /// then posts the approval, with its buttons, to the channels of the project's Security Case
    /// rules that want approvals (`notifyApprovalRequested`). Nothing once somebody decided or the
    /// run was cancelled.
    async fn notify_approval_requested(
        &self,
        ids: CaseIds,
        run_id: Uuid,
    ) -> Result<Vec<Recipient>, String> {
        let run = sqlx::query(
            r#"SELECT "status", "playbookName", "trigger", "triggeredByUserId", "steps",
                      "stepResults", "currentStepIndex"::bigint AS "stepIndex"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(ids.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The playbook run could not be read: {e}"))?;
        let text = |column: &str| {
            run.as_ref()
                .and_then(|run| run.try_get::<Option<String>, _>(column).ok().flatten())
                .filter(|text| !text.is_empty())
        };
        if text("status").as_deref() != Some("Waiting for Approval") {
            return Ok(Vec::new());
        }
        let Some(run) = run.as_ref() else {
            return Ok(Vec::new());
        };
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let steps: Option<Value> = run.try_get("steps").ok().flatten();
        let index = run
            .try_get::<Option<i64>, _>("stepIndex")
            .ok()
            .flatten()
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(0);
        let started_by: Option<Uuid> = run.try_get("triggeredByUserId").ok().flatten();
        // For a step that acts on users, hosts or addresses: the ones it would act on.
        let results: Option<Value> = run.try_get("stepResults").ok().flatten();
        let targets: Vec<String> = results
            .as_ref()
            .and_then(|results| results.get(index)?.get("targets")?.as_array())
            .into_iter()
            .flatten()
            .filter(|target| target.get("state").and_then(Value::as_str) == Some("Proposed"))
            .filter_map(|target| target.get("value")?.as_str().map(str::to_string))
            .collect();
        let description = describe_step(steps.as_ref(), index);
        let title = parse_steps(steps.as_ref(), playbook_action)
            .ok()
            .and_then(|steps| steps.get(index).map(|step| step.action.title.to_string()))
            .unwrap_or_default();
        let waiting = WaitingStep {
            description,
            title,
            playbook: text("playbookName").unwrap_or_else(|| "Playbook".to_string()),
            started_by: match started_by {
                Some(user_id) => self
                    .actor_name(user_id)
                    .await?
                    .unwrap_or_else(|| "By hand".to_string()),
                None => describe_run_trigger(&text("trigger").unwrap_or_default()).to_string(),
            },
            targets,
            approval_url: format!("{}/playbook-runs", facts.url),
        };
        // Who may decide: whoever can read the case and move its runs along.
        let approvers = table("SecurityPlaybookRun")
            .map_err(|error| error.to_string())?
            .update_permissions();
        let not_starter = |people: Vec<Recipient>| -> Vec<Recipient> {
            people
                .into_iter()
                .filter(|person| Some(person.user_id) != started_by)
                .collect()
        };
        let on_case = not_starter(self.people_on_case(&case).await?);
        let mut recipients = self.who_can_read(ids, on_case, approvers).await;
        let is_on_case = !recipients.is_empty();
        if !is_on_case {
            let members = not_starter(self.project_members(ids.project_id).await?);
            recipients = self.who_can_read(ids, members, approvers).await;
        }
        let approval = PlaybookApproval {
            project_id: ids.project_id.to_string(),
            run_id: run_id.to_string(),
            step_index: u32::try_from(index).unwrap_or(0),
        };
        let rendered = self
            .deps
            .workspace_messaging
            .render_playbook_approval(&approval)
            .await;
        let email_evidence = match rendered.as_ref() {
            Some(r) => Some(r.email.clone()),
            None => {
                self.read_fallback_approval_email_evidence(
                    ids,
                    steps.as_ref(),
                    results.as_ref(),
                    index,
                    &waiting.approval_url,
                )
                .await
            }
        };
        let approval_url = email_evidence
            .as_ref()
            .map(|e| e.approval_url.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&waiting.approval_url);
        let dm = rendered.as_ref().map(|r| &r.dm);
        let notified = self
            .send_to_people(
                &facts,
                &recipients,
                Some(approval_url),
                Some(run_id),
                dm,
                |_| {
                    approval_requested_message(
                        &facts,
                        &waiting,
                        email_evidence.as_ref(),
                        is_on_case,
                        &self.product,
                    )
                },
            )
            .await;
        if dm.is_some() && !notified.is_empty() {
            // Decided while DMs were in flight: refresh kept copies now (`keepDirectMessage`).
            self.deps
                .workspace_messaging
                .refresh_playbook_approvals(&ids.project_id.to_string(), &run_id.to_string())
                .await;
        }
        let count = people(notified.len());
        let feed = feed_line(
            &[
                ("🔔 Asked ", &count),
                (" to approve ", &waiting.description),
                (" of playbook **", &waiting.playbook),
            ],
            "**.",
        );
        self.record_in_feed(&facts, &notified, &feed, YELLOW_500)
            .await;
        // The approval with its buttons, kept so every copy says later who decided.
        self.deps
            .workspace_messaging
            .post_playbook_approval(&approval)
            .await;
        Ok(notified)
    }

    /// Reads approval email evidence directly from PostgreSQL when `WorkspaceMessaging` did not
    /// supply a pre-rendered approval (e.g. a server or test without a workspace engine).
    async fn read_fallback_approval_email_evidence(
        &self,
        ids: CaseIds,
        steps: Option<&Value>,
        results: Option<&Value>,
        index: usize,
        approval_url: &str,
    ) -> Option<PlaybookApprovalEmailEvidence> {
        let step_val = steps?.as_array()?.get(index)?;
        let action = step_val.get("action").and_then(Value::as_str)?;
        let connection_id = step_val
            .get("config")
            .and_then(|c| c.get("connectionId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::try_parse(s).ok());
        let connection_name = match connection_id {
            Some(cid) => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "SecurityEventConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(ids.project_id)
            .fetch_optional(self.pool())
            .await
            .ok()
            .flatten()
            .flatten()
            .filter(|n| !n.trim().is_empty()),
            None => None,
        };
        let raw_targets = results
            .and_then(|r| r.as_array()?.get(index)?.get("targets")?.as_array())
            .cloned()
            .unwrap_or_default();
        let mut targets = Vec::new();
        let mut left_alone = Vec::new();
        for raw_target in &raw_targets {
            let value = raw_target
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if value.is_empty() {
                continue;
            }
            let state = raw_target
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let is_protected = state == "Protected";
            let view = ApprovalTargetView {
                value,
                reason: raw_target
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                state,
                detail: raw_target
                    .get("detail")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                protected_by: raw_target
                    .get("protectedBy")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                undone_by_name: None,
                undone_at: None,
            };
            let plain = word_target_text(&view, &|at| at.format("%Y-%m-%d %H:%M UTC").to_string());
            if is_protected {
                left_alone.push(plain);
            } else {
                targets.push(plain);
            }
        }
        let mut evidence_items = Vec::new();
        if let Ok(det_rows) = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "matchedEvents" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT 100"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .fetch_all(self.pool())
        .await
        {
            let (mut rejected, mut reached_app, mut errored, mut reached_database) =
                (0_u64, 0_u64, 0_u64, 0_u64);
            for matched in det_rows.into_iter().flatten() {
                if let Some(outcomes) = matched.get("outcomes").and_then(Value::as_object) {
                    let count_of = |key: &str| {
                        outcomes
                            .get(key)
                            .and_then(|v| {
                                v.as_u64().or_else(|| {
                                    v.as_i64().map(|n| u64::try_from(n.max(0)).unwrap_or(0))
                                })
                            })
                            .unwrap_or(0)
                    };
                    rejected += count_of("Rejected");
                    reached_app += count_of("ReachedApp");
                    errored += count_of("Errored");
                    reached_database += count_of("ReachedDatabase");
                }
            }
            if rejected + reached_app + errored + reached_database > 0 {
                evidence_items.push(ApprovalEvidence::Requests {
                    rejected,
                    reached_app,
                    errored,
                    reached_database,
                });
            }
        }
        let acts_on = acts_on_entities(action);
        let acts_on_some = raw_targets
            .iter()
            .any(|t| t.get("state").and_then(Value::as_str) != Some("Protected"));
        if acts_on && acts_on_some {
            evidence_items.push(ApprovalEvidence::NotProtected);
        }
        let undo_action = acts_on.then(|| undo_action_of(action)).flatten();
        Some(PlaybookApprovalEmailEvidence {
            action: word_action_text(action, connection_name.as_deref()),
            targets,
            left_alone,
            evidence: word_evidence_text(&evidence_items),
            undo: word_undo_text(undo_action),
            approval_url: approval_url.to_owned(),
        })
    }

    /// The people on the case: its team's members, and its assignee (`getPeopleOnCase`).
    async fn people_on_case(&self, case: &CaseRow) -> Result<Vec<Recipient>, String> {
        let mut on_case = Vec::new();
        if let Some(team_id) = case.assigned_to_team_id {
            on_case.extend(self.team_members(case.project_id, team_id).await?);
        }
        if let Some(user_id) = case.assigned_to_user_id {
            if let Some(assignee) = self.user(user_id).await? {
                on_case.push(assignee);
            }
        }
        Ok(on_case)
    }

    // ---------- Who ----------

    /// The people among `people` who can read the case - and hold one of `also_holding`, when
    /// given - by the check their own read goes through; anyone who has left the project reads
    /// nothing (`whoCanRead`).
    async fn who_can_read(
        &self,
        ids: CaseIds,
        people: Vec<Recipient>,
        also_holding: &[&str],
    ) -> Vec<Recipient> {
        let mut readers = Vec::new();
        for person in unique_people(people) {
            if self.can_read_case(ids, person.user_id, also_holding).await {
                readers.push(person);
            }
        }
        readers
    }

    /// Whether `user_id` can read the case: a member of its project, holding a role that reads
    /// cases (and one of `also_holding`), whose own read of it finds it (`canReadCase`).
    async fn can_read_case(&self, ids: CaseIds, user_id: Uuid, also_holding: &[&str]) -> bool {
        let project = ids.project_id.to_string();
        let props =
            match props_of_person_in_project(self.pool(), &user_id.to_string(), &project).await {
                Ok(props) => props,
                Err(error) => {
                    tracing::error!(
                        %user_id, case_id = %ids.case_id, error = %error,
                        "SecurityCaseNotifications: could not tell whether a user can read a case"
                    );
                    return false;
                }
            };
        if !is_project_member(&props, &project) {
            return false;
        }
        let Ok(case_table) = table("SecurityCase") else {
            return false;
        };
        if !holds_any_of(&props, &project, case_table.read_permissions()) {
            return false;
        }
        if !also_holding.is_empty() && !holds_any_of(&props, &project, also_holding) {
            return false;
        }
        let mut query = Map::new();
        query.insert("_id".into(), json!(ids.case_id.to_string()));
        query.insert("projectId".into(), json!(project));
        let mut select = Map::new();
        select.insert("_id".into(), Value::Bool(true));
        match self
            .deps
            .service
            .find_by(case_table, query, Some(&select), None, 0, 1, &props, false)
            .await
        {
            Ok(found) => !found.rows.is_empty(),
            Err(DbError::NotAuthorized(_)) => false,
            Err(error) => {
                tracing::error!(
                    %user_id, case_id = %ids.case_id, error = %error,
                    "SecurityCaseNotifications: could not tell whether a user can read a case"
                );
                false
            }
        }
    }

    /// Every member of the project who has accepted their invitation, once each
    /// (`getProjectMembers`).
    async fn project_members(&self, project_id: Uuid) -> Result<Vec<Recipient>, String> {
        let rows = sqlx::query(
            r#"SELECT tm."userId", u."name", u."email", u."timezone", u."clockFormat"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL AND tm."userId" IS NOT NULL
               ORDER BY tm."createdAt" ASC, tm."_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The project's members could not be read: {e}"))?;
        Ok(unique_people(
            rows.iter().filter_map(recipient_of).collect(),
        ))
    }

    /// A team's members who have accepted their invitation, once each (`getTeamMembers`).
    async fn team_members(
        &self,
        project_id: Uuid,
        team_id: Uuid,
    ) -> Result<Vec<Recipient>, String> {
        let rows = sqlx::query(
            r#"SELECT tm."userId", u."name", u."email", u."timezone", u."clockFormat"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."teamId" = $2 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL AND tm."userId" IS NOT NULL
               ORDER BY tm."createdAt" ASC, tm."_id" ASC"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The team's members could not be read: {e}"))?;
        Ok(unique_people(
            rows.iter().filter_map(recipient_of).collect(),
        ))
    }

    /// A user, none for somebody who is gone (`getUser`).
    async fn user(&self, user_id: Uuid) -> Result<Option<Recipient>, String> {
        let row = sqlx::query(
            r#"SELECT "_id" AS "userId", "name", "email", "timezone", "clockFormat"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The user could not be read: {e}"))?;
        Ok(row.as_ref().and_then(recipient_of))
    }

    /// Who did something to a case, as a message names them: by their name, else the part of
    /// their address before the "@"; never their address; none for somebody who is gone
    /// (`getActorName`).
    async fn actor_name(&self, user_id: Uuid) -> Result<Option<String>, String> {
        Ok(self.user(user_id).await?.and_then(|actor| {
            Some(member_name(actor.name.as_deref(), actor.email.as_deref()))
                .filter(|n| !n.is_empty())
        }))
    }

    /// A team's name, "a team" for one that is gone (`getTeamName`).
    async fn team_name(&self, team_id: Uuid) -> Result<String, String> {
        Ok(team_name(&self.deps.service, &team_id.to_string())
            .await
            .map_err(|e| format!("The team could not be read: {e}"))?
            .unwrap_or_else(|| "a team".to_string()))
    }

    /// The people's settings for one event, by user (`getSettings`).
    async fn settings(
        &self,
        project_id: Uuid,
        event_type: &str,
        people: &[Recipient],
    ) -> Result<HashMap<Uuid, Setting>, String> {
        if people.is_empty() {
            return Ok(HashMap::new());
        }
        let user_ids: Vec<Uuid> = people.iter().map(|p| p.user_id).collect();
        let rows = sqlx::query(
            r#"SELECT "userId", "minimumSecurityCasePriorityId", "alertByEmail", "alertBySMS",
                      "alertByCall", "alertByPush", "alertByTelegram", "alertBySlack",
                      "alertByMicrosoftTeams", "alertByMattermost", "alertByWebhook",
                      "alertByCustomChannel"
               FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "eventType" = $2 AND "userId" = ANY($3)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .bind(event_type)
        .bind(&user_ids)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The notification settings could not be read: {e}"))?;
        let mut settings = HashMap::new();
        for row in rows {
            let Ok(Some(user_id)) = row.try_get::<Option<Uuid>, _>("userId") else {
                continue;
            };
            let on = |column: &str| {
                row.try_get::<Option<bool>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            };
            // WhatsApp switched on for an event it has no approved template for - every
            // security case event - sends nothing, so it is not a channel that can tell them.
            let has_channel_on = [
                "alertByEmail",
                "alertBySMS",
                "alertByCall",
                "alertByPush",
                "alertByTelegram",
                "alertBySlack",
                "alertByMicrosoftTeams",
                "alertByMattermost",
                "alertByWebhook",
                "alertByCustomChannel",
            ]
            .iter()
            .any(|column| on(column));
            settings.insert(
                user_id,
                Setting {
                    minimum_priority_id: row
                        .try_get("minimumSecurityCasePriorityId")
                        .ok()
                        .flatten(),
                    has_channel_on,
                },
            );
        }
        Ok(settings)
    }

    // ---------- What ----------

    async fn read_case(&self, ids: CaseIds) -> Result<Option<CaseRow>, String> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "caseNumberWithPrefix", "title", "description",
                      "securityCasePriorityId", "notifiedSecurityCasePriorityId",
                      "securityCaseStatusId", "source", "entities", "mitreTactics",
                      "detectionCount"::bigint AS "detectionCount", "assignedToUserId",
                      "assignedToTeamId", "groupingKey", "createdAt", "acknowledgedAt",
                      "containedAt", "closedAt", "acknowledgeDueAt", "containDueAt",
                      "acknowledgeMissedAt", "containMissedAt", "aiHoldOutcome",
                      "aiHoldEndedAt", "aiHoldEndedByUserId", "aiHandOffReason",
                      "aiVerdict", "aiTookCaseAt"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(ids.case_id)
        .bind(ids.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The case could not be read: {e}"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let at = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
        Ok(Some(CaseRow {
            id: ids.case_id,
            project_id: ids.project_id,
            number: text("caseNumberWithPrefix"),
            title: text("title"),
            description: text("description"),
            priority_id: id("securityCasePriorityId"),
            notified_priority_id: id("notifiedSecurityCasePriorityId"),
            status_id: id("securityCaseStatusId"),
            source: text("source"),
            entities: row.try_get::<Option<Value>, _>("entities").ok().flatten(),
            mitre_tactics: row
                .try_get::<Option<Value>, _>("mitreTactics")
                .ok()
                .flatten(),
            detection_count: row
                .try_get::<Option<i64>, _>("detectionCount")
                .ok()
                .flatten(),
            assigned_to_user_id: id("assignedToUserId"),
            assigned_to_team_id: id("assignedToTeamId"),
            grouping_key: text("groupingKey"),
            created_at: at("createdAt"),
            moments: TargetMoments {
                created_at: at("createdAt"),
                acknowledged_at: at("acknowledgedAt"),
                contained_at: at("containedAt"),
                closed_at: at("closedAt"),
                acknowledge_due_at: at("acknowledgeDueAt"),
                contain_due_at: at("containDueAt"),
                acknowledge_missed_at: at("acknowledgeMissedAt"),
                contain_missed_at: at("containMissedAt"),
                ..TargetMoments::default()
            },
            ai_hold_outcome: text("aiHoldOutcome"),
            ai_hold_ended_at: at("aiHoldEndedAt"),
            ai_hold_ended_by_user_id: id("aiHoldEndedByUserId"),
            ai_hand_off_reason: text("aiHandOffReason"),
            ai_verdict: text("aiVerdict"),
            ai_took_case_at: at("aiTookCaseAt"),
        }))
    }

    /// What every message about the case says about it, its priority and status as the project
    /// names them now (`getFacts`).
    async fn facts(&self, case: &CaseRow, values: &CaseValues) -> Result<Facts, String> {
        let priority = values.priority(case.priority_id);
        let status = values.status(case.status_id);
        let project_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(case.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The project could not be read: {e}"))?
        .flatten();
        let mut assignee = "Unassigned".to_string();
        if let Some(user_id) = case.assigned_to_user_id {
            let name = user_text(
                &self.deps.service,
                &user_id.to_string(),
                Some(&case.project_id.to_string()),
            )
            .await
            .map_err(|e| format!("The assignee could not be read: {e}"))?;
            if !name.is_empty() {
                assignee = name;
            }
        } else if let Some(team_id) = case.assigned_to_team_id {
            assignee = self.team_name(team_id).await?;
        }
        let description_html = case
            .description
            .as_deref()
            .filter(|description| !description.trim().is_empty())
            .map(ou_markdown::render_email_markdown)
            .unwrap_or_default();
        let entities = merge_security_entities(&[&stored_entities(case.entities.as_ref())]);
        let mitre_tactics = match &case.mitre_tactics {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        Ok(Facts {
            case_id: case.id,
            project_id: case.project_id,
            number: case
                .number
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Case".to_string()),
            title: case
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Untitled case".to_string()),
            priority: priority.map(|p| p.name.clone()).unwrap_or_default(),
            priority_color: priority
                .and_then(|p| p.color.clone())
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| GRAY_500.to_string()),
            is_critical: values.is_critical(case.priority_id),
            status: status.map(|s| s.name.clone()).unwrap_or_default(),
            source: case.source.clone().unwrap_or_default(),
            assignee,
            entities,
            mitre_tactics,
            detection_count: case.detection_count.unwrap_or(0),
            project_name: project_name.unwrap_or_default(),
            url: self.dashboard.add_route(&format!(
                "/{}/security-events/cases/{}",
                case.project_id, case.id
            )),
            description_html,
        })
    }

    // ---------- Sending ----------

    /// Each person as they chose to hear; one person's failure is nobody else's
    /// (`sendToPeople`). `url` is where the push opens, when not the case's Overview.
    async fn send_to_people<F>(
        &self,
        facts: &Facts,
        recipients: &[Recipient],
        url: Option<&str>,
        run_id: Option<Uuid>,
        workspace_dm: Option<&PlaybookApprovalDirectMessage>,
        message: F,
    ) -> Vec<Recipient>
    where
        F: Fn(&Recipient) -> Message,
    {
        let mut notified = Vec::new();
        let push_url = url.unwrap_or(&facts.url);
        let push_tag = format!("security-case-{}", facts.case_id);
        for recipient in recipients {
            let message = message(recipient);
            // A member who joined before these events existed gets them now.
            if let Err(error) =
                ensure_security_case_settings(self.pool(), facts.project_id, recipient.user_id)
                    .await
            {
                tracing::error!(
                    user_id = %recipient.user_id, case_id = %facts.case_id, error = %error,
                    "SecurityCaseNotifications: could not notify a user about a case"
                );
                continue;
            }
            let mut vars = message.email_vars;
            // The push opens the case (or its Tasks / Approval screen) in the app
            // (`createSecurityCaseNotification`), replaces earlier pushes for the case via `tag`,
            // and stays on screen for critical cases (`requireInteraction`).
            vars.insert("pushEntityType".into(), json!("security-case"));
            vars.insert("pushEntityId".into(), json!(facts.case_id.to_string()));
            let mut push_data = Map::new();
            push_data.insert("type".into(), json!(message.push_type));
            push_data.insert("entityType".into(), json!("security-case"));
            push_data.insert("entityId".into(), json!(facts.case_id.to_string()));
            push_data.insert("projectId".into(), json!(facts.project_id.to_string()));
            push_data.insert("url".into(), json!(push_url));
            if let Some(rid) = run_id {
                push_data.insert("runId".into(), json!(rid.to_string()));
            }
            vars.insert(PUSH_DATA_VAR.into(), Value::Object(push_data));
            vars.insert(PUSH_TAG_VAR.into(), json!(push_tag));
            vars.insert(
                PUSH_REQUIRE_INTERACTION_VAR.into(),
                json!(message.require_interaction),
            );
            let request = SendUserNotificationRequest {
                project_id: facts.project_id,
                user_id: recipient.user_id,
                event_type: message.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: message.subject,
                    is_subject_literal: true,
                    template_type: Some(message.template.to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: message.sms,
                call_message: message.call,
                push_title: message.push_title,
                push_body: message.push_body,
                push_url: Some(push_url.to_string()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(facts.project_id),
                    user_id: Some(recipient.user_id),
                    security_case_id: Some(facts.case_id),
                    ..NotificationAbout::default()
                },
            };
            let options = UserNotificationDeliveryOptions {
                at_once: message.force_immediate,
                attachments: Vec::new(),
                workspace_dm_blocks: workspace_dm.map(|dm| WorkspaceDirectMessageBlocks {
                    slack_blocks: dm.slack_blocks.clone(),
                    teams_card: dm.teams_card.clone(),
                    notification_text: dm.notification_text.clone(),
                    live_message_key: Some(dm.message_key.clone()),
                    content_hash: Some(dm.content_hash.clone()),
                }),
            };
            let sent = self
                .notifications
                .send_user_notification_with_options(&request, &options)
                .await;
            match sent {
                Ok(_) => notified.push(recipient.clone()),
                Err(error) => tracing::error!(
                    user_id = %recipient.user_id, case_id = %facts.case_id, error = %error,
                    "SecurityCaseNotifications: could not notify a user about a case"
                ),
            }
        }
        notified
    }

    /// The case's feed says who was told, one name each - a member by their name, else the
    /// part of their address before the "@", never their address. Nothing when nobody was told
    /// (`recordInFeed`).
    async fn record_in_feed(
        &self,
        facts: &Facts,
        notified: &[Recipient],
        feed_info: &str,
        display_color: &'static str,
    ) {
        if notified.is_empty() {
            return;
        }
        let names: Vec<String> = notified
            .iter()
            .map(|person| {
                Some(member_name(person.name.as_deref(), person.email.as_deref()))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string())
            })
            .collect();
        let items: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::from).collect();
        let more = FeedMarkdown::bullet_list(&items, None).into_string();
        let (project, case) = (facts.project_id.to_string(), facts.case_id.to_string());
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &project,
                security_case_id: &case,
                feed_info_in_markdown: feed_info,
                event_type: EVENT_NOTIFICATION,
                more_information_in_markdown: Some(&more),
                display_color: Some(display_color),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
    }

    /// The channels and chats of the project's Security Case rules that match the case and post
    /// this notice (`postToChannels`). Never fails: the people were told already.
    async fn post_to_channels(
        &self,
        facts: &Facts,
        update_kinds: Vec<WorkspaceUpdateKind>,
        markdown: String,
        notification_text: String,
    ) {
        let mut message = WorkspaceMessage::new(
            WorkspaceRecord::new(
                facts.project_id.to_string(),
                WorkspaceEventType::SecurityCase,
                facts.case_id.to_string(),
            ),
            markdown,
        );
        message.notification_text = Some(notification_text);
        message.update_kinds = Some(update_kinds);
        self.deps.workspace_messaging.post_message(&message).await;
    }
}

/// What was done on a held case (`SecurityCaseAiHoldWork`).
#[derive(Debug, Default)]
struct AiHoldWork {
    actions: Vec<AiHoldAction>,
    blocks: Vec<AiHoldBlock>,
    destinations: Vec<String>,
    is_nothing_through: bool,
}

/// A person of a `userId, name, email, timezone, clockFormat` row (`toRecipient`).
fn recipient_of(row: &sqlx::postgres::PgRow) -> Option<Recipient> {
    let text = |column: &str| {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .filter(|value| !value.is_empty())
    };
    Some(Recipient {
        user_id: row.try_get::<Option<Uuid>, _>("userId").ok().flatten()?,
        name: text("name"),
        email: text("email"),
        timezone: text("timezone"),
        clock_format: text("clockFormat"),
    })
}

/// Each person once, the first time they come (`uniquePeople`).
fn unique_people(people: Vec<Recipient>) -> Vec<Recipient> {
    let mut seen = HashSet::new();
    people
        .into_iter()
        .filter(|person| seen.insert(person.user_id))
        .collect()
}

/// A case's `entities` column as stored, each as written, for the merge to type and dedupe.
fn stored_entities(value: Option<&Value>) -> Vec<SecurityEntity> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let value = item.get("value")?.as_str()?;
            let entity_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            Some(SecurityEntity::new(entity_type, value))
        })
        .collect()
}

/// Gives the person every security case setting they do not have yet, email and push on
/// (`addSecurityCaseNotificationSettings`).
async fn ensure_security_case_settings(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    for event_type in SECURITY_CASE_EVENTS {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
                   "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
                   "alertByMattermost", "alertByCustomChannel"
               )
               SELECT $1, NOW(), NOW(), 1, $2, $3, $4,
                      TRUE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(event_type)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_case_values::NotificationChoiceKind;

    fn facts() -> Facts {
        Facts {
            case_id: Uuid::nil(),
            project_id: Uuid::nil(),
            number: "CASE-7".to_string(),
            title: "Brute force on *ssh*".to_string(),
            priority: "High".to_string(),
            priority_color: "#f97316".to_string(),
            is_critical: false,
            status: "New".to_string(),
            source: "Detection Rule".to_string(),
            assignee: "Unassigned".to_string(),
            entities: vec![
                SecurityEntity::new("IP Address", "203.0.113.7"),
                SecurityEntity::new("User", "root"),
            ],
            mitre_tactics: vec!["TA0006".to_string()],
            detection_count: 1,
            project_name: "Acme".to_string(),
            url: "https://oneuptime.example.com/dashboard/p/security-events/cases/c".to_string(),
            description_html: String::new(),
        }
    }

    fn high_and_above() -> NotificationChoice {
        NotificationChoice {
            name: "High".to_string(),
            kind: NotificationChoiceKind::AndAbove,
        }
    }

    #[test]
    fn a_new_case_at_a_persons_priority_reads_as_node_words_it() {
        let message = priority_reached_message(&facts(), true, &high_and_above(), None);
        assert_eq!(
            message.subject,
            "[CASE-7] New High security case: Brute force on *ssh*"
        );
        assert_eq!(message.event_type, EVENT_SECURITY_CASE_OPENED);
        assert_eq!(
            message.sms,
            "OneUptime: New High security case CASE-7: Brute force on *ssh*. Turn off in User Settings > Notification Settings."
        );
        assert_eq!(message.push_title, "New High security case CASE-7");
        assert_eq!(message.push_body, "Brute force on *ssh* (Acme)");
        assert_eq!(
            message.email_vars["reasonSentence"],
            "You can see this project's security cases, and you are told about cases at your chosen priority: High and above. Change it in User Settings > Notification Settings."
        );
        assert_eq!(
            message.email_vars["caseEntities"],
            "203.0.113.7 (IP Address), root (User)"
        );
        assert_eq!(
            message.email_vars["caseMitreTactics"],
            "TA0006 Credential Access"
        );
        assert!(!message.force_immediate);

        let risen = priority_reached_message(&facts(), false, &high_and_above(), None);
        assert_eq!(
            risen.subject,
            "[CASE-7] Security case is now High: Brute force on *ssh*"
        );
        assert_eq!(
            risen.email_vars["leadSentence"],
            "This security case in Acme is now High."
        );
        assert_eq!(
            risen.call,
            "This is a message from OneUptime. Security case CASE-7 is now High: Brute force on *ssh*. Open OneUptime to look into it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye."
        );
    }

    #[test]
    fn an_assignment_names_the_team_and_who_made_it() {
        let to_team = assigned_message(&facts(), Some("SOC"), Some("Ana Lee"));
        assert_eq!(
            to_team.subject,
            "[CASE-7] Security case assigned to SOC: Brute force on *ssh*"
        );
        assert_eq!(
            to_team.email_vars["leadSentence"],
            "Ana Lee assigned this High security case to SOC, a team you are on."
        );
        assert_eq!(
            to_team.email_vars["reasonSentence"],
            "You are on SOC, the team this case is assigned to. Change these emails in User Settings > Notification Settings."
        );
        let to_you = assigned_message(&facts(), None, None);
        assert_eq!(
            to_you.email_vars["leadSentence"],
            "This High security case was assigned to you."
        );
        assert_eq!(
            to_you.sms,
            "OneUptime: Security case CASE-7 (High) is assigned to you: Brute force on *ssh*. Turn off in User Settings > Notification Settings."
        );
    }

    #[test]
    fn a_target_alert_says_which_target_when_it_is_due_and_why_they_are_told() {
        let now = DateTime::parse_from_rfc3339("2026-12-16T10:12:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let target = TargetFacts {
            target: CaseTarget::Acknowledge,
            alert: TargetAlertKind::AtRisk,
            due_at: now + chrono::Duration::minutes(3),
            target_in_minutes: Some(15),
            now,
        };
        let recipient = Recipient {
            user_id: Uuid::nil(),
            name: None,
            email: None,
            timezone: Some("Europe/Berlin".to_string()),
            clock_format: Some("24-hour".to_string()),
        };
        let audience = TargetAudience {
            is_on_case: false,
            team_name: None,
            minimum: Some(high_and_above()),
        };
        let message = target_alert_message(&facts(), &target, &audience, &recipient);
        assert_eq!(
            message.subject,
            "[CASE-7] About to miss its acknowledge target: Brute force on *ssh*"
        );
        assert_eq!(
            message.email_vars["leadSentence"],
            "Nobody has taken this High security case on yet, and its acknowledge target is due in 3 minutes."
        );
        assert_eq!(
            message.email_vars["reasonSentence"],
            "Nobody is on this case yet, and you are told about cases at your chosen priority: High and above. Change these emails in User Settings > Notification Settings."
        );
        assert_eq!(
            message.email_vars["targetText"],
            "Acknowledge within 15 minutes"
        );
        assert_eq!(message.email_vars["dueTime"], "Dec 16, 2026, 11:15 CET");
        assert_eq!(
            message.email_vars["emailTitle"],
            "CASE-7 is about to miss its acknowledge target"
        );
        assert_eq!(
            message.push_body,
            "3 minutes left. High: Brute force on *ssh*"
        );
        assert!(message.force_immediate);

        let missed = TargetFacts {
            target: CaseTarget::Contain,
            alert: TargetAlertKind::Missed,
            target_in_minutes: Some(240),
            ..target
        };
        let on_team = TargetAudience {
            is_on_case: true,
            team_name: Some("SOC".to_string()),
            minimum: None,
        };
        let message = target_alert_message(&facts(), &missed, &on_team, &recipient);
        assert_eq!(
            message.email_vars["leadSentence"],
            "This High security case is not contained yet, and it missed its contain target of 4 hours."
        );
        assert_eq!(
            message.call,
            "This is a message from OneUptime. Security case CASE-7, priority High, missed its contain target: Brute force on *ssh*. Open OneUptime to work it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye."
        );
    }

    #[test]
    fn the_channels_get_the_case_in_a_few_escaped_lines() {
        let headline = FeedMarkdown::builder()
            .lit("🛡️ **New ")
            .text("High")
            .lit(" security case**")
            .build();
        assert_eq!(
            channel_markdown(&headline, &facts()),
            "🛡️ **New High security case**\n\n**[CASE-7](https://oneuptime.example.com/dashboard/p/security-events/cases/c)** Brute force on \\*ssh\\*\n\nPriority **High** · Status **New** · Unassigned\n\n1 detection\n\nEntities: `203.0.113.7` (IP Address), `root` (User)\n\nMITRE ATT&CK: TA0006 Credential Access"
        );
    }

    #[test]
    fn a_job_names_its_kind_and_the_setup_test_case_is_known_by_its_key() {
        let job = case_reached_priority_job("p", "c", Some("u"));
        assert_eq!(job.payload["jobName"], SECURITY_CASE_NOTIFICATION_JOB);
        assert_eq!(job.payload["data"]["kind"], "PriorityReached");
        assert_eq!(job.payload["data"]["actorUserId"], "u");
        assert_eq!(job.delay, PRIORITY_NOTIFICATION_DELAY);
        assert!(case_assigned_job("p", "c", None, None, Some("u"), None).is_none());
        let assigned = case_assigned_job("p", "c", None, Some("t"), None, Some("Contain"));
        assert_eq!(
            assigned.map(|job| job.payload["data"].clone()),
            Some(json!({
                "kind": "Assigned", "projectId": "p", "securityCaseId": "c",
                "teamId": "t", "playbookName": "Contain"
            }))
        );
        assert!(is_setup_test_grouping_key("entity:203.0.113.77"));
        assert!(!is_setup_test_grouping_key("entity:203.0.113.78"));
        assert_eq!(people(1), "1 person");
        assert_eq!(people(3), "3 people");
        assert_eq!(
            hand_off_sentence("TakenOver"),
            Some("A person took the case over.")
        );
        assert_eq!(hand_off_sentence("Bored"), None);
    }
}
