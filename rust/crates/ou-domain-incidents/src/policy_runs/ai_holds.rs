//! `OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds` (`#14052`, Node's
//! `Common/Server/Services/OnCallDutyPolicyExecutionLogService.ts` +
//! `Common/Server/Utils/AI/AiFirstResponder.ts`).
//!
//! Reviews on-call policy execution logs waiting in an AI first-responder hold
//! (`status = 'Waiting' AND aiHoldOutcome = 'Holding'`):
//! 1. Evaluates the exact 12-rule `review_ai_hold` decision state machine over
//!    the record's `aiInvestigationWaitUntil` / `aiInvestigationDecision`, latest
//!    `Investigation` `AIRun`, `AutoRemediationDecision`, and latest 20
//!    `AutoRemediationSuggestion` rows.
//! 2. On `Keep`: leaves the hold untouched.
//! 3. On `Resolve`: writes an `IncidentStateTimeline` or `AlertStateTimeline`
//!    to the project's resolved state (via `PgService::create`, with
//!    `createdByUserId` unset so `classify_ended_ai_hold` classifies it as
//!    `"Resolved by AI"`), swallowing duplicate-state `BadData` errors.
//! 4. On `HandOff(reason)`: atomically claims each held run for that record
//!    (`Waiting -> Started`, moving `pagingStartsAt = now`, recording
//!    `pagingStartedEarlyReason` and `aiHoldOutcome = 'Handed off'`), refreshes
//!    its live Slack/Teams run message, writes an `IncidentFeed`/`AlertFeed`
//!    entry (remembering pending feed in Valkey on failure), and starts the
//!    policy's first escalation rule via [`EscalationEngine`] (handing back via
//!    [`hand_started_run_to_escalation`] if advancing fails).

use crate::escalation::EscalationEngine;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::policy_runs::in_flight::{
    forget_started_feed, remember_started_feed, StartedFeedKind, StartedFeedPending,
};
use crate::policy_runs::run_message::{refresh_on_call_policy_run_message_now, RunMessageConfig};
use crate::policy_runs::runs::hand_started_run_to_escalation;
use crate::policy_runs::stuck::StuckIn;
use crate::state::{DomainError, ManualClock, NotificationDispatcher, OnCallStore};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Catalog job name (`OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds`).
pub const REVIEW_AI_FIRST_RESPONDER_HOLDS: &str =
    "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds";

/// Exact `OnCallPolicyAiHoldOutcome` string values stored in PostgreSQL.
pub const AI_HOLD_HOLDING: &str = "Holding";
/// Resolved via AI's verified or auto-executed fix (nobody paged).
pub const AI_HOLD_RESOLVED_BY_AI: &str = "Resolved by AI";
/// Record recovered without a person and without an AI fix.
pub const AI_HOLD_RECOVERED_ON_ITS_OWN: &str = "Recovered on its own";
/// Record was acknowledged or resolved by a human user.
pub const AI_HOLD_HANDLED_BY_PERSON: &str = "Handled by a person";
/// AI hold handed off early to on-call responders.
pub const AI_HOLD_HANDED_OFF: &str = "Handed off";
/// AI hold window expired and paging started on schedule.
pub const AI_HOLD_TIME_RAN_OUT: &str = "Hold time ran out";

const HELD_RUNS_READ_LIMIT: i64 = 500;
const AI_HOLD_INVESTIGATION_START_GRACE_MINUTES: i64 = 2;
const AI_HOLD_REMEDIATION_GRACE_MINUTES: i64 = 2;
const MAX_EARLY_REASON_LEN: usize = 500;
const ON_CALL_RUN_EXECUTION_STARTED_MESSAGE: &str = "Execution started...";
const NO_ESCALATION_RULES_MESSAGE: &str = "On-call policy has no escalation rules.";
const AI_RESOLVED_ROOT_CAUSE: &str =
    "Resolved by OneUptime AI: its fix was verified - every affected monitor is operational again - so nobody was paged.";

/// Record kind supported by AI first-responder holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiHeldRecordKind {
    /// An Incident record.
    Incident,
    /// An Alert record.
    Alert,
}

impl AiHeldRecordKind {
    /// Lowercase noun used in user-facing hand-off reasons (`"incident"` / `"alert"`).
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    const fn as_pending_kind(self) -> PendingRecordKind {
        match self {
            Self::Incident => PendingRecordKind::Incident,
            Self::Alert => PendingRecordKind::Alert,
        }
    }
}

/// Snapshot of one `AutoRemediationSuggestion` row for pure decision evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSuggestionSnapshot {
    /// `AutoRemediationSuggestion.status` (`Planning`, `Suggested`, `Approved`, `AutoExecuted`, ...).
    pub status: String,
    /// `AutoRemediationSuggestion.executionMode` (`Suggest`, `FullAuto`).
    pub execution_mode: String,
    /// `AutoRemediationSuggestion.verificationStatus` (`Pending`, `Verified`, `Failed`, `Skipped`).
    pub verification_status: Option<String>,
}

/// Input snapshot read from PostgreSQL for evaluating a held record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiHoldRecordState {
    /// Record's `createdAt` timestamp.
    pub record_created_at: Option<DateTime<Utc>>,
    /// `aiInvestigationDecision->>'title'` if present and non-empty.
    pub investigation_not_started_title: Option<String>,
    /// `aiInvestigationWaitUntil` if an AI rule delays investigation.
    pub investigation_wait_until: Option<DateTime<Utc>>,
    /// Latest `Investigation` `AIRun.status`.
    pub investigation_status: Option<String>,
    /// Latest `Investigation` `AIRun.completedAt` (falling back to `updatedAt`).
    pub investigation_settled_at: Option<DateTime<Utc>>,
    /// `true` if `AutoRemediationDecision.stage == 'Evaluated'`.
    pub is_remediation_evaluated: bool,
    /// Latest 20 `AutoRemediationSuggestion` rows for the record.
    pub suggestions: Vec<AiSuggestionSnapshot>,
}

/// Pure decision produced by [`review_ai_hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiHoldDecision {
    /// Keep holding on-call paging while AI works (or during grace period).
    Keep,
    /// AI's fix was verified; resolve the record without paging anyone.
    Resolve,
    /// Hand off immediately to on-call responders with an explanatory reason.
    HandOff(String),
}

fn is_fix_in_flight(s: &AiSuggestionSnapshot) -> bool {
    s.execution_mode == "FullAuto"
        && (s.status == "Planning"
            || (s.status == "AutoExecuted"
                && matches!(s.verification_status.as_deref(), None | Some("Pending"))))
}

fn is_waiting_for_approval(s: &AiSuggestionSnapshot) -> bool {
    s.status == "Suggested" || (s.status == "Planning" && s.execution_mode != "FullAuto")
}

/// Pure 12-rule AI first-responder hold decision state machine matching Node's
/// `AiFirstResponder.reviewAiHold` in exact precedence order.
pub fn review_ai_hold(
    kind: AiHeldRecordKind,
    state: &AiHoldRecordState,
    now: DateTime<Utc>,
) -> AiHoldDecision {
    let noun = kind.noun();

    // Rule 1: AI rule wait active.
    if let Some(wait_until) = state.investigation_wait_until {
        if wait_until > now {
            let remaining_ms = (wait_until - now).num_milliseconds();
            let wait_minutes = ((remaining_ms + 59_999) / 60_000).max(1);
            let unit = if wait_minutes == 1 {
                "minute"
            } else {
                "minutes"
            };
            return AiHoldDecision::HandOff(format!(
                "An AI rule waits {wait_minutes} {unit} before OneUptime AI investigates."
            ));
        }
    }

    // Rule 2: No Investigation AIRun exists yet.
    let Some(ref inv_status) = state.investigation_status else {
        if let Some(raw_title) = state.investigation_not_started_title.as_deref() {
            let why = raw_title.trim().trim_end_matches('.').trim();
            if !why.is_empty() {
                return AiHoldDecision::HandOff(format!(
                    "OneUptime AI could not investigate this {noun}: {why}."
                ));
            }
        }
        let within_grace = state.record_created_at.is_some_and(|created| {
            now - created < Duration::minutes(AI_HOLD_INVESTIGATION_START_GRACE_MINUTES)
        });
        if !within_grace {
            return AiHoldDecision::HandOff(format!(
                "OneUptime AI could not investigate this {noun}."
            ));
        }
        return AiHoldDecision::Keep;
    };

    // Rule 3: Investigation in progress.
    if inv_status == "Queued" || inv_status == "Running" {
        return AiHoldDecision::Keep;
    }

    // Rule 4: Investigation waiting for human approval.
    if inv_status == "WaitingForApproval" {
        return AiHoldDecision::HandOff(
            "OneUptime AI's fix needs a person to approve it.".to_string(),
        );
    }

    // Rule 5: Any suggestion verified -> Resolve!
    if state
        .suggestions
        .iter()
        .any(|s| s.verification_status.as_deref() == Some("Verified"))
    {
        return AiHoldDecision::Resolve;
    }

    // Rule 6: Any FullAuto fix still in flight (even if an earlier attempt failed).
    if state.suggestions.iter().any(is_fix_in_flight) {
        return AiHoldDecision::Keep;
    }

    // Rule 7: Any suggestion failed verification.
    if state
        .suggestions
        .iter()
        .any(|s| s.verification_status.as_deref() == Some("Failed"))
    {
        return AiHoldDecision::HandOff(
            "OneUptime AI's fix did not bring the monitors back.".to_string(),
        );
    }

    // Rule 8: Any suggestion skipped verification.
    if state
        .suggestions
        .iter()
        .any(|s| s.verification_status.as_deref() == Some("Skipped"))
    {
        return AiHoldDecision::HandOff(
            "OneUptime AI has no monitor to check its fix against.".to_string(),
        );
    }

    // Rule 9: Any suggestion waiting for human approval.
    if state.suggestions.iter().any(is_waiting_for_approval) {
        return AiHoldDecision::HandOff(
            "OneUptime AI's fix needs a person to approve it.".to_string(),
        );
    }

    // Rule 10: Remediation engine not yet evaluated (within 2-minute grace after investigation ends).
    if !state.is_remediation_evaluated {
        let within_grace = state.investigation_settled_at.is_none_or(|settled| {
            now - settled < Duration::minutes(AI_HOLD_REMEDIATION_GRACE_MINUTES)
        });
        if within_grace {
            return AiHoldDecision::Keep;
        }
    }

    // Rule 11: Investigation failed / cancelled / stale.
    if inv_status == "Error" || inv_status == "Cancelled" || inv_status == "Stale" {
        return AiHoldDecision::HandOff(format!(
            "OneUptime AI could not investigate this {noun}: its investigation did not finish."
        ));
    }

    // Rule 12: Fallback — investigation finished & remediation evaluated with no runnable fix.
    AiHoldDecision::HandOff("OneUptime AI found no fix it may run on its own.".to_string())
}

/// Classifies why a waiting AI-held run ended without paging (`classifyEndedHold`),
/// distinguishing `"Handled by a person"`, `"Resolved by AI"`, and `"Recovered on its own"`.
pub(crate) async fn classify_ended_ai_hold(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> &'static str {
    let (timeline_table, fk_col, sugg_col) = match kind {
        PendingRecordKind::Incident => ("IncidentStateTimeline", "incidentId", Some("incidentId")),
        PendingRecordKind::Alert => ("AlertStateTimeline", "alertId", Some("alertId")),
        PendingRecordKind::IncidentEpisode => {
            ("IncidentEpisodeStateTimeline", "incidentEpisodeId", None)
        }
        PendingRecordKind::AlertEpisode => ("AlertEpisodeStateTimeline", "alertEpisodeId", None),
    };

    let timeline_sql = format!(
        r#"SELECT "createdByUserId"
           FROM "{timeline_table}"
           WHERE "projectId" = $1
             AND "{fk_col}" = $2
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" DESC, "createdAt" DESC
           LIMIT 1"#
    );
    let latest_actor: Option<Option<Uuid>> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(timeline_sql.as_str()))
            .bind(project_id)
            .bind(record_id)
            .fetch_optional(pool)
            .await
            .ok();
    if matches!(latest_actor, Some(Some(_))) {
        return AI_HOLD_HANDLED_BY_PERSON;
    }

    if let Some(col) = sugg_col {
        let sugg_sql = format!(
            r#"SELECT "status", "executionMode", "verificationStatus"
               FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1
                 AND "{col}" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 20"#
        );
        if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sugg_sql.as_str()))
            .bind(project_id)
            .bind(record_id)
            .fetch_all(pool)
            .await
        {
            for row in rows {
                let status: String = row.try_get("status").unwrap_or_default();
                let mode: String = row.try_get("executionMode").unwrap_or_default();
                let ver: Option<String> = row.try_get("verificationStatus").ok().flatten();
                let is_verified = ver.as_deref() == Some("Verified");
                let is_auto_executed_ok = mode == "FullAuto"
                    && status == "AutoExecuted"
                    && !matches!(ver.as_deref(), Some("Failed") | Some("Skipped"));
                if is_verified || is_auto_executed_ok {
                    return AI_HOLD_RESOLVED_BY_AI;
                }
            }
        }
    }

    AI_HOLD_RECOVERED_ON_ITS_OWN
}

/// Dependencies for [`review_ai_first_responder_holds`].
#[derive(Clone)]
pub struct ReviewAiHoldsDeps<'a> {
    /// Primary PostgreSQL pool.
    pub pool: &'a PgPool,
    /// `PgService` used to create `IncidentStateTimeline` / `AlertStateTimeline` through hooks.
    pub service: &'a PgService,
    /// Cache backend for Valkey `OnCallRunStartedFeedPending`.
    pub cache: &'a dyn CacheBackend,
    /// On-call store for advancing escalation rules on hand-off.
    pub oncall_store: Arc<dyn OnCallStore>,
    /// Notification dispatcher for person paging on hand-off.
    pub dispatcher: Arc<dyn NotificationDispatcher>,
    /// Configuration for refreshing Slack/Teams live policy run messages.
    pub run_message_config: &'a RunMessageConfig,
}

impl std::fmt::Debug for ReviewAiHoldsDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewAiHoldsDeps")
            .field("run_message_config", self.run_message_config)
            .finish_non_exhaustive()
    }
}

/// Outcome summary of one `ReviewAiFirstResponderHolds` tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AiHoldsReviewReport {
    /// Unique held records reviewed.
    pub reviewed: u64,
    /// Records kept in hold (or skipped because already handled).
    pub kept: u64,
    /// Records resolved directly because AI's fix was verified.
    pub resolved: u64,
    /// Policy execution logs handed off early to on-call responders.
    pub handed_off: u64,
    /// Records/runs skipped due to concurrent claims or missing metadata.
    pub skipped: u64,
    /// Per-record failures logged without aborting the tick.
    pub failed: u64,
}

impl AiHoldsReviewReport {
    /// Number of actionable outcomes (resolved + handed off).
    pub fn acted(&self) -> u64 {
        self.resolved + self.handed_off
    }
}

/// Executes one tick of `OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds`.
pub async fn review_ai_first_responder_holds(
    deps: ReviewAiHoldsDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<AiHoldsReviewReport, DomainError> {
    let mut report = AiHoldsReviewReport::default();
    if has_passed() {
        return Ok(report);
    }

    let rows = sqlx::query(
        r#"SELECT "projectId", "triggeredByIncidentId", "triggeredByAlertId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Waiting'
             AND "aiHoldOutcome" = $1
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(AI_HOLD_HOLDING)
    .bind(HELD_RUNS_READ_LIMIT)
    .fetch_all(deps.pool)
    .await
    .map_err(pg_failed)?;

    let mut seen: HashSet<(AiHeldRecordKind, Uuid)> = HashSet::new();
    let mut records: Vec<(Uuid, AiHeldRecordKind, Uuid)> = Vec::new();
    for row in rows {
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let inc_id: Option<Uuid> = row.try_get("triggeredByIncidentId").ok().flatten();
        let alert_id: Option<Uuid> = row.try_get("triggeredByAlertId").ok().flatten();
        let target = if let Some(id) = inc_id {
            Some((AiHeldRecordKind::Incident, id))
        } else {
            alert_id.map(|id| (AiHeldRecordKind::Alert, id))
        };
        if let Some((kind, record_id)) = target {
            if seen.insert((kind, record_id)) {
                records.push((project_id, kind, record_id));
            }
        }
    }

    for (project_id, kind, record_id) in records {
        if has_passed() {
            break;
        }
        report.reviewed += 1;

        match review_single_record(&deps, project_id, kind, record_id, now).await {
            Ok(SingleRecordOutcome::Kept) => report.kept += 1,
            Ok(SingleRecordOutcome::Resolved) => report.resolved += 1,
            Ok(SingleRecordOutcome::HandedOff(n)) => report.handed_off += n,
            Ok(SingleRecordOutcome::Skipped) => report.skipped += 1,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    record_kind = kind.noun(),
                    record_id = %record_id,
                    error = %err,
                    "ReviewAiFirstResponderHolds failed for record"
                );
                report.failed += 1;
            }
        }
    }

    Ok(report)
}

enum SingleRecordOutcome {
    Kept,
    Resolved,
    HandedOff(u64),
    Skipped,
}

async fn review_single_record(
    deps: &ReviewAiHoldsDeps<'_>,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SingleRecordOutcome, DomainError> {
    // Skip already handled records; ExecutePendingExecutions ends their Waiting runs
    // and assigns classify_ended_ai_hold so nothing gets paged after a person took it.
    let lifecycle =
        read_record_lifecycle_state(deps.pool, project_id, kind.as_pending_kind(), record_id)
            .await?;
    if matches!(
        lifecycle,
        RecordLifecycleState::Deleted
            | RecordLifecycleState::Resolved
            | RecordLifecycleState::Acknowledged
    ) {
        return Ok(SingleRecordOutcome::Kept);
    }

    let state = read_ai_hold_record_state(deps.pool, project_id, kind, record_id).await?;
    match review_ai_hold(kind, &state, now) {
        AiHoldDecision::Keep => Ok(SingleRecordOutcome::Kept),
        AiHoldDecision::Resolve => {
            resolve_record_by_ai(deps, project_id, kind, record_id, now).await?;
            Ok(SingleRecordOutcome::Resolved)
        }
        AiHoldDecision::HandOff(reason) => {
            let count =
                hand_off_record_runs(deps, project_id, kind, record_id, &reason, now).await?;
            if count == 0 {
                Ok(SingleRecordOutcome::Skipped)
            } else {
                Ok(SingleRecordOutcome::HandedOff(count))
            }
        }
    }
}

async fn read_ai_hold_record_state(
    pool: &PgPool,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
) -> Result<AiHoldRecordState, DomainError> {
    let (record_table, ai_run_fk, rem_fk) = match kind {
        AiHeldRecordKind::Incident => ("Incident", "triggeredByIncidentId", "incidentId"),
        AiHeldRecordKind::Alert => ("Alert", "triggeredByAlertId", "alertId"),
    };

    let record_sql = format!(
        r#"SELECT "createdAt",
                  "aiInvestigationDecision"->>'title' AS decision_title,
                  "aiInvestigationWaitUntil"
           FROM "{record_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let rec_row = sqlx::query(sqlx::AssertSqlSafe(record_sql.as_str()))
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(pg_failed)?;

    let (record_created_at, investigation_not_started_title, investigation_wait_until) =
        match rec_row {
            Some(row) => (
                row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten(),
                row.try_get::<Option<String>, _>("decision_title")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                row.try_get::<Option<DateTime<Utc>>, _>("aiInvestigationWaitUntil")
                    .ok()
                    .flatten(),
            ),
            None => (None, None, None),
        };

    let run_sql = format!(
        r#"SELECT "status", "completedAt", "updatedAt"
           FROM "AIRun"
           WHERE "deletedAt" IS NULL
             AND "projectId" = $1
             AND "runType" = 'Investigation'
             AND "{ai_run_fk}" = $2
           ORDER BY "createdAt" DESC
           LIMIT 1"#
    );
    let run_row = sqlx::query(sqlx::AssertSqlSafe(run_sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(pg_failed)?;
    let (investigation_status, investigation_settled_at) = match run_row {
        Some(row) => {
            let status: Option<String> = row.try_get("status").ok().flatten();
            let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();
            let updated_at: Option<DateTime<Utc>> = row.try_get("updatedAt").ok().flatten();
            (status, completed_at.or(updated_at))
        }
        None => (None, None),
    };

    let dec_sql = format!(
        r#"SELECT EXISTS(
               SELECT 1
               FROM "AutoRemediationDecision"
               WHERE "deletedAt" IS NULL
                 AND "projectId" = $1
                 AND "{rem_fk}" = $2
                 AND "stage" = 'Evaluated'
           )"#
    );
    let is_remediation_evaluated: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(dec_sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .fetch_one(pool)
        .await
        .map_err(pg_failed)?;

    let sugg_sql = format!(
        r#"SELECT "status", "executionMode", "verificationStatus"
           FROM "AutoRemediationSuggestion"
           WHERE "deletedAt" IS NULL
             AND "projectId" = $1
             AND "{rem_fk}" = $2
           ORDER BY "createdAt" DESC
           LIMIT 20"#
    );
    let sugg_rows = sqlx::query(sqlx::AssertSqlSafe(sugg_sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_failed)?;

    let mut suggestions = Vec::with_capacity(sugg_rows.len());
    for row in sugg_rows {
        suggestions.push(AiSuggestionSnapshot {
            status: row.try_get::<String, _>("status").unwrap_or_default(),
            execution_mode: row
                .try_get::<String, _>("executionMode")
                .unwrap_or_default(),
            verification_status: row.try_get("verificationStatus").ok().flatten(),
        });
    }

    Ok(AiHoldRecordState {
        record_created_at,
        investigation_not_started_title,
        investigation_wait_until,
        investigation_status,
        investigation_settled_at,
        is_remediation_evaluated,
        suggestions,
    })
}

async fn resolve_record_by_ai(
    deps: &ReviewAiHoldsDeps<'_>,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let (state_table, timeline_table, record_fk, state_fk) = match kind {
        AiHeldRecordKind::Incident => (
            "IncidentState",
            "IncidentStateTimeline",
            "incidentId",
            "incidentStateId",
        ),
        AiHeldRecordKind::Alert => (
            "AlertState",
            "AlertStateTimeline",
            "alertId",
            "alertStateId",
        ),
    };

    let state_sql = format!(
        r#"SELECT "_id"
           FROM "{state_table}"
           WHERE "projectId" = $1
             AND "isResolvedState" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#
    );
    let resolved_state_id: Option<Uuid> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(state_sql.as_str()))
            .bind(project_id)
            .fetch_optional(deps.pool)
            .await
            .map_err(pg_failed)?;

    let Some(state_id) = resolved_state_id else {
        tracing::warn!(
            project_id = %project_id,
            record_kind = kind.noun(),
            "No resolved state configured for project; skipping AI auto-resolve"
        );
        return Ok(());
    };

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert(record_fk.to_string(), json!(record_id.to_string()));
    data.insert(state_fk.to_string(), json!(state_id.to_string()));
    data.insert("startsAt".to_string(), json!(now.to_rfc3339()));
    data.insert("rootCause".to_string(), json!(AI_RESOLVED_ROOT_CAUSE));
    // Intentionally leave createdByUserId unset (NULL) so classify_ended_ai_hold
    // identifies this as "Resolved by AI" rather than "Handled by a person".

    let table_desc = ou_workers::executors::support::table(timeline_table)
        .map_err(DomainError::ServiceUnavailable)?;

    match deps
        .service
        .create(table_desc, data, &InteractionProps::root(), Vec::new())
        .await
    {
        Ok(_) => {
            // Also ensure parent record's current state column reflects the resolved state
            // if TimelineHooks are not attached on this PgService (e.g. direct unit tests).
            let (parent_table, current_col) = match kind {
                AiHeldRecordKind::Incident => ("Incident", "currentIncidentStateId"),
                AiHeldRecordKind::Alert => ("Alert", "currentAlertStateId"),
            };
            let upd = format!(
                r#"UPDATE "{parent_table}"
                   SET "{current_col}" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL AND "{current_col}" IS DISTINCT FROM $2"#
            );
            if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(upd.as_str()))
                .bind(record_id)
                .bind(state_id)
                .execute(deps.pool)
                .await
            {
                tracing::error!(
                    table = parent_table,
                    record_id = %record_id,
                    error = %err,
                    "Failed syncing parent current state after AI hold transition"
                );
            }
            Ok(())
        }
        Err(DbError::BadData(msg))
            if msg == "Incident state cannot be same as previous state."
                || msg == "Alert state cannot be same as previous state." =>
        {
            Ok(())
        }
        Err(err) => Err(DomainError::ServiceUnavailable(err.to_string())),
    }
}

async fn hand_off_record_runs(
    deps: &ReviewAiHoldsDeps<'_>,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, DomainError> {
    let fk_col = match kind {
        AiHeldRecordKind::Incident => "triggeredByIncidentId",
        AiHeldRecordKind::Alert => "triggeredByAlertId",
    };
    let select_sql = format!(
        r#"SELECT e."_id", e."onCallDutyPolicyId", e."pagingStartsAt",
                  COALESCE(e."isObserverPage", FALSE) AS is_observer,
                  p."name" AS policy_name
           FROM "OnCallDutyPolicyExecutionLog" e
           LEFT JOIN "OnCallDutyPolicy" p
             ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE e."deletedAt" IS NULL
             AND e."projectId" = $1
             AND e."{fk_col}" = $2
             AND e."status" = 'Waiting'
             AND e."aiHoldOutcome" = $3
           ORDER BY e."_id" ASC
           LIMIT $4"#
    );
    let runs = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .bind(AI_HOLD_HOLDING)
        .bind(HELD_RUNS_READ_LIMIT)
        .fetch_all(deps.pool)
        .await
        .map_err(pg_failed)?;

    let clipped_reason: String = reason.chars().take(MAX_EARLY_REASON_LEN).collect();
    let mut handed = 0u64;

    for row in runs {
        let run_id: Uuid = row.try_get("_id").map_err(pg_failed)?;
        let policy_id: Option<Uuid> = row.try_get("onCallDutyPolicyId").ok().flatten();
        let original_paging_starts_at: Option<DateTime<Utc>> =
            row.try_get("pagingStartsAt").ok().flatten();
        let is_observer: bool = row.try_get("is_observer").unwrap_or(false);
        let policy_name: Option<String> = row.try_get("policy_name").ok().flatten();

        // Step 1: Atomic CAS claim Waiting -> Started.
        let claimed = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Started',
                   "statusMessage" = $2,
                   "pagingStartsAt" = $3,
                   "pagingStartedEarlyReason" = $4,
                   "aiHoldOutcome" = $5,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "status" = 'Waiting'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(ON_CALL_RUN_EXECUTION_STARTED_MESSAGE)
        .bind(now)
        .bind(&clipped_reason)
        .bind(AI_HOLD_HANDED_OFF)
        .execute(deps.pool)
        .await
        .map_err(pg_failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        handed += 1;

        let run_id_str = run_id.to_string();

        // Step 2: Refresh live Slack/Teams workspace message.
        let _ = refresh_on_call_policy_run_message_now(deps.pool, run_id, deps.run_message_config)
            .await;

        // Step 3: Write record feed entry (best effort; remember pending in Valkey on error).
        write_handoff_feed(
            deps,
            project_id,
            kind,
            record_id,
            &run_id_str,
            policy_name.as_deref(),
            is_observer,
            &clipped_reason,
            now,
        )
        .await;

        // Step 4: Start first escalation rule (or fail cleanly if policy has none).
        let Some(pid) = policy_id else {
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Error',
                       "statusMessage" = $2,
                       "version" = "version" + 1,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $1 AND "status" = 'Started' AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(NO_ESCALATION_RULES_MESSAGE)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    run_id = %run_id,
                    error = %err,
                    "Failed marking missing-policy execution log as Error"
                );
            }
            continue;
        };

        let has_rule: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "OnCallDutyPolicyEscalationRule"
                   WHERE "onCallDutyPolicyId" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .fetch_one(deps.pool)
        .await
        .unwrap_or(false);

        if !has_rule {
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Error',
                       "statusMessage" = $2,
                       "version" = "version" + 1,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $1 AND "status" = 'Started' AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(NO_ESCALATION_RULES_MESSAGE)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    run_id = %run_id,
                    error = %err,
                    "Failed marking no-escalation-rule execution log as Error"
                );
            }
            let _ =
                refresh_on_call_policy_run_message_now(deps.pool, run_id, deps.run_message_config)
                    .await;
            continue;
        }

        // Advance first rule via EscalationEngine (promote Started -> Executing first so
        // EscalationEngine::advance_execution claims and executes rule #1 cleanly).
        let promoted = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Executing',
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1 AND "status" = 'Started' AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .execute(deps.pool)
        .await;

        let due_at = original_paging_starts_at.map_or(now, |orig| orig.min(now));
        match promoted {
            Ok(res) if res.rows_affected() > 0 => {
                let engine = EscalationEngine::new(
                    Arc::clone(&deps.oncall_store),
                    Arc::clone(&deps.dispatcher),
                    Arc::new(ManualClock::new(now)),
                );
                if let Err(err) = engine.advance_execution(&run_id_str, None, true).await {
                    tracing::error!(
                        run_id = %run_id,
                        error = %err,
                        "Hand-off escalation advance failed; handing back for ExecutePendingExecutions retry"
                    );
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "OnCallDutyPolicyExecutionLog"
                           SET "lastEscalationRuleExecutedAt" = COALESCE("lastEscalationRuleExecutedAt", $2),
                               "executeNextEscalationRuleInMinutes" = COALESCE("executeNextEscalationRuleInMinutes", 0),
                               "updatedAt" = CURRENT_TIMESTAMP
                           WHERE "_id" = $1 AND "status" = 'Executing' AND "deletedAt" IS NULL"#,
                    )
                    .bind(run_id)
                    .bind(due_at)
                    .execute(deps.pool)
                    .await
                    {
                        tracing::error!(
                            run_id = %run_id,
                            error = %err,
                            "Failed scheduling hand-off retry on OnCallDutyPolicyExecutionLog"
                        );
                    }
                }
            }
            _ => {
                let _ = hand_started_run_to_escalation(deps.pool, run_id, due_at, StuckIn::Started)
                    .await;
            }
        }

        let _ = refresh_on_call_policy_run_message_now(deps.pool, run_id, deps.run_message_config)
            .await;
    }

    Ok(handed)
}

#[allow(clippy::too_many_arguments)]
async fn write_handoff_feed(
    deps: &ReviewAiHoldsDeps<'_>,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
    run_id_str: &str,
    policy_name: Option<&str>,
    is_observer: bool,
    reason: &str,
    now: DateTime<Utc>,
) {
    let policy_label = policy_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("On-Call Policy");
    let observer_part = if is_observer { " as observers" } else { "" };
    let clean_reason = reason.trim();
    let punctuated = if clean_reason.ends_with('.')
        || clean_reason.ends_with('!')
        || clean_reason.ends_with('?')
    {
        clean_reason.to_string()
    } else {
        format!("{clean_reason}.")
    };
    let markdown = format!(
        "On-call policy **{policy_label}** started paging{observer_part} early. {punctuated}"
    );

    let (table, fk_col, event_col) = match kind {
        AiHeldRecordKind::Incident => ("IncidentFeed", "incidentId", "incidentFeedEventType"),
        AiHeldRecordKind::Alert => ("AlertFeed", "alertId", "alertFeedEventType"),
    };
    let sql = format!(
        r#"INSERT INTO "{table}"
           ("_id", "createdAt", "updatedAt", "version", "projectId", "{fk_col}",
            "{event_col}", "feedInfoInMarkdown", "displayColor", "postedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, 'OnCallPolicy', $4, '#6b7280', $5)"#
    );

    match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(record_id)
        .bind(&markdown)
        .bind(now)
        .execute(deps.pool)
        .await
    {
        Ok(_) => {
            forget_started_feed(deps.cache, run_id_str).await;
        }
        Err(err) => {
            tracing::warn!(
                run_id = run_id_str,
                error = %err,
                "Could not write AI hold hand-off feed entry; remembering in cache for retry"
            );
            remember_started_feed(
                deps.cache,
                run_id_str,
                &StartedFeedPending {
                    kind: StartedFeedKind::Started,
                    failed_tries: 1,
                    since: Some(now),
                    started_early_reason: Some(reason.to_string()),
                },
            )
            .await;
        }
    }
}

fn pg_failed(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "review_ai_first_responder_holds: database error");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}

/// Releases any active AI first-responder holds (`status = 'Waiting' AND aiHoldOutcome = 'Holding'`)
/// on `record_id` immediately so responders are paged right away (called by "Page now" flows,
/// `#14416` Finding 3). Returns the number of held runs released.
pub async fn release_ai_holds_now(
    pool: &PgPool,
    project_id: Uuid,
    kind: AiHeldRecordKind,
    record_id: Uuid,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, DomainError> {
    let record_col = match kind {
        AiHeldRecordKind::Incident => "triggeredByIncidentId",
        AiHeldRecordKind::Alert => "triggeredByAlertId",
    };
    let clipped: String = reason.chars().take(MAX_EARLY_REASON_LEN).collect();
    let res = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Scheduled',
               "pagingStartsAt" = $3,
               "aiHoldOutcome" = $4,
               "pagingStartedEarlyReason" = $5,
               "statusMessage" = 'Paged now by responder; releasing AI first-responder hold.',
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND "{record_col}" = $2
             AND "status" = 'Waiting'
             AND "aiHoldOutcome" = $6
             AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(record_id)
    .bind(now)
    .bind(AI_HOLD_HANDED_OFF)
    .bind(&clipped)
    .bind(AI_HOLD_HOLDING)
    .execute(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "release_ai_holds_now database error");
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    Ok(res.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::PgOnCallStore;
    use crate::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
    use crate::state::RecordingNotificationDispatcher;
    use chrono::TimeZone;

    fn ts(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, min, sec)
            .single()
            .unwrap_or_else(Utc::now)
    }

    #[test]
    fn review_ai_hold_evaluates_all_12_precedence_rules() {
        let now = ts(2026, 6, 15, 12, 10, 0);

        // Rule 1: AI rule wait active
        let state = AiHoldRecordState {
            investigation_wait_until: Some(now + Duration::seconds(90)),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff(
                "An AI rule waits 2 minutes before OneUptime AI investigates.".to_string()
            )
        );

        // Rule 2a: No AIRun, explicit decision title
        let state = AiHoldRecordState {
            record_created_at: Some(now - Duration::seconds(10)),
            investigation_not_started_title: Some("Daily limit reached.".to_string()),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Alert, &state, now),
            AiHoldDecision::HandOff(
                "OneUptime AI could not investigate this alert: Daily limit reached.".to_string()
            )
        );

        // Rule 2b: No AIRun, within 2m grace -> Keep
        let state = AiHoldRecordState {
            record_created_at: Some(now - Duration::seconds(60)),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::Keep
        );

        // Rule 2c: No AIRun, >= 2m old -> HandOff
        let state = AiHoldRecordState {
            record_created_at: Some(now - Duration::minutes(3)),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff(
                "OneUptime AI could not investigate this incident.".to_string()
            )
        );

        // Rule 3: Queued / Running -> Keep
        let state = AiHoldRecordState {
            investigation_status: Some("Running".to_string()),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::Keep
        );

        // Rule 4: WaitingForApproval -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("WaitingForApproval".to_string()),
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff("OneUptime AI's fix needs a person to approve it.".to_string())
        );

        // Rule 5: Verified suggestion -> Resolve
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            suggestions: vec![AiSuggestionSnapshot {
                status: "AutoExecuted".to_string(),
                execution_mode: "FullAuto".to_string(),
                verification_status: Some("Verified".to_string()),
            }],
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::Resolve
        );

        // Rule 6: FullAuto in flight beats an earlier failed attempt -> Keep
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            suggestions: vec![
                AiSuggestionSnapshot {
                    status: "AutoExecuted".to_string(),
                    execution_mode: "FullAuto".to_string(),
                    verification_status: Some("Failed".to_string()),
                },
                AiSuggestionSnapshot {
                    status: "AutoExecuted".to_string(),
                    execution_mode: "FullAuto".to_string(),
                    verification_status: Some("Pending".to_string()),
                },
            ],
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::Keep
        );

        // Rule 7: Failed verification -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            suggestions: vec![AiSuggestionSnapshot {
                status: "AutoExecuted".to_string(),
                execution_mode: "FullAuto".to_string(),
                verification_status: Some("Failed".to_string()),
            }],
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff(
                "OneUptime AI's fix did not bring the monitors back.".to_string()
            )
        );

        // Rule 8: Skipped verification -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            suggestions: vec![AiSuggestionSnapshot {
                status: "AutoExecuted".to_string(),
                execution_mode: "FullAuto".to_string(),
                verification_status: Some("Skipped".to_string()),
            }],
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff(
                "OneUptime AI has no monitor to check its fix against.".to_string()
            )
        );

        // Rule 9: Waiting for approval suggestion -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            suggestions: vec![AiSuggestionSnapshot {
                status: "Suggested".to_string(),
                execution_mode: "Suggest".to_string(),
                verification_status: None,
            }],
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff("OneUptime AI's fix needs a person to approve it.".to_string())
        );

        // Rule 10: Remediation not yet evaluated within 2m grace -> Keep
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            investigation_settled_at: Some(now - Duration::seconds(45)),
            is_remediation_evaluated: false,
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::Keep
        );

        // Rule 11: Investigation Error/Cancelled/Stale after remediation evaluated -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("Stale".to_string()),
            investigation_settled_at: Some(now - Duration::minutes(5)),
            is_remediation_evaluated: true,
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Alert, &state, now),
            AiHoldDecision::HandOff(
                "OneUptime AI could not investigate this alert: its investigation did not finish."
                    .to_string()
            )
        );

        // Rule 12: Completed + evaluated + no runnable fix -> HandOff
        let state = AiHoldRecordState {
            investigation_status: Some("Completed".to_string()),
            investigation_settled_at: Some(now - Duration::minutes(5)),
            is_remediation_evaluated: true,
            ..AiHoldRecordState::default()
        };
        assert_eq!(
            review_ai_hold(AiHeldRecordKind::Incident, &state, now),
            AiHoldDecision::HandOff("OneUptime AI found no fix it may run on its own.".to_string())
        );
    }

    #[tokio::test]
    async fn live_pg_review_ai_holds_resolves_hands_off_and_updates_outcomes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let pg_service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let cache = ou_cache::LocalCacheBackend::new(128);
        let oncall_store: Arc<dyn OnCallStore> =
            Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
        let dispatcher: Arc<dyn NotificationDispatcher> =
            Arc::new(RecordingNotificationDispatcher::default());
        let run_message_config = RunMessageConfig::default();

        // Seed Project, IncidentStates, Severity, User, Policy + Rule
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'AI Hold Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ai-hold-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, 'oncall@aihold.test', 'Oncall', $2)"#,
        )
        .bind(user_id)
        .bind(format!("oncall-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        let st_created = Uuid::new_v4();
        let st_resolved = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "isResolvedState", "order")
               VALUES ($1, 1, $3, 'Created', 'created', '#ff0000', TRUE, FALSE, 1),
                      ($2, 1, $3, 'Resolved', 'resolved', '#00ff00', FALSE, TRUE, 3)"#,
        )
        .bind(st_created)
        .bind(st_resolved)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let sev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
               ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
        )
        .bind(sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let policy_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Primary On-Call', $3)"#,
        )
        .bind(policy_id)
        .bind(project_id)
        .bind(format!("pol-{}", policy_id.simple()))
        .execute(&pool)
        .await?;

        let rule_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ($1, 1, $2, $3, 'Level 1', 1, 15)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .bind(policy_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(rule_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        // Case A: Verified AI fix -> Resolve + ExecutePending marks "Resolved by AI"
        let inc_verified = Uuid::new_v4();
        let run_verified = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, 'Cache OOM', $3, $4, $5)"#,
        )
        .bind(inc_verified)
        .bind(project_id)
        .bind(format!("inc-v-{}", inc_verified.simple()))
        .bind(st_created)
        .bind(sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId", "completedAt")
               VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_verified)
        .bind(now - Duration::minutes(3))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion"
               ("_id", "version", "projectId", "incidentId", "suggestionType", "autoResolveOnRecovery",
                "status", "executionMode", "verificationStatus")
               VALUES ($1, 1, $2, $3, 'Runbook', TRUE, 'AutoExecuted', 'FullAuto', 'Verified')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_verified)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                "status", "statusMessage", "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome")
               VALUES ($1, 1, $2, $3, $4, 'Waiting', 'Held for AI', 'Incident Created', $5, 'Holding')"#,
        )
        .bind(run_verified)
        .bind(project_id)
        .bind(policy_id)
        .bind(inc_verified)
        .bind(now + Duration::minutes(10))
        .execute(&pool)
        .await?;

        // Case B: Failed verification -> HandOff early, writes IncidentFeed + "Handed off"
        let inc_failed = Uuid::new_v4();
        let run_failed = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, 'DB Failover', $3, $4, $5)"#,
        )
        .bind(inc_failed)
        .bind(project_id)
        .bind(format!("inc-f-{}", inc_failed.simple()))
        .bind(st_created)
        .bind(sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId", "completedAt")
               VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_failed)
        .bind(now - Duration::minutes(3))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion"
               ("_id", "version", "projectId", "incidentId", "suggestionType", "autoResolveOnRecovery",
                "status", "executionMode", "verificationStatus")
               VALUES ($1, 1, $2, $3, 'Runbook', TRUE, 'AutoExecuted', 'FullAuto', 'Failed')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_failed)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                "status", "statusMessage", "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome")
               VALUES ($1, 1, $2, $3, $4, 'Waiting', 'Held for AI', 'Incident Created', $5, 'Holding')"#,
        )
        .bind(run_failed)
        .bind(project_id)
        .bind(policy_id)
        .bind(inc_failed)
        .bind(now + Duration::minutes(10))
        .execute(&pool)
        .await?;

        // Run ReviewAiFirstResponderHolds
        let review = review_ai_first_responder_holds(
            ReviewAiHoldsDeps {
                pool: &pool,
                service: &pg_service,
                cache: &cache,
                oncall_store: Arc::clone(&oncall_store),
                dispatcher: Arc::clone(&dispatcher),
                run_message_config: &run_message_config,
            },
            now,
            &|| false,
        )
        .await?;
        assert_eq!(review.reviewed, 2);
        assert_eq!(review.resolved, 1);
        assert_eq!(review.handed_off, 1);

        // Verify Case A resolved incident + timeline created without createdByUserId
        let inc_v_state: Uuid = sqlx::query_scalar(
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(inc_verified)
        .fetch_one(&pool)
        .await?;
        assert_eq!(inc_v_state, st_resolved);

        // Run ExecutePendingExecutions -> ends run_verified with "Resolved by AI"
        let pending_report = execute_pending_runs(
            ExecutePendingDeps {
                pool: &pool,
                cache: &cache,
                oncall_store: Arc::clone(&oncall_store),
                dispatcher: Arc::clone(&dispatcher),
                run_message_config: &run_message_config,
            },
            now,
            &|| false,
        )
        .await?;
        assert!(pending_report.ended >= 1);

        let v_row = sqlx::query(
            r#"SELECT "status", "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(run_verified)
        .fetch_one(&pool)
        .await?;
        assert_eq!(v_row.try_get::<String, _>("status")?, "Execution Completed");
        assert_eq!(
            v_row
                .try_get::<Option<String>, _>("aiHoldOutcome")?
                .as_deref(),
            Some(AI_HOLD_RESOLVED_BY_AI)
        );

        // Verify Case B handed off + wrote IncidentFeed + set early reason
        let f_row = sqlx::query(
            r#"SELECT "aiHoldOutcome", "pagingStartedEarlyReason"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(run_failed)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            f_row
                .try_get::<Option<String>, _>("aiHoldOutcome")?
                .as_deref(),
            Some(AI_HOLD_HANDED_OFF)
        );
        assert_eq!(
            f_row
                .try_get::<Option<String>, _>("pagingStartedEarlyReason")?
                .as_deref(),
            Some("OneUptime AI's fix did not bring the monitors back.")
        );

        let feed_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentFeed"
               WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'OnCallPolicy'"#,
        )
        .bind(inc_failed)
        .fetch_one(&pool)
        .await?;
        assert_eq!(feed_count, 1);

        Ok(())
    }
}
