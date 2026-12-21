//! Real on-call policy scheduling when an Incident, Alert, IncidentEpisode, or AlertEpisode opens
//! (`#14413`).
//!
//! Mirrors Node's `IncidentService` / `AlertService` / `IncidentEpisodeService` /
//! `AlertEpisodeService` on-call rule evaluation and `executeOnCallDutyPoliciesAsync`:
//!
//! 1. Verifies the record starts `Open` (already acknowledged, resolved, or deleted records do not
//!    page on call, matching `StartingStageUtil.pagesOnCall`).
//! 2. Collects all `onCallDutyPolicies` already attached to the record via its M2M join table.
//! 3. Evaluates enabled project on-call rules (`IncidentOnCallRule`, `AlertOnCallRule`,
//!    `IncidentEpisodeOnCallRule`, `AlertEpisodeOnCallRule`) — supporting both structured
//!    `criteria` JSONB and legacy filter columns/patterns — attaches responder policies to the
//!    record's join table, keeps observer policies unattached (`isObserverPage = true`), and
//!    computes working-hours holds via [`EscalationEngine::compute_rule_paging_hold`].
//! 4. Stamps `onCallPoliciesStartedAt` (and `isOnCallPolicyExecuted` on episodes), deduplicates
//!    against existing `OnCallDutyPolicyExecutionLog` rows for the record, and schedules real
//!    (`is_test_page: false`) policy runs via [`EscalationEngine::schedule_execution_with_hold`]
//!    so `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` pages Level 1 immediately with
//!    the live notification dispatcher (or wakes at `pagingStartsAt` when held for working hours).

use crate::escalation::{
    EscalationEngine, ExecutionLogRecord, OnCallDutyPolicyStatus, StartExecutionRequest,
    TriggeredRecordKind,
};
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use crate::paging_feed::run_text::{
    get_on_call_policy_run_started_early_reason, run_ended_while_waiting_message,
    run_record_handled_message, run_record_resolved_message,
};
use crate::paging_feed::runs::tell_run;
use crate::paging_feed::{PagingFeedDeps, RunFeedNews};
use crate::pg::pg_err;
use crate::pg::PgOnCallStore;
use crate::policy_runs::ai_holds::{AI_HOLD_HANDED_OFF, AI_HOLD_HOLDING};
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::rules::load_state_definitions;
use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainClock, DomainError, ManualClock,
    NotificationDispatcher, OnCallRuleKind, OnCallRuleRecord, OnCallStore,
    RecordingNotificationDispatcher, SystemClock,
};
use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::notification::TriggerType;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Legacy regular expression written by Node for criteria that can never match (`RuleCriteria.ts`).
const LEGACY_NEVER_MATCH_PATTERN: &str = "(?!)";

/// Prefix written on a waiting run that reached nobody and is waiting for a schedule's on-call
/// hours to begin (`ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START`, `#12654`).
const ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START: &str =
    "Waiting for on-call hours. ";

/// Summary returned by [`schedule_on_call_policies_for_record`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduledRecordPolicies {
    /// `true` if this call set `onCallPoliciesStartedAt` from `NULL`.
    pub claimed_start: bool,
    /// Enabled project on-call rule IDs that matched this record.
    pub matched_rule_ids: Vec<Uuid>,
    /// Deduplicated responder policy IDs attached directly or via matching rules.
    pub responder_policy_ids: Vec<Uuid>,
    /// Deduplicated observer-only policy IDs from matching `Observers` rules.
    pub observer_policy_ids: Vec<Uuid>,
    /// `OnCallDutyPolicyExecutionLog` IDs created by this call.
    pub execution_log_ids: Vec<Uuid>,
    /// Subset of `execution_log_ids` scheduled to page immediately (`status = 'Scheduled'`,
    /// not held in `Waiting` and not archived-policy `Error`).
    pub immediate_execution_log_ids: Vec<Uuid>,
}

/// The kind of record a policy run pages about, as `notification.trigger.type` names it. A test
/// page names no record, so it has none (`kindOf`).
fn trigger_type_of(kind: TriggeredRecordKind) -> Option<TriggerType> {
    match kind {
        TriggeredRecordKind::Incident => Some(TriggerType::Incident),
        TriggeredRecordKind::Alert => Some(TriggerType::Alert),
        TriggeredRecordKind::IncidentEpisode => Some(TriggerType::IncidentEpisode),
        TriggeredRecordKind::AlertEpisode => Some(TriggerType::AlertEpisode),
        TriggeredRecordKind::TestPage => None,
    }
}

#[derive(Debug, Clone, Copy)]
struct RecordOnCallSpec {
    kind: TriggeredRecordKind,
    pending_kind: PendingRecordKind,
    rule_kind: OnCallRuleKind,
    record_table: &'static str,
    join_table: &'static str,
    join_record_col: &'static str,
    triggered_by_col: &'static str,
    rule_table: &'static str,
    rule_fk_col: &'static str,
    rule_policy_join: &'static str,
    rule_severity_join: &'static str,
    severity_col: &'static str,
    rule_label_join: &'static str,
    record_label_join: &'static str,
    title_pattern_col: &'static str,
    desc_pattern_col: &'static str,
    rule_monitor_join: Option<&'static str>,
    rule_monitor_label_join: Option<&'static str>,
    has_is_on_call_policy_executed: bool,
}

impl RecordOnCallSpec {
    const fn for_kind(kind: TriggeredRecordKind) -> Option<Self> {
        match kind {
            TriggeredRecordKind::Incident => Some(Self {
                kind,
                pending_kind: PendingRecordKind::Incident,
                rule_kind: OnCallRuleKind::Incident,
                record_table: "Incident",
                join_table: "IncidentOnCallDutyPolicy",
                join_record_col: "incidentId",
                triggered_by_col: "triggeredByIncidentId",
                rule_table: "IncidentOnCallRule",
                rule_fk_col: "incidentOnCallRuleId",
                rule_policy_join: "IncidentOnCallRuleOnCallDutyPolicy",
                rule_severity_join: "IncidentOnCallRuleIncidentSeverity",
                severity_col: "incidentSeverityId",
                rule_label_join: "IncidentOnCallRuleIncidentLabel",
                record_label_join: "IncidentLabel",
                title_pattern_col: "incidentTitlePattern",
                desc_pattern_col: "incidentDescriptionPattern",
                rule_monitor_join: Some("IncidentOnCallRuleMonitor"),
                rule_monitor_label_join: Some("IncidentOnCallRuleMonitorLabel"),
                has_is_on_call_policy_executed: false,
            }),
            TriggeredRecordKind::Alert => Some(Self {
                kind,
                pending_kind: PendingRecordKind::Alert,
                rule_kind: OnCallRuleKind::Alert,
                record_table: "Alert",
                join_table: "AlertOnCallDutyPolicy",
                join_record_col: "alertId",
                triggered_by_col: "triggeredByAlertId",
                rule_table: "AlertOnCallRule",
                rule_fk_col: "alertOnCallRuleId",
                rule_policy_join: "AlertOnCallRuleOnCallDutyPolicy",
                rule_severity_join: "AlertOnCallRuleAlertSeverity",
                severity_col: "alertSeverityId",
                rule_label_join: "AlertOnCallRuleAlertLabel",
                record_label_join: "AlertLabel",
                title_pattern_col: "alertTitlePattern",
                desc_pattern_col: "alertDescriptionPattern",
                rule_monitor_join: Some("AlertOnCallRuleMonitor"),
                rule_monitor_label_join: Some("AlertOnCallRuleMonitorLabel"),
                has_is_on_call_policy_executed: false,
            }),
            TriggeredRecordKind::IncidentEpisode => Some(Self {
                kind,
                pending_kind: PendingRecordKind::IncidentEpisode,
                rule_kind: OnCallRuleKind::IncidentEpisode,
                record_table: "IncidentEpisode",
                join_table: "IncidentEpisodeOnCallDutyPolicy",
                join_record_col: "incidentEpisodeId",
                triggered_by_col: "triggeredByIncidentEpisodeId",
                rule_table: "IncidentEpisodeOnCallRule",
                rule_fk_col: "incidentEpisodeOnCallRuleId",
                rule_policy_join: "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
                rule_severity_join: "IncidentEpisodeOnCallRuleIncidentSeverity",
                severity_col: "incidentSeverityId",
                rule_label_join: "IncidentEpisodeOnCallRuleEpisodeLabel",
                record_label_join: "IncidentEpisodeLabel",
                title_pattern_col: "episodeTitlePattern",
                desc_pattern_col: "episodeDescriptionPattern",
                rule_monitor_join: None,
                rule_monitor_label_join: None,
                has_is_on_call_policy_executed: true,
            }),
            TriggeredRecordKind::AlertEpisode => Some(Self {
                kind,
                pending_kind: PendingRecordKind::AlertEpisode,
                rule_kind: OnCallRuleKind::AlertEpisode,
                record_table: "AlertEpisode",
                join_table: "AlertEpisodeOnCallDutyPolicy",
                join_record_col: "alertEpisodeId",
                triggered_by_col: "triggeredByAlertEpisodeId",
                rule_table: "AlertEpisodeOnCallRule",
                rule_fk_col: "alertEpisodeOnCallRuleId",
                rule_policy_join: "AlertEpisodeOnCallRuleOnCallDutyPolicy",
                rule_severity_join: "AlertEpisodeOnCallRuleAlertSeverity",
                severity_col: "alertSeverityId",
                rule_label_join: "AlertEpisodeOnCallRuleEpisodeLabel",
                record_label_join: "AlertEpisodeLabel",
                title_pattern_col: "episodeTitlePattern",
                desc_pattern_col: "episodeDescriptionPattern",
                rule_monitor_join: None,
                rule_monitor_label_join: None,
                has_is_on_call_policy_executed: true,
            }),
            TriggeredRecordKind::TestPage => None,
        }
    }
}

#[derive(Debug, Clone)]
struct MonitorInfo {
    id: Uuid,
    name: String,
    description: String,
    label_ids: HashSet<Uuid>,
}

#[derive(Debug, Clone)]
struct RecordSnapshot {
    title: String,
    description: String,
    severity_id: Option<Uuid>,
    is_created_by_person: bool,
    label_ids: HashSet<Uuid>,
    monitors: Vec<MonitorInfo>,
}

#[derive(Debug, Clone)]
struct LoadedOnCallRule {
    id: Uuid,
    name: String,
    page_as_observers: bool,
    when_to_page: String,
    ai_hold_time_in_minutes: Option<i32>,
    criteria: Option<Value>,
    title_pattern: Option<String>,
    description_pattern: Option<String>,
    monitor_name_pattern: Option<String>,
    monitor_description_pattern: Option<String>,
    policy_ids: Vec<Uuid>,
    severity_ids: HashSet<Uuid>,
    label_ids: HashSet<Uuid>,
    monitor_ids: HashSet<Uuid>,
    monitor_label_ids: HashSet<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyHoldState {
    RightAway,
    HeldUntil {
        until: DateTime<Utc>,
        is_ai_hold: bool,
    },
}

impl PolicyHoldState {
    fn merge(&mut self, incoming: Option<(DateTime<Utc>, bool)>) {
        match (*self, incoming) {
            (Self::RightAway, _) | (_, None) => *self = Self::RightAway,
            (
                Self::HeldUntil {
                    until: prev,
                    is_ai_hold: prev_ai,
                },
                Some((next, next_ai)),
            ) => {
                if next < prev {
                    *self = Self::HeldUntil {
                        until: next,
                        is_ai_hold: next_ai,
                    };
                } else if next == prev {
                    *self = Self::HeldUntil {
                        until: prev,
                        is_ai_hold: prev_ai || next_ai,
                    };
                }
            }
        }
    }

    const fn as_hold_until(self) -> Option<(DateTime<Utc>, bool)> {
        match self {
            Self::RightAway => None,
            Self::HeldUntil { until, is_ai_hold } => Some((until, is_ai_hold)),
        }
    }
}

/// Evaluates project on-call rules and schedules real (`is_test_page: false`) on-call policy
/// executions for a newly created Incident, Alert, IncidentEpisode, or AlertEpisode using the
/// system clock.
pub async fn schedule_on_call_policies_for_record(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let clock: Arc<dyn DomainClock> = Arc::new(SystemClock);
    schedule_on_call_policies_for_record_with_clock(pool, kind, project_id, record_id, clock).await
}

/// Same as [`schedule_on_call_policies_for_record`], pinned to `now` for deterministic tests
/// (working-hours holds, holiday calendars, etc.).
pub async fn schedule_on_call_policies_for_record_at(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let clock: Arc<dyn DomainClock> = Arc::new(ManualClock::new(now));
    schedule_on_call_policies_for_record_with_clock(pool, kind, project_id, record_id, clock).await
}

struct RecordScheduleContext<'a> {
    pool: &'a PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
    record_id: Uuid,
    snapshot: &'a RecordSnapshot,
    now: DateTime<Utc>,
    oncall_store: &'a Arc<dyn OnCallStore>,
    engine: &'a EscalationEngine,
}

struct CollectedRecordPolicies {
    matched_rule_ids: Vec<Uuid>,
    responder_policy_ids: Vec<Uuid>,
    observer_policy_ids: Vec<Uuid>,
    hold_by_policy: HashMap<Uuid, PolicyHoldState>,
}

async fn collect_policies_for_record(
    ctx: &RecordScheduleContext<'_>,
) -> Result<CollectedRecordPolicies, DomainError> {
    // 1. Direct policies already attached via M2M join table (direct policies always page right away).
    let direct_policies = load_attached_policy_ids(ctx.pool, ctx.spec, ctx.record_id).await?;
    let mut responder_seen: HashSet<Uuid> = HashSet::new();
    let mut responder_policy_ids: Vec<Uuid> = Vec::new();
    let mut hold_by_policy: HashMap<Uuid, PolicyHoldState> = HashMap::new();
    for pid in direct_policies {
        if responder_seen.insert(pid) {
            responder_policy_ids.push(pid);
        }
        hold_by_policy.insert(pid, PolicyHoldState::RightAway);
    }

    // 2. Evaluate enabled project on-call rules and collect matching responder/observer policies.
    let loaded_rules = load_enabled_on_call_rules(ctx.pool, ctx.spec, ctx.project_id).await?;
    let rule_records_by_id: HashMap<Uuid, OnCallRuleRecord> = if loaded_rules.is_empty() {
        HashMap::new()
    } else {
        ctx.oncall_store
            .list_on_call_rules(&ctx.project_id.to_string(), ctx.spec.rule_kind)
            .await?
            .into_iter()
            .filter_map(|rec| Uuid::parse_str(&rec.id).ok().map(|id| (id, rec)))
            .collect()
    };

    let mut matched_rule_ids: Vec<Uuid> = Vec::new();
    let mut rule_added_responders: Vec<Uuid> = Vec::new();
    let mut observer_seen: HashSet<Uuid> = HashSet::new();
    let mut observer_policy_ids: Vec<Uuid> = Vec::new();

    for rule in &loaded_rules {
        if rule.policy_ids.is_empty() {
            continue;
        }
        if !rule_matches_record(ctx.pool, rule, ctx.snapshot).await? {
            continue;
        }
        matched_rule_ids.push(rule.id);

        let working_hours_hold = match rule_records_by_id.get(&rule.id) {
            Some(rule_rec) => {
                ctx.engine
                    .compute_rule_paging_hold(rule_rec, ctx.now)
                    .await?
            }
            None => None,
        };
        let ai_hold = if rule
            .when_to_page
            .trim()
            .eq_ignore_ascii_case("After OneUptime AI")
            && matches!(
                ctx.spec.kind,
                TriggeredRecordKind::Incident | TriggeredRecordKind::Alert
            ) {
            let is_alert = matches!(ctx.spec.kind, TriggeredRecordKind::Alert);
            match ou_ai::decide_ai_first_responder_hold(
                ctx.pool,
                ctx.project_id,
                is_alert,
                ctx.record_id,
                Some(rule.when_to_page.as_str()),
                rule.ai_hold_time_in_minutes,
                ctx.snapshot.is_created_by_person,
                ctx.now,
            )
            .await
            {
                Ok(ou_ai::AiFirstResponderHoldDecision::Hold {
                    paging_starts_at, ..
                }) => Some(paging_starts_at),
                Ok(ou_ai::AiFirstResponderHoldDecision::PageImmediately { code, reason }) => {
                    tracing::debug!(
                        project_id = %ctx.project_id,
                        record_id = %ctx.record_id,
                        rule_id = %rule.id,
                        code = %code,
                        reason = %reason,
                        "AI first-responder hold skipped; paging immediately"
                    );
                    None
                }
                Err(err) => {
                    tracing::warn!(
                        project_id = %ctx.project_id,
                        record_id = %ctx.record_id,
                        rule_id = %rule.id,
                        error = %err,
                        "AI first-responder hold check failed; failing open to page immediately"
                    );
                    None
                }
            }
        } else {
            None
        };
        let rule_hold: Option<(DateTime<Utc>, bool)> = match (working_hours_hold, ai_hold) {
            (Some(wh), Some(ai)) if ai >= wh => Some((ai, true)),
            (Some(wh), _) => Some((wh, false)),
            (None, Some(ai)) => Some((ai, true)),
            (None, None) => None,
        };

        for &pid in &rule.policy_ids {
            hold_by_policy
                .entry(pid)
                .and_modify(|state| state.merge(rule_hold))
                .or_insert_with(|| match rule_hold {
                    Some((until, is_ai_hold)) => PolicyHoldState::HeldUntil { until, is_ai_hold },
                    None => PolicyHoldState::RightAway,
                });

            if rule.page_as_observers {
                if observer_seen.insert(pid) {
                    observer_policy_ids.push(pid);
                }
            } else if responder_seen.insert(pid) {
                responder_policy_ids.push(pid);
                rule_added_responders.push(pid);
            }
        }
    }

    // Responders take precedence over observers (`OnCallRulePageAs`).
    observer_policy_ids.retain(|pid| !responder_seen.contains(pid));

    // Persist responder policies added by matching rules onto the record's M2M join table.
    attach_rule_responder_policies(ctx.pool, ctx.spec, ctx.record_id, &rule_added_responders).await;

    Ok(CollectedRecordPolicies {
        matched_rule_ids,
        responder_policy_ids,
        observer_policy_ids,
        hold_by_policy,
    })
}

async fn schedule_single_candidate_policy(
    ctx: &RecordScheduleContext<'_>,
    pid: Uuid,
    is_observer_page: bool,
    is_archived: bool,
    hold_state: PolicyHoldState,
) -> Result<Option<(Uuid, bool)>, DomainError> {
    let project_id_str = ctx.project_id.to_string();
    let record_id_str = ctx.record_id.to_string();

    if is_archived {
        let log_id = Uuid::new_v4();
        let archived_log = ExecutionLogRecord {
            id: log_id.to_string(),
            project_id: project_id_str,
            on_call_duty_policy_id: pid.to_string(),
            record_kind: ctx.spec.kind,
            record_id: record_id_str,
            trigger_title: ctx.snapshot.title.clone(),
            status: OnCallDutyPolicyStatus::Error,
            status_message: ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE.to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: ctx.now,
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
        };
        ctx.oncall_store.upsert_execution_log(archived_log).await?;
        return Ok(Some((log_id, false)));
    }

    let hold_pair = hold_state.as_hold_until();
    let hold_until = hold_pair.map(|(u, _)| u);
    let is_ai_hold = hold_pair.is_some_and(|(_, ai)| ai);

    match ctx
        .engine
        .schedule_execution_with_hold(
            StartExecutionRequest {
                project_id: project_id_str,
                on_call_duty_policy_id: pid.to_string(),
                record_kind: ctx.spec.kind,
                record_id: record_id_str,
                trigger_title: ctx.snapshot.title.clone(),
                is_test_page: false,
            },
            is_observer_page,
            hold_until,
        )
        .await
    {
        Ok(log) => {
            if let Ok(log_uuid) = Uuid::parse_str(&log.id) {
                if is_ai_hold {
                    // Mark AI first-responder hold outcome so ReviewAiFirstResponderHolds
                    // and Page Now track it (`#14414` Finding 4b).
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "OnCallDutyPolicyExecutionLog"
                           SET "aiHoldOutcome" = 'Holding',
                               "statusMessage" = 'Waiting for OneUptime AI first-responder check.',
                               "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(log_uuid)
                    .execute(ctx.pool)
                    .await
                    {
                        tracing::error!(
                            execution_log_id = %log_uuid,
                            error = %err,
                            "Failed marking aiHoldOutcome='Holding' on OnCallDutyPolicyExecutionLog"
                        );
                    }
                }
                return Ok(Some((log_uuid, hold_until.is_none())));
            }
            Ok(None)
        }
        Err(err) => {
            tracing::error!(
                project_id = %ctx.project_id,
                record_id = %ctx.record_id,
                policy_id = %pid,
                error = %err,
                "Failed to schedule on-call duty policy execution for record"
            );
            // A run that never started pages nobody: counted for OneUptime Health >
            // Delivery and Admin Health, and for whoever runs OneUptime
            // (`OnCallPolicyStartFailures.report`).
            ou_delivery_ledger::count_policy_run_not_started(Some(ctx.project_id.to_string()));
            ou_runtime::app_metrics::notification::count_policy_start_failure(
                is_observer_page,
                trigger_type_of(ctx.spec.kind),
            );
            Ok(None)
        }
    }
}

async fn schedule_on_call_policies_for_record_with_clock(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    clock: Arc<dyn DomainClock>,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(ScheduledRecordPolicies::default());
    };

    // Only records starting Open page on call (`StartingStageUtil.pagesOnCall`).
    let lifecycle =
        read_record_lifecycle_state(pool, project_id, spec.pending_kind, record_id).await?;
    if lifecycle != RecordLifecycleState::Open {
        return Ok(ScheduledRecordPolicies::default());
    }

    let Some(snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? else {
        return Ok(ScheduledRecordPolicies::default());
    };

    let now = clock.now();
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
    let dispatcher: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let engine = EscalationEngine::new(Arc::clone(&oncall_store), dispatcher, clock);

    let ctx = RecordScheduleContext {
        pool,
        spec,
        project_id,
        record_id,
        snapshot: &snapshot,
        now,
        oncall_store: &oncall_store,
        engine: &engine,
    };
    let collected = collect_policies_for_record(&ctx).await?;

    if collected.responder_policy_ids.is_empty() && collected.observer_policy_ids.is_empty() {
        return Ok(ScheduledRecordPolicies {
            matched_rule_ids: collected.matched_rule_ids,
            ..ScheduledRecordPolicies::default()
        });
    }

    // 3. Load active/archived status for all candidate policies belonging to this project.
    let all_candidates: Vec<Uuid> = collected
        .responder_policy_ids
        .iter()
        .chain(collected.observer_policy_ids.iter())
        .copied()
        .collect();
    let policy_archived_map = load_policy_archive_flags(pool, project_id, &all_candidates).await?;

    // 4. Stamp `onCallPoliciesStartedAt` (and `isOnCallPolicyExecuted` on episodes).
    let claimed_start = stamp_on_call_policies_started(pool, spec, record_id, now).await?;

    // 5. Deduplicate per policy against existing execution logs for this record.
    let already_started = load_already_started_policy_ids(pool, spec, record_id).await?;

    let mut execution_log_ids: Vec<Uuid> = Vec::new();
    let mut immediate_execution_log_ids: Vec<Uuid> = Vec::new();

    for (pid, is_observer_page) in collected
        .responder_policy_ids
        .iter()
        .map(|&pid| (pid, false))
        .chain(collected.observer_policy_ids.iter().map(|&pid| (pid, true)))
    {
        if already_started.contains(&pid) {
            continue;
        }
        let Some(&is_archived) = policy_archived_map.get(&pid) else {
            continue;
        };
        let hold_state = collected
            .hold_by_policy
            .get(&pid)
            .copied()
            .unwrap_or(PolicyHoldState::RightAway);
        if let Some((log_uuid, is_immediate)) =
            schedule_single_candidate_policy(&ctx, pid, is_observer_page, is_archived, hold_state)
                .await?
        {
            execution_log_ids.push(log_uuid);
            if is_immediate {
                immediate_execution_log_ids.push(log_uuid);
            }
        }
    }

    Ok(ScheduledRecordPolicies {
        claimed_start,
        matched_rule_ids: collected.matched_rule_ids,
        responder_policy_ids: collected.responder_policy_ids,
        observer_policy_ids: collected.observer_policy_ids,
        execution_log_ids,
        immediate_execution_log_ids,
    })
}

async fn load_record_snapshot(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<RecordSnapshot>, DomainError> {
    let sql = format!(
        r#"SELECT "title", "description", "{sev}" AS severity_id,
                  "createdByUserId", "createdByActorType"
           FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        sev = spec.severity_col,
        table = spec.record_table,
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let title: String = row
        .try_get::<Option<String>, _>("title")
        .map_err(pg_err("record_on_call"))?
        .unwrap_or_default();
    let description: String = row
        .try_get::<Option<String>, _>("description")
        .map_err(pg_err("record_on_call"))?
        .unwrap_or_default();
    let severity_id: Option<Uuid> = row
        .try_get("severity_id")
        .map_err(pg_err("record_on_call"))?;
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let created_by_actor_type: Option<String> = row.try_get("createdByActorType").ok().flatten();
    let is_created_by_person = created_by_user_id.is_some()
        && !matches!(
            created_by_actor_type.as_deref(),
            Some("System" | "Monitor" | "Probe" | "ApiKey" | "Workflow")
        );

    let label_sql = format!(
        r#"SELECT "labelId" FROM "{join}" WHERE "{rec_col}" = $1"#,
        join = spec.record_label_join,
        rec_col = spec.join_record_col,
    );
    let label_ids: HashSet<Uuid> =
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(label_sql.as_str()))
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(pg_err("record_on_call"))?
            .into_iter()
            .collect();

    let monitors = match spec.kind {
        TriggeredRecordKind::Incident => load_incident_monitors(pool, record_id).await?,
        TriggeredRecordKind::Alert => load_alert_monitors(pool, record_id).await?,
        _ => Vec::new(),
    };

    Ok(Some(RecordSnapshot {
        title,
        description,
        severity_id,
        is_created_by_person,
        label_ids,
        monitors,
    }))
}

async fn load_incident_monitors(
    pool: &PgPool,
    incident_id: Uuid,
) -> Result<Vec<MonitorInfo>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."description"
           FROM "IncidentMonitor" im
           JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
           WHERE im."incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    hydrate_monitor_labels(pool, rows).await
}

async fn load_alert_monitors(
    pool: &PgPool,
    alert_id: Uuid,
) -> Result<Vec<MonitorInfo>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."description"
           FROM "Alert" a
           JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    hydrate_monitor_labels(pool, rows).await
}

async fn hydrate_monitor_labels(
    pool: &PgPool,
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<MonitorInfo>, DomainError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut monitors = Vec::with_capacity(rows.len());
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(pg_err("record_on_call"))?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(pg_err("record_on_call"))?
            .unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .map_err(pg_err("record_on_call"))?
            .unwrap_or_default();
        ids.push(id);
        monitors.push(MonitorInfo {
            id,
            name,
            description,
            label_ids: HashSet::new(),
        });
    }
    let label_pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "monitorId", "labelId" FROM "MonitorLabel" WHERE "monitorId" = ANY($1)"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    let mut by_monitor: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (mid, lid) in label_pairs {
        by_monitor.entry(mid).or_default().insert(lid);
    }
    for monitor in &mut monitors {
        if let Some(labels) = by_monitor.remove(&monitor.id) {
            monitor.label_ids = labels;
        }
    }
    Ok(monitors)
}

async fn load_attached_policy_ids(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let sql = format!(
        r#"SELECT "onCallDutyPolicyId"
           FROM "{join}"
           WHERE "{rec_col}" = $1
           ORDER BY "onCallDutyPolicyId" ASC"#,
        join = spec.join_table,
        rec_col = spec.join_record_col,
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))
}

async fn load_enabled_on_call_rules(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
) -> Result<Vec<LoadedOnCallRule>, DomainError> {
    let monitor_cols = if spec.rule_monitor_join.is_some() {
        r#", r."monitorNamePattern", r."monitorDescriptionPattern""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern""#
    };
    let sql = format!(
        r#"SELECT r."_id",
                  r."name",
                  r."pageAs",
                  r."whenToPage",
                  r."aiHoldTimeInMinutes",
                  r."criteria",
                  r."{title_pat}" AS "titlePattern",
                  r."{desc_pat}" AS "descPattern"
                  {monitor_cols}
           FROM "{rule_table}" r
           WHERE r."projectId" = $1
             AND r."deletedAt" IS NULL
             AND r."isEnabled" = TRUE
           ORDER BY r."createdAt" ASC, r."_id" ASC"#,
        title_pat = spec.title_pattern_col,
        desc_pat = spec.desc_pattern_col,
        rule_table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(row.try_get("_id").map_err(pg_err("record_on_call"))?);
    }

    let policies_by_rule = load_rule_uuid_join_vec(
        pool,
        spec.rule_policy_join,
        spec.rule_fk_col,
        "onCallDutyPolicyId",
        &rule_ids,
    )
    .await?;
    let severities_by_rule = load_rule_uuid_join_set(
        pool,
        spec.rule_severity_join,
        spec.rule_fk_col,
        spec.severity_col,
        &rule_ids,
    )
    .await?;
    let labels_by_rule = load_rule_uuid_join_set(
        pool,
        spec.rule_label_join,
        spec.rule_fk_col,
        "labelId",
        &rule_ids,
    )
    .await?;
    let monitors_by_rule = match spec.rule_monitor_join {
        Some(join_table) => {
            load_rule_uuid_join_set(pool, join_table, spec.rule_fk_col, "monitorId", &rule_ids)
                .await?
        }
        None => HashMap::new(),
    };
    let monitor_labels_by_rule = match spec.rule_monitor_label_join {
        Some(join_table) => {
            load_rule_uuid_join_set(pool, join_table, spec.rule_fk_col, "labelId", &rule_ids)
                .await?
        }
        None => HashMap::new(),
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(pg_err("record_on_call"))?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(pg_err("record_on_call"))?
            .unwrap_or_default();
        let page_as: Option<String> = row.try_get("pageAs").map_err(pg_err("record_on_call"))?;
        let page_as_observers = page_as
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("Observers"));
        let when_to_page: String = row
            .try_get::<Option<String>, _>("whenToPage")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Right Away".to_string());
        let ai_hold_time_in_minutes: Option<i32> =
            row.try_get("aiHoldTimeInMinutes").ok().flatten();
        let criteria: Option<Value> = row.try_get("criteria").map_err(pg_err("record_on_call"))?;
        let title_pattern: Option<String> = row
            .try_get::<Option<String>, _>("titlePattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let description_pattern: Option<String> = row
            .try_get::<Option<String>, _>("descPattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let monitor_name_pattern: Option<String> = row
            .try_get::<Option<String>, _>("monitorNamePattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let monitor_description_pattern: Option<String> = row
            .try_get::<Option<String>, _>("monitorDescriptionPattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());

        out.push(LoadedOnCallRule {
            id,
            name,
            page_as_observers,
            when_to_page,
            ai_hold_time_in_minutes,
            criteria,
            title_pattern,
            description_pattern,
            monitor_name_pattern,
            monitor_description_pattern,
            policy_ids: policies_by_rule.get(&id).cloned().unwrap_or_default(),
            severity_ids: severities_by_rule.get(&id).cloned().unwrap_or_default(),
            label_ids: labels_by_rule.get(&id).cloned().unwrap_or_default(),
            monitor_ids: monitors_by_rule.get(&id).cloned().unwrap_or_default(),
            monitor_label_ids: monitor_labels_by_rule.get(&id).cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

async fn load_rule_uuid_join_vec(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    let sql = format!(
        r#"SELECT "{fk_col}", "{target_col}"
           FROM "{join_table}"
           WHERE "{fk_col}" = ANY($1)
           ORDER BY "{target_col}" ASC"#
    );
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let mut map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        let entry = map.entry(rid).or_default();
        if !entry.contains(&tid) {
            entry.push(tid);
        }
    }
    Ok(map)
}

async fn load_rule_uuid_join_set(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, DomainError> {
    let sql = format!(
        r#"SELECT "{fk_col}", "{target_col}"
           FROM "{join_table}"
           WHERE "{fk_col}" = ANY($1)"#
    );
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        map.entry(rid).or_default().insert(tid);
    }
    Ok(map)
}

async fn rule_matches_record(
    pool: &PgPool,
    rule: &LoadedOnCallRule,
    snapshot: &RecordSnapshot,
) -> Result<bool, DomainError> {
    if let Some(criteria) = rule.criteria.as_ref().filter(|v| !v.is_null()) {
        return evaluate_criteria_json(pool, criteria, snapshot).await;
    }
    rule_matches_legacy(pool, rule, snapshot).await
}

async fn rule_matches_legacy(
    pool: &PgPool,
    rule: &LoadedOnCallRule,
    snapshot: &RecordSnapshot,
) -> Result<bool, DomainError> {
    if !rule.monitor_ids.is_empty()
        && !snapshot
            .monitors
            .iter()
            .any(|m| rule.monitor_ids.contains(&m.id))
    {
        return Ok(false);
    }

    if !rule.severity_ids.is_empty() {
        let Some(sev) = snapshot.severity_id else {
            return Ok(false);
        };
        if !rule.severity_ids.contains(&sev) {
            return Ok(false);
        }
    }

    if !rule.label_ids.is_empty()
        && !snapshot
            .label_ids
            .iter()
            .any(|l| rule.label_ids.contains(l))
    {
        return Ok(false);
    }

    let has_monitor_criteria = !rule.monitor_label_ids.is_empty()
        || rule.monitor_name_pattern.is_some()
        || rule.monitor_description_pattern.is_some();
    if has_monitor_criteria {
        if snapshot.monitors.is_empty() {
            return Ok(false);
        }
        let mut any_monitor_matched = false;
        for monitor in &snapshot.monitors {
            if !rule.monitor_label_ids.is_empty()
                && !monitor
                    .label_ids
                    .iter()
                    .any(|l| rule.monitor_label_ids.contains(l))
            {
                continue;
            }
            if let Some(pat) = rule.monitor_name_pattern.as_deref() {
                if monitor.name.is_empty() || !matches_pattern(pool, &monitor.name, pat).await? {
                    continue;
                }
            }
            if let Some(pat) = rule.monitor_description_pattern.as_deref() {
                if monitor.description.is_empty()
                    || !matches_pattern(pool, &monitor.description, pat).await?
                {
                    continue;
                }
            }
            any_monitor_matched = true;
            break;
        }
        if !any_monitor_matched {
            return Ok(false);
        }
    }

    if let Some(pat) = rule.title_pattern.as_deref() {
        if snapshot.title.is_empty() || !matches_pattern(pool, &snapshot.title, pat).await? {
            return Ok(false);
        }
    }

    if let Some(pat) = rule.description_pattern.as_deref() {
        if snapshot.description.is_empty()
            || !matches_pattern(pool, &snapshot.description, pat).await?
        {
            return Ok(false);
        }
    }

    Ok(true)
}

async fn evaluate_criteria_json(
    pool: &PgPool,
    criteria: &Value,
    snapshot: &RecordSnapshot,
) -> Result<bool, DomainError> {
    let Some(obj) = criteria.as_object() else {
        return Ok(false);
    };
    let Some(condition) = obj.get("filterCondition").and_then(Value::as_str) else {
        return Ok(false);
    };
    let is_all = match condition {
        "All" => true,
        "Any" => false,
        _ => return Ok(false),
    };
    let Some(filters) = obj.get("filters").and_then(Value::as_array) else {
        return Ok(false);
    };
    if filters.is_empty() {
        return Ok(true);
    }

    for filter in filters {
        let matched = evaluate_single_filter(pool, filter, snapshot).await?;
        if is_all && !matched {
            return Ok(false);
        }
        if !is_all && matched {
            return Ok(true);
        }
    }
    Ok(is_all)
}

async fn evaluate_single_filter(
    pool: &PgPool,
    filter: &Value,
    snapshot: &RecordSnapshot,
) -> Result<bool, DomainError> {
    let Some(obj) = filter.as_object() else {
        return Ok(false);
    };
    let Some(field) = obj.get("field").and_then(Value::as_str) else {
        return Ok(false);
    };
    let Some(operator) = obj.get("operator").and_then(Value::as_str) else {
        return Ok(false);
    };
    let Some(value) = obj.get("value") else {
        return Ok(false);
    };

    match field {
        "monitors" => {
            let actual: HashSet<Uuid> = snapshot.monitors.iter().map(|m| m.id).collect();
            Ok(match_relation_operator(operator, &actual, value))
        }
        "incidentSeverities" | "alertSeverities" => {
            let mut actual = HashSet::new();
            if let Some(sev) = snapshot.severity_id {
                actual.insert(sev);
            }
            Ok(match_relation_operator(operator, &actual, value))
        }
        "incidentLabels" | "alertLabels" | "episodeLabels" => Ok(match_relation_operator(
            operator,
            &snapshot.label_ids,
            value,
        )),
        "monitorLabels" => {
            let actual: HashSet<Uuid> = snapshot
                .monitors
                .iter()
                .flat_map(|m| m.label_ids.iter().copied())
                .collect();
            Ok(match_relation_operator(operator, &actual, value))
        }
        "incidentTitlePattern" | "alertTitlePattern" | "episodeTitlePattern" => {
            match_text_operator(pool, operator, &snapshot.title, value).await
        }
        "incidentDescriptionPattern" | "alertDescriptionPattern" | "episodeDescriptionPattern" => {
            match_text_operator(pool, operator, &snapshot.description, value).await
        }
        "monitorNamePattern" => {
            let names: Vec<&str> = snapshot.monitors.iter().map(|m| m.name.as_str()).collect();
            match_collection_text_operator(pool, operator, &names, value).await
        }
        "monitorDescriptionPattern" => {
            let descs: Vec<&str> = snapshot
                .monitors
                .iter()
                .map(|m| m.description.as_str())
                .collect();
            match_collection_text_operator(pool, operator, &descs, value).await
        }
        _ => Ok(false),
    }
}

fn match_relation_operator(operator: &str, actual: &HashSet<Uuid>, value: &Value) -> bool {
    let Some(arr) = value.as_array() else {
        return false;
    };
    let expected: Vec<Uuid> = arr
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
        .collect();
    if expected.is_empty() {
        return false;
    }
    match operator {
        "HasAnyOf" => expected.iter().any(|id| actual.contains(id)),
        "HasAllOf" => expected.iter().all(|id| actual.contains(id)),
        "HasNoneOf" => expected.iter().all(|id| !actual.contains(id)),
        _ => false,
    }
}

async fn match_collection_text_operator(
    pool: &PgPool,
    operator: &str,
    candidates: &[&str],
    value: &Value,
) -> Result<bool, DomainError> {
    let is_negated = matches!(
        operator,
        "NotEquals" | "DoesNotContain" | "DoesNotMatchPattern"
    );
    let positive_op = match operator {
        "NotEquals" => "Equals",
        "DoesNotContain" => "Contains",
        "DoesNotMatchPattern" => "MatchesPattern",
        other => other,
    };
    let mut any_positive = false;
    for text in candidates {
        if match_text_operator(pool, positive_op, text, value).await? {
            any_positive = true;
            break;
        }
    }
    Ok(if is_negated {
        !any_positive
    } else {
        any_positive
    })
}

async fn match_text_operator(
    pool: &PgPool,
    operator: &str,
    actual: &str,
    value: &Value,
) -> Result<bool, DomainError> {
    let Some(expected) = value.as_str() else {
        return Ok(false);
    };
    let actual_lower = actual.to_lowercase();
    let expected_lower = expected.to_lowercase();
    let matched = match operator {
        "Equals" => actual_lower == expected_lower,
        "NotEquals" => actual_lower != expected_lower,
        "Contains" => actual_lower.contains(&expected_lower),
        "DoesNotContain" => !actual_lower.contains(&expected_lower),
        "StartsWith" => actual_lower.starts_with(&expected_lower),
        "EndsWith" => actual_lower.ends_with(&expected_lower),
        "MatchesPattern" => matches_pattern(pool, actual, expected).await?,
        "DoesNotMatchPattern" => !matches_pattern(pool, actual, expected).await?,
        _ => false,
    };
    Ok(matched)
}

async fn matches_pattern(pool: &PgPool, text: &str, pattern: &str) -> Result<bool, DomainError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() || trimmed == LEGACY_NEVER_MATCH_PATTERN {
        return Ok(false);
    }
    // Evaluate case-insensitive POSIX ERE in PostgreSQL; invalid regex fails closed as `false`.
    let res: Result<bool, sqlx::Error> = sqlx::query_scalar("SELECT ($1::text ~* $2::text)")
        .bind(text)
        .bind(trimmed)
        .fetch_one(pool)
        .await;
    match res {
        Ok(matched) => Ok(matched),
        Err(err) => {
            tracing::warn!(pattern = trimmed, error = %err, "Invalid on-call rule regex pattern; treating as non-match");
            Ok(false)
        }
    }
}

async fn attach_rule_responder_policies(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
    policy_ids: &[Uuid],
) {
    if policy_ids.is_empty() {
        return;
    }
    let sql = format!(
        r#"INSERT INTO "{join}" ("{rec_col}", "onCallDutyPolicyId")
           VALUES ($1, $2)
           ON CONFLICT DO NOTHING"#,
        join = spec.join_table,
        rec_col = spec.join_record_col,
    );
    for &pid in policy_ids {
        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(record_id)
            .bind(pid)
            .execute(pool)
            .await
        {
            tracing::warn!(
                table = spec.join_table,
                record_id = %record_id,
                policy_id = %pid,
                error = %err,
                "Failed attaching rule-matched on-call policy to record; continuing to schedule page"
            );
        }
    }
}

async fn load_policy_archive_flags(
    pool: &PgPool,
    project_id: Uuid,
    policy_ids: &[Uuid],
) -> Result<HashMap<Uuid, bool>, DomainError> {
    if policy_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "_id", COALESCE("isArchived", FALSE)
           FROM "OnCallDutyPolicy"
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(policy_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    Ok(rows.into_iter().collect())
}

async fn stamp_on_call_policies_started(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let extra_set = if spec.has_is_on_call_policy_executed {
        r#", "isOnCallPolicyExecuted" = TRUE"#
    } else {
        ""
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "onCallPoliciesStartedAt" = $2{extra_set},
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "onCallPoliciesStartedAt" IS NULL
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
        table = spec.record_table,
    );
    let claimed: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    Ok(claimed.is_some())
}

async fn load_already_started_policy_ids(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
) -> Result<HashSet<Uuid>, DomainError> {
    let sql = format!(
        r#"SELECT DISTINCT "onCallDutyPolicyId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "{col}" = $1
             AND "onCallDutyPolicyId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
        col = spec.triggered_by_col,
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    Ok(ids.into_iter().collect())
}

/// Updates on-call acknowledgement timeout clocks and answers open person pages when an
/// Incident, Alert, IncidentEpisode, or AlertEpisode changes state (`#14414` Finding 6).
///
/// The runs it ends say why in the words Node's worker gives them, and each tells its record's
/// feed how it ended through `feed`, when given ([`crate::paging_feed::runs`]).
#[allow(clippy::too_many_arguments)]
pub async fn on_record_state_changed(
    pool: &PgPool,
    feed: Option<PagingFeedDeps<'_>>,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    state_table: &str,
    new_state_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(());
    };
    let states = load_state_definitions(pool, state_table, project_id).await?;
    let state_str = new_state_id.to_string();
    if !states.iter().any(|s| s.id.eq_ignore_ascii_case(&state_str)) {
        return Ok(());
    }
    let is_resolved = is_resolved_among(&states, &state_str);
    let is_ack = is_acknowledged_among(&states, &state_str);

    if is_resolved {
        // Record resolved: stop any acknowledgement timeout clocks, stop pending/active
        // execution logs, and answer open person pages.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "acknowledgementTimeoutStartedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "acknowledgementTimeoutStartedAt" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;

        // A run that waited never paged; one only its answer ends (a page again, an observer's
        // page, a page started by hand) ended because its record is resolved
        // (`ExecutePendingExecutions`).
        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Execution Completed',
                   "statusMessage" = CASE
                       WHEN "status" = 'Waiting' THEN $3
                       WHEN COALESCE("pageAgainNumber", 0) > 0
                           OR COALESCE("isObserverPage", FALSE)
                           OR "triggeredByUserId" IS NOT NULL THEN $4
                       ELSE $5
                   END,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')
                 AND COALESCE("userNotificationEventType", '') <> 'Test Page'
                 AND COALESCE("aiHoldOutcome", '') <> 'Holding'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(run_ended_while_waiting_message(spec.pending_kind.noun()))
        .bind(run_record_resolved_message(spec.pending_kind.noun()))
        .bind(run_record_handled_message(spec.pending_kind.noun()))
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
        tell_runs_ended(feed, &ended).await;

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Completed',
                   "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                   "statusMessage" = 'Record resolved.',
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                 AND "deletedAt" IS NULL"#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    } else if is_ack {
        // Record acknowledged (including custom states placed after Acknowledged and before
        // Resolved): start/keep acknowledgement timeout clock on eligible policies
        // (`OnCallAcknowledgementTimeout.onRecordStateChanged`, `#14414` Finding 6), stop
        // responder policy runs, and answer open person pages (`OnCallPersonPageAnswer`).
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" AS log
               SET "acknowledgementTimeoutStartedAt" = COALESCE(log."acknowledgementTimeoutStartedAt", $3),
                   "updatedAt" = NOW()
               FROM "OnCallDutyPolicy" AS pol
               WHERE log."onCallDutyPolicyId" = pol."_id"
                 AND log."projectId" = $1
                 AND log."{col}" = $2
                 AND log."deletedAt" IS NULL
                 AND pol."deletedAt" IS NULL
                 AND COALESCE(pol."acknowledgementTimeoutInMinutes", 0) > 0"#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;

        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Execution Completed',
                   "statusMessage" = CASE WHEN "status" = 'Waiting' THEN $3 ELSE $4 END,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')
                 AND COALESCE("userNotificationEventType", '') <> 'Test Page'
                 AND COALESCE("isObserverPage", FALSE) = FALSE
                 AND COALESCE("pageAgainNumber", 0) = 0
                 AND "triggeredByUserId" IS NULL
                 AND COALESCE("aiHoldOutcome", '') <> 'Holding'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(run_ended_while_waiting_message(spec.pending_kind.noun()))
        .bind(run_record_handled_message(spec.pending_kind.noun()))
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
        tell_runs_ended(feed, &ended).await;

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Completed',
                   "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                   "statusMessage" = 'Record acknowledged.',
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                 AND "deletedAt" IS NULL"#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    } else {
        // Record reopened / moved back before acknowledged: clear any armed ack timeout clock.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "acknowledgementTimeoutStartedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "acknowledgementTimeoutStartedAt" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
            col = spec.triggered_by_col
        )))
        .bind(project_id)
        .bind(record_id)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    }

    Ok(())
}

/// Re-evaluates `Waiting` on-call runs when a record's severity, title, description, labels, or
/// monitors change (`WaitingRunsOnRecordChange`, `#14414` Finding 4f, `#15932`), without writing
/// record feed entries. Prefer [`reevaluate_waiting_runs_on_record_change_with_feed`] whenever a
/// feed writer is available.
pub async fn reevaluate_waiting_runs_on_record_change(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<u64, DomainError> {
    reevaluate_waiting_runs_on_record_change_with_feed(pool, None, kind, project_id, record_id)
        .await
}

/// Re-evaluates `Waiting` on-call runs when a record's severity, title, description, labels, or
/// monitors change (`WaitingRunsOnRecordChange` -> `startWaitingRun`, `#15932`).
///
/// Mirrors Node's exact rules:
/// - Skips runs whose policy is archived and runs waiting for a schedule's on-call hours
///   (`"Waiting for on-call hours. "`); both are left for the worker.
/// - Skips already acknowledged or resolved records; the worker ends their waiting runs.
/// - Only rules that page right now (not `"After OneUptime AI"`, and either `"Right Away"` or
///   `"Working Hours"` inside working hours) start waiting runs early — never adds new policies
///   to the record.
/// - Records `pagingStartedEarlyReason` using [`get_on_call_policy_run_started_early_reason`]
///   with the matching rule names, marks AI holds as `'Handed off'`, claims the run atomically,
///   and tells the record's feed (`RunFeedNews::StartedFromWaiting`) when `feed` is provided.
pub async fn reevaluate_waiting_runs_on_record_change_with_feed(
    pool: &PgPool,
    feed: Option<PagingFeedDeps<'_>>,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<u64, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(0);
    };
    type WaitingRunRow = (Uuid, Option<Uuid>, Option<String>, Option<String>, bool);
    let waiting_rows: Vec<WaitingRunRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT e."_id",
                      e."onCallDutyPolicyId",
                      e."statusMessage",
                      e."aiHoldOutcome",
                      COALESCE(p."isArchived", FALSE) AS is_archived
               FROM "OnCallDutyPolicyExecutionLog" e
               LEFT JOIN "OnCallDutyPolicy" p
                 ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
               WHERE e."projectId" = $1
                 AND e."{col}" = $2
                 AND e."status" = 'Waiting'
                 AND e."deletedAt" IS NULL"#,
        col = spec.triggered_by_col
    )))
    .bind(project_id)
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;

    let startable: Vec<(Uuid, Uuid, Option<String>)> = waiting_rows
        .into_iter()
        .filter_map(|(run_id, policy_id, status_msg, ai_hold, is_archived)| {
            let pid = policy_id?;
            if is_archived {
                return None;
            }
            if status_msg.as_deref().is_some_and(|m| {
                m.starts_with(ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START)
            }) {
                return None;
            }
            Some((run_id, pid, ai_hold))
        })
        .collect();

    if startable.is_empty() {
        return Ok(0);
    }

    // Acknowledged or resolved, it needs nobody: the worker ends its runs.
    let lifecycle =
        read_record_lifecycle_state(pool, project_id, spec.pending_kind, record_id).await?;
    if lifecycle != RecordLifecycleState::Open {
        return Ok(0);
    }

    let Some(snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? else {
        return Ok(0);
    };
    let now = Utc::now();
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
    let dispatcher: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let engine =
        EscalationEngine::new(Arc::clone(&oncall_store), dispatcher, Arc::new(SystemClock));

    let loaded_rules = load_enabled_on_call_rules(pool, spec, project_id).await?;
    let rule_records_by_id: HashMap<Uuid, OnCallRuleRecord> = oncall_store
        .list_on_call_rules(&project_id.to_string(), spec.rule_kind)
        .await?
        .into_iter()
        .filter_map(|rec| Uuid::parse_str(&rec.id).ok().map(|id| (id, rec)))
        .collect();

    // Policies whose matching rules page right now (`getPoliciesPagingNow`), along with those
    // rules' names in rule evaluation order.
    let mut paging_now: HashMap<Uuid, Vec<String>> = HashMap::new();
    for rule in &loaded_rules {
        if rule.policy_ids.is_empty() {
            continue;
        }
        // Never a rule set to After OneUptime AI, whose holds start when AI hands them off.
        if rule
            .when_to_page
            .trim()
            .eq_ignore_ascii_case("After OneUptime AI")
        {
            continue;
        }
        let held_until = match rule_records_by_id.get(&rule.id) {
            Some(rule_rec) => engine.compute_rule_paging_hold(rule_rec, now).await?,
            None => None,
        };
        if held_until.is_some() {
            continue;
        }
        if !rule_matches_record(pool, rule, &snapshot).await? {
            continue;
        }
        for &pid in &rule.policy_ids {
            paging_now.entry(pid).or_default().push(rule.name.clone());
        }
    }

    let mut released = 0u64;
    for (run_id, pid, ai_hold_outcome) in startable {
        let Some(rule_names) = paging_now.get(&pid) else {
            continue;
        };
        let early_reason =
            get_on_call_policy_run_started_early_reason(spec.pending_kind.noun(), rule_names);
        let new_ai_hold =
            (ai_hold_outcome.as_deref() == Some(AI_HOLD_HOLDING)).then_some(AI_HOLD_HANDED_OFF);
        let res = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Scheduled',
                   "pagingStartsAt" = $2,
                   "pagingStartedEarlyReason" = $3,
                   "aiHoldOutcome" = COALESCE($4, "aiHoldOutcome"),
                   "statusMessage" = 'Execution started.',
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" = 'Waiting'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(now)
        .bind(&early_reason)
        .bind(new_ai_hold)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
        if res.rows_affected() > 0 {
            released = released.saturating_add(res.rows_affected());
            if let Some(feed_deps) = feed {
                tell_run(feed_deps, run_id, RunFeedNews::StartedFromWaiting).await;
            }
        }
    }

    Ok(released)
}

/// Each of the runs `ended` tells its record's feed how it ended (`addRunStatusToFeed`).
async fn tell_runs_ended(feed: Option<PagingFeedDeps<'_>>, ended: &[Uuid]) {
    if let Some(feed) = feed {
        for run_id in ended {
            tell_run(feed, *run_id, RunFeedNews::StatusWritten).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hold_state_right_away_wins_and_earliest_hold_wins() {
        let t1 = DateTime::parse_from_rfc3339("2026-12-16T09:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let t2 = DateTime::parse_from_rfc3339("2026-12-16T11:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        let mut state = PolicyHoldState::HeldUntil {
            until: t2,
            is_ai_hold: false,
        };
        state.merge(Some((t1, true)));
        assert_eq!(
            state,
            PolicyHoldState::HeldUntil {
                until: t1,
                is_ai_hold: true
            }
        );
        assert_eq!(state.as_hold_until(), Some((t1, true)));

        state.merge(None);
        assert_eq!(state, PolicyHoldState::RightAway);
        assert_eq!(state.as_hold_until(), None);

        state.merge(Some((t1, false)));
        assert_eq!(state, PolicyHoldState::RightAway);
    }

    #[test]
    fn relation_operators_match_any_all_and_none() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let actual: HashSet<Uuid> = [a, b].into_iter().collect();

        assert!(match_relation_operator("HasAnyOf", &actual, &json!([a, c])));
        assert!(!match_relation_operator("HasAnyOf", &actual, &json!([c])));
        assert!(match_relation_operator("HasAllOf", &actual, &json!([a, b])));
        assert!(!match_relation_operator(
            "HasAllOf",
            &actual,
            &json!([a, c])
        ));
        assert!(match_relation_operator("HasNoneOf", &actual, &json!([c])));
        assert!(!match_relation_operator(
            "HasNoneOf",
            &actual,
            &json!([b, c])
        ));
        assert!(!match_relation_operator("HasAnyOf", &actual, &json!([])));
        assert!(!match_relation_operator("Unknown", &actual, &json!([a])));
    }

    #[test]
    fn record_on_call_spec_covers_all_four_real_record_kinds() {
        for kind in [
            TriggeredRecordKind::Incident,
            TriggeredRecordKind::Alert,
            TriggeredRecordKind::IncidentEpisode,
            TriggeredRecordKind::AlertEpisode,
        ] {
            assert!(RecordOnCallSpec::for_kind(kind).is_some());
        }
        assert!(RecordOnCallSpec::for_kind(TriggeredRecordKind::TestPage).is_none());
    }
}
