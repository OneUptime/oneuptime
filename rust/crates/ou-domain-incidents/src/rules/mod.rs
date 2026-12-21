//! Shared rule evaluation and execution engines for incidents, alerts, episodes, and
//! scheduled maintenance events (`#14419`, `#14418`, `#14420`).
//!
//! Covers:
//! - Structured `criteria` JSONB and legacy filter matching (`matches_rule`) shared across
//!   label, owner, runbook, SLA, alert-to-incident, reminder, and episode grouping rules.
//! - Label rule engine (`IncidentLabelRule`, `AlertLabelRule`, `IncidentEpisodeLabelRule`,
//!   `AlertEpisodeLabelRule`, `ScheduledMaintenanceLabelRule`) with resource label inheritance.
//! - Owner rule engine (`IncidentOwnerRule`, `AlertOwnerRule`, `IncidentEpisodeOwnerRule`,
//!   `AlertEpisodeOwnerRule`, `ScheduledMaintenanceOwnerRule`) with resource owner inheritance.
//! - Runbook rule engine (`RunbookRule`) creating `RunbookExecution` rows and enqueuing
//!   `Runbook:Execute` onto PostgreSQL `"ou_jobs"` (`QueueName::Runbook`).
//! - Incident SLA lifecycle (`start_sla_for_incident`, `on_incident_state_changed_sla`,
//!   `recalculate_sla_for_incident`).
//! - Alert-to-incident rule engine (`evaluate_alert_incident_rules`) with wait scheduling,
//!   cross-replica advisory-locked grouping into open incidents, and `PgService`-backed
//!   incident creation.
//! - Unresolved reminder rule matcher and schedule refresher (`find_matching_reminder_rule`,
//!   `refresh_reminder_schedule`, `refresh_open_records_for_reminder_rule`).

mod alert_incident;
mod label_privacy;
mod owner_runbook;
mod sla_reminders;

pub use alert_incident::*;
pub use label_privacy::*;
pub use owner_runbook::*;
pub use sla_reminders::*;

use crate::grouping::EpisodeGroupingKey;
use crate::record_locks::{RecordLockGuard, RecordLocks};
use crate::sla::{IncidentSlaEngine, IncidentSlaRecord, IncidentSlaRuleRecord, IncidentSlaStatus};
use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainError, StateDefinition,
    StateTimelineRecordKind, StateTimelineRow,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{CreateBy, InteractionProps, PgService};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

/// Legacy never-match regex sentinel written by Node's `RuleCriteria.ts`.
pub(super) const LEGACY_NEVER_MATCH_PATTERN: &str = "(?!)";

/// Job name dispatched on `QueueName::Runbook` matching `ou_runbook::engine::RUNBOOK_EXECUTION_JOB_NAME`.
pub(super) const RUNBOOK_EXECUTION_JOB_NAME: &str = "Runbook:Execute";

/// Default grouping window when an alert-to-incident rule leaves `groupingTimeWindowMinutes` unset.
pub(super) const DEFAULT_ALERT_INCIDENT_GROUPING_WINDOW_MINUTES: i64 = 60;

/// Record families served by the incident/alert/episode/maintenance rule engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleRecordKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
}

/// Which of a kind's rules are applied to a record, and for whom: every enabled one as OneUptime,
/// as a create does ([`RuleApplication::on_create`]), or one alone for the person who ran it
/// (`rule_run`).
#[derive(Debug, Clone, Default)]
pub struct RuleApplication {
    /// One rule alone; every enabled one when `None`.
    pub only: Option<Uuid>,
    /// Whether an owner rule may tell the owners it adds.
    pub may_tell_owners: bool,
    /// What the changes are written with: root, carrying who ran the rule, whose they are in
    /// the audit log; OneUptime's own when `None`.
    pub written_as: Option<InteractionProps>,
}

impl RuleApplication {
    /// Every enabled rule, as the create of a record applies them.
    pub fn on_create() -> Self {
        Self {
            may_tell_owners: true,
            ..Self::default()
        }
    }
}

/// What applying rules to one record did (Node's `RuleApplicationResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuleOutcome {
    /// Whether one of the rules matched the record.
    pub matched: bool,
    /// How many labels or owners were added to it.
    pub added: usize,
    /// Whether one could not be added: the rules went on with the rest, and the log says why.
    pub has_failed: bool,
}

/// Monitor metadata hydrated for rule evaluation.
#[derive(Debug, Clone)]
pub struct MonitorRuleInfo {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub monitor_type: String,
    pub label_ids: HashSet<Uuid>,
}

/// Complete record snapshot used by criteria and legacy rule matchers.
#[derive(Debug, Clone)]
pub struct RuleSubject {
    pub project_id: Uuid,
    pub record_id: Uuid,
    pub title: String,
    pub description: String,
    pub severity_id: Option<Uuid>,
    pub created_by_user_id: Option<Uuid>,
    pub creator_team_ids: HashSet<Uuid>,
    pub owning_team_ids: HashSet<Uuid>,
    pub label_ids: HashSet<Uuid>,
    pub monitors: Vec<MonitorRuleInfo>,
    pub host_ids: Vec<Uuid>,
    pub k8s_cluster_ids: Vec<Uuid>,
    pub docker_host_ids: Vec<Uuid>,
    pub podman_host_ids: Vec<Uuid>,
    pub service_ids: Vec<Uuid>,
}

/// Normalized structured + legacy filter set shared by every rule table.
#[derive(Debug, Clone, Default)]
pub struct LegacyRuleFilter {
    pub criteria: Option<Value>,
    pub severity_ids: HashSet<Uuid>,
    pub label_ids: HashSet<Uuid>,
    pub monitor_ids: HashSet<Uuid>,
    pub monitor_label_ids: HashSet<Uuid>,
    pub monitor_type: Option<String>,
    pub creator_team_ids: HashSet<Uuid>,
    pub owning_team_ids: HashSet<Uuid>,
    pub title_pattern: Option<String>,
    pub description_pattern: Option<String>,
    pub monitor_name_pattern: Option<String>,
    pub monitor_description_pattern: Option<String>,
}

/// Deterministic 64-bit advisory lock key derived from `namespace` and `key`.
pub fn advisory_lock_key(namespace: &str, key: &str) -> i64 {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    i64::from_be_bytes(bytes)
}

/// Level-0 advisory lock key serializing concurrent grouping evaluations for a single record
/// (protects `limitIncidentsToOneEpisode` / `limitAlertsToOneEpisode`).
pub(crate) fn record_grouping_lock_key(rec_table: &str, record_id: Uuid) -> i64 {
    advisory_lock_key(
        "EpisodeRecordGrouping",
        &format!("{rec_table}:{}", record_id.to_string().to_ascii_lowercase()),
    )
}

/// Level-1 advisory lock key shared between episode grouping (`pg_grouping.rs`) and episode
/// auto-resolution / inactivity resolution (`domain_jobs.rs`) for `(project, rule, groupingKey)`.
pub(crate) fn episode_grouping_lock_key(
    project_id: Uuid,
    rule_id: Uuid,
    grouping_key: &str,
) -> i64 {
    advisory_lock_key(
        "EpisodeGrouping",
        &format!(
            "{}:{}:{grouping_key}",
            project_id.to_string().to_ascii_lowercase(),
            rule_id.to_string().to_ascii_lowercase()
        ),
    )
}

/// Level-2 advisory lock key shared between episode grouping (`pg_grouping.rs`) and episode
/// auto-resolution / inactivity resolution (`domain_jobs.rs`) for a concrete episode row.
pub(crate) fn episode_record_lock_key(ep_table: &str, ep_id: Uuid) -> i64 {
    advisory_lock_key(ep_table, &ep_id.to_string().to_ascii_lowercase())
}

static ADVISORY_RECORD_LOCKS: LazyLock<RecordLocks<i64>> = LazyLock::new(RecordLocks::new);

/// On small pools (`3..8` max connections), bounds outer advisory-lock transactions to one at
/// a time in-process so inner `PgService` queries and `TimelineStateLock` hooks never starve.
static SMALL_POOL_OUTER_ADVISORY_GATE: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(1)));

/// Cross-replica PostgreSQL advisory lock guard combining in-process serialization (preventing
/// concurrent bursts on the same key from consuming multiple pool connections) with a held
/// `pg_advisory_xact_lock` transaction (automatically rolled back on drop or `.release().await`).
///
/// Callers must pass keys in strict hierarchical order to prevent deadlocks across modules:
/// - Episode grouping & auto-resolve: Level 0 (`record_grouping_lock_key`) -> Level 1
///   (`episode_grouping_lock_key`) -> Level 2 (`episode_record_lock_key`).
/// - Alert-to-incident rules: Level 1 (`AlertIncidentRuleGrouping`) -> Level 2 (`AlertIncidentRuleAlert`).
#[derive(Debug)]
pub(crate) struct AdvisoryLockGuard {
    pg_tx: Option<Transaction<'static, Postgres>>,
    _pool_gate: Option<OwnedSemaphorePermit>,
    _local: Vec<RecordLockGuard<'static, i64>>,
    keys: Vec<i64>,
}

impl AdvisoryLockGuard {
    /// Acquires in-process and cross-replica PostgreSQL advisory locks for `keys` in order.
    pub(crate) async fn acquire(pool: &PgPool, keys: &[i64]) -> Result<Self, sqlx::Error> {
        let mut ordered = Vec::with_capacity(keys.len());
        for &key in keys {
            if !ordered.contains(&key) {
                ordered.push(key);
            }
        }
        let mut local = Vec::with_capacity(ordered.len());
        for &key in &ordered {
            local.push(ADVISORY_RECORD_LOCKS.lock(key).await);
        }

        let max_conns = pool.options().get_max_connections();
        let (pool_gate, pg_tx) = if max_conns >= 3 {
            let gate = if max_conns < 8 {
                Some(
                    Arc::clone(&SMALL_POOL_OUTER_ADVISORY_GATE)
                        .acquire_owned()
                        .await
                        .map_err(|err| sqlx::Error::Protocol(err.to_string()))?,
                )
            } else {
                None
            };
            let mut tx = pool.begin().await?;
            for &key in &ordered {
                sqlx::query("SELECT pg_advisory_xact_lock($1)")
                    .bind(key)
                    .execute(&mut *tx)
                    .await?;
            }
            (gate, Some(tx))
        } else {
            (None, None)
        };

        Ok(Self {
            pg_tx,
            _pool_gate: pool_gate,
            _local: local,
            keys: ordered,
        })
    }

    /// Acquires an additional higher-level advisory lock on this already-held guard.
    pub(crate) async fn acquire_more(&mut self, key: i64) -> Result<(), sqlx::Error> {
        if self.keys.contains(&key) {
            return Ok(());
        }
        self._local.push(ADVISORY_RECORD_LOCKS.lock(key).await);
        if let Some(tx) = self.pg_tx.as_mut() {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(key)
                .execute(&mut **tx)
                .await?;
        }
        self.keys.push(key);
        Ok(())
    }

    /// Explicitly rolls back the advisory lock transaction before dropping local guards.
    pub(crate) async fn release(mut self) {
        if let Some(tx) = self.pg_tx.take() {
            if let Err(err) = tx.rollback().await {
                tracing::warn!(error = %err, "Failed rolling back advisory lock transaction");
            }
        }
    }
}

pub(super) fn pg_failed(context: &str, err: sqlx::Error) -> DomainError {
    tracing::error!(context, error = %err, "rules engine PostgreSQL error");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}

// ============================================================================
// Shared Criteria & Legacy Matcher
// ============================================================================

/// Evaluates a rule's structured `criteria` JSONB (when present) or legacy filter columns
/// against `subject`.
pub async fn matches_rule(
    pool: &PgPool,
    filter: &LegacyRuleFilter,
    subject: &RuleSubject,
) -> Result<bool, DomainError> {
    if let Some(criteria) = filter.criteria.as_ref().filter(|v| !v.is_null()) {
        return evaluate_criteria_json(pool, criteria, subject).await;
    }
    matches_legacy_filter(pool, filter, subject).await
}

pub(super) async fn matches_legacy_filter(
    pool: &PgPool,
    filter: &LegacyRuleFilter,
    subject: &RuleSubject,
) -> Result<bool, DomainError> {
    if !filter.severity_ids.is_empty() {
        let Some(sev) = subject.severity_id else {
            return Ok(false);
        };
        if !filter.severity_ids.contains(&sev) {
            return Ok(false);
        }
    }

    if !filter.label_ids.is_empty()
        && !subject
            .label_ids
            .iter()
            .any(|l| filter.label_ids.contains(l))
    {
        return Ok(false);
    }

    if !filter.creator_team_ids.is_empty()
        && !subject
            .creator_team_ids
            .iter()
            .any(|t| filter.creator_team_ids.contains(t))
    {
        return Ok(false);
    }

    if !filter.owning_team_ids.is_empty()
        && !subject
            .owning_team_ids
            .iter()
            .any(|t| filter.owning_team_ids.contains(t))
    {
        return Ok(false);
    }

    if !filter.monitor_ids.is_empty()
        && !subject
            .monitors
            .iter()
            .any(|m| filter.monitor_ids.contains(&m.id))
    {
        return Ok(false);
    }

    let wanted_monitor_type = wanted_monitor_type(filter.monitor_type.as_deref());

    let has_monitor_criteria = !filter.monitor_label_ids.is_empty()
        || filter.monitor_name_pattern.is_some()
        || filter.monitor_description_pattern.is_some()
        || wanted_monitor_type.is_some();

    if has_monitor_criteria {
        if subject.monitors.is_empty() {
            return Ok(false);
        }
        let mut any_monitor_matched = false;
        for monitor in &subject.monitors {
            if !filter.monitor_ids.is_empty() && !filter.monitor_ids.contains(&monitor.id) {
                continue;
            }
            if let Some(mtype) = wanted_monitor_type {
                if !is_of_monitor_type(&monitor.monitor_type, mtype) {
                    continue;
                }
            }
            if !filter.monitor_label_ids.is_empty()
                && !monitor
                    .label_ids
                    .iter()
                    .any(|l| filter.monitor_label_ids.contains(l))
            {
                continue;
            }
            if let Some(pat) = filter.monitor_name_pattern.as_deref() {
                if monitor.name.is_empty() || !matches_pattern(pool, &monitor.name, pat).await? {
                    continue;
                }
            }
            if let Some(pat) = filter.monitor_description_pattern.as_deref() {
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

    if let Some(pat) = filter.title_pattern.as_deref() {
        if subject.title.is_empty() || !matches_pattern(pool, &subject.title, pat).await? {
            return Ok(false);
        }
    }

    if let Some(pat) = filter.description_pattern.as_deref() {
        if subject.description.is_empty()
            || !matches_pattern(pool, &subject.description, pat).await?
        {
            return Ok(false);
        }
    }

    Ok(true)
}

/// The monitor type an alert grouping rule's `monitorType` column names, trimmed: `None` when it
/// names none. Setup Health's chains read the column with it too
/// (`who_is_told::record_rules`), so the two agree on what the rule groups.
pub(crate) fn wanted_monitor_type(column: Option<&str>) -> Option<&str> {
    column.map(str::trim).filter(|wanted| !wanted.is_empty())
}

/// Whether a monitor is of the type a rule's `monitorType` column names: the same type in any
/// case.
pub(crate) fn is_of_monitor_type(monitor_type: &str, wanted: &str) -> bool {
    monitor_type.eq_ignore_ascii_case(wanted)
}

/// Whether the record's monitors' types meet a `monitorType` condition: each type as a text, in
/// any case, a pattern by PostgreSQL - one of them for "is", "contains" or "matches", none of
/// them for "is not", "does not contain" or "does not match". "Monitor type is Website" holds of
/// a Website monitor; Node's grouping engine compared the pattern the condition stands for with
/// the type as written, so it never did (#15374). Setup Health's chains ask a condition on the
/// monitor's type with it too (`who_is_told::record_rules`).
pub(crate) async fn monitor_types_meet(
    pool: &PgPool,
    operator: &str,
    monitor_types: &[&str],
    value: &Value,
) -> Result<bool, DomainError> {
    match_collection_text_operator(pool, operator, monitor_types, value).await
}

pub(super) async fn evaluate_criteria_json(
    pool: &PgPool,
    criteria: &Value,
    subject: &RuleSubject,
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
        let matched = evaluate_single_filter(pool, filter, subject).await?;
        if is_all && !matched {
            return Ok(false);
        }
        if !is_all && matched {
            return Ok(true);
        }
    }
    Ok(is_all)
}

pub(super) async fn evaluate_single_filter(
    pool: &PgPool,
    filter: &Value,
    subject: &RuleSubject,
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
            let actual: HashSet<Uuid> = subject.monitors.iter().map(|m| m.id).collect();
            Ok(match_relation_operator(operator, &actual, value))
        }
        "incidentSeverities" | "alertSeverities" => {
            let mut actual = HashSet::new();
            if let Some(sev) = subject.severity_id {
                actual.insert(sev);
            }
            Ok(match_relation_operator(operator, &actual, value))
        }
        "incidentLabels" | "alertLabels" | "episodeLabels" | "eventLabels" | "labels" => {
            Ok(match_relation_operator(operator, &subject.label_ids, value))
        }
        "monitorLabels" => {
            let actual: HashSet<Uuid> = subject
                .monitors
                .iter()
                .flat_map(|m| m.label_ids.iter().copied())
                .collect();
            Ok(match_relation_operator(operator, &actual, value))
        }
        "creatorTeams" => Ok(match_relation_operator(
            operator,
            &subject.creator_team_ids,
            value,
        )),
        "owningTeams" => Ok(match_relation_operator(
            operator,
            &subject.owning_team_ids,
            value,
        )),
        "monitorType" => {
            let types: Vec<&str> = subject
                .monitors
                .iter()
                .map(|m| m.monitor_type.as_str())
                .collect();
            monitor_types_meet(pool, operator, &types, value).await
        }
        "incidentTitlePattern"
        | "alertTitlePattern"
        | "episodeTitlePattern"
        | "titlePattern"
        | "title" => match_text_operator(pool, operator, &subject.title, value).await,
        "incidentDescriptionPattern"
        | "alertDescriptionPattern"
        | "episodeDescriptionPattern"
        | "descriptionPattern"
        | "description" => match_text_operator(pool, operator, &subject.description, value).await,
        "monitorNamePattern" => {
            let names: Vec<&str> = subject.monitors.iter().map(|m| m.name.as_str()).collect();
            match_collection_text_operator(pool, operator, &names, value).await
        }
        "monitorDescriptionPattern" => {
            let descs: Vec<&str> = subject
                .monitors
                .iter()
                .map(|m| m.description.as_str())
                .collect();
            match_collection_text_operator(pool, operator, &descs, value).await
        }
        _ => Ok(false),
    }
}

pub(super) fn match_relation_operator(
    operator: &str,
    actual: &HashSet<Uuid>,
    value: &Value,
) -> bool {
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

pub(super) async fn match_collection_text_operator(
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

pub(super) async fn match_text_operator(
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

/// Evaluates a case-insensitive POSIX regex in PostgreSQL, failing closed on invalid syntax.
pub async fn matches_pattern(
    pool: &PgPool,
    text: &str,
    pattern: &str,
) -> Result<bool, DomainError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() || trimmed == LEGACY_NEVER_MATCH_PATTERN {
        return Ok(false);
    }
    match sqlx::query_scalar::<_, bool>("SELECT ($1::text ~* $2::text)")
        .bind(text)
        .bind(trimmed)
        .fetch_one(pool)
        .await
    {
        Ok(matched) => Ok(matched),
        Err(err) => {
            tracing::warn!(
                pattern = trimmed,
                error = %err,
                "Invalid rule regex pattern; treating as non-match"
            );
            Ok(false)
        }
    }
}

// ============================================================================
// Subject Hydration
// ============================================================================

/// Loads a complete [`RuleSubject`] from PostgreSQL for `kind` + `record_id`.
pub async fn load_rule_subject(
    pool: &PgPool,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<RuleSubject>, DomainError> {
    let (
        table_name,
        sev_col,
        label_join,
        rec_col,
        owner_team_table,
        has_resources,
        has_single_monitor,
        has_m2m_monitors,
    ) = match kind {
        RuleRecordKind::Incident => (
            "Incident",
            Some("incidentSeverityId"),
            "IncidentLabel",
            "incidentId",
            "IncidentOwnerTeam",
            true,
            false,
            true,
        ),
        RuleRecordKind::Alert => (
            "Alert",
            Some("alertSeverityId"),
            "AlertLabel",
            "alertId",
            "AlertOwnerTeam",
            true,
            true,
            false,
        ),
        RuleRecordKind::IncidentEpisode => (
            "IncidentEpisode",
            Some("incidentSeverityId"),
            "IncidentEpisodeLabel",
            "incidentEpisodeId",
            "IncidentEpisodeOwnerTeam",
            false,
            false,
            false,
        ),
        RuleRecordKind::AlertEpisode => (
            "AlertEpisode",
            Some("alertSeverityId"),
            "AlertEpisodeLabel",
            "alertEpisodeId",
            "AlertEpisodeOwnerTeam",
            false,
            false,
            false,
        ),
        RuleRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenance",
            None,
            "ScheduledMaintenanceLabel",
            "scheduledMaintenanceId",
            "ScheduledMaintenanceOwnerTeam",
            true,
            false,
            true,
        ),
    };

    let sev_expr = match sev_col {
        Some(col) => format!(r#""{col}" AS "severityId""#),
        None => r#"NULL::uuid AS "severityId""#.to_string(),
    };
    let sql = format!(
        r#"SELECT "title", "description", {sev_expr}, "createdByUserId"
           FROM "{table_name}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| pg_failed("load_rule_subject.record", e))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let title: String = row
        .try_get::<Option<String>, _>("title")
        .map_err(|e| pg_failed("load_rule_subject.title", e))?
        .unwrap_or_default();
    let description: String = row
        .try_get::<Option<String>, _>("description")
        .map_err(|e| pg_failed("load_rule_subject.description", e))?
        .unwrap_or_default();
    let severity_id: Option<Uuid> = row
        .try_get("severityId")
        .map_err(|e| pg_failed("load_rule_subject.severityId", e))?;
    let created_by_user_id: Option<Uuid> = row
        .try_get("createdByUserId")
        .map_err(|e| pg_failed("load_rule_subject.createdByUserId", e))?;

    let label_ids: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "labelId" FROM "{label_join}" WHERE "{rec_col}" = $1"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("load_rule_subject.labels", e))?
    .into_iter()
    .collect();

    let owning_team_ids: HashSet<Uuid> =
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
            r#"SELECT "teamId"
               FROM "{owner_team_table}"
               WHERE "{rec_col}" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("load_rule_subject.owning_teams", e))?
        .into_iter()
        .collect();

    let creator_team_ids = creator_team_ids_of(pool, project_id, created_by_user_id).await?;

    let monitors = if has_single_monitor {
        let rows = sqlx::query(
            r#"SELECT m."_id", m."name", m."description", m."monitorType"
               FROM "Alert" a
               JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
               WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
        )
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("load_rule_subject.alert_monitor", e))?;
        hydrate_monitor_infos(pool, rows).await?
    } else if has_m2m_monitors {
        let mon_join = match kind {
            RuleRecordKind::Incident => "IncidentMonitor",
            RuleRecordKind::ScheduledMaintenance => "ScheduledMaintenanceMonitor",
            _ => "",
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT m."_id", m."name", m."description", m."monitorType"
               FROM "{mon_join}" j
               JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
               WHERE j."{rec_col}" = $1"#
        )))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("load_rule_subject.m2m_monitors", e))?;
        hydrate_monitor_infos(pool, rows).await?
    } else {
        Vec::new()
    };

    let (host_ids, k8s_cluster_ids, docker_host_ids, podman_host_ids, service_ids) =
        if has_resources {
            let prefix = match kind {
                RuleRecordKind::Incident => "Incident",
                RuleRecordKind::Alert => "Alert",
                RuleRecordKind::ScheduledMaintenance => "ScheduledMaintenance",
                _ => "",
            };
            (
                load_join_uuids(pool, &format!("{prefix}Host"), rec_col, "hostId", record_id)
                    .await?,
                load_join_uuids(
                    pool,
                    &format!("{prefix}KubernetesCluster"),
                    rec_col,
                    "kubernetesClusterId",
                    record_id,
                )
                .await?,
                load_join_uuids(
                    pool,
                    &format!("{prefix}DockerHost"),
                    rec_col,
                    "dockerHostId",
                    record_id,
                )
                .await?,
                load_join_uuids(
                    pool,
                    &format!("{prefix}PodmanHost"),
                    rec_col,
                    "podmanHostId",
                    record_id,
                )
                .await?,
                load_join_uuids(
                    pool,
                    &format!("{prefix}Service"),
                    rec_col,
                    "serviceId",
                    record_id,
                )
                .await?,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };

    Ok(Some(RuleSubject {
        project_id,
        record_id,
        title,
        description,
        severity_id,
        created_by_user_id,
        creator_team_ids,
        owning_team_ids,
        label_ids,
        monitors,
        host_ids,
        k8s_cluster_ids,
        docker_host_ids,
        podman_host_ids,
        service_ids,
    }))
}

/// The teams `creator` is an accepted member of in `project_id`: none for a record with no
/// creator.
pub(super) async fn creator_team_ids_of(
    pool: &PgPool,
    project_id: Uuid,
    creator: Option<Uuid>,
) -> Result<HashSet<Uuid>, DomainError> {
    let Some(uid) = creator else {
        return Ok(HashSet::new());
    };
    Ok(sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "teamId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(uid)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("load_rule_subject.creator_teams", e))?
    .into_iter()
    .collect())
}

/// A record not written yet - the one a create form holds - as the rule engines read one.
#[derive(Debug, Clone, Default)]
pub struct DraftRuleRecord {
    /// The project it would be created in.
    pub project_id: Uuid,
    pub title: String,
    pub description: String,
    pub severity_id: Option<Uuid>,
    /// Who would create it: the person asking, none for an API key.
    pub created_by_user_id: Option<Uuid>,
    pub label_ids: Vec<Uuid>,
    pub monitor_ids: Vec<Uuid>,
    pub host_ids: Vec<Uuid>,
    pub k8s_cluster_ids: Vec<Uuid>,
    pub docker_host_ids: Vec<Uuid>,
    pub podman_host_ids: Vec<Uuid>,
    pub service_ids: Vec<Uuid>,
}

/// `draft` as the rule engines read a record ([`RuleSubject`]), with what [`load_rule_subject`]
/// reads of a saved one read the same way: its creator's teams, and its monitors' names,
/// descriptions, types and labels (a monitor deleted since is none of its monitors). It has no
/// owners yet, and no id.
pub async fn draft_rule_subject(
    pool: &PgPool,
    draft: DraftRuleRecord,
) -> Result<RuleSubject, DomainError> {
    let creator_team_ids =
        creator_team_ids_of(pool, draft.project_id, draft.created_by_user_id).await?;
    let monitors = if draft.monitor_ids.is_empty() {
        Vec::new()
    } else {
        let rows = sqlx::query(
            r#"SELECT m."_id", m."name", m."description", m."monitorType"
               FROM "Monitor" m
               WHERE m."_id" = ANY($1) AND m."deletedAt" IS NULL"#,
        )
        .bind(&draft.monitor_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("draft_rule_subject.monitors", e))?;
        hydrate_monitor_infos(pool, rows).await?
    };
    Ok(RuleSubject {
        project_id: draft.project_id,
        record_id: Uuid::nil(),
        title: draft.title,
        description: draft.description,
        severity_id: draft.severity_id,
        created_by_user_id: draft.created_by_user_id,
        creator_team_ids,
        owning_team_ids: HashSet::new(),
        label_ids: draft.label_ids.into_iter().collect(),
        monitors,
        host_ids: draft.host_ids,
        k8s_cluster_ids: draft.k8s_cluster_ids,
        docker_host_ids: draft.docker_host_ids,
        podman_host_ids: draft.podman_host_ids,
        service_ids: draft.service_ids,
    })
}

pub(super) async fn load_join_uuids(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    record_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{target_col}" FROM "{join_table}" WHERE "{fk_col}" = $1"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(join_table, e))
}

pub(super) async fn hydrate_monitor_infos(
    pool: &PgPool,
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<MonitorRuleInfo>, DomainError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut monitors = Vec::with_capacity(rows.len());
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("hydrate_monitor_infos._id", e))?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(|e| pg_failed("hydrate_monitor_infos.name", e))?
            .unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .map_err(|e| pg_failed("hydrate_monitor_infos.description", e))?
            .unwrap_or_default();
        let monitor_type: String = row
            .try_get::<Option<String>, _>("monitorType")
            .map_err(|e| pg_failed("hydrate_monitor_infos.monitorType", e))?
            .unwrap_or_default();
        ids.push(id);
        monitors.push(MonitorRuleInfo {
            id,
            name,
            description,
            monitor_type,
            label_ids: HashSet::new(),
        });
    }
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "monitorId", "labelId" FROM "MonitorLabel" WHERE "monitorId" = ANY($1)"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("hydrate_monitor_infos.labels", e))?;
    let mut by_mon: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (mid, lid) in pairs {
        by_mon.entry(mid).or_default().insert(lid);
    }
    for monitor in &mut monitors {
        if let Some(labels) = by_mon.remove(&monitor.id) {
            monitor.label_ids = labels;
        }
    }
    Ok(monitors)
}

pub(super) async fn load_rule_join_sets(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, DomainError> {
    if rule_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{fk_col}", "{target_col}"
           FROM "{join_table}"
           WHERE "{fk_col}" = ANY($1)"#
    )))
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(join_table, e))?;
    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        map.entry(rid).or_default().insert(tid);
    }
    Ok(map)
}

pub(super) async fn load_rule_join_vecs(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    if rule_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{fk_col}", "{target_col}"
           FROM "{join_table}"
           WHERE "{fk_col}" = ANY($1)
           ORDER BY "{target_col}" ASC"#
    )))
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(join_table, e))?;
    let mut map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        let entry = map.entry(rid).or_default();
        if !entry.contains(&tid) {
            entry.push(tid);
        }
    }
    Ok(map)
}
