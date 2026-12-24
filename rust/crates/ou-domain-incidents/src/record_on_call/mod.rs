//! Real on-call policy scheduling when an Incident, Alert, IncidentEpisode, or AlertEpisode opens
//! (`#14413`).
//!
//! Mirrors Node's `IncidentService` / `AlertService` / `IncidentEpisodeService` /
//! `AlertEpisodeService` on-call rule evaluation and `executeOnCallDutyPoliciesAsync`:
//!
//! 1. Verifies the record starts `Open` (`StartingStageUtil.pagesOnCall`). One that is created
//!    already acknowledged or resolved pages nobody and says so in its feed; one that somebody
//!    took since, or that is gone, is left alone.
//! 2. Collects all `onCallDutyPolicies` already attached to the record via its M2M join table.
//! 3. Evaluates enabled project on-call rules (`IncidentOnCallRule`, `AlertOnCallRule`,
//!    `IncidentEpisodeOnCallRule`, `AlertEpisodeOnCallRule`) — supporting both structured
//!    `criteria` JSONB and legacy filter columns/patterns — attaches responder policies to the
//!    record's join table, keeps observer policies unattached (`isObserverPage = true`), and
//!    holds each until its rule's working hours, or while OneUptime AI responds first
//!    (`ou_ai::FirstResponder` says whether it may).
//! 4. Stamps `onCallPoliciesStartedAt` (and `isOnCallPolicyExecuted` on episodes), deduplicates
//!    against existing `OnCallDutyPolicyExecutionLog` rows for the record, and schedules real
//!    (`is_test_page: false`) policy runs.
//!    The record's hooks hand the runs to the server's
//!    [`RunStarter`](crate::policy_runs::run_starter::RunStarter), which pages level 1 at once
//!    with the live notification dispatcher; a held run wakes at `pagingStartsAt`.

use crate::escalation::{
    EscalationEngine, ExecutionLogRecord, OnCallDutyPolicyStatus, StartExecutionRequest,
    TriggeredRecordKind,
};
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use crate::paging_feed::run_text::{
    get_on_call_policy_run_started_early_reason, run_ended_while_waiting_message,
    run_record_handled_message, run_record_resolved_message,
};
use crate::paging_feed::runs::{tell_run, tell_runs_created, tell_why_ai_does_not_hold};
use crate::paging_feed::{PagingFeedDeps, RunFeedNews};
use crate::pg::pg_err;
use crate::pg::PgOnCallStore;
use crate::policy_runs::acknowledgement_clocks::{start_clocks_of_record, stop_clocks_of_record};
use crate::policy_runs::ai_holds::{
    release_ai_holds_in_an_outage, release_ai_holds_now, AiHeldRecordKind, HeldPages,
    AI_HOLD_HANDED_OFF, AI_HOLD_HOLDING,
};
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::policy_runs::page_endings::{page_ended_message, ENDS_ONLY_BY_ANSWER_SQL};
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::policy_runs::run_wait::{PagingHold, WaitsFor};
use crate::rule_entries::{tell_policies_paged, RuleOccasion, RulesThatRan};
use crate::rules::{load_state_definitions, AskedRecord, MonitorRuleInfo, RuleRecordKind};
use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainClock, DomainError, ManualClock,
    NotificationDispatcher, OnCallRuleKind, OnCallRuleRecord, OnCallStore,
    RecordingNotificationDispatcher, SystemClock,
};
use chrono::{DateTime, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::{ai_hold_time, FirstResponder};
use ou_db_pg::on_call_run_feed::ON_CALL_RUN_EXECUTION_STARTED_MESSAGE;
use ou_db_pg::{PgService, StepsLeft};
use ou_runtime::app_metrics::notification::{count_policy_start_failure, TriggerType};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

mod changes;
pub(crate) mod created_handled;
mod follow_up;
mod incident_changes;
mod owner_changes;
mod quiet_alerts;
mod reopened_episodes;
mod rules;
mod state_taken_back;
#[cfg(test)]
mod tests;

use changes::one_run_of_rules_at_a_time;
pub(crate) use changes::{queue_pages_of_new_texts, Changed, RecordChange};
pub use follow_up::FollowUpPaging;
pub(crate) use owner_changes::{is_being_created, is_noted_in_create, NewAlert};
pub(crate) use quiet_alerts::{is_paged_by_episode, leave_paging_to_episode};
pub(crate) use reopened_episodes::schedule_on_call_policies_of_reopened_episode;
use rules::{
    attach_rule_responder_policies, load_already_started_policy_ids, load_attached_policy_ids,
    load_enabled_on_call_rules, load_grouping_rule_policy_ids, load_policy_archive_flags,
    load_record_snapshot, rule_matches_record, stamp_on_call_policies_started,
};
pub(crate) use state_taken_back::{on_record_state_taken_back, StateTakenBack};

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
    /// How many of the policies are still to be started: their runs could not be written.
    pub not_started: usize,
    /// Why OneUptime AI may not respond first, when a rule that would have let it paged its
    /// policies right away instead. The record's feed says so.
    pub ai_does_not_hold: Option<String>,
    /// What the record's on-call rules did, for its feed ([`tell_on_call_rules`]).
    pub rules_did: OnCallRulesDid,
    /// The record was created already acknowledged or resolved, so that none of its policies
    /// runs. Its feed says so ([`created_handled::tell_that_no_one_was_paged`]).
    pub(crate) created_handled_as: Option<RecordLifecycleState>,
}

/// What a record's on-call rules did to it (`createRuleExecutedFeedItem` of Node's engines).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnCallRulesDid {
    /// The rules that did it, newest first: each that names a policy no newer one does.
    rule_names: Vec<String>,
    /// The policies they put on the record.
    attached_policy_ids: Vec<Uuid>,
    /// The policies they page as observers, which are not on the record.
    observer_policy_ids: Vec<Uuid>,
}

/// Of the rules `matched`, newest first, the names of those that did something about the policies
/// that `are_paged` now: each that names one of them and no newer one does.
fn rules_that_did<'a>(
    matched: impl IntoIterator<Item = &'a LoadedOnCallRule>,
    are_paged: impl Fn(&Uuid) -> bool,
) -> Vec<String> {
    let mut named: HashSet<Uuid> = HashSet::new();
    let mut rule_names: Vec<String> = Vec::new();
    for rule in matched {
        let named_before = named.len();
        named.extend(rule.policy_ids.iter().filter(|id| are_paged(id)));
        if named.len() > named_before {
            rule_names.push(rule.name.clone());
        }
    }
    rule_names
}

/// Says in a record's feed what its on-call rules did, before its runs say that they started.
pub(crate) async fn tell_on_call_rules(
    pool: &PgPool,
    service: &PgService,
    kind: TriggeredRecordKind,
    record: (Uuid, Uuid),
    did: &OnCallRulesDid,
) {
    tell_rules_of(pool, service, kind, record, RuleOccasion::Created, did).await;
}

async fn tell_rules_of(
    pool: &PgPool,
    service: &PgService,
    kind: TriggeredRecordKind,
    record: (Uuid, Uuid),
    occasion: RuleOccasion,
    did: &OnCallRulesDid,
) {
    let kind = match kind {
        TriggeredRecordKind::Incident => RuleRecordKind::Incident,
        TriggeredRecordKind::Alert => RuleRecordKind::Alert,
        TriggeredRecordKind::IncidentEpisode => RuleRecordKind::IncidentEpisode,
        TriggeredRecordKind::AlertEpisode => RuleRecordKind::AlertEpisode,
        TriggeredRecordKind::TestPage => return,
    };
    let oldest_first = did.rule_names.iter().rev().cloned().collect();
    let ran = RulesThatRan::new(kind, record, occasion, oldest_first);
    let policies = (
        did.attached_policy_ids.as_slice(),
        did.observer_policy_ids.as_slice(),
    );
    tell_policies_paged(pool, service, &ran, policies).await;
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

/// Counts a run that never started, which pages nobody, once nothing tries it again: for OneUptime
/// Health > Delivery and Admin Health, and for whoever runs OneUptime
/// (`OnCallPolicyStartFailures.report`).
fn count_run_not_started(project_id: Uuid, is_observer_page: bool, about: Option<TriggerType>) {
    if ou_delivery_ledger::is_last_attempt() {
        ou_delivery_ledger::count_policy_run_not_started(Some(project_id.to_string()));
        count_policy_start_failure(is_observer_page, about);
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
struct RecordSnapshot {
    title: String,
    description: String,
    severity_id: Option<Uuid>,
    label_ids: HashSet<Uuid>,
    monitors: Vec<MonitorRuleInfo>,
    /// The people and teams that own an alert; none for other records, whose rules do not ask.
    owner_ids: Option<Vec<String>>,
}

impl RecordSnapshot {
    /// The record as the conditions of its on-call rules ask about it, without what none can ask.
    fn asked(&self) -> AskedRecord<'_> {
        AskedRecord {
            title: &self.title,
            description: &self.description,
            severity_id: self.severity_id,
            label_ids: &self.label_ids,
            monitors: &self.monitors,
            creator_team_ids: None,
            owning_team_ids: None,
            owner_ids: self.owner_ids.as_deref(),
        }
    }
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

impl LoadedOnCallRule {
    /// Whether it lets OneUptime AI respond first (`OnCallRuleWhenToPage.AfterOneUptimeAI`).
    fn is_after_ai(&self) -> bool {
        self.when_to_page
            .trim()
            .eq_ignore_ascii_case("After OneUptime AI")
    }
}

/// How long the policies of the rules a record matched wait; `None` for one that pages right
/// away (`OnCallRulePagingHolds`).
#[derive(Debug, Default)]
struct PolicyHolds(HashMap<Uuid, Option<PagingHold>>);

impl PolicyHolds {
    /// Adds a rule that holds `policy_ids` back by `hold`, or pages them right away. Of several
    /// rules that page the same policy, the first to page it counts.
    fn add_rule(&mut self, policy_ids: &[Uuid], hold: Option<&PagingHold>) {
        for policy_id in policy_ids {
            self.0
                .entry(*policy_id)
                .and_modify(|before| {
                    *before = before
                        .take()
                        .zip(hold.cloned())
                        .map(|(before, hold)| before.earlier(hold));
                })
                .or_insert_with(|| hold.cloned());
        }
    }

    /// How long `policy_id` waits, if it does.
    fn of(&self, policy_id: &Uuid) -> Option<PagingHold> {
        self.0.get(policy_id).cloned().flatten()
    }
}

/// Evaluates project on-call rules and schedules real (`is_test_page: false`) on-call policy
/// executions for a newly created Incident, Alert, IncidentEpisode, or AlertEpisode using the
/// system clock. None of them waits for OneUptime AI.
pub async fn schedule_on_call_policies_for_record(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let nobody_before = FirstResponder::default();
    schedule_on_call_policies_for_new_record(
        pool,
        &nobody_before,
        kind,
        project_id,
        record_id,
        None,
    )
    .await
}

/// Same as [`schedule_on_call_policies_for_record`], as the record is created. `first_responder`
/// says whether OneUptime AI may respond to it before the policies of a rule that lets it. Its
/// `creator`, who is made its owner once the create returns, counts as one already.
pub async fn schedule_on_call_policies_for_new_record(
    pool: &PgPool,
    first_responder: &FirstResponder,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    creator: Option<Uuid>,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let clock: Arc<dyn DomainClock> = Arc::new(SystemClock);
    let record = (project_id, record_id);
    let occasion = Occasion::Created(first_responder);
    schedule_on_call_policies_with_clock(pool, kind, record, creator, clock, occasion).await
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
    let record = (project_id, record_id);
    let nobody_before = FirstResponder::default();
    let occasion = Occasion::Created(&nobody_before);
    schedule_on_call_policies_with_clock(pool, kind, record, None, clock, occasion).await
}

/// What has a record's policies start.
#[derive(Debug, Clone, Copy)]
enum Occasion<'a> {
    /// It was created. This says whether OneUptime AI may respond to it before the policies of a
    /// rule that lets it.
    Created(&'a FirstResponder),
    /// It was created, and pages nobody: its episode pages for it, or somebody had it in hand
    /// already. Its policies are found and count as started, and none of them runs.
    PagesNobody,
    /// Its grouping rule opened it again at this moment. What ran before does not count.
    Reopened(DateTime<Utc>),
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
    /// The rules that match it, newest first.
    matched_rules: Vec<LoadedOnCallRule>,
    /// Those of the responder policies that only a rule adds, not on the record yet.
    rule_added_responders: Vec<Uuid>,
    responder_policy_ids: Vec<Uuid>,
    observer_policy_ids: Vec<Uuid>,
    holds: PolicyHolds,
    /// See [`ScheduledRecordPolicies::ai_does_not_hold`].
    ai_does_not_hold: Option<String>,
}

/// Whether OneUptime AI may respond first to the record; `Err` says why not. It responds to new
/// incidents and alerts, never to an episode: `None`.
async fn may_ai_respond_first(
    ctx: &RecordScheduleContext<'_>,
    occasion: Occasion<'_>,
) -> Option<Result<(), String>> {
    let (first_responder, entity) = match (occasion, ctx.spec.kind) {
        (Occasion::Created(first), TriggeredRecordKind::Incident) => (first, RuleEntity::Incident),
        (Occasion::Created(first), TriggeredRecordKind::Alert) => (first, RuleEntity::Alert),
        _ => return None,
    };
    let refusal = first_responder
        .refusal(ctx.pool, ctx.project_id, entity, ctx.record_id, ctx.now)
        .await;
    Some(refusal.map_or(Ok(()), Err))
}

/// The policies that are the record's own: they always page right away. The ones that on-call
/// rules added when an episode opened are on it too by the time it is opened again, and wait as
/// their rules, `matched`, say, unless its grouping rule names them itself.
async fn direct_policies_of_record(
    ctx: &RecordScheduleContext<'_>,
    occasion: Occasion<'_>,
    matched: &[LoadedOnCallRule],
) -> Result<Vec<Uuid>, DomainError> {
    let mut attached = load_attached_policy_ids(ctx.pool, ctx.spec, ctx.record_id).await?;
    if matches!(occasion, Occasion::Reopened(_)) {
        let own = load_grouping_rule_policy_ids(ctx.pool, ctx.spec, ctx.record_id).await?;
        let is_added = |policy: &Uuid| {
            matched
                .iter()
                .any(|rule| !rule.page_as_observers && rule.policy_ids.contains(policy))
        };
        attached.retain(|policy| own.contains(policy) || !is_added(policy));
    }
    Ok(attached)
}

async fn collect_policies_for_record(
    ctx: &RecordScheduleContext<'_>,
    occasion: Occasion<'_>,
) -> Result<CollectedRecordPolicies, DomainError> {
    let mut matched_rules = load_enabled_on_call_rules(ctx.pool, ctx.spec, ctx.project_id).await?;
    matched_rules
        .retain(|rule| !rule.policy_ids.is_empty() && rule_matches_record(rule, ctx.snapshot));

    // 1. The record's own policies.
    let direct_policies = direct_policies_of_record(ctx, occasion, &matched_rules).await?;
    let mut responder_seen: HashSet<Uuid> = HashSet::new();
    let mut responder_policy_ids: Vec<Uuid> = Vec::new();
    let mut holds = PolicyHolds::default();
    holds.add_rule(&direct_policies, None);
    for pid in direct_policies {
        if responder_seen.insert(pid) {
            responder_policy_ids.push(pid);
        }
    }

    // 2. The responder and observer policies of the on-call rules that match it.
    let rule_records_by_id: HashMap<Uuid, OnCallRuleRecord> = if matched_rules.is_empty() {
        HashMap::new()
    } else {
        ctx.oncall_store
            .list_on_call_rules(&ctx.project_id.to_string(), ctx.spec.rule_kind)
            .await?
            .into_iter()
            .filter_map(|rec| Uuid::parse_str(&rec.id).ok().map(|id| (id, rec)))
            .collect()
    };

    let mut rule_added_responders: Vec<Uuid> = Vec::new();
    let mut observer_seen: HashSet<Uuid> = HashSet::new();
    let mut observer_policy_ids: Vec<Uuid> = Vec::new();
    // Asked once, when the first rule that lets OneUptime AI respond first matches.
    let mut ai_first: Option<Result<(), String>> = None;

    for rule in &matched_rules {
        let rule_record = rule_records_by_id.get(&rule.id);
        let hold = if rule.is_after_ai() {
            if ai_first.is_none() {
                ai_first = may_ai_respond_first(ctx, occasion).await;
            }
            matches!(ai_first, Some(Ok(()))).then(|| PagingHold {
                until: ctx.now + ai_hold_time(rule.ai_hold_time_in_minutes),
                waits_for: WaitsFor::OneUptimeAi,
                timezone: rule_record.and_then(|record| record.working_hours_timezone.clone()),
            })
        } else {
            match rule_record {
                Some(record) => ctx.engine.compute_rule_paging_hold(record, ctx.now).await?,
                None => None,
            }
        };
        holds.add_rule(&rule.policy_ids, hold.as_ref());

        for &pid in &rule.policy_ids {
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

    let added_any = !rule_added_responders.is_empty() || !observer_policy_ids.is_empty();
    Ok(CollectedRecordPolicies {
        matched_rules,
        rule_added_responders,
        responder_policy_ids,
        observer_policy_ids,
        holds,
        ai_does_not_hold: ai_first.and_then(Result::err).filter(|_| added_any),
    })
}

/// What came of one policy a record is to page.
enum PolicyScheduled {
    /// Its run was written.
    Run { id: Uuid, is_immediate: bool },
    /// Its run could not be written: nobody of the policy is paged.
    NotStarted,
}

async fn schedule_single_candidate_policy(
    ctx: &RecordScheduleContext<'_>,
    pid: Uuid,
    is_observer_page: bool,
    is_archived: bool,
    hold: Option<PagingHold>,
) -> PolicyScheduled {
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
            triggered_by_user_id: None,
            page_again_number: 0,
        };
        return match ctx.oncall_store.upsert_execution_log(archived_log).await {
            Ok(_) => PolicyScheduled::Run {
                id: log_id,
                is_immediate: false,
            },
            Err(error) => {
                tracing::error!(
                    record_id = %ctx.record_id,
                    policy_id = %pid,
                    %error,
                    "The run that says a policy is archived could not be written"
                );
                PolicyScheduled::NotStarted
            }
        };
    }

    let is_held = hold.is_some();
    let waits_for_ai = hold
        .as_ref()
        .is_some_and(|hold| hold.waits_for == WaitsFor::OneUptimeAi);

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
            hold,
        )
        .await
    {
        Ok(log) => {
            if let Ok(log_uuid) = Uuid::parse_str(&log.id) {
                if waits_for_ai {
                    // Mark AI first-responder hold outcome so ReviewAiFirstResponderHolds
                    // and Page Now track it (`#14414` Finding 4b).
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "OnCallDutyPolicyExecutionLog"
                           SET "aiHoldOutcome" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(log_uuid)
                    .bind(AI_HOLD_HOLDING)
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
                return PolicyScheduled::Run {
                    id: log_uuid,
                    is_immediate: !is_held,
                };
            }
            PolicyScheduled::NotStarted
        }
        Err(error) => {
            // OneUptime Health and its documentation have people look for this line.
            let is_final = ou_delivery_ledger::is_last_attempt();
            tracing::error!(
                project_id = %ctx.project_id,
                record_id = %ctx.record_id,
                policy_id = %pid,
                "On-call policy {pid} could not be started{} for {} {}: it paged nobody about it{}. {error}",
                if is_observer_page { " as observers" } else { "" },
                ctx.spec.pending_kind.noun(),
                ctx.record_id,
                if is_final { "" } else { " yet, and is tried again" },
            );
            count_run_not_started(
                ctx.project_id,
                is_observer_page,
                trigger_type_of(ctx.spec.kind),
            );
            PolicyScheduled::NotStarted
        }
    }
}

async fn schedule_on_call_policies_with_clock(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    creator: Option<Uuid>,
    clock: Arc<dyn DomainClock>,
    occasion: Occasion<'_>,
) -> Result<ScheduledRecordPolicies, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(ScheduledRecordPolicies::default());
    };
    let _until_all_is_written = one_run_of_rules_at_a_time(kind, record_id).await;

    // Only a record that starts open pages on call (`StartingStageUtil.pagesOnCall`).
    let state = read_record_lifecycle_state(pool, project_id, spec.pending_kind, record_id).await?;
    if state == RecordLifecycleState::Deleted {
        return Ok(ScheduledRecordPolicies::default());
    }
    let created_handled_as = match occasion {
        // How it was created is over.
        Occasion::Reopened(_) => None,
        Occasion::Created(_) | Occasion::PagesNobody => {
            created_handled::created_handled_as(pool, spec, project_id, record_id, state).await?
        }
    };
    let occasion = if created_handled_as.is_some() {
        Occasion::PagesNobody
    } else if state == RecordLifecycleState::Open {
        occasion
    } else {
        // Somebody took it since.
        return Ok(ScheduledRecordPolicies::default());
    };

    let Some(mut snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? else {
        return Ok(ScheduledRecordPolicies::default());
    };
    if let (Some(owner_ids), Some(creator)) = (snapshot.owner_ids.as_mut(), creator) {
        owner_ids.push(creator.to_string());
    }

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
    let collected = collect_policies_for_record(&ctx, occasion).await?;
    let matched_rule_ids = collected.matched_rules.iter().map(|rule| rule.id).collect();

    if collected.responder_policy_ids.is_empty() && collected.observer_policy_ids.is_empty() {
        return Ok(ScheduledRecordPolicies {
            matched_rule_ids,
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
    if matches!(occasion, Occasion::PagesNobody) {
        let attached_policy_ids =
            attach_rule_responder_policies(pool, spec, record_id, &collected.rule_added_responders)
                .await;
        let is_attached = |policy: &Uuid| attached_policy_ids.contains(policy);
        let rules_did = OnCallRulesDid {
            rule_names: rules_that_did(&collected.matched_rules, is_attached),
            attached_policy_ids,
            observer_policy_ids: Vec::new(),
        };
        return Ok(ScheduledRecordPolicies {
            claimed_start,
            matched_rule_ids,
            responder_policy_ids: collected.responder_policy_ids,
            observer_policy_ids: collected.observer_policy_ids,
            rules_did,
            created_handled_as,
            ..ScheduledRecordPolicies::default()
        });
    }

    // 5. Deduplicate per policy against existing execution logs for this record.
    let since = match occasion {
        Occasion::Reopened(at) => Some(at),
        Occasion::Created(_) | Occasion::PagesNobody => None,
    };
    let already_started = load_already_started_policy_ids(pool, spec, record_id, since).await?;
    let mut execution_log_ids: Vec<Uuid> = Vec::new();
    let mut immediate_execution_log_ids: Vec<Uuid> = Vec::new();
    let mut not_started: Vec<Uuid> = Vec::new();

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
        let hold = collected.holds.of(&pid);
        let scheduled =
            schedule_single_candidate_policy(&ctx, pid, is_observer_page, is_archived, hold);
        match scheduled.await {
            PolicyScheduled::Run { id, is_immediate } => {
                execution_log_ids.push(id);
                if is_immediate {
                    immediate_execution_log_ids.push(id);
                }
            }
            PolicyScheduled::NotStarted => not_started.push(pid),
        }
    }

    // The policies a rule adds go on the record once their runs are there: whoever goes on where
    // this stopped, or starts what could not be started, finds the rule's, with its wait, and not
    // a policy of the record's own, which pages right away.
    let mut with_run = collected.rule_added_responders;
    with_run.retain(|pid| !not_started.contains(pid));
    let attached_policy_ids =
        attach_rule_responder_policies(pool, spec, record_id, &with_run).await;

    // The feed was told of what had started before, and is told of the rest once it starts.
    let has_started_now =
        |policy: &Uuid| !already_started.contains(policy) && !not_started.contains(policy);
    let rule_names = rules_that_did(&collected.matched_rules, |policy| {
        has_started_now(policy) || attached_policy_ids.contains(policy)
    });
    let observers = collected.observer_policy_ids.iter().copied();
    let rules_did = OnCallRulesDid {
        rule_names,
        attached_policy_ids,
        observer_policy_ids: observers.filter(has_started_now).collect(),
    };

    Ok(ScheduledRecordPolicies {
        claimed_start,
        matched_rule_ids,
        responder_policy_ids: collected.responder_policy_ids,
        observer_policy_ids: collected.observer_policy_ids,
        // A server that takes the record over, its runs written before, does not say it again.
        ai_does_not_hold: collected
            .ai_does_not_hold
            .filter(|_| !execution_log_ids.is_empty()),
        execution_log_ids,
        immediate_execution_log_ids,
        not_started: not_started.len(),
        rules_did,
        created_handled_as: None,
    })
}

/// A change of a record's state, once it is saved.
#[derive(Debug, Clone, Copy)]
pub struct RecordStateChange {
    /// The kind of record.
    pub kind: TriggeredRecordKind,
    /// Its project.
    pub project_id: Uuid,
    /// The record.
    pub record_id: Uuid,
    /// The state it is in now.
    pub state_id: Uuid,
    /// The state it was in before; none for its first.
    pub previous_state_id: Option<Uuid>,
    /// Who changed it; none when OneUptime, an API key or a workflow did.
    pub changed_by_user_id: Option<Uuid>,
}

/// Starts or stops the acknowledgement timeouts of an incident, an alert or an episode whose
/// state changed, and ends the runs and the pages about it that its new state ends
/// (`#14414` Finding 6).
///
/// The runs it ends say why in the words Node's worker gives them, and each tells its record's
/// feed how it ended through `feed`, when given ([`crate::paging_feed::runs`]).
///
/// Whether the record is acknowledged now and not resolved: whoever changed it then answers
/// their own pages about it that somebody else's acknowledgement does not end
/// (`RunStarterRelay::answer_pages`).
///
/// What fails keeps nothing else from being done, and is the answer. It can all be done once more
/// for the same change, whose time is `now`.
pub async fn on_record_state_changed(
    pool: &PgPool,
    feed: Option<PagingFeedDeps<'_>>,
    change: RecordStateChange,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let RecordStateChange {
        kind,
        project_id,
        record_id,
        state_id,
        previous_state_id,
        ..
    } = change;
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(false);
    };
    let states = load_state_definitions(pool, spec.pending_kind.state_table(), project_id).await?;
    let state_str = state_id.to_string();
    if !states.iter().any(|s| s.id.eq_ignore_ascii_case(&state_str)) {
        return Ok(false);
    }
    let is_resolved = is_resolved_among(&states, &state_str);
    let is_acknowledged = is_acknowledged_among(&states, &state_str);
    let was_acknowledged = previous_state_id
        .is_some_and(|previous| is_acknowledged_among(&states, &previous.to_string()));
    let clocks = if is_resolved || !is_acknowledged {
        stop_clocks_of_record(pool, project_id, spec.pending_kind, record_id).await
    } else if was_acknowledged {
        // Moving on from an acknowledged state is no new acknowledgement: the clocks run on.
        Ok(())
    } else {
        start_clocks_of_record(pool, project_id, spec.pending_kind, record_id, now).await
    };
    if !is_resolved && !is_acknowledged {
        return clocks.map(|()| false);
    }
    let runs = end_runs(pool, spec, &change, is_resolved).await;
    if let Ok(ended) = &runs {
        tell_runs_ended(feed, ended).await;
    }
    let pages = end_pages(pool, spec, &change, is_resolved, now).await;
    clocks.and(runs.map(drop)).and(pages)?;
    Ok(!is_resolved)
}

/// What `change` still calls for once its record moved on to yet another state, for whoever goes on
/// with it then: as long as nobody took the acknowledgement back that it was, the clocks count from
/// it, `at`.
///
/// Whether that is so: whoever acknowledged the record then answers their own pages about it, as
/// after [`on_record_state_changed`].
pub(crate) async fn on_earlier_state_change(
    pool: &PgPool,
    change: RecordStateChange,
    at: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(change.kind) else {
        return Ok(false);
    };
    let (kind, project_id, record_id) = (spec.pending_kind, change.project_id, change.record_id);
    let states = load_state_definitions(pool, kind.state_table(), project_id).await?;
    let is_acknowledged = |id: Uuid| is_acknowledged_among(&states, &id.to_string());
    let is_acknowledgement = is_acknowledged(change.state_id)
        && !is_resolved_among(&states, &change.state_id.to_string())
        && !change.previous_state_id.is_some_and(is_acknowledged);
    if !is_acknowledgement
        || read_record_lifecycle_state(pool, project_id, kind, record_id).await?
            != RecordLifecycleState::Acknowledged
    {
        return Ok(false);
    }
    start_clocks_of_record(pool, project_id, kind, record_id, at).await?;
    Ok(true)
}

/// A record, and a member who acknowledged it, or pressed Acknowledge on it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AcknowledgedBy {
    pub(crate) kind: TriggeredRecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) record_id: Uuid,
    pub(crate) user_id: Uuid,
}

/// Whoever acknowledged a record answers with it their own pages about it that somebody else's
/// acknowledgement does not end, as with the page's own Acknowledge
/// (`OnCallPersonPageAnswer.onRecordStateChanged`), of those written up to `up_to`, when given. How
/// many runs they answered. One that cannot be answered is logged and `left`: the record is
/// acknowledged all the same, and they can still answer their page.
pub(crate) async fn answer_own_pages(
    pool: &PgPool,
    engine: &EscalationEngine,
    acknowledged: AcknowledgedBy,
    up_to: Option<DateTime<Utc>>,
    left: &StepsLeft,
) -> usize {
    let AcknowledgedBy {
        kind,
        project_id,
        record_id,
        user_id,
    } = acknowledged;
    let runs = match unanswered_runs_of(pool, acknowledged, up_to).await {
        Ok(runs) => runs,
        Err(error) => {
            left.leave_unless_refused(&error);
            tracing::error!(%record_id, %error, "Could not read the pages about a record of whoever acknowledged it");
            return 0;
        }
    };
    let user_id = user_id.to_string();
    let (observed, paged): (Vec<_>, Vec<_>) = runs
        .into_iter()
        .partition(|(_, is_observer_page)| *is_observer_page);
    let mut answered = 0;
    for (run_id, _) in paged {
        match engine
            .acknowledge_execution(&run_id.to_string(), &user_id)
            .await
        {
            Ok(_) => answered += 1,
            Err(error) => {
                left.leave_unless_refused(&error);
                tracing::error!(%run_id, %error, "Could not answer a page of whoever acknowledged its record");
            }
        }
    }
    if !observed.is_empty() {
        match engine
            .mark_observer_seen(
                &project_id.to_string(),
                kind,
                &record_id.to_string(),
                &user_id,
            )
            .await
        {
            Ok(_) => answered += observed.len(),
            Err(error) => {
                left.leave_unless_refused(&error);
                tracing::error!(%record_id, %error, "Could not note that an observer saw the record they acknowledged");
            }
        }
    }
    answered
}

/// Acknowledge pressed on a record that somebody acknowledged already answers the pages of
/// whoever pressed it too (`OnCallPersonPageAnswer.onAcknowledgePressed`): it is the same "I'm on
/// it". On a record nobody acknowledged, and on one that is resolved or gone, the press answers
/// nothing.
pub(crate) async fn answer_late_acknowledgement(
    pool: &PgPool,
    engine: &EscalationEngine,
    pressed: AcknowledgedBy,
) -> Result<usize, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(pressed.kind) else {
        return Ok(0);
    };
    let standing = read_record_lifecycle_state(
        pool,
        pressed.project_id,
        spec.pending_kind,
        pressed.record_id,
    )
    .await?;
    if standing != RecordLifecycleState::Acknowledged {
        return Ok(0);
    }
    Ok(answer_own_pages(pool, engine, pressed, None, &StepsLeft::default()).await)
}

/// The runs that go on until they are answered, nobody answered yet, and still page whoever
/// acknowledged their record: a page a person asked for, a policy a person started, an
/// observer's page, for which it says `true`. Not a page again, which asks whether they still
/// work on what they acknowledged before.
async fn unanswered_runs_of(
    pool: &PgPool,
    acknowledged: AcknowledgedBy,
    up_to: Option<DateTime<Utc>>,
) -> Result<Vec<(Uuid, bool)>, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(acknowledged.kind) else {
        return Ok(Vec::new());
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT run."_id", COALESCE(run."isObserverPage", FALSE)
           FROM "UserOnCallLog" AS page
           JOIN "OnCallDutyPolicyExecutionLog" AS run
             ON run."_id" = page."onCallDutyPolicyExecutionLogId" AND run."deletedAt" IS NULL
           WHERE page."projectId" = $1
             AND page."{col}" = $2
             AND page."userId" = $3
             AND {is_page_open}
             AND page."deletedAt" IS NULL
             AND ($4::timestamptz IS NULL OR page."createdAt" <= $4)
             AND run."acknowledgedAt" IS NULL
             AND COALESCE(run."pageAgainNumber", 0) = 0
             AND COALESCE(run."userNotificationEventType", '') <> 'Test Page'
             AND {ENDS_ONLY_BY_ANSWER_SQL}"#,
        col = spec.triggered_by_col,
        is_page_open = crate::policy_runs::page_endings::IS_PAGE_OPEN_SQL,
    )))
    .bind(acknowledged.project_id)
    .bind(acknowledged.record_id)
    .bind(acknowledged.user_id)
    .bind(up_to)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

/// Ends the runs about the record that its new state ends, and answers them, each with whether it
/// only waited: resolved it ends all of them, acknowledged those that do not go on until they are
/// answered (`ExecutePendingExecutions`). A run that waited never paged. One that OneUptime AI
/// holds is ended by whatever reviews the holds.
async fn end_runs(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    change: &RecordStateChange,
    is_resolved: bool,
) -> Result<Vec<(Uuid, bool)>, DomainError> {
    let noun = spec.pending_kind.noun();
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" AS run
           SET "status" = 'Execution Completed',
               "statusMessage" = CASE
                   WHEN run."status" = 'Waiting' THEN $3
                   WHEN {ENDS_ONLY_BY_ANSWER_SQL} THEN $4
                   ELSE $5
               END,
               "updatedAt" = NOW()
           WHERE run."projectId" = $1
             AND run."{col}" = $2
             AND run."status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')
             AND ($6 OR NOT {ENDS_ONLY_BY_ANSWER_SQL})
             AND COALESCE(run."userNotificationEventType", '') <> 'Test Page'
             AND COALESCE(run."aiHoldOutcome", '') <> 'Holding'
             AND run."deletedAt" IS NULL
           RETURNING run."_id", run."statusMessage" = $3"#,
        col = spec.triggered_by_col
    )))
    .bind(change.project_id)
    .bind(change.record_id)
    .bind(run_ended_while_waiting_message(noun))
    .bind(run_record_resolved_message(noun))
    .bind(run_record_handled_message(noun))
    .bind(is_resolved)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

/// Ends the open pages of the people those runs paged: nobody is notified any more. Only the
/// pages of whoever acknowledged the record are answered by it, those too whose notifications
/// have all gone out; the others say why they are over
/// (`UserOnCallLog:ExecutePendingExecutions`).
async fn end_pages(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    change: &RecordStateChange,
    is_resolved: bool,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let handled = if is_resolved {
        "resolved"
    } else {
        "acknowledged"
    };
    let why = format!("{} is {handled}", spec.pending_kind.noun());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "UserOnCallLog" AS page
           SET "status" = 'Completed',
               "statusMessage" = CASE WHEN page."status" = 'Completed'
                   THEN page."statusMessage" ELSE $3 END,
               "acknowledgedAt" = CASE WHEN page."userId" = $4
                   THEN COALESCE(page."acknowledgedAt", $5) ELSE page."acknowledgedAt" END,
               "acknowledgedByUserId" = CASE WHEN page."userId" = $4
                   THEN COALESCE(page."acknowledgedByUserId", $4)
                   ELSE page."acknowledgedByUserId" END,
               "updatedAt" = NOW()
           WHERE page."projectId" = $1
             AND page."{col}" = $2
             AND (page."status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                 OR (page."status" = 'Completed' AND page."acknowledgedAt" IS NULL
                     AND page."userId" = $4))
             AND page."deletedAt" IS NULL
             AND ($6 OR NOT EXISTS (
                 SELECT 1 FROM "OnCallDutyPolicyExecutionLog" AS run
                 WHERE run."_id" = page."onCallDutyPolicyExecutionLogId"
                   AND {ENDS_ONLY_BY_ANSWER_SQL}
             ))"#,
        col = spec.triggered_by_col
    )))
    .bind(change.project_id)
    .bind(change.record_id)
    .bind(page_ended_message(&why))
    .bind(change.changed_by_user_id.filter(|_| !is_resolved))
    .bind(now)
    .bind(is_resolved)
    .execute(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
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
        .map(|started| started.len() as u64)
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
///
/// Answers the runs whose wait it ended, for the caller to start.
pub async fn reevaluate_waiting_runs_on_record_change_with_feed(
    pool: &PgPool,
    feed: Option<PagingFeedDeps<'_>>,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(Vec::new());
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
            if status_msg.as_deref().and_then(WaitsFor::read) == Some(WaitsFor::OnCallHours) {
                return None;
            }
            Some((run_id, pid, ai_hold))
        })
        .collect();

    if startable.is_empty() {
        return Ok(Vec::new());
    }

    // Acknowledged or resolved, it needs nobody: the worker ends its runs.
    let lifecycle =
        read_record_lifecycle_state(pool, project_id, spec.pending_kind, record_id).await?;
    if lifecycle != RecordLifecycleState::Open {
        return Ok(Vec::new());
    }

    let Some(snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? else {
        return Ok(Vec::new());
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
        if rule.is_after_ai() {
            continue;
        }
        let hold = match rule_records_by_id.get(&rule.id) {
            Some(rule_rec) => engine.compute_rule_paging_hold(rule_rec, now).await?,
            None => None,
        };
        if hold.is_some() {
            continue;
        }
        if !rule_matches_record(rule, &snapshot) {
            continue;
        }
        for &pid in &rule.policy_ids {
            paging_now.entry(pid).or_default().push(rule.name.clone());
        }
    }

    let mut started = Vec::new();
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
                   "statusMessage" = $5,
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
        .bind(ON_CALL_RUN_EXECUTION_STARTED_MESSAGE)
        .execute(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
        if res.rows_affected() > 0 {
            started.push(run_id);
            if let Some(feed_deps) = feed {
                tell_run(feed_deps, run_id, RunFeedNews::StartedFromWaiting).await;
            }
        }
    }

    Ok(started)
}

/// Each of the runs `ended`, and whether it only waited, tells its record's feed how it ended
/// (`addRunStatusToFeed`), and the workflows that wait for it: but for one that only waited,
/// which ends unheard (`endWaitingRun`).
async fn tell_runs_ended(feed: Option<PagingFeedDeps<'_>>, ended: &[(Uuid, bool)]) {
    let paged: Vec<Uuid> = (ended.iter())
        .filter(|(_, only_waited)| !only_waited)
        .map(|(run_id, _)| *run_id)
        .collect();
    let written = ["status", "statusMessage"];
    ou_db_pg::announce_update("OnCallDutyPolicyExecutionLog", &paged, &written).await;
    if let Some(feed) = feed {
        for (run_id, _) in ended {
            tell_run(feed, *run_id, RunFeedNews::StatusWritten).await;
        }
    }
}

/// What a record's on-call rules did when they ran again, because it changed.
#[derive(Debug, Default)]
struct RanOnChange {
    did: OnCallRulesDid,
    /// The runs of the policies that page now.
    execution_log_ids: Vec<Uuid>,
    /// How many policies are still to page: their runs could not be written.
    not_started: usize,
}

impl RanOnChange {
    /// Says in the record's feed which rules did something, and that it matches them now because of
    /// `what_changed`, then that their runs started.
    async fn tell(
        &self,
        feed: PagingFeedDeps<'_>,
        kind: TriggeredRecordKind,
        record: (Uuid, Uuid),
        what_changed: &'static str,
    ) {
        let occasion = RuleOccasion::Changed(what_changed);
        tell_rules_of(feed.pool, feed.service, kind, record, occasion, &self.did).await;
        if !self.execution_log_ids.is_empty() {
            tell_runs_created(feed, &self.execution_log_ids).await;
        }
    }

    /// Hands the runs to `run_starter`. An error where a policy has none yet.
    fn start(self, run_starter: &RunStarterRelay) -> Result<(), DomainError> {
        run_starter.start_in_background(self.execution_log_ids);
        match self.not_started {
            0 => Ok(()),
            count => Err(DomainError::ServiceUnavailable(format!(
                "{count} on-call policies of a record that changed could not be started"
            ))),
        }
    }
}

/// Runs `rules`, newest first, on a record that changed and is not resolved. The responder policies
/// of those it matches now page and go on the record, and their observer policies page unless they
/// have. A rule that waits for OneUptime AI pages right away: it responds first to new records only.
/// Whoever calls it keeps to [`one_run_of_rules_at_a_time`].
async fn run_rules_on_change(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    (project_id, record_id): (Uuid, Uuid),
    rules: &[LoadedOnCallRule],
    now: DateTime<Utc>,
) -> Result<RanOnChange, DomainError> {
    let lifecycle =
        read_record_lifecycle_state(pool, project_id, spec.pending_kind, record_id).await?;
    if rules.is_empty() || lifecycle == RecordLifecycleState::Resolved {
        return Ok(RanOnChange::default());
    }
    let Some(snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? else {
        return Ok(RanOnChange::default());
    };

    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
    let dispatcher: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let engine = EscalationEngine::new(
        Arc::clone(&oncall_store),
        dispatcher,
        Arc::new(ManualClock::new(now)),
    );
    let rule_records_by_id: HashMap<Uuid, OnCallRuleRecord> = oncall_store
        .list_on_call_rules(&project_id.to_string(), spec.rule_kind)
        .await?
        .into_iter()
        .filter_map(|rec| Uuid::parse_str(&rec.id).ok().map(|id| (id, rec)))
        .collect();

    let attached_before: HashSet<Uuid> = load_attached_policy_ids(pool, spec, record_id)
        .await?
        .into_iter()
        .collect();
    let mut matched: Vec<&LoadedOnCallRule> = Vec::new();
    let mut new_responder_seen: HashSet<Uuid> = HashSet::new();
    let mut new_responder_ids: Vec<Uuid> = Vec::new();
    let mut observer_seen: HashSet<Uuid> = HashSet::new();
    let mut observer_ids: Vec<Uuid> = Vec::new();
    let mut holds = PolicyHolds::default();

    for rule in rules {
        if rule.policy_ids.is_empty() {
            continue;
        }
        if !rule_matches_record(rule, &snapshot) {
            continue;
        }
        matched.push(rule);
        // Only working-hours holds apply on change: `After OneUptime AI` pages right away.
        let hold = match rule_records_by_id.get(&rule.id) {
            Some(rule_rec) if !rule.is_after_ai() => {
                engine.compute_rule_paging_hold(rule_rec, now).await?
            }
            _ => None,
        };
        holds.add_rule(&rule.policy_ids, hold.as_ref());

        for &pid in &rule.policy_ids {
            if rule.page_as_observers {
                if !attached_before.contains(&pid) && observer_seen.insert(pid) {
                    observer_ids.push(pid);
                }
            } else if !attached_before.contains(&pid) && new_responder_seen.insert(pid) {
                new_responder_ids.push(pid);
            }
        }
    }

    // Responders take precedence over observers, and who was paged about the record before knows
    // about it.
    let already_started = load_already_started_policy_ids(pool, spec, record_id, None).await?;
    observer_ids.retain(|pid| !new_responder_seen.contains(pid) && !already_started.contains(pid));
    if new_responder_ids.is_empty() && observer_ids.is_empty() {
        return Ok(RanOnChange::default());
    }
    let candidates: Vec<Uuid> = new_responder_ids
        .iter()
        .chain(&observer_ids)
        .copied()
        .collect();
    let policy_archived_map = load_policy_archive_flags(pool, project_id, &candidates).await?;
    let already_responder_paged: HashSet<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT "onCallDutyPolicyId"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "{col}" = $1
                 AND COALESCE("isObserverPage", FALSE) = FALSE
                 AND "deletedAt" IS NULL
                 AND "onCallDutyPolicyId" IS NOT NULL"#,
        col = spec.triggered_by_col
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?
    .into_iter()
    .collect();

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

    let mut execution_log_ids = Vec::new();
    let mut not_started: HashSet<Uuid> = HashSet::new();
    let responders = new_responder_ids
        .iter()
        .filter(|pid| !already_responder_paged.contains(*pid))
        .map(|&pid| (pid, false));
    for (pid, is_observer_page) in responders.chain(observer_ids.iter().map(|&pid| (pid, true))) {
        let Some(&is_archived) = policy_archived_map.get(&pid) else {
            continue;
        };
        let hold = holds.of(&pid);
        let scheduled =
            schedule_single_candidate_policy(&ctx, pid, is_observer_page, is_archived, hold);
        match scheduled.await {
            PolicyScheduled::Run { id, .. } => execution_log_ids.push(id),
            PolicyScheduled::NotStarted => {
                not_started.insert(pid);
            }
        }
    }

    // A rule's policy goes on the record once it has its run: whoever runs the rules again finds
    // one without a run missing there, and pages it.
    new_responder_ids.retain(|pid| !not_started.contains(pid));
    observer_ids.retain(|pid| !not_started.contains(pid));
    let attached = attach_rule_responder_policies(pool, spec, record_id, &new_responder_ids).await;
    let page_now: HashSet<Uuid> = attached.iter().chain(&observer_ids).copied().collect();
    Ok(RanOnChange {
        did: OnCallRulesDid {
            // One that matched before did nothing now.
            rule_names: rules_that_did(matched, |policy| page_now.contains(policy)),
            attached_policy_ids: attached,
            observer_policy_ids: observer_ids,
        },
        execution_log_ids,
        not_started: not_started.len(),
    })
}

/// Releases active AI first-responder holds (`status = 'Waiting' AND aiHoldOutcome = 'Holding'`)
/// when an incident or alert's severity or labels change and either:
/// 1. the record now holds the project's highest severity (`AiFirstResponder.onRecordChanged`), or
/// 2. no enabled `"After OneUptime AI"` on-call rule still matches the record for its held
///    policies (`A4-T2-05`).
///
/// Answers the runs released, for the caller to start.
pub async fn release_ai_holds_on_record_change(
    pool: &PgPool,
    feed: Option<PagingFeedDeps<'_>>,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(Vec::new());
    };
    let (ai_kind, sev_table, sev_col, noun) = match kind {
        TriggeredRecordKind::Incident => (
            AiHeldRecordKind::Incident,
            "IncidentSeverity",
            "incidentSeverityId",
            "incident",
        ),
        TriggeredRecordKind::Alert => (
            AiHeldRecordKind::Alert,
            "AlertSeverity",
            "alertSeverityId",
            "alert",
        ),
        _ => return Ok(Vec::new()),
    };

    let held_runs: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "onCallDutyPolicyId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "projectId" = $1
             AND "{col}" = $2
             AND "status" = 'Waiting'
             AND "aiHoldOutcome" = $3
             AND "deletedAt" IS NULL"#,
        col = spec.triggered_by_col
    )))
    .bind(project_id)
    .bind(record_id)
    .bind(AI_HOLD_HOLDING)
    .fetch_all(pool)
    .await
    .map_err(pg_err("release_ai_holds_on_record_change"))?;

    if held_runs.is_empty() {
        return Ok(Vec::new());
    }

    // 1. Check whether the record reached the project's highest severity (lowest `order`).
    let rec_severity: Option<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{sev_col}" FROM "{rec_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        rec_table = spec.record_table
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("release_ai_holds_on_record_change"))?;
    let highest_severity: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{sev_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC
           LIMIT 1"#
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("release_ai_holds_on_record_change"))?;

    let is_highest_severity = matches!(
        (rec_severity.flatten(), highest_severity),
        (Some(cur), Some(top)) if cur == top
    );

    let reason = if is_highest_severity {
        Some(format!(
            "The {noun} now has the project's highest severity."
        ))
    } else if let Some(snapshot) = load_record_snapshot(pool, spec, project_id, record_id).await? {
        // 2. Check whether any enabled `After OneUptime AI` rule still matches this record for
        //    its held policies.
        let loaded_rules = load_enabled_on_call_rules(pool, spec, project_id).await?;
        let mut ai_matching_policies: HashSet<Uuid> = HashSet::new();
        for rule in &loaded_rules {
            if rule.is_after_ai() && rule_matches_record(rule, &snapshot) {
                ai_matching_policies.extend(rule.policy_ids.iter().copied());
            }
        }
        let any_held_still_matches = held_runs
            .iter()
            .any(|(_, pid)| pid.is_some_and(|p| ai_matching_policies.contains(&p)));
        (!any_held_still_matches)
            .then(|| "The on-call rule no longer lets OneUptime AI respond first.".to_string())
    } else {
        None
    };

    let Some(reason) = reason else {
        return Ok(Vec::new());
    };

    let pages = HeldPages::OfRecord(ai_kind, record_id);
    let released = release_ai_holds_now(pool, project_id, pages, &reason, now).await?;
    if let Some(feed_deps) = feed {
        for run_id in &released {
            tell_run(feed_deps, *run_id, RunFeedNews::StartedFromWaiting).await;
        }
    }
    Ok(released)
}
