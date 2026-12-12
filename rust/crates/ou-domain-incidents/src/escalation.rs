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

use crate::schedule_math::{
    apply_restrictions, parse_timezone, LayerInput, ScheduleResolution, UserOverrideRecord,
};
use crate::state::{
    DomainClock, DomainError, EscalationRuleRecord, NotificationDispatcher, OnCallPolicyRecord,
    OnCallScheduleRecord, OnCallStore,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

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
    /// Parses wire route slug (`"incident"`, `"alert"`, `"incident-episode"`, `"alert-episode"`).
    pub fn from_route_slug(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "incident" => Ok(Self::Incident),
            "alert" => Ok(Self::Alert),
            "incident-episode" | "incidentepisode" => Ok(Self::IncidentEpisode),
            "alert-episode" | "alertepisode" => Ok(Self::AlertEpisode),
            "test-page" | "testpage" => Ok(Self::TestPage),
            other => Err(DomainError::BadData(format!(
                "Unsupported on-call record type: {other}"
            ))),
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

/// Result of a pass-on operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOnOutcome {
    /// Execution log UUID.
    pub execution_log_id: String,
    /// Resulting advance outcome after passing on.
    pub advance: AdvanceOutcome,
}

/// Result of an observer `seen` operation (explicitly never acknowledges the underlying record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenOutcome {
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

/// Core Wave 4 Escalation Chain Execution Engine.
#[derive(Debug)]
pub struct EscalationEngine {
    oncall_store: Arc<dyn OnCallStore>,
    dispatcher: Arc<dyn NotificationDispatcher>,
    clock: Arc<dyn DomainClock>,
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
        let mut out = Vec::with_capacity(schedule.layers.len());
        for layer in &schedule.layers {
            let mut users = layer.layer_users.clone();
            users.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
            let user_ids: Vec<String> = users.into_iter().map(|u| u.user_id).collect();
            let holidays = if let Some(cal_id) = layer.holiday_calendar_id.as_deref() {
                self.oncall_store
                    .get_holiday_calendar(cal_id)
                    .await?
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

        Ok((targets, earliest_off_hours_end))
    }

    /// Starts a new policy execution run:
    /// - Checks policy working hours (if outside working hours, holds in `Waiting`).
    /// - Otherwise transitions `Scheduled -> Started -> Executing` and executes the first
    ///   reachable level immediately.
    pub async fn start_execution(
        &self,
        req: StartExecutionRequest,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        let now = self.clock.now();
        let policy = self
            .oncall_store
            .get_policy(&req.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;

        // Check policy-level working hours restriction.
        if let Some(ref wh) = policy.working_hours {
            let tz = parse_timezone(policy.working_hours_timezone.as_deref());
            let active_now = apply_restrictions(now, now + Duration::seconds(1), wh, tz);
            if active_now.is_empty() {
                let next_windows = apply_restrictions(now, now + Duration::days(14), wh, tz);
                let hold_until = next_windows.first().map(|(s, _)| *s);
                let log = ExecutionLogRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: req.project_id.to_lowercase(),
                    on_call_duty_policy_id: policy.id.clone(),
                    record_kind: req.record_kind,
                    record_id: req.record_id.to_lowercase(),
                    trigger_title: req.trigger_title,
                    status: OnCallDutyPolicyStatus::Waiting,
                    status_message: "Held until policy working hours start.".to_string(),
                    last_executed_escalation_rule_order: 0,
                    last_executed_escalation_rule_id: None,
                    last_escalation_rule_executed_at: None,
                    executed_policy_repeats: 0,
                    user_notification_event_count: 0,
                    wait_until: hold_until,
                    acknowledged_by_user_id: None,
                    acknowledged_at: None,
                    created_at: now,
                    passed_on_user_ids: Vec::new(),
                    is_test_page: req.is_test_page,
                    started_by_user_id: None,
                };
                self.oncall_store.upsert_execution_log(log.clone()).await?;
                let outcome = AdvanceOutcome {
                    execution_log_id: log.id.clone(),
                    claimed: true,
                    status: log.status,
                    executed_rule_id: None,
                    paged_user_ids: Vec::new(),
                    merged_user_ids: Vec::new(),
                    skipped_rule_ids: Vec::new(),
                    wait_until: hold_until,
                };
                return Ok((log, outcome));
            }
        }

        // Scheduled -> Started -> Executing.
        let mut log = ExecutionLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: req.project_id.to_lowercase(),
            on_call_duty_policy_id: policy.id.clone(),
            record_kind: req.record_kind,
            record_id: req.record_id.to_lowercase(),
            trigger_title: req.trigger_title,
            status: OnCallDutyPolicyStatus::Scheduled,
            status_message: "Scheduled for execution.".to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: req.is_test_page,
            started_by_user_id: None,
        };
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        log.status = OnCallDutyPolicyStatus::Started;
        log.status_message = "Execution started.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        log.status = OnCallDutyPolicyStatus::Executing;
        log.status_message = "Executing escalation rules.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        let outcome = self.advance_execution(&log.id, None, true).await?;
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
        if log.status != OnCallDutyPolicyStatus::Waiting {
            return Ok(AdvanceOutcome {
                execution_log_id: log.id,
                claimed: false,
                status: log.status,
                executed_rule_id: log.last_executed_escalation_rule_id,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: log.wait_until,
            });
        }
        if let Some(until) = log.wait_until {
            if now < until {
                return Ok(AdvanceOutcome {
                    execution_log_id: log.id,
                    claimed: false,
                    status: log.status,
                    executed_rule_id: log.last_executed_escalation_rule_id,
                    paged_user_ids: Vec::new(),
                    merged_user_ids: Vec::new(),
                    skipped_rule_ids: Vec::new(),
                    wait_until: log.wait_until,
                });
            }
        }
        log.status = OnCallDutyPolicyStatus::Executing;
        log.wait_until = None;
        log.status_message = "Resumed from off-hours hold.".to_string();
        self.oncall_store.upsert_execution_log(log).await?;
        self.advance_execution(execution_log_id, None, true).await
    }

    /// Atomically advances an `Executing` escalation run to its next dynamic level (or
    /// explicit `target_rule_id` for pass-on).
    ///
    /// - Uses `claim_escalation_advance` CAS so concurrent callers advance at most once.
    /// - If `immediate == false`, verifies `escalate_after_in_minutes` has elapsed since
    ///   `last_escalation_rule_executed_at` (unless the previous level was undelivered).
    /// - Immediately skips empty levels (nobody on call / all away / passed on) in a loop.
    /// - If a full pass reaches nobody and an off-hours schedule has a future active hour,
    ///   transitions to `Waiting` with `wait_until`; otherwise terminates as
    ///   `ExecutionCompletedNoOneNotified`.
    pub async fn advance_execution(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
    ) -> Result<AdvanceOutcome, DomainError> {
        let now = self.clock.now();
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        if log.status != OnCallDutyPolicyStatus::Executing {
            return Ok(AdvanceOutcome {
                execution_log_id: log.id,
                claimed: false,
                status: log.status,
                executed_rule_id: log.last_executed_escalation_rule_id,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: log.wait_until,
            });
        }

        let policy = self
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;
        let rules = self.oncall_store.list_escalation_rules(&policy.id).await?;

        // Check timeout unless immediate (first run, pass-on, or undelivered immediate advance).
        if !immediate {
            if let Some(last_at) = log.last_escalation_rule_executed_at {
                let wait_mins = log
                    .last_executed_escalation_rule_id
                    .as_deref()
                    .and_then(|rid| rules.iter().find(|r| r.id.eq_ignore_ascii_case(rid)))
                    .map(|r| r.escalate_after_in_minutes.max(0))
                    .unwrap_or(0);
                if now < last_at + Duration::minutes(wait_mins) {
                    return Ok(AdvanceOutcome {
                        execution_log_id: log.id,
                        claimed: false,
                        status: log.status,
                        executed_rule_id: log.last_executed_escalation_rule_id,
                        paged_user_ids: Vec::new(),
                        merged_user_ids: Vec::new(),
                        skipped_rule_ids: Vec::new(),
                        wait_until: None,
                    });
                }
            }
        }

        // Atomic CAS claim on `last_escalation_rule_executed_at`.
        let prev_at = log.last_escalation_rule_executed_at;
        // Guarantee a strictly fresh claim timestamp if the clock didn't move yet.
        let claim_at = match prev_at {
            Some(prev) if now <= prev => prev + Duration::milliseconds(1),
            _ => now,
        };
        let won = self
            .oncall_store
            .claim_escalation_advance(&log.id, prev_at, claim_at)
            .await?;
        if !won {
            let latest = self
                .oncall_store
                .get_execution_log(&log.id)
                .await?
                .unwrap_or(log);
            return Ok(AdvanceOutcome {
                execution_log_id: latest.id,
                claimed: false,
                status: latest.status,
                executed_rule_id: latest.last_executed_escalation_rule_id,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: latest.wait_until,
            });
        }

        // Load updated log after winning CAS.
        let mut cur_log = self
            .oncall_store
            .get_execution_log(&log.id)
            .await?
            .unwrap_or(log);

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

        // Build candidate rules starting strictly after the current place (`OnCallRunLevel`),
        // surviving mid-run edits/deletes.
        let mut candidates: Vec<EscalationRuleRecord> = next_rules_after(
            &rules,
            cur_log.last_executed_escalation_rule_order,
            cur_log.last_executed_escalation_rule_id.as_deref(),
        );

        // If pass-on requested an explicit target level, mark intermediate levels as skipped.
        if let Some(target_id) = target_rule_id {
            if let Some(pos) = candidates
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(target_id))
            {
                for skipped in &candidates[..pos] {
                    skipped_rule_ids.push(skipped.id.clone());
                    self.oncall_store
                        .add_execution_log_timeline(ExecutionLogTimelineRecord {
                            id: Uuid::new_v4().to_string(),
                            execution_log_id: cur_log.id.clone(),
                            project_id: cur_log.project_id.clone(),
                            on_call_duty_policy_id: policy.id.clone(),
                            escalation_rule_id: Some(skipped.id.clone()),
                            escalation_rule_order: Some(skipped.order),
                            alerted_user_id: None,
                            status: "Skipped".to_string(),
                            status_message: format!(
                                "Skipped level '{}' via explicit pass-on target.",
                                skipped.name
                            ),
                            is_skipped: true,
                            created_at: now,
                        })
                        .await?;
                }
                candidates = candidates.split_off(pos);
            } else {
                // Roll back CAS if explicit target rule doesn't exist ahead of current position.
                let _ = self
                    .oncall_store
                    .give_back_escalation_advance(&cur_log.id, claim_at, prev_at)
                    .await;
                return Err(DomainError::BadData(
                    "Selected escalation level is not ahead of the current level.".to_string(),
                ));
            }
        }

        // If no candidates left in this pass, check policy repeat before completing.
        if candidates.is_empty()
            && policy.repeat_policy_if_no_one_acknowledges
            && cur_log.executed_policy_repeats
                < policy.repeat_policy_if_no_one_acknowledges_no_of_times
            && !rules.is_empty()
            && cur_log.user_notification_event_count > 0
        {
            cur_log.executed_policy_repeats += 1;
            cur_log.last_executed_escalation_rule_order = 0;
            cur_log.last_executed_escalation_rule_id = None;
            candidates = rules.clone();
        }

        // Iterate candidate rules, immediately skipping empty levels.
        for rule in candidates {
            let (targets, off_hours_end) = self
                .resolve_rule_targets(&policy, &rule, &overrides, &passed_on_set, now)
                .await?;
            if let Some(oh) = off_hours_end {
                earliest_off_hours = Some(match earliest_off_hours {
                    Some(cur) => cur.min(oh),
                    None => oh,
                });
            }

            if targets.is_empty() {
                skipped_rule_ids.push(rule.id.clone());
                cur_log.last_executed_escalation_rule_order = rule.order;
                cur_log.last_executed_escalation_rule_id = Some(rule.id.clone());
                self.oncall_store
                    .add_execution_log_timeline(ExecutionLogTimelineRecord {
                        id: Uuid::new_v4().to_string(),
                        execution_log_id: cur_log.id.clone(),
                        project_id: cur_log.project_id.clone(),
                        on_call_duty_policy_id: policy.id.clone(),
                        escalation_rule_id: Some(rule.id.clone()),
                        escalation_rule_order: Some(rule.order),
                        alerted_user_id: None,
                        status: "Skipped".to_string(),
                        status_message: format!(
                            "Skipped level '{}': no one is on call or available.",
                            rule.name
                        ),
                        is_skipped: true,
                        created_at: now,
                    })
                    .await?;
                continue;
            }

            // Dispatch notifications to each target (with merged-page dedup).
            let mut paged_user_ids = Vec::new();
            let mut merged_user_ids = Vec::new();
            let existing_user_logs = self
                .oncall_store
                .list_user_on_call_logs(&cur_log.project_id)
                .await?;

            for uid in targets {
                // Check if user already has an active primary page for the exact same record.
                let active_primary = existing_user_logs.iter().find(|ul| {
                    ul.user_id.eq_ignore_ascii_case(&uid)
                        && ul.record_kind == cur_log.record_kind
                        && ul.record_id.eq_ignore_ascii_case(&cur_log.record_id)
                        && matches!(
                            ul.status,
                            UserNotificationExecutionStatus::Scheduled
                                | UserNotificationExecutionStatus::Executing
                        )
                });

                if let Some(primary) = active_primary {
                    let merged_log = UserOnCallLogRecord {
                        id: Uuid::new_v4().to_string(),
                        project_id: cur_log.project_id.clone(),
                        user_id: uid.clone(),
                        execution_log_id: cur_log.id.clone(),
                        escalation_rule_id: Some(rule.id.clone()),
                        record_kind: cur_log.record_kind,
                        record_id: cur_log.record_id.clone(),
                        status: UserNotificationExecutionStatus::AlreadyPaged,
                        merged_into_user_on_call_log_id: Some(primary.id.clone()),
                        seen_at: None,
                        acknowledged_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    self.oncall_store
                        .upsert_user_on_call_log(merged_log)
                        .await?;
                    merged_user_ids.push(uid.clone());
                    self.oncall_store
                        .add_execution_log_timeline(ExecutionLogTimelineRecord {
                            id: Uuid::new_v4().to_string(),
                            execution_log_id: cur_log.id.clone(),
                            project_id: cur_log.project_id.clone(),
                            on_call_duty_policy_id: policy.id.clone(),
                            escalation_rule_id: Some(rule.id.clone()),
                            escalation_rule_order: Some(rule.order),
                            alerted_user_id: Some(uid),
                            status: "Already Paged".to_string(),
                            status_message: "User already paged for this record; merged."
                                .to_string(),
                            is_skipped: false,
                            created_at: now,
                        })
                        .await?;
                    continue;
                }

                let user_log_id = Uuid::new_v4().to_string();
                let user_log = UserOnCallLogRecord {
                    id: user_log_id.clone(),
                    project_id: cur_log.project_id.clone(),
                    user_id: uid.clone(),
                    execution_log_id: cur_log.id.clone(),
                    escalation_rule_id: Some(rule.id.clone()),
                    record_kind: cur_log.record_kind,
                    record_id: cur_log.record_id.clone(),
                    status: UserNotificationExecutionStatus::Executing,
                    merged_into_user_on_call_log_id: None,
                    seen_at: None,
                    acknowledged_at: None,
                    created_at: now,
                    updated_at: now,
                };
                self.oncall_store.upsert_user_on_call_log(user_log).await?;

                let timeline_item_id = Uuid::new_v4().to_string();
                let timeline_item = UserOnCallLogTimelineRecord {
                    id: timeline_item_id,
                    project_id: cur_log.project_id.clone(),
                    user_id: uid.clone(),
                    execution_log_id: cur_log.id.clone(),
                    user_on_call_log_id: user_log_id.clone(),
                    channel: "Push".to_string(),
                    status: "Sent".to_string(),
                    status_message: format!("Paged for {}", cur_log.trigger_title),
                    is_observer: false,
                    acknowledged_at: None,
                    created_at: now,
                };
                self.oncall_store
                    .upsert_user_on_call_log_timeline(timeline_item)
                    .await?;

                let delivered = self
                    .dispatcher
                    .dispatch_page(
                        &cur_log.project_id,
                        &cur_log.id,
                        &uid,
                        &format!("On-Call Page: {}", cur_log.trigger_title),
                    )
                    .await?;

                if !delivered {
                    let mut failed_ul = self
                        .oncall_store
                        .get_user_on_call_log(&user_log_id)
                        .await?
                        .unwrap_or(UserOnCallLogRecord {
                            id: user_log_id.clone(),
                            project_id: cur_log.project_id.clone(),
                            user_id: uid.clone(),
                            execution_log_id: cur_log.id.clone(),
                            escalation_rule_id: Some(rule.id.clone()),
                            record_kind: cur_log.record_kind,
                            record_id: cur_log.record_id.clone(),
                            status: UserNotificationExecutionStatus::Error,
                            merged_into_user_on_call_log_id: None,
                            seen_at: None,
                            acknowledged_at: None,
                            created_at: now,
                            updated_at: now,
                        });
                    failed_ul.status = UserNotificationExecutionStatus::Error;
                    failed_ul.updated_at = now;
                    self.oncall_store.upsert_user_on_call_log(failed_ul).await?;
                }

                paged_user_ids.push(uid.clone());
                cur_log.user_notification_event_count += 1;

                self.oncall_store
                    .add_execution_log_timeline(ExecutionLogTimelineRecord {
                        id: Uuid::new_v4().to_string(),
                        execution_log_id: cur_log.id.clone(),
                        project_id: cur_log.project_id.clone(),
                        on_call_duty_policy_id: policy.id.clone(),
                        escalation_rule_id: Some(rule.id.clone()),
                        escalation_rule_order: Some(rule.order),
                        alerted_user_id: Some(uid),
                        status: "Notification Sent".to_string(),
                        status_message: format!("Notification sent on level '{}'.", rule.name),
                        is_skipped: false,
                        created_at: now,
                    })
                    .await?;
            }

            cur_log.last_executed_escalation_rule_order = rule.order;
            cur_log.last_executed_escalation_rule_id = Some(rule.id.clone());
            cur_log.last_escalation_rule_executed_at = Some(claim_at);
            cur_log.status = OnCallDutyPolicyStatus::Executing;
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

        // Reached end of pass without paging anyone on remaining levels.
        if cur_log.user_notification_event_count == 0 {
            if let Some(hold_until) = earliest_off_hours {
                cur_log.status = OnCallDutyPolicyStatus::Waiting;
                cur_log.wait_until = Some(hold_until);
                cur_log.last_executed_escalation_rule_order = 0;
                cur_log.last_executed_escalation_rule_id = None;
                cur_log.status_message =
                    "Targeted schedule is in off-hours; holding until active hours.".to_string();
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
                    wait_until: Some(hold_until),
                });
            }
            cur_log.status = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;
            cur_log.status_message =
                "Execution completed: no one was on call or available across the policy."
                    .to_string();
        } else {
            cur_log.status = OnCallDutyPolicyStatus::ExecutionCompleted;
            cur_log.status_message = "Execution completed across all escalation rules.".to_string();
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
            wait_until: None,
        })
    }

    /// Marks all notifications at the current level as undelivered.
    ///
    /// - If there is a next level in the current pass, immediately advances to it without
    ///   waiting `escalate_after_in_minutes`.
    /// - If this was the final level of the pass and repeats are enabled, waits the level's
    ///   original timeout before repeating (does NOT loop immediately!).
    pub async fn report_level_undelivered(
        &self,
        execution_log_id: &str,
        rule_id: &str,
    ) -> Result<AdvanceOutcome, DomainError> {
        let now = self.clock.now();
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        // Mark all user logs for this execution+rule as Undelivered.
        let user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        for mut ul in user_logs {
            if ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                && ul
                    .escalation_rule_id
                    .as_deref()
                    .is_some_and(|r| r.eq_ignore_ascii_case(rule_id))
            {
                ul.status = UserNotificationExecutionStatus::Error;
                ul.updated_at = now;
                self.oncall_store
                    .upsert_user_on_call_log(ul.clone())
                    .await?;
                // Promote any merged `AlreadyPaged` log waiting on this primary page!
                self.promote_merged_pages_of(&log.project_id, &ul.id)
                    .await?;
            }
        }

        // Only advance immediately if another level exists in the CURRENT pass.
        let rules = self
            .oncall_store
            .list_escalation_rules(&log.on_call_duty_policy_id)
            .await?;
        let remaining_in_pass = next_rules_after(
            &rules,
            log.last_executed_escalation_rule_order,
            log.last_executed_escalation_rule_id.as_deref(),
        );
        if remaining_in_pass.is_empty() {
            // Final level of pass: wait original timeout before repeating.
            return Ok(AdvanceOutcome {
                execution_log_id: log.id,
                claimed: false,
                status: log.status,
                executed_rule_id: log.last_executed_escalation_rule_id,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: None,
            });
        }

        self.advance_execution(execution_log_id, None, true).await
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

        if !log.status.is_terminal() {
            log.status = OnCallDutyPolicyStatus::ExecutionCompleted;
            log.acknowledged_by_user_id = Some(user_id.to_lowercase());
            log.acknowledged_at = Some(now);
            log.status_message = format!("Acknowledged by user {}.", user_id.to_lowercase());
            self.oncall_store.upsert_execution_log(log.clone()).await?;

            self.oncall_store
                .add_execution_log_timeline(ExecutionLogTimelineRecord {
                    id: Uuid::new_v4().to_string(),
                    execution_log_id: log.id.clone(),
                    project_id: log.project_id.clone(),
                    on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                    escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                    escalation_rule_order: Some(log.last_executed_escalation_rule_order),
                    alerted_user_id: Some(user_id.to_lowercase()),
                    status: "Successfully Acknowledged".to_string(),
                    status_message: "Page acknowledged.".to_string(),
                    is_skipped: false,
                    created_at: now,
                })
                .await?;
        }

        let user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        for mut ul in user_logs {
            if ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                && ul.user_id.eq_ignore_ascii_case(user_id)
            {
                ul.status = UserNotificationExecutionStatus::Completed;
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

        Ok(log)
    }

    /// Passes an active page on from `user_id` to the next level (or explicit `target_rule_id`),
    /// promoting any merged pages that depended on this user's primary page.
    pub async fn pass_on_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
        target_rule_id: Option<&str>,
    ) -> Result<PassOnOutcome, DomainError> {
        let now = self.clock.now();
        let mut log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        let uid_norm = user_id.to_lowercase();
        if !log.passed_on_user_ids.contains(&uid_norm) {
            log.passed_on_user_ids.push(uid_norm.clone());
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
                alerted_user_id: Some(uid_norm.clone()),
                status: "Passed On".to_string(),
                status_message: "User passed page on.".to_string(),
                is_skipped: false,
                created_at: now,
            })
            .await?;

        let user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        for mut ul in user_logs {
            if ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                && ul.user_id.eq_ignore_ascii_case(&uid_norm)
            {
                ul.status = UserNotificationExecutionStatus::PassedOn;
                ul.updated_at = now;
                self.oncall_store
                    .upsert_user_on_call_log(ul.clone())
                    .await?;
                self.promote_merged_pages_of(&log.project_id, &ul.id)
                    .await?;
            }
        }

        let advance = self
            .advance_execution(&log.id, target_rule_id, true)
            .await?;
        Ok(PassOnOutcome {
            execution_log_id: log.id,
            advance,
        })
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

    /// Marks an observer page as `seen` for `(project_id, record_kind, record_id, user_id)`.
    /// Explicitly NEVER acknowledges the execution log or underlying record!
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
        let logs = self.oncall_store.list_user_on_call_logs(project_id).await?;
        for mut ul in logs {
            if ul.record_kind == record_kind
                && ul.record_id.eq_ignore_ascii_case(&rid)
                && ul.user_id.eq_ignore_ascii_case(&uid)
            {
                ul.seen_at = Some(now);
                ul.updated_at = now;
                self.oncall_store.upsert_user_on_call_log(ul).await?;
            }
        }
        Ok(SeenOutcome {
            record_kind,
            record_id: rid,
            user_id: uid,
            seen_at: now,
            acknowledged_record: false,
        })
    }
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

/// Resolves escalation rules strictly after the run's current place `(last_order, last_id)`,
/// handling mid-run edits/deletes cleanly.
fn next_rules_after(
    sorted_rules: &[EscalationRuleRecord],
    last_order: i32,
    last_rule_id: Option<&str>,
) -> Vec<EscalationRuleRecord> {
    if last_rule_id.is_none() && last_order <= 0 {
        return sorted_rules.to_vec();
    }
    sorted_rules
        .iter()
        .filter(|r| {
            if r.order > last_order {
                true
            } else if r.order == last_order {
                match last_rule_id {
                    Some(last_id) => r.id.as_str() > last_id.to_lowercase().as_str(),
                    None => true,
                }
            } else {
                false
            }
        })
        .cloned()
        .collect()
}
