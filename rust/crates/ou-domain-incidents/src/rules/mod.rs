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
//!   grouping into open incidents under a lock of all servers, and `PgService`-backed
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
pub(super) use crate::pg::pg_failed;
use crate::record_locks::{LockName, LockTimes, RecordLock};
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
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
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

/// The lock on which episode a record is in, so that a project that allows one alone
/// (`limitIncidentsToOneEpisode`, `limitAlertsToOneEpisode`) never gets it into two.
pub(crate) fn record_grouping_lock(rec_table: &str, record_id: Uuid) -> LockName {
    LockName::new("EpisodeRecordGrouping", format!("{rec_table}:{record_id}"))
}

/// The lock on a group of a grouping rule, so that two records of it never open an episode each:
/// the one Node's grouping engines take.
pub(crate) fn episode_grouping_lock(
    ep_table: &str,
    project_id: Uuid,
    rule_id: Uuid,
    grouping_key: &str,
) -> LockName {
    let namespace = if ep_table == "AlertEpisode" {
        "AlertGroupingEngine.groupAlertWithRule"
    } else {
        "IncidentGroupingEngine.groupIncidentWithRule"
    };
    LockName::new(namespace, format!("{project_id}-{rule_id}-{grouping_key}"))
}

/// The lock on an episode's members, so that none joins it while it is resolved: Node's
/// `EpisodeMembershipLock`.
pub(crate) fn episode_membership_lock(ep_table: &str, ep_id: Uuid) -> LockName {
    LockName::new(format!("{ep_table}.membership"), ep_id.to_string())
}

/// How long a rule's work waits for another server's, and lasts once that server died: Node's
/// `EPISODE_MEMBERSHIP_LOCK_ACQUIRE_TIMEOUT_MS` and `EPISODE_MEMBERSHIP_LOCK_TIMEOUT_MS`.
const RULE_LOCK: LockTimes = LockTimes {
    lasts: std::time::Duration::from_secs(30),
    wait: std::time::Duration::from_secs(60),
};

/// The locks a rule's work holds on what it puts together, taken one after the other and let go
/// of at once. They are always taken in this order, so that no two wait for each other:
/// - an episode's: the record ([`record_grouping_lock`]), its group ([`episode_grouping_lock`]),
///   the episode ([`episode_membership_lock`]);
/// - an incident declared from alerts: the group (`AlertIncidentRuleGrouping`), the alert
///   (`AlertIncidentRuleAlert`).
#[derive(Debug, Default)]
pub(crate) struct RuleLocks {
    names: Vec<LockName>,
    held: Vec<RecordLock>,
}

impl RuleLocks {
    /// Waits for each of `names`, in their order.
    pub(crate) async fn take(names: impl IntoIterator<Item = LockName>) -> Self {
        let mut locks = Self::default();
        for name in names {
            locks.take_more(name).await;
        }
        locks
    }

    /// Waits for one more, unless it is held already.
    pub(crate) async fn take_more(&mut self, name: LockName) {
        if !self.names.contains(&name) {
            self.names.push(name.clone());
            self.held.push(RecordLock::take(name, RULE_LOCK).await);
        }
    }

    /// Lets go of them all, the last taken first.
    pub(crate) async fn release(mut self) {
        while let Some(lock) = self.held.pop() {
            lock.release().await;
        }
    }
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
