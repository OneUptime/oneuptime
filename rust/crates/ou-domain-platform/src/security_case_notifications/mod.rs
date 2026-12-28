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
//!   marked in one compare-and-set, so a rise is told only to the people whose priority it
//!   newly reaches.
//! - **Assigned**: a case is assigned to the person, or to a team they are on.
//! - **TargetAlert**: a case is about to miss a response target, or misses it
//!   (`security_case_targets`), told to the people on it - or, when nobody on it can see it, to
//!   the people told about cases at its priority. Never held back.
//! - **TaskAssigned**: a task on a case is handed to the person.
//! - **AiHandedOff**: OneUptime AI handed the case to people, and why; told to the same people
//!   as a **TargetAlert**.
//! - **StepRegressed**: a step of the case that OneUptime saw done stopped holding; told to
//!   the same people as well.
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
//! A notice is queued in the transaction that saves what it tells of ([`kept_with`]), and tried
//! again until each of them is told (`notice`): what it needs is read before the case is marked
//! as told, and whom it told is kept for each person.
//!
//! Covers all 7 notification kinds (`PriorityReached` including end of OneUptime AI's hold,
//! `Assigned`, `ApprovalRequested` with email evidence and Slack/Microsoft Teams DM approval
//! buttons, `TargetAlert`, `TaskAssigned`, `StepRegressed`, and `AiHandedOff`) as well as
//! browser Web Push persistence (`requireInteraction`) and per-case replacement (`tag`).

mod delivery;
mod handlers;
pub(crate) mod kept_with;
mod messages;
mod notice;
#[cfg(test)]
mod tests;

pub use messages::{security_case_summary_markdown, CaseSummary};

use self::messages::people;
use self::notice::Notice;
use crate::security_case_targets::{CaseTarget, TargetAlertKind, TargetMoments};
use crate::security_data_hooks::common::worker_job;
use crate::security_signals::entities::SecurityEntity;
use crate::security_signals::security_case_grouping_key;
use chrono::{DateTime, Utc};
use ou_jobs::EnqueueJob;
use ou_model_hooks::DashboardUrl;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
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
pub(super) const NEW_CASE_WINDOW_MS: i64 = 60 * 60 * 1000;

/// At most this many entities are named in a message; the rest are counted.
pub(super) const ENTITY_NAME_LIMIT: usize = 10;

/// At most this many entities are listed in a case's summary (`SUMMARY_ENTITY_LIMIT`).
pub(super) const SUMMARY_ENTITY_LIMIT: usize = 10;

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
pub(super) const SECURITY_CASE_EVENTS: [&str; 7] = [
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

pub(super) const SETTINGS_SENTENCE: &str =
    "Change these emails in User Settings > Notification Settings.";
pub(super) const CALL_ENDING: &str =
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

    pub(super) fn from_value(value: &str) -> Option<Self> {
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
/// (`SecurityCaseNotifications.enqueue`: a job id of its own each time). It is to be queued with
/// what it tells of (`enqueue_with`).
pub(super) fn notification_job(data: Value, delay: Duration) -> EnqueueJob {
    let mut job = worker_job(SECURITY_CASE_NOTIFICATION_JOB, data, delay, None);
    notice::keep_in(&mut job);
    job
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
    pub(super) fn told(kind: NotificationKind, notified: Vec<Recipient>) -> Self {
        let count = notified.len();
        Self {
            notified: notified.into_iter().map(|r| r.user_id).collect(),
            summary: format!("{}: notified {}", kind.as_str(), people(count)),
        }
    }

    pub(super) fn dropped(why: &str) -> Self {
        Self {
            notified: Vec::new(),
            summary: why.to_string(),
        }
    }
}

/// A job's own words, read back: an id (`readId`).
pub(super) fn read_id(data: &Value, key: &str) -> Option<Uuid> {
    data.get(key)
        .and_then(Value::as_str)
        .and_then(|value| Uuid::try_parse(value).ok())
}

/// A job's own words, read back: text, when there is some (`readText`).
pub(super) fn read_text<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// Sends one queued notice (`runJob`): the job's `payload`, or its `data` alone. A job without its
/// project or case, or of a kind nobody knows, is dropped, as Node drops it.
///
/// # Errors
///
/// Something it needs could not be read, or somebody is still to be told. The next try of the
/// job goes on from there.
pub async fn run_job(deps: &ExecutorDeps, payload: &Value) -> Result<NotificationRun, String> {
    let notifications = UserNotificationService::from_executor_deps(deps);
    run_job_with_notifications(deps, notifications, payload).await
}

/// [`run_job`] with a caller-supplied [`UserNotificationService`] (so tests can point Slack,
/// Microsoft Teams, and Browser Web Push clients at local mock HTTP servers).
///
/// # Errors
///
/// As [`run_job`]'s.
pub async fn run_job_with_notifications(
    deps: &ExecutorDeps,
    notifications: UserNotificationService,
    payload: &Value,
) -> Result<NotificationRun, String> {
    let data = payload.get("data").unwrap_or(payload);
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
    let notice = Notice::of(payload, kind);
    let notifier = Notifier::with_notifications(deps, notifications, notice).await;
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
pub(super) struct CaseIds {
    pub(super) project_id: Uuid,
    pub(super) case_id: Uuid,
}

/// Somebody a notice may go to (`SecurityCaseRecipient`): their account as OneUptime read it,
/// which a line names them by, and their own time zone, clock and language.
#[derive(Debug, Clone)]
pub(super) struct Recipient {
    pub(super) user_id: Uuid,
    pub(super) name: Option<String>,
    pub(super) email: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) clock_format: Option<String>,
    pub(super) language: Option<String>,
}

/// A person's setting for one event, as far as who is told reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Setting {
    pub(super) minimum_priority_id: Option<Uuid>,
    pub(super) has_channel_on: bool,
}

/// What every message about a case says about it (`SecurityCaseMessageFacts`).
#[derive(Debug, Clone)]
pub(super) struct Facts {
    pub(super) case_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) number: String,
    pub(super) title: String,
    pub(super) priority: String,
    pub(super) priority_color: String,
    pub(super) is_critical: bool,
    pub(super) status: String,
    pub(super) source: String,
    pub(super) assignee: String,
    pub(super) entities: Vec<SecurityEntity>,
    pub(super) mitre_tactics: Vec<String>,
    pub(super) detection_count: i64,
    pub(super) project_name: String,
    pub(super) url: String,
    pub(super) description_html: String,
}

impl Facts {
    pub(super) const fn ids(&self) -> CaseIds {
        CaseIds {
            project_id: self.project_id,
            case_id: self.case_id,
        }
    }
}

/// What one notice says, in every form a person may receive it (`SecurityCaseMessage`).
#[derive(Debug, Clone)]
pub(super) struct Message {
    pub(super) event_type: &'static str,
    pub(super) subject: String,
    pub(super) template: &'static str,
    pub(super) email_vars: Map<String, Value>,
    pub(super) sms: String,
    pub(super) call: String,
    pub(super) push_title: String,
    pub(super) push_body: String,
    pub(super) push_type: &'static str,
    pub(super) require_interaction: bool,
    pub(super) force_immediate: bool,
}

/// What a held case says when OneUptime AI's hold ends (`aiHold` arg of `buildPriorityReachedMessage`).
#[derive(Debug, Clone)]
pub(super) struct AiHoldNotice {
    pub(super) reason: String,
    pub(super) done: Vec<String>,
}

/// A case as the job reads it (`readCase`).
#[derive(Debug, Clone)]
pub(super) struct CaseRow {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) number: Option<String>,
    pub(super) title: Option<String>,
    pub(super) description: Option<String>,
    pub(super) priority_id: Option<Uuid>,
    pub(super) notified_priority_id: Option<Uuid>,
    pub(super) status_id: Option<Uuid>,
    pub(super) source: Option<String>,
    pub(super) entities: Option<Value>,
    pub(super) mitre_tactics: Option<Value>,
    pub(super) detection_count: Option<i64>,
    pub(super) assigned_to_user_id: Option<Uuid>,
    pub(super) assigned_to_team_id: Option<Uuid>,
    pub(super) grouping_key: Option<String>,
    pub(super) created_at: Option<DateTime<Utc>>,
    pub(super) moments: TargetMoments,
    pub(super) ai_hold_outcome: Option<String>,
    pub(super) ai_hold_ended_at: Option<DateTime<Utc>>,
    pub(super) ai_hold_ended_by_user_id: Option<Uuid>,
    pub(super) ai_hand_off_reason: Option<String>,
    pub(super) ai_verdict: Option<String>,
    pub(super) ai_took_case_at: Option<DateTime<Utc>>,
}

impl CaseRow {
    pub(super) fn is_setup_test(&self) -> bool {
        self.grouping_key
            .as_deref()
            .is_some_and(is_setup_test_grouping_key)
    }
}

/// The job's reach: the database, the service the reads of people's own access go through, the
/// notification settings' delivery, and where the dashboard is.
pub(super) struct Notifier<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) notifications: UserNotificationService,
    /// What it sends.
    pub(super) notice: Notice,
    pub(super) dashboard: DashboardUrl,
    pub(super) product: String,
    pub(super) ai_name: String,
}

impl<'a> Notifier<'a> {
    pub(super) async fn with_notifications(
        deps: &'a ExecutorDeps,
        notifications: UserNotificationService,
        notice: Notice,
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
            notice,
            dashboard: DashboardUrl::from_env(&deps.env),
            ai_name: format!("{product} AI"),
            product,
        }
    }

    pub(super) fn pool(&self) -> &PgPool {
        &self.deps.pool
    }
}
