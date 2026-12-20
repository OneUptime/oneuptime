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

use crate::grouping::EpisodeGroupingKey;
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
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Legacy never-match regex sentinel written by Node's `RuleCriteria.ts`.
const LEGACY_NEVER_MATCH_PATTERN: &str = "(?!)";

/// Job name dispatched on `QueueName::Runbook` matching `ou_runbook::engine::RUNBOOK_EXECUTION_JOB_NAME`.
const RUNBOOK_EXECUTION_JOB_NAME: &str = "Runbook:Execute";

/// Default grouping window when an alert-to-incident rule leaves `groupingTimeWindowMinutes` unset.
const DEFAULT_ALERT_INCIDENT_GROUPING_WINDOW_MINUTES: i64 = 60;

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

fn pg_failed(context: &str, err: sqlx::Error) -> DomainError {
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

async fn matches_legacy_filter(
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

async fn evaluate_criteria_json(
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

async fn evaluate_single_filter(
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
async fn creator_team_ids_of(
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

async fn load_join_uuids(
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

async fn hydrate_monitor_infos(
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

async fn load_rule_join_sets(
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

async fn load_rule_join_vecs(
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

// ============================================================================
// 1. Label Rule Engine
// ============================================================================

pub(crate) struct LabelRuleTableSpec {
    pub(crate) rule_table: &'static str,
    pub(crate) rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: Option<(&'static str, &'static str)>,
    label_filter_join: &'static str,
    pub(crate) label_to_add_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    has_inheritance: bool,
    record_label_join: &'static str,
    record_fk: &'static str,
}

impl LabelRuleTableSpec {
    pub(crate) const fn for_kind(kind: RuleRecordKind) -> Self {
        match kind {
            RuleRecordKind::Incident => Self {
                rule_table: "IncidentLabelRule",
                rule_fk: "incidentLabelRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: Some(("IncidentLabelRuleIncidentSeverity", "incidentSeverityId")),
                label_filter_join: "IncidentLabelRuleIncidentLabel",
                label_to_add_join: "IncidentLabelRuleLabelToAdd",
                monitor_join: Some("IncidentLabelRuleMonitor"),
                monitor_label_join: Some("IncidentLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "IncidentLabel",
                record_fk: "incidentId",
            },
            RuleRecordKind::Alert => Self {
                rule_table: "AlertLabelRule",
                rule_fk: "alertLabelRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: Some(("AlertLabelRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertLabelRuleAlertLabel",
                label_to_add_join: "AlertLabelRuleLabelToAdd",
                monitor_join: Some("AlertLabelRuleMonitor"),
                monitor_label_join: Some("AlertLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "AlertLabel",
                record_fk: "alertId",
            },
            RuleRecordKind::IncidentEpisode => Self {
                rule_table: "IncidentEpisodeLabelRule",
                rule_fk: "incidentEpisodeLabelRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some((
                    "IncidentEpisodeLabelRuleIncidentSeverity",
                    "incidentSeverityId",
                )),
                label_filter_join: "IncidentEpisodeLabelRuleEpisodeLabel",
                label_to_add_join: "IncidentEpisodeLabelRuleLabelToAdd",
                monitor_join: None,
                monitor_label_join: None,
                has_inheritance: false,
                record_label_join: "IncidentEpisodeLabel",
                record_fk: "incidentEpisodeId",
            },
            RuleRecordKind::AlertEpisode => Self {
                rule_table: "AlertEpisodeLabelRule",
                rule_fk: "alertEpisodeLabelRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some(("AlertEpisodeLabelRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertEpisodeLabelRuleEpisodeLabel",
                label_to_add_join: "AlertEpisodeLabelRuleLabelToAdd",
                monitor_join: None,
                monitor_label_join: None,
                has_inheritance: false,
                record_label_join: "AlertEpisodeLabel",
                record_fk: "alertEpisodeId",
            },
            RuleRecordKind::ScheduledMaintenance => Self {
                rule_table: "ScheduledMaintenanceLabelRule",
                rule_fk: "scheduledMaintenanceLabelRuleId",
                title_col: "titlePattern",
                desc_col: "descriptionPattern",
                severity_join: None,
                label_filter_join: "ScheduledMaintenanceLabelRuleEventLabel",
                label_to_add_join: "ScheduledMaintenanceLabelRuleLabelToAdd",
                monitor_join: Some("ScheduledMaintenanceLabelRuleMonitor"),
                monitor_label_join: Some("ScheduledMaintenanceLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "ScheduledMaintenanceLabel",
                record_fk: "scheduledMaintenanceId",
            },
        }
    }
}

/// Evaluates all enabled `*LabelRule` rules for `record_id` and attaches matching labels
/// (including inherited labels from monitors/hosts/clusters/services when configured).
pub async fn apply_label_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let rules = RuleApplication::on_create();
    let outcome = apply_chosen_label_rules(pool, kind, (project_id, record_id), &rules).await?;
    Ok(outcome.added)
}

/// [`apply_label_rules`], of the rules `rules` names: whether one matched, and how many labels the
/// record gained.
pub(crate) async fn apply_chosen_label_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    rules: &RuleApplication,
) -> Result<RuleOutcome, DomainError> {
    let mut outcome = RuleOutcome::default();
    let spec = LabelRuleTableSpec::for_kind(kind);
    let extra_cols = if spec.has_inheritance {
        r#", "monitorNamePattern", "monitorDescriptionPattern",
             COALESCE("inheritLabelsFromMonitors", FALSE) AS "inhMon",
             COALESCE("inheritLabelsFromHosts", FALSE) AS "inhHost",
             COALESCE("inheritLabelsFromKubernetesClusters", FALSE) AS "inhK8s",
             COALESCE("inheritLabelsFromDockerHosts", FALSE) AS "inhDocker",
             COALESCE("inheritLabelsFromServices", FALSE) AS "inhSvc",
             COALESCE("inheritLabelsFromPodmanHosts", FALSE) AS "inhPodman""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern",
             FALSE AS "inhMon", FALSE AS "inhHost", FALSE AS "inhK8s",
             FALSE AS "inhDocker", FALSE AS "inhSvc", FALSE AS "inhPodman""#
    };

    let sql = format!(
        r#"SELECT "_id", "criteria",
                  "{title}" AS "titlePattern",
                  "{desc}" AS "descPattern"
                  {extra_cols}
           FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ($2::uuid IS NULL OR "_id" = $2)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        title = spec.title_col,
        desc = spec.desc_col,
        table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(rules.only)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.rule_table, e))?;
    if rows.is_empty() {
        return Ok(outcome);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(outcome);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("apply_label_rules._id", e))?,
        );
    }

    let sevs_by_rule = match spec.severity_join {
        Some((tbl, col)) => load_rule_join_sets(pool, tbl, spec.rule_fk, col, &rule_ids).await?,
        None => HashMap::new(),
    };
    let filter_labels_by_rule = load_rule_join_sets(
        pool,
        spec.label_filter_join,
        spec.rule_fk,
        "labelId",
        &rule_ids,
    )
    .await?;
    let add_labels_by_rule = load_rule_join_vecs(
        pool,
        spec.label_to_add_join,
        spec.rule_fk,
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = match spec.monitor_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "monitorId", &rule_ids).await?,
        None => HashMap::new(),
    };
    let mon_labels_by_rule = match spec.monitor_label_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "labelId", &rule_ids).await?,
        None => HashMap::new(),
    };

    let mut labels_to_add: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = subject.label_ids.clone();
    let mut inherit_flags = [false; 6]; // mon, host, k8s, docker, svc, podman

    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("apply_label_rules.rule_id", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            label_ids: filter_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("titlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("descPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };

        if !matches_rule(pool, &filter, &subject).await? {
            continue;
        }
        outcome.matched = true;

        if let Some(ids) = add_labels_by_rule.get(&rule_id) {
            for &lid in ids {
                if seen.insert(lid) {
                    labels_to_add.push(lid);
                }
            }
        }
        inherit_flags[0] |= row.try_get::<bool, _>("inhMon").unwrap_or(false);
        inherit_flags[1] |= row.try_get::<bool, _>("inhHost").unwrap_or(false);
        inherit_flags[2] |= row.try_get::<bool, _>("inhK8s").unwrap_or(false);
        inherit_flags[3] |= row.try_get::<bool, _>("inhDocker").unwrap_or(false);
        inherit_flags[4] |= row.try_get::<bool, _>("inhSvc").unwrap_or(false);
        inherit_flags[5] |= row.try_get::<bool, _>("inhPodman").unwrap_or(false);
    }

    // Collect inherited labels from attached resources.
    if inherit_flags[0] {
        for mon in &subject.monitors {
            for &lid in &mon.label_ids {
                if seen.insert(lid) {
                    labels_to_add.push(lid);
                }
            }
        }
    }
    let resource_label_sources: [(bool, &str, &str, &[Uuid]); 5] = [
        (inherit_flags[1], "HostLabel", "hostId", &subject.host_ids),
        (
            inherit_flags[2],
            "KubernetesClusterLabel",
            "kubernetesClusterId",
            &subject.k8s_cluster_ids,
        ),
        (
            inherit_flags[3],
            "DockerHostLabel",
            "dockerHostId",
            &subject.docker_host_ids,
        ),
        (
            inherit_flags[4],
            "ServiceLabel",
            "serviceId",
            &subject.service_ids,
        ),
        (
            inherit_flags[5],
            "PodmanHostLabel",
            "podmanHostId",
            &subject.podman_host_ids,
        ),
    ];
    for (enabled, table_name, col, ids) in resource_label_sources {
        if !enabled || ids.is_empty() {
            continue;
        }
        let inherited: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "labelId" FROM "{table_name}" WHERE "{col}" = ANY($1)"#
        )))
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(table_name, e))?;
        for lid in inherited {
            if seen.insert(lid) {
                labels_to_add.push(lid);
            }
        }
    }

    if labels_to_add.is_empty() {
        return Ok(outcome);
    }

    // Keep only non-deleted, non-archived labels belonging to `project_id`.
    let valid_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "Label"
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE"#,
    )
    .bind(project_id)
    .bind(&labels_to_add)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("apply_label_rules.valid_labels", e))?;

    let insert_sql = format!(
        r#"INSERT INTO "{join}" ("{fk}", "labelId")
           VALUES ($1, $2)
           ON CONFLICT DO NOTHING"#,
        join = spec.record_label_join,
        fk = spec.record_fk,
    );
    for lid in valid_labels {
        let res = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
            .bind(record_id)
            .bind(lid)
            .execute(pool)
            .await
            .map_err(|e| pg_failed(spec.record_label_join, e))?;
        if res.rows_affected() > 0 {
            outcome.added += 1;
        }
    }
    Ok(outcome)
}

// ============================================================================
// 1b. Privacy Rule Engine
// ============================================================================

/// Where a record family's privacy rules live (`IncidentPrivacyRule`, `AlertPrivacyRule`,
/// `IncidentEpisodePrivacyRule`, `AlertEpisodePrivacyRule`) and the record they make private.
struct PrivacyRuleTableSpec {
    rule_table: &'static str,
    rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: (&'static str, &'static str),
    label_filter_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    record_table: &'static str,
    rule_kind_words: &'static str,
    record_words: &'static str,
}

impl PrivacyRuleTableSpec {
    const fn for_kind(kind: RuleRecordKind) -> Option<Self> {
        match kind {
            RuleRecordKind::Incident => Some(Self {
                rule_table: "IncidentPrivacyRule",
                rule_fk: "incidentPrivacyRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: ("IncidentPrivacyRuleIncidentSeverity", "incidentSeverityId"),
                label_filter_join: "IncidentPrivacyRuleIncidentLabel",
                monitor_join: Some("IncidentPrivacyRuleMonitor"),
                monitor_label_join: Some("IncidentPrivacyRuleMonitorLabel"),
                record_table: "Incident",
                rule_kind_words: "Incident Privacy Rule",
                record_words: "Incident",
            }),
            RuleRecordKind::Alert => Some(Self {
                rule_table: "AlertPrivacyRule",
                rule_fk: "alertPrivacyRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: ("AlertPrivacyRuleAlertSeverity", "alertSeverityId"),
                label_filter_join: "AlertPrivacyRuleAlertLabel",
                monitor_join: Some("AlertPrivacyRuleMonitor"),
                monitor_label_join: Some("AlertPrivacyRuleMonitorLabel"),
                record_table: "Alert",
                rule_kind_words: "Alert Privacy Rule",
                record_words: "Alert",
            }),
            RuleRecordKind::IncidentEpisode => Some(Self {
                rule_table: "IncidentEpisodePrivacyRule",
                rule_fk: "incidentEpisodePrivacyRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: (
                    "IncidentEpisodePrivacyRuleIncidentSeverity",
                    "incidentSeverityId",
                ),
                label_filter_join: "IncidentEpisodePrivacyRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                record_table: "IncidentEpisode",
                rule_kind_words: "Incident Episode Privacy Rule",
                record_words: "Episode",
            }),
            RuleRecordKind::AlertEpisode => Some(Self {
                rule_table: "AlertEpisodePrivacyRule",
                rule_fk: "alertEpisodePrivacyRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: ("AlertEpisodePrivacyRuleAlertSeverity", "alertSeverityId"),
                label_filter_join: "AlertEpisodePrivacyRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                record_table: "AlertEpisode",
                rule_kind_words: "Alert Episode Privacy Rule",
                record_words: "Episode",
            }),
            RuleRecordKind::ScheduledMaintenance => None,
        }
    }
}

/// What a privacy rule run did to a record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyRulesApplied {
    /// The names of the rules that made the record private, in the order they were saved; empty
    /// when none matched, or the record was private already.
    pub rule_names: Vec<String>,
    /// The record's feed line, in Node's words, when a rule made it private.
    pub feed_markdown: Option<String>,
}

/// The feed line of a record a privacy rule made private (`RuleFeedMarkdown.executedLine` and the
/// engines' sentence): `🔒 **Incident Privacy Rule executed:** **Payroll**`, then who may still
/// see it.
fn privacy_rule_feed_markdown(spec: &PrivacyRuleTableSpec, rule_names: &[String]) -> String {
    let plural = if rule_names.len() > 1 { "s" } else { "" };
    let rules = rule_names
        .iter()
        .map(|name| format!("**{}**", ou_markdown::escape::escape_markdown_inline(name)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "🔒 **{kind}{plural} executed:** {rules}\n\n{record} has been marked **private** — visible only to its owners, Project Admins, and Project Owners.",
        kind = spec.rule_kind_words,
        record = spec.record_words,
    )
}

/// Which privacy rules make a record private (Node's `*PrivacyRuleEngineService.planRules`):
/// read, never written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrivacyRulePlan {
    /// Whether the record is private already.
    pub(crate) is_private: bool,
    /// The names of the rules that match it, in the order they were saved: a rule that cannot
    /// be checked in full counts as matching.
    pub(crate) matched: Vec<String>,
}

/// Plans the project's enabled privacy rules of `kind` - only the rule `only`, when it is set
/// (Run now) - for the record `record_id`: `None` when the project has no such rule or the
/// record is gone. A record already private is planned only when `plans_private` is set: a
/// create asks no rule then, a run reports the rule as applied already.
pub(crate) async fn plan_privacy_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    only: Option<Uuid>,
    plans_private: bool,
) -> Result<Option<PrivacyRulePlan>, DomainError> {
    let Some(spec) = PrivacyRuleTableSpec::for_kind(kind) else {
        return Ok(None);
    };
    let monitor_cols = if spec.monitor_join.is_some() {
        r#", "monitorNamePattern", "monitorDescriptionPattern""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern""#
    };
    // Every name here is the schema's own, never the caller's.
    let sql = format!(
        r#"SELECT "_id", "name", "criteria",
                  "{title}" AS "titlePattern",
                  "{desc}" AS "descPattern"
                  {monitor_cols}
           FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ($2::uuid IS NULL OR "_id" = $2)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        title = spec.title_col,
        desc = spec.desc_col,
        table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(only)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.rule_table, e))?;
    if rows.is_empty() {
        return Ok(None);
    }

    let is_private: Option<Option<bool>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "isPrivate" FROM "{record}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        record = spec.record_table,
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed(spec.record_table, e))?;
    let is_private = match is_private {
        None => return Ok(None),
        Some(is_private) => is_private == Some(true),
    };
    if is_private && !plans_private {
        return Ok(Some(PrivacyRulePlan {
            is_private,
            matched: Vec::new(),
        }));
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("plan_privacy_rules._id", e))?,
        );
    }
    let (severity_table, severity_col) = spec.severity_join;
    let sevs_by_rule =
        load_rule_join_sets(pool, severity_table, spec.rule_fk, severity_col, &rule_ids).await?;
    let labels_by_rule = load_rule_join_sets(
        pool,
        spec.label_filter_join,
        spec.rule_fk,
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = match spec.monitor_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "monitorId", &rule_ids).await?,
        None => HashMap::new(),
    };
    let mon_labels_by_rule = match spec.monitor_label_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "labelId", &rule_ids).await?,
        None => HashMap::new(),
    };

    let text = |row: &sqlx::postgres::PgRow, column: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    };
    let mut matched: Vec<String> = Vec::new();
    for row in &rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("plan_privacy_rules.rule_id", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            label_ids: labels_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: text(row, "titlePattern"),
            description_pattern: text(row, "descPattern"),
            monitor_name_pattern: text(row, "monitorNamePattern"),
            monitor_description_pattern: text(row, "monitorDescriptionPattern"),
            ..LegacyRuleFilter::default()
        };
        let matches = match matches_rule(pool, &filter, &subject).await {
            Ok(matches) => matches,
            Err(error) => {
                tracing::warn!(
                    %project_id,
                    %record_id,
                    rule = %rule_id,
                    error = %error,
                    "{} could not be checked in full; it counts as matching",
                    spec.rule_table
                );
                true
            }
        };
        if matches {
            matched.push(text(row, "name").unwrap_or_else(|| "Unnamed Rule".to_string()));
        }
    }
    Ok(Some(PrivacyRulePlan {
        is_private,
        matched,
    }))
}

/// The table of the records a family's privacy rules make private, and the feed line of one
/// that `rule_names` made private.
pub(crate) fn privacy_rule_record(
    kind: RuleRecordKind,
    rule_names: &[String],
) -> Option<(&'static str, String)> {
    let spec = PrivacyRuleTableSpec::for_kind(kind)?;
    Some((
        spec.record_table,
        privacy_rule_feed_markdown(&spec, rule_names),
    ))
}

/// Node's `*PrivacyRuleEngineService.applyRulesTo*`, run first when an incident, alert or episode
/// is created, before anything is posted or sent about it: the project's enabled privacy rules are
/// matched against the record as label rules are, and when one matches the record is marked
/// private - read only by its owners, Project Admins and Project Owners. A rule that cannot be
/// checked in full counts as matching, as Node's do: a record is hidden rather than shown when
/// its rules cannot be read.
pub async fn apply_privacy_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<PrivacyRulesApplied, DomainError> {
    let Some(spec) = PrivacyRuleTableSpec::for_kind(kind) else {
        return Ok(PrivacyRulesApplied::default());
    };
    let plan = plan_privacy_rules(pool, kind, (project_id, record_id), None, false).await?;
    let Some(PrivacyRulePlan {
        is_private: false,
        matched,
    }) = plan
    else {
        return Ok(PrivacyRulesApplied::default());
    };
    if matched.is_empty() {
        return Ok(PrivacyRulesApplied::default());
    }

    let marked = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{record}"
           SET "isPrivate" = TRUE, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "isPrivate" IS NOT TRUE"#,
        record = spec.record_table,
    )))
    .bind(record_id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(|e| pg_failed(spec.record_table, e))?;
    if marked.rows_affected() == 0 {
        return Ok(PrivacyRulesApplied::default());
    }
    let feed_markdown = privacy_rule_feed_markdown(&spec, &matched);
    Ok(PrivacyRulesApplied {
        rule_names: matched,
        feed_markdown: Some(feed_markdown),
    })
}

// ============================================================================
// 2. Owner Rule Engine
// ============================================================================

pub(crate) struct OwnerRuleTableSpec {
    pub(crate) rule_table: &'static str,
    pub(crate) rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: Option<(&'static str, &'static str)>,
    label_filter_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    creator_team_join: Option<&'static str>,
    pub(crate) owner_user_rule_join: &'static str,
    pub(crate) owner_team_rule_join: &'static str,
    has_inheritance: bool,
    record_owner_user_table: &'static str,
    record_owner_team_table: &'static str,
    record_fk: &'static str,
}

impl OwnerRuleTableSpec {
    pub(crate) const fn for_kind(kind: RuleRecordKind) -> Self {
        match kind {
            RuleRecordKind::Incident => Self {
                rule_table: "IncidentOwnerRule",
                rule_fk: "incidentOwnerRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: Some(("IncidentOwnerRuleIncidentSeverity", "incidentSeverityId")),
                label_filter_join: "IncidentOwnerRuleIncidentLabel",
                monitor_join: Some("IncidentOwnerRuleMonitor"),
                monitor_label_join: Some("IncidentOwnerRuleMonitorLabel"),
                creator_team_join: Some("IncidentOwnerRuleCreatorTeam"),
                owner_user_rule_join: "IncidentOwnerRuleOwnerUser",
                owner_team_rule_join: "IncidentOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "IncidentOwnerUser",
                record_owner_team_table: "IncidentOwnerTeam",
                record_fk: "incidentId",
            },
            RuleRecordKind::Alert => Self {
                rule_table: "AlertOwnerRule",
                rule_fk: "alertOwnerRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: Some(("AlertOwnerRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertOwnerRuleAlertLabel",
                monitor_join: Some("AlertOwnerRuleMonitor"),
                monitor_label_join: Some("AlertOwnerRuleMonitorLabel"),
                creator_team_join: Some("AlertOwnerRuleCreatorTeam"),
                owner_user_rule_join: "AlertOwnerRuleOwnerUser",
                owner_team_rule_join: "AlertOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "AlertOwnerUser",
                record_owner_team_table: "AlertOwnerTeam",
                record_fk: "alertId",
            },
            RuleRecordKind::IncidentEpisode => Self {
                rule_table: "IncidentEpisodeOwnerRule",
                rule_fk: "incidentEpisodeOwnerRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some((
                    "IncidentEpisodeOwnerRuleIncidentSeverity",
                    "incidentSeverityId",
                )),
                label_filter_join: "IncidentEpisodeOwnerRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                creator_team_join: None,
                owner_user_rule_join: "IncidentEpisodeOwnerRuleOwnerUser",
                owner_team_rule_join: "IncidentEpisodeOwnerRuleOwnerTeam",
                has_inheritance: false,
                record_owner_user_table: "IncidentEpisodeOwnerUser",
                record_owner_team_table: "IncidentEpisodeOwnerTeam",
                record_fk: "incidentEpisodeId",
            },
            RuleRecordKind::AlertEpisode => Self {
                rule_table: "AlertEpisodeOwnerRule",
                rule_fk: "alertEpisodeOwnerRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some(("AlertEpisodeOwnerRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertEpisodeOwnerRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                creator_team_join: None,
                owner_user_rule_join: "AlertEpisodeOwnerRuleOwnerUser",
                owner_team_rule_join: "AlertEpisodeOwnerRuleOwnerTeam",
                has_inheritance: false,
                record_owner_user_table: "AlertEpisodeOwnerUser",
                record_owner_team_table: "AlertEpisodeOwnerTeam",
                record_fk: "alertEpisodeId",
            },
            RuleRecordKind::ScheduledMaintenance => Self {
                rule_table: "ScheduledMaintenanceOwnerRule",
                rule_fk: "scheduledMaintenanceOwnerRuleId",
                title_col: "titlePattern",
                desc_col: "descriptionPattern",
                severity_join: None,
                label_filter_join: "ScheduledMaintenanceOwnerRuleEventLabel",
                monitor_join: Some("ScheduledMaintenanceOwnerRuleMonitor"),
                monitor_label_join: Some("ScheduledMaintenanceOwnerRuleMonitorLabel"),
                creator_team_join: None,
                owner_user_rule_join: "ScheduledMaintenanceOwnerRuleOwnerUser",
                owner_team_rule_join: "ScheduledMaintenanceOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "ScheduledMaintenanceOwnerUser",
                record_owner_team_table: "ScheduledMaintenanceOwnerTeam",
                record_fk: "scheduledMaintenanceId",
            },
        }
    }
}

/// An enabled owner rule of a project, as the owner rule engine reads it: what it matches on,
/// whom it names, its Creator's Teams list (added when the creator is a member, never a match
/// condition), whether it tells them, and the resources it inherits owners from.
#[derive(Debug, Clone)]
struct OwnerRuleRow {
    id: Uuid,
    name: String,
    notify: bool,
    filter: LegacyRuleFilter,
    /// Teams listed under Creator's Team (`IncidentOwnerRuleCreatorTeam` /
    /// `AlertOwnerRuleCreatorTeam`): each one the creator belongs to is added as an owner.
    creator_team_ids: Vec<Uuid>,
    /// The switches of [`INHERITED_OWNER_SOURCES`] it turns on, by slot.
    inherits: [bool; 6],
}

/// The resources an incident, alert or maintenance owner rule can inherit owners from, one
/// switch each, by slot (in Node's `OWNER_RULE_INHERIT_SOURCES` order): the switch's column
/// alias, the source's owner tables and the column they name a resource by.
const INHERITED_OWNER_SOURCES: [(&str, &str, &str, &str); 6] = [
    (
        "inhMon",
        "MonitorOwnerUser",
        "MonitorOwnerTeam",
        "monitorId",
    ),
    ("inhHost", "HostOwnerUser", "HostOwnerTeam", "hostId"),
    (
        "inhK8s",
        "KubernetesClusterOwnerUser",
        "KubernetesClusterOwnerTeam",
        "kubernetesClusterId",
    ),
    (
        "inhDocker",
        "DockerHostOwnerUser",
        "DockerHostOwnerTeam",
        "dockerHostId",
    ),
    (
        "inhPodman",
        "PodmanHostOwnerUser",
        "PodmanHostOwnerTeam",
        "podmanHostId",
    ),
    (
        "inhSvc",
        "ServiceOwnerUser",
        "ServiceOwnerTeam",
        "serviceId",
    ),
];

/// The project's enabled owner rules of `kind`, in the order the engine runs them (oldest
/// first), with what each matches on and adds.
async fn load_owner_rules(
    pool: &PgPool,
    spec: &OwnerRuleTableSpec,
    project_id: Uuid,
    only: Option<Uuid>,
) -> Result<Vec<OwnerRuleRow>, DomainError> {
    let extra_cols = if spec.has_inheritance {
        r#", "monitorNamePattern", "monitorDescriptionPattern",
             COALESCE("inheritOwnersFromMonitors", FALSE) AS "inhMon",
             COALESCE("inheritOwnersFromHosts", FALSE) AS "inhHost",
             COALESCE("inheritOwnersFromKubernetesClusters", FALSE) AS "inhK8s",
             COALESCE("inheritOwnersFromDockerHosts", FALSE) AS "inhDocker",
             COALESCE("inheritOwnersFromServices", FALSE) AS "inhSvc",
             COALESCE("inheritOwnersFromPodmanHosts", FALSE) AS "inhPodman""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern",
             FALSE AS "inhMon", FALSE AS "inhHost", FALSE AS "inhK8s",
             FALSE AS "inhDocker", FALSE AS "inhSvc", FALSE AS "inhPodman""#
    };

    let sql = format!(
        r#"SELECT "_id", "name", "criteria", COALESCE("notifyOwners", TRUE) AS "notifyOwners",
                  "{title}" AS "titlePattern",
                  "{desc}" AS "descPattern"
                  {extra_cols}
           FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ($2::uuid IS NULL OR "_id" = $2)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        title = spec.title_col,
        desc = spec.desc_col,
        table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(only)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.rule_table, e))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("apply_owner_rules._id", e))?,
        );
    }

    let sevs_by_rule = match spec.severity_join {
        Some((tbl, col)) => load_rule_join_sets(pool, tbl, spec.rule_fk, col, &rule_ids).await?,
        None => HashMap::new(),
    };
    let filter_labels_by_rule = load_rule_join_sets(
        pool,
        spec.label_filter_join,
        spec.rule_fk,
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = match spec.monitor_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "monitorId", &rule_ids).await?,
        None => HashMap::new(),
    };
    let mon_labels_by_rule = match spec.monitor_label_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "labelId", &rule_ids).await?,
        None => HashMap::new(),
    };
    // Creator's Teams are added as owners when the creator belongs to them (`CreatorTeams.pick`),
    // never used as a matching condition; Owning Teams (`IncidentOwnerRuleOwningTeam`) control
    // who may edit/delete the rule (`TeamOwnedRulePermission`), never whether the rule matches.
    let creator_teams_by_rule = match spec.creator_team_join {
        Some(tbl) => load_rule_join_vecs(pool, tbl, spec.rule_fk, "teamId", &rule_ids).await?,
        None => HashMap::new(),
    };

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("apply_owner_rules.rule_id", e))?;
        let notify: bool = row.try_get("notifyOwners").unwrap_or(true);
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            label_ids: filter_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("titlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("descPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        let mut inherits = [false; 6];
        for (slot, (column, ..)) in INHERITED_OWNER_SOURCES.iter().enumerate() {
            inherits[slot] = row.try_get::<bool, _>(*column).unwrap_or(false);
        }
        rules.push(OwnerRuleRow {
            id: rule_id,
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            notify,
            filter,
            creator_team_ids: creator_teams_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            inherits,
        });
    }
    Ok(rules)
}

/// One owner rule that matched a record, and everyone it adds: the people and teams it names,
/// the listed Creator's Teams the creator belongs to, and the owners of the resources it inherits
/// from, each once (Node's `OwnerRulePlanEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerRulePlanEntry {
    /// The rule.
    pub rule_id: Uuid,
    /// Its name, as the project wrote it ("" for none).
    pub rule_name: String,
    /// Whether the people and teams it adds are told (its Notify Owners).
    pub notify: bool,
    /// The people it adds: those it names, then those it inherits.
    pub user_ids: Vec<Uuid>,
    /// The teams it adds: those it names, then the creator's teams it picks, then those it inherits.
    pub team_ids: Vec<Uuid>,
    /// Of those teams, the ones it adds as the creator's team (`creatorTeamIds`).
    pub creator_team_ids: Vec<Uuid>,
}

/// What a record's owner rules will add, worked out before anything is written (Node's
/// `OwnerRulePlan`): each rule that matched, in the order they ran, and who it adds; and
/// everyone the rules add, each with whether they are told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRulePlan {
    /// At least one rule matched, whether or not it adds anyone.
    pub any_rule_matched: bool,
    /// The rules that matched and add something, in the order they ran, with whom each adds.
    pub entries: Vec<OwnerRulePlanEntry>,
    /// Everyone the rules add, and whether they are told.
    pub users_to_add: HashMap<Uuid, bool>,
    /// Every team the rules add, and whether it is told.
    pub teams_to_add: HashMap<Uuid, bool>,
}

/// Which of `rules` match `subject`, and whom each of them adds - read, never written. The
/// create and the change of a record ([`apply_owner_rules`]) and the create form's preview
/// ([`plan_owner_rules_for_subject`]) all go through here, so the preview says what the rules
/// do when the record is written.
async fn plan_owner_rules(
    pool: &PgPool,
    spec: &OwnerRuleTableSpec,
    rules: &[OwnerRuleRow],
    subject: &RuleSubject,
) -> Result<OwnerRulePlan, DomainError> {
    let mut plan = OwnerRulePlan::default();
    if rules.is_empty() {
        return Ok(plan);
    }
    let rule_ids: Vec<Uuid> = rules.iter().map(|rule| rule.id).collect();
    let rule_users = load_rule_join_vecs(
        pool,
        spec.owner_user_rule_join,
        spec.rule_fk,
        "userId",
        &rule_ids,
    )
    .await?;
    let rule_teams = load_rule_join_vecs(
        pool,
        spec.owner_team_rule_join,
        spec.rule_fk,
        "teamId",
        &rule_ids,
    )
    .await?;

    // Node's `OwnerRulePlanBuilder`: a single `inheritNotify` flag across all matched rules that
    // inherit from any source — inherited owners are notified when any matched rule that inherits
    // has `notifyOwners` enabled.
    let mut inherit_notify: Option<bool> = None;
    let mut inherited_sources = [false; 6];
    let mut matched: Vec<(&OwnerRuleRow, Vec<Uuid>)> = Vec::new();

    for rule in rules {
        if !matches_rule(pool, &rule.filter, subject).await? {
            continue;
        }
        plan.any_rule_matched = true;
        let notify = rule.notify;
        let named_users = rule_users.get(&rule.id).map_or(&[][..], Vec::as_slice);
        let named_teams = rule_teams.get(&rule.id).map_or(&[][..], Vec::as_slice);
        // `CreatorTeams.pick`: teams the rule lists that the creator is an accepted member of,
        // in the rule's order (empty when the event has no creator).
        let picked_creator_teams: Vec<Uuid> = if subject.created_by_user_id.is_some() {
            let mut picked = Vec::new();
            for &tid in &rule.creator_team_ids {
                if subject.creator_team_ids.contains(&tid) && !picked.contains(&tid) {
                    picked.push(tid);
                }
            }
            picked
        } else {
            Vec::new()
        };
        let rule_inherits_any = rule.inherits.iter().any(|&v| v);
        if rule_inherits_any {
            inherit_notify = Some(inherit_notify.unwrap_or(false) || notify);
            for (slot, &inherits) in rule.inherits.iter().enumerate() {
                if inherits {
                    inherited_sources[slot] = true;
                }
            }
        }
        let adds_something = !named_users.is_empty()
            || !named_teams.is_empty()
            || !rule.creator_team_ids.is_empty()
            || rule_inherits_any;
        if !adds_something {
            continue;
        }
        for &uid in named_users {
            plan.users_to_add
                .entry(uid)
                .and_modify(|n| *n |= notify)
                .or_insert(notify);
        }
        for &tid in named_teams.iter().chain(picked_creator_teams.iter()) {
            plan.teams_to_add
                .entry(tid)
                .and_modify(|n| *n |= notify)
                .or_insert(notify);
        }
        matched.push((rule, picked_creator_teams));
    }

    // Who owns the record's resources, for the sources a matching rule inherits from.
    let monitor_ids: Vec<Uuid> = subject.monitors.iter().map(|m| m.id).collect();
    let source_ids: [&[Uuid]; 6] = [
        &monitor_ids,
        &subject.host_ids,
        &subject.k8s_cluster_ids,
        &subject.docker_host_ids,
        &subject.podman_host_ids,
        &subject.service_ids,
    ];
    let notify_inherited = inherit_notify.unwrap_or(false);
    let mut inherited: [(Vec<Uuid>, Vec<Uuid>); 6] = Default::default();
    for (slot, (_, user_tbl, team_tbl, fk_col)) in INHERITED_OWNER_SOURCES.iter().enumerate() {
        if !inherited_sources[slot] {
            continue;
        }
        let ids = source_ids[slot];
        if ids.is_empty() {
            continue;
        }
        let inh_users: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "userId"
               FROM "{user_tbl}"
               WHERE "projectId" = $1 AND "{fk_col}" = ANY($2) AND "deletedAt" IS NULL"#
        )))
        .bind(subject.project_id)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(user_tbl, e))?;
        for &uid in &inh_users {
            plan.users_to_add
                .entry(uid)
                .and_modify(|n| *n |= notify_inherited)
                .or_insert(notify_inherited);
        }
        let inh_teams: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "teamId"
               FROM "{team_tbl}"
               WHERE "projectId" = $1 AND "{fk_col}" = ANY($2) AND "deletedAt" IS NULL"#
        )))
        .bind(subject.project_id)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(team_tbl, e))?;
        for &tid in &inh_teams {
            plan.teams_to_add
                .entry(tid)
                .and_modify(|n| *n |= notify_inherited)
                .or_insert(notify_inherited);
        }
        inherited[slot] = (inh_users, inh_teams);
    }

    for (rule, picked_creator_teams) in matched {
        let mut user_ids: Vec<Uuid> = Vec::new();
        let mut team_ids: Vec<Uuid> = Vec::new();
        let push = |ids: &mut Vec<Uuid>, id: Uuid| {
            if !ids.contains(&id) {
                ids.push(id);
            }
        };
        for &uid in rule_users.get(&rule.id).map_or(&[][..], Vec::as_slice) {
            push(&mut user_ids, uid);
        }
        for &tid in rule_teams.get(&rule.id).map_or(&[][..], Vec::as_slice) {
            push(&mut team_ids, tid);
        }
        for &tid in &picked_creator_teams {
            push(&mut team_ids, tid);
        }
        for (slot, inherits) in rule.inherits.iter().enumerate() {
            if !*inherits {
                continue;
            }
            for &uid in &inherited[slot].0 {
                push(&mut user_ids, uid);
            }
            for &tid in &inherited[slot].1 {
                push(&mut team_ids, tid);
            }
        }
        plan.entries.push(OwnerRulePlanEntry {
            rule_id: rule.id,
            rule_name: rule.name.clone(),
            notify: rule.notify,
            user_ids,
            team_ids,
            creator_team_ids: picked_creator_teams,
        });
    }
    Ok(plan)
}

/// What the project's enabled `*OwnerRule` rules of `kind` would add to `subject`, a record not
/// written yet (the one a create form holds), worked out by the plan [`apply_owner_rules`]
/// carries out - and nothing written.
pub async fn plan_owner_rules_for_subject(
    pool: &PgPool,
    kind: RuleRecordKind,
    subject: &RuleSubject,
) -> Result<OwnerRulePlan, DomainError> {
    let spec = OwnerRuleTableSpec::for_kind(kind);
    let rules = load_owner_rules(pool, &spec, subject.project_id, None).await?;
    plan_owner_rules(pool, &spec, &rules, subject).await
}

/// Evaluates all enabled `*OwnerRule` rules for `record_id` and adds matching owner users
/// and teams through `service` (honoring `notifyOwners` and resource owner inheritance).
pub async fn apply_owner_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let rules = RuleApplication::on_create();
    let record = (project_id, record_id);
    let outcome = apply_chosen_owner_rules(pool, service, kind, record, &rules).await?;
    Ok(outcome.added)
}

/// [`apply_owner_rules`], of the rules `chosen` names: whether one matched, and how many owners
/// the record gained.
pub(crate) async fn apply_chosen_owner_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    chosen: &RuleApplication,
) -> Result<RuleOutcome, DomainError> {
    let mut outcome = RuleOutcome::default();
    let spec = OwnerRuleTableSpec::for_kind(kind);
    let rules = load_owner_rules(pool, &spec, project_id, chosen.only).await?;
    if rules.is_empty() {
        return Ok(outcome);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(outcome);
    };

    let OwnerRulePlan {
        any_rule_matched,
        entries: _,
        users_to_add,
        teams_to_add,
    } = plan_owner_rules(pool, &spec, &rules, &subject).await?;
    outcome.matched = any_rule_matched;

    if users_to_add.is_empty() && teams_to_add.is_empty() {
        return Ok(outcome);
    }

    let written_as = chosen
        .written_as
        .clone()
        .unwrap_or_else(InteractionProps::root);
    let tells = |asked: Option<&bool>| chosen.may_tell_owners && asked.copied().unwrap_or(true);

    // Add owner teams (only existing teams in this project not already assigned).
    if !teams_to_add.is_empty() {
        let existing_teams: HashSet<Uuid> =
            sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                r#"SELECT "teamId"
                   FROM "{tbl}"
                   WHERE "{fk}" = $1 AND "deletedAt" IS NULL"#,
                tbl = spec.record_owner_team_table,
                fk = spec.record_fk,
            )))
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed(spec.record_owner_team_table, e))?
            .into_iter()
            .collect();
        let candidate_teams: Vec<Uuid> = teams_to_add
            .keys()
            .copied()
            .filter(|tid| !existing_teams.contains(tid))
            .collect();
        if !candidate_teams.is_empty() {
            let valid_teams: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "Team"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&candidate_teams)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("apply_owner_rules.valid_teams", e))?;
            if let Some(team_table) = ou_db_pg::metadata::find_table(spec.record_owner_team_table) {
                for tid in valid_teams {
                    let notify = tells(teams_to_add.get(&tid));
                    let mut row = Map::new();
                    row.insert("projectId".to_string(), json!(project_id.to_string()));
                    row.insert(spec.record_fk.to_string(), json!(record_id.to_string()));
                    row.insert("teamId".to_string(), json!(tid.to_string()));
                    row.insert("isOwnerNotified".to_string(), json!(!notify));
                    match service
                        .create(team_table, row, &written_as, Vec::new())
                        .await
                    {
                        Ok(_) => outcome.added += 1,
                        Err(err) => {
                            outcome.has_failed = true;
                            tracing::warn!(
                                table = spec.record_owner_team_table,
                                record_id = %record_id,
                                team_id = %tid,
                                error = %err,
                                "Failed adding rule-matched owner team"
                            );
                        }
                    }
                }
            }
        }
    }

    // Add owner users (only accepted project members not already assigned).
    if !users_to_add.is_empty() {
        let existing_users: HashSet<Uuid> =
            sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                r#"SELECT "userId"
                   FROM "{tbl}"
                   WHERE "{fk}" = $1 AND "deletedAt" IS NULL"#,
                tbl = spec.record_owner_user_table,
                fk = spec.record_fk,
            )))
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed(spec.record_owner_user_table, e))?
            .into_iter()
            .collect();
        let candidate_users: Vec<Uuid> = users_to_add
            .keys()
            .copied()
            .filter(|uid| !existing_users.contains(uid))
            .collect();
        if !candidate_users.is_empty() {
            let valid_users: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "userId"
                   FROM "TeamMember"
                   WHERE "projectId" = $1
                     AND "userId" = ANY($2)
                     AND "hasAcceptedInvitation" = TRUE
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&candidate_users)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("apply_owner_rules.valid_users", e))?;
            if let Some(user_table) = ou_db_pg::metadata::find_table(spec.record_owner_user_table) {
                for uid in valid_users {
                    let notify = tells(users_to_add.get(&uid));
                    let mut row = Map::new();
                    row.insert("projectId".to_string(), json!(project_id.to_string()));
                    row.insert(spec.record_fk.to_string(), json!(record_id.to_string()));
                    row.insert("userId".to_string(), json!(uid.to_string()));
                    row.insert("isOwnerNotified".to_string(), json!(!notify));
                    match service
                        .create(user_table, row, &written_as, Vec::new())
                        .await
                    {
                        Ok(_) => outcome.added += 1,
                        Err(err) => {
                            outcome.has_failed = true;
                            tracing::warn!(
                                table = spec.record_owner_user_table,
                                record_id = %record_id,
                                user_id = %uid,
                                error = %err,
                                "Failed adding rule-matched owner user"
                            );
                        }
                    }
                }
            }
        }
    }

    Ok(outcome)
}

// ============================================================================
// 3. Runbook Rule Engine
// ============================================================================

/// Evaluates enabled `RunbookRule` rows for `kind` (`Incident`, `Alert`, `ScheduledMaintenance`),
/// creates `RunbookExecution` (`status = 'Scheduled'`, `triggerType = 'Rule'`), and enqueues
/// `Runbook:Execute` onto `ou_jobs` (`QueueName::Runbook`).
pub async fn apply_runbook_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let trigger_entity = match kind {
        RuleRecordKind::Incident => "Incident",
        RuleRecordKind::Alert => "Alert",
        RuleRecordKind::ScheduledMaintenance => "ScheduledMaintenance",
        RuleRecordKind::IncidentEpisode | RuleRecordKind::AlertEpisode => return Ok(0),
    };

    let rows = sqlx::query(
        r#"SELECT "_id", "criteria", "titlePattern", "descriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern"
           FROM "RunbookRule"
           WHERE "projectId" = $1
             AND "triggerEntityType" = $2
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(trigger_entity)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("RunbookRule", e))?;
    if rows.is_empty() {
        return Ok(0);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(0);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("RunbookRule._id", e))?,
        );
    }

    let runbooks_by_rule = load_rule_join_vecs(
        pool,
        "RunbookRuleRunbook",
        "runbookRuleId",
        "runbookId",
        &rule_ids,
    )
    .await?;
    let inc_sevs = load_rule_join_sets(
        pool,
        "RunbookRuleIncidentSeverity",
        "runbookRuleId",
        "incidentSeverityId",
        &rule_ids,
    )
    .await?;
    let alert_sevs = load_rule_join_sets(
        pool,
        "RunbookRuleAlertSeverity",
        "runbookRuleId",
        "alertSeverityId",
        &rule_ids,
    )
    .await?;
    let labels_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleLabel",
        "runbookRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleMonitor",
        "runbookRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleMonitorLabel",
        "runbookRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    let mut runbooks_to_start: Vec<Uuid> = Vec::new();
    let mut seen_runbooks: HashSet<Uuid> = HashSet::new();

    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("RunbookRule.rule_id", e))?;
        let Some(rb_ids) = runbooks_by_rule.get(&rule_id).filter(|v| !v.is_empty()) else {
            continue;
        };
        let severity_ids = match kind {
            RuleRecordKind::Incident => inc_sevs.get(&rule_id).cloned().unwrap_or_default(),
            RuleRecordKind::Alert => alert_sevs.get(&rule_id).cloned().unwrap_or_default(),
            _ => HashSet::new(),
        };
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids,
            label_ids: labels_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("titlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("descriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if !matches_rule(pool, &filter, &subject).await? {
            continue;
        }
        for &rb_id in rb_ids {
            if seen_runbooks.insert(rb_id) {
                runbooks_to_start.push(rb_id);
            }
        }
    }

    if runbooks_to_start.is_empty() {
        return Ok(0);
    }

    let active_runbooks: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name"
           FROM "Runbook"
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&runbooks_to_start)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("Runbook.lookup", e))?;

    let (inc_id, alert_id, maint_id) = match kind {
        RuleRecordKind::Incident => (Some(record_id), None, None),
        RuleRecordKind::Alert => (None, Some(record_id), None),
        RuleRecordKind::ScheduledMaintenance => (None, None, Some(record_id)),
        _ => (None, None, None),
    };

    let now = Utc::now();
    let mut started = 0usize;
    for (runbook_id, runbook_name) in active_runbooks {
        let exec_id = Uuid::new_v4();
        let snapshot_name: String = runbook_name.chars().take(100).collect();
        sqlx::query(
            r#"INSERT INTO "RunbookExecution"
               ("_id", "version", "projectId", "runbookId", "runbookNameSnapshot",
                "status", "incidentId", "alertId", "scheduledMaintenanceId",
                "triggerType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Scheduled', $5, $6, $7, 'Rule', 'System', $8, $8)"#,
        )
        .bind(exec_id)
        .bind(project_id)
        .bind(runbook_id)
        .bind(&snapshot_name)
        .bind(inc_id)
        .bind(alert_id)
        .bind(maint_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("RunbookExecution.insert", e))?;

        let enqueued_at = now.to_rfc3339();
        let payload = json!({
            "jobName": RUNBOOK_EXECUTION_JOB_NAME,
            "isScheduledRun": false,
            "dueAt": enqueued_at,
            "runbookExecutionId": exec_id.to_string(),
            "enqueuedAt": enqueued_at,
            "data": {
                "runbookExecutionId": exec_id.to_string(),
                "enqueuedAt": enqueued_at,
            },
        });
        let idempotency_key = format!("runbook-exec:{exec_id}");
        let queued = sqlx::query(
            r#"INSERT INTO "ou_jobs"
               ("queue", "payload", "status", "max_attempts", "idempotency_key", "available_at")
               VALUES ($1, $2, 'queued', 1, $3, NOW())
               ON CONFLICT DO NOTHING"#,
        )
        .bind(QueueName::Runbook.as_str())
        .bind(payload)
        .bind(&idempotency_key)
        .execute(pool)
        .await;
        count_enqueue(
            QueueName::Runbook.as_str(),
            Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
        );
        if let Err(err) = queued {
            tracing::warn!(
                runbook_execution_id = %exec_id,
                error = %err,
                "Failed enqueueing Runbook:Execute job onto ou_jobs (RunbookExecution row persisted)"
            );
        }
        started += 1;
    }

    Ok(started)
}

// ============================================================================
// 4. Incident SLA Rules & State Transitions
// ============================================================================

struct LoadedSlaRule {
    id: Uuid,
    name: String,
    order: i32,
    response_time_in_minutes: Option<i64>,
    resolution_time_in_minutes: Option<i64>,
    at_risk_threshold_in_percentage: Option<i32>,
    internal_note_reminder_interval_in_minutes: Option<i64>,
    public_note_reminder_interval_in_minutes: Option<i64>,
    filter: LegacyRuleFilter,
}

async fn find_matching_sla_rule(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<LoadedSlaRule>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "order", "responseTimeInMinutes", "resolutionTimeInMinutes",
                  "atRiskThresholdInPercentage", "internalNoteReminderIntervalInMinutes",
                  "publicNoteReminderIntervalInMinutes", "criteria",
                  "incidentTitlePattern", "incidentDescriptionPattern"
           FROM "IncidentSlaRule"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSlaRule", e))?;
    if rows.is_empty() {
        return Ok(None);
    }

    let Some(subject) =
        load_rule_subject(pool, RuleRecordKind::Incident, project_id, incident_id).await?
    else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("IncidentSlaRule._id", e))?,
        );
    }

    let sevs = load_rule_join_sets(
        pool,
        "IncidentSlaRuleIncidentSeverity",
        "incidentSlaRuleId",
        "incidentSeverityId",
        &rule_ids,
    )
    .await?;
    let labels = load_rule_join_sets(
        pool,
        "IncidentSlaRuleIncidentLabel",
        "incidentSlaRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons = load_rule_join_sets(
        pool,
        "IncidentSlaRuleMonitor",
        "incidentSlaRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels = load_rule_join_sets(
        pool,
        "IncidentSlaRuleMonitorLabel",
        "incidentSlaRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSlaRule.id", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&id).cloned().unwrap_or_default(),
            label_ids: labels.get(&id).cloned().unwrap_or_default(),
            monitor_ids: mons.get(&id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels.get(&id).cloned().unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("incidentTitlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("incidentDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if matches_rule(pool, &filter, &subject).await? {
            return Ok(Some(LoadedSlaRule {
                id,
                name: row.try_get("name").unwrap_or_default(),
                order: row.try_get("order").unwrap_or(1),
                response_time_in_minutes: row
                    .try_get::<Option<i32>, _>("responseTimeInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                resolution_time_in_minutes: row
                    .try_get::<Option<i32>, _>("resolutionTimeInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                at_risk_threshold_in_percentage: row
                    .try_get::<Option<i32>, _>("atRiskThresholdInPercentage")
                    .ok()
                    .flatten(),
                internal_note_reminder_interval_in_minutes: row
                    .try_get::<Option<i32>, _>("internalNoteReminderIntervalInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                public_note_reminder_interval_in_minutes: row
                    .try_get::<Option<i32>, _>("publicNoteReminderIntervalInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                filter,
            }));
        }
    }
    Ok(None)
}

/// Starts the first matching `IncidentSlaRule` on a newly created incident (idempotent).
pub async fn start_sla_for_incident(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<Uuid>, DomainError> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentSla"
           WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.existing", e))?;
    if existing.is_some() {
        return Ok(existing);
    }

    let Some(rule) = find_matching_sla_rule(pool, project_id, incident_id).await? else {
        return Ok(None);
    };

    let inc_times: Option<(Option<DateTime<Utc>>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "declaredAt", "createdAt"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("Incident.sla_times", e))?;
    let Some((declared_at, created_at)) = inc_times else {
        return Ok(None);
    };

    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    let tl_rows_raw: Vec<(Uuid, Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "incidentStateId", "startsAt"
           FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC NULLS LAST, "createdAt" ASC"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentStateTimeline.sla", e))?;

    let tl_rows: Vec<StateTimelineRow> = tl_rows_raw
        .into_iter()
        .filter_map(|(id, st_id, starts_at)| {
            let st_str = st_id.to_string();
            let is_created = states
                .iter()
                .any(|s| s.id.eq_ignore_ascii_case(&st_str) && s.is_created_state);
            Some(StateTimelineRow {
                id: id.to_string(),
                project_id: project_id.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: incident_id.to_string(),
                state_id: st_str,
                state_name: String::new(),
                is_created_state: is_created,
                is_resolved_state: false,
                starts_at: starts_at?,
                ends_at: None,
                deleted_at: None,
            })
        })
        .collect();

    let now = Utc::now();
    let start = IncidentSlaEngine::compute_start(
        declared_at,
        created_at,
        rule.response_time_in_minutes,
        rule.resolution_time_in_minutes,
        IncidentSlaEngine::get_responded_at(&tl_rows),
        IncidentSlaEngine::get_resolved_at(&tl_rows, &states),
        now,
    );

    let Some(sla_table) = ou_db_pg::metadata::find_table("IncidentSla") else {
        return Err(DomainError::Internal(
            "IncidentSla table not found in metadata.".to_string(),
        ));
    };

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("incidentId".to_string(), json!(incident_id.to_string()));
    data.insert("incidentSlaRuleId".to_string(), json!(rule.id.to_string()));
    data.insert(
        "slaStartedAt".to_string(),
        json!(start.sla_started_at.to_rfc3339()),
    );
    if let Some(d) = start.response_deadline {
        data.insert("responseDeadline".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.resolution_deadline {
        data.insert("resolutionDeadline".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.responded_at {
        data.insert("respondedAt".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.resolved_at {
        data.insert("resolvedAt".to_string(), json!(d.to_rfc3339()));
    }
    data.insert(
        "status".to_string(),
        serde_json::to_value(start.status).unwrap_or_else(|_| json!("On Track")),
    );

    let created = service
        .create(sla_table, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    Ok(created_id)
}

/// Updates open `IncidentSla` records when an incident changes state:
/// - sets `respondedAt` on the first transition out of the created state;
/// - sets `resolvedAt` and final `status` (`Met` / `Response Breached` / `Resolution Breached`)
///   when entering a resolved state (judged by state `order`).
pub async fn on_incident_state_changed_sla(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    new_state_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    let new_state_str = new_state_id.to_string();
    let is_created = states
        .iter()
        .any(|s| s.id.eq_ignore_ascii_case(&new_state_str) && s.is_created_state);
    let is_resolved = is_resolved_among(&states, &new_state_str);
    if is_created && !is_resolved {
        return Ok(());
    }

    let sla_rows = sqlx::query(
        r#"SELECT "_id", "incidentSlaRuleId", "slaStartedAt",
                  "responseDeadline", "resolutionDeadline",
                  "respondedAt", "resolvedAt", "status"
           FROM "IncidentSla"
           WHERE "projectId" = $1
             AND "incidentId" = $2
             AND "deletedAt" IS NULL
             AND "resolvedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.open_for_state_change", e))?;

    for row in sla_rows {
        let sla_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSla._id", e))?;
        let rule_id: Uuid = row
            .try_get("incidentSlaRuleId")
            .map_err(|e| pg_failed("IncidentSla.rule_id", e))?;
        let sla_started_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("slaStartedAt")
            .ok()
            .flatten()
            .unwrap_or(starts_at);
        let response_deadline: Option<DateTime<Utc>> =
            row.try_get("responseDeadline").ok().flatten();
        let resolution_deadline: Option<DateTime<Utc>> =
            row.try_get("resolutionDeadline").ok().flatten();
        let responded_at: Option<DateTime<Utc>> = row.try_get("respondedAt").ok().flatten();
        let status_str: String = row
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_else(|| "On Track".to_string());
        let status: IncidentSlaStatus =
            serde_json::from_value(Value::String(status_str)).unwrap_or(IncidentSlaStatus::OnTrack);

        let mut rec = IncidentSlaRecord {
            id: sla_id.to_string(),
            project_id: project_id.to_string(),
            incident_id: incident_id.to_string(),
            incident_sla_rule_id: rule_id.to_string(),
            sla_started_at,
            response_deadline,
            resolution_deadline,
            responded_at,
            resolved_at: None,
            status,
            last_internal_note_reminder_sent_at: None,
            last_public_note_reminder_sent_at: None,
            deleted_at: None,
        };

        let mut changed = false;
        if !is_created && IncidentSlaEngine::mark_responded(&mut rec, starts_at) {
            changed = true;
        }
        if is_resolved {
            IncidentSlaEngine::mark_resolved(&mut rec, starts_at);
            changed = true;
        }
        if !changed {
            continue;
        }
        let next_status = serde_json::to_value(rec.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "On Track".to_string());
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "respondedAt" = $2,
                   "resolvedAt" = $3,
                   "status" = $4,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sla_id)
        .bind(rec.responded_at)
        .bind(rec.resolved_at)
        .bind(&next_status)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("IncidentSla.update_state", e))?;
    }
    Ok(())
}

/// Recalculates open SLA deadlines when an incident's severity, labels, or monitors change
/// (or creates an SLA if none existed and a rule now matches).
pub async fn recalculate_sla_for_incident(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<(), DomainError> {
    let open_slas = sqlx::query(
        r#"SELECT "_id", "incidentSlaRuleId", "slaStartedAt",
                  "responseDeadline", "resolutionDeadline", "respondedAt", "status"
           FROM "IncidentSla"
           WHERE "projectId" = $1
             AND "incidentId" = $2
             AND "deletedAt" IS NULL
             AND "resolvedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.recalc_load", e))?;

    if open_slas.is_empty() {
        let _ = start_sla_for_incident(pool, service, project_id, incident_id).await?;
        return Ok(());
    }

    let Some(matched) = find_matching_sla_rule(pool, project_id, incident_id).await? else {
        return Ok(());
    };
    let rule_rec = IncidentSlaRuleRecord {
        id: matched.id.to_string(),
        project_id: project_id.to_string(),
        name: matched.name,
        order: matched.order,
        is_enabled: true,
        incident_severity_ids: matched
            .filter
            .severity_ids
            .iter()
            .map(Uuid::to_string)
            .collect(),
        monitor_ids: matched
            .filter
            .monitor_ids
            .iter()
            .map(Uuid::to_string)
            .collect(),
        label_ids: matched
            .filter
            .label_ids
            .iter()
            .map(Uuid::to_string)
            .collect(),
        response_time_in_minutes: matched.response_time_in_minutes,
        resolution_time_in_minutes: matched.resolution_time_in_minutes,
        at_risk_threshold_in_percentage: matched.at_risk_threshold_in_percentage,
        internal_note_reminder_interval_in_minutes: matched
            .internal_note_reminder_interval_in_minutes,
        public_note_reminder_interval_in_minutes: matched.public_note_reminder_interval_in_minutes,
    };

    for row in open_slas {
        let sla_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSla.recalc._id", e))?;
        let current_rule_id: Uuid = row
            .try_get("incidentSlaRuleId")
            .map_err(|e| pg_failed("IncidentSla.recalc.rule_id", e))?;
        let sla_started_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("slaStartedAt")
            .ok()
            .flatten()
            .unwrap_or_else(Utc::now);
        let mut sla = IncidentSlaRecord {
            id: sla_id.to_string(),
            project_id: project_id.to_string(),
            incident_id: incident_id.to_string(),
            incident_sla_rule_id: current_rule_id.to_string(),
            sla_started_at,
            response_deadline: row.try_get("responseDeadline").ok().flatten(),
            resolution_deadline: row.try_get("resolutionDeadline").ok().flatten(),
            responded_at: row.try_get("respondedAt").ok().flatten(),
            resolved_at: None,
            status: IncidentSlaStatus::OnTrack,
            last_internal_note_reminder_sent_at: None,
            last_public_note_reminder_sent_at: None,
            deleted_at: None,
        };
        if IncidentSlaEngine::recalculate_deadlines(&mut sla, &rule_rec) {
            sqlx::query(
                r#"UPDATE "IncidentSla"
                   SET "incidentSlaRuleId" = $2,
                       "responseDeadline" = $3,
                       "resolutionDeadline" = $4,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(sla_id)
            .bind(matched.id)
            .bind(sla.response_deadline)
            .bind(sla.resolution_deadline)
            .execute(pool)
            .await
            .map_err(|e| pg_failed("IncidentSla.recalc_update", e))?;
        }
    }
    Ok(())
}

// ============================================================================
// 5. Alert-to-Incident Rule Engine (`AlertIncidentRuleEngineService`)
// ============================================================================

/// Outcome of evaluating `AlertIncidentRule` rows for an alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertIncidentRuleResult {
    NoRuleMatched,
    AlreadyLinked,
    Resolved,
    Waiting(DateTime<Utc>),
    LinkedToExistingIncident(Uuid),
    DeclaredIncident(Uuid),
}

/// Evaluates `AlertIncidentRule` rows for `alert_id` in ascending `(order, createdAt)` order.
///
/// - If the alert is already linked or resolved, clears `nextIncidentRuleCheckAt`.
/// - If the first matching rule has `declareAfterInMinutes > 0` and wait has not elapsed,
///   schedules `Alert.nextIncidentRuleCheckAt` and returns [`AlertIncidentRuleResult::Waiting`].
/// - Otherwise either groups into an existing open incident (when `groupAlertsIntoExistingIncident`)
///   or declares a new `Incident` through `service` (full hooks, number, timeline, owners, link).
pub async fn evaluate_alert_incident_rules(
    pool: &PgPool,
    service: &PgService,
    encryption_secret: &str,
    project_id: Uuid,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    // 1. Skip if already linked to any incident.
    let already_linked: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "IncidentAlert"
               WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_one(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.already_linked", e))?;
    if already_linked {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::AlreadyLinked);
    }

    // 2. Load alert basics and verify not resolved (by state order!).
    let alert_row = sqlx::query(
        r#"SELECT "title", "description", "monitorId", "alertSeverityId",
                  "currentAlertStateId", COALESCE("isPrivate", FALSE) AS "isPrivate",
                  "createdAt", "alertNumber", "alertNumberWithPrefix"
           FROM "Alert"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.load_alert", e))?;
    let Some(alert_row) = alert_row else {
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    let current_state_id: Uuid = alert_row
        .try_get("currentAlertStateId")
        .map_err(|e| pg_failed("AlertIncidentRule.currentAlertStateId", e))?;
    let alert_states = load_state_definitions(pool, "AlertState", project_id).await?;
    if is_resolved_among(&alert_states, &current_state_id.to_string()) {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::Resolved);
    }

    // 3. Load enabled AlertIncidentRule rows in priority order.
    let rules = sqlx::query(
        r#"SELECT "_id", "name", "criteria",
                  "alertTitlePattern", "alertDescriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern",
                  "incidentSeverityId",
                  COALESCE("declareAfterInMinutes", 0) AS "declareAfterInMinutes",
                  COALESCE("showIncidentOnStatusPage", TRUE) AS "showIncidentOnStatusPage",
                  COALESCE("groupAlertsIntoExistingIncident", FALSE) AS "groupAlertsIntoExistingIncident",
                  COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                  COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                  COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                  COALESCE("groupByAlertTitle", FALSE) AS "groupByAlertTitle",
                  COALESCE("groupByAlertLabels", FALSE) AS "groupByAlertLabels",
                  COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                  COALESCE("enableGroupingTimeWindow", TRUE) AS "enableGroupingTimeWindow",
                  "groupingTimeWindowMinutes"
           FROM "AlertIncidentRule"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.list", e))?;

    if rules.is_empty() {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    }

    let Some(subject) =
        load_rule_subject(pool, RuleRecordKind::Alert, project_id, alert_id).await?
    else {
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    let mut rule_ids = Vec::with_capacity(rules.len());
    for row in &rules {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("AlertIncidentRule._id", e))?,
        );
    }
    let sevs = load_rule_join_sets(
        pool,
        "AlertIncidentRuleAlertSeverity",
        "alertIncidentRuleId",
        "alertSeverityId",
        &rule_ids,
    )
    .await?;
    let labels = load_rule_join_sets(
        pool,
        "AlertIncidentRuleAlertLabel",
        "alertIncidentRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons = load_rule_join_sets(
        pool,
        "AlertIncidentRuleMonitor",
        "alertIncidentRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels = load_rule_join_sets(
        pool,
        "AlertIncidentRuleMonitorLabel",
        "alertIncidentRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    let mut matched_row = None;
    for row in rules {
        let rid: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("AlertIncidentRule.rid", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&rid).cloned().unwrap_or_default(),
            label_ids: labels.get(&rid).cloned().unwrap_or_default(),
            monitor_ids: mons.get(&rid).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels.get(&rid).cloned().unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("alertTitlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("alertDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if matches_rule(pool, &filter, &subject).await? {
            matched_row = Some(row);
            break;
        }
    }

    let Some(rule) = matched_row else {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    let rule_id: Uuid = rule
        .try_get("_id")
        .map_err(|e| pg_failed("AlertIncidentRule.matched._id", e))?;
    let rule_name: String = rule.try_get("name").unwrap_or_default();
    let declare_after_mins: i32 = rule.try_get("declareAfterInMinutes").unwrap_or(0).max(0);
    let alert_created_at: DateTime<Utc> = alert_row
        .try_get("createdAt")
        .map_err(|e| pg_failed("AlertIncidentRule.createdAt", e))?;

    if declare_after_mins > 0 {
        let declare_at = alert_created_at + Duration::minutes(i64::from(declare_after_mins));
        if now < declare_at {
            sqlx::query(
                r#"UPDATE "Alert"
                   SET "nextIncidentRuleCheckAt" = $2,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .bind(declare_at)
            .execute(pool)
            .await
            .map_err(|e| pg_failed("AlertIncidentRule.schedule_wait", e))?;
            return Ok(AlertIncidentRuleResult::Waiting(declare_at));
        }
    }

    let title: String = alert_row
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Alert".to_string());
    let description: Option<String> = alert_row.try_get("description").ok().flatten();
    let is_private: bool = alert_row.try_get("isPrivate").unwrap_or(false);
    let monitor_id: Option<Uuid> = alert_row.try_get("monitorId").ok().flatten();
    let alert_severity_id: Option<Uuid> = alert_row.try_get("alertSeverityId").ok().flatten();
    let show_on_status: bool = rule.try_get("showIncidentOnStatusPage").unwrap_or(true);
    let group_into_existing: bool = rule
        .try_get("groupAlertsIntoExistingIncident")
        .unwrap_or(false);

    let effective_secret = if encryption_secret.is_empty() {
        service.encryption_secret()
    } else {
        encryption_secret
    };

    // Build alert-incident grouping key if grouping is enabled on this rule.
    let (store_key, match_keys, lock_key) = if group_into_existing {
        let mut parts: Vec<String> = Vec::new();
        if rule.try_get::<bool, _>("groupByMonitor").unwrap_or(false) {
            if let Some(mid) = monitor_id {
                parts.push(format!("monitor:{}", mid.to_string().to_lowercase()));
            }
        }
        if rule
            .try_get::<bool, _>("groupByAffectedResource")
            .unwrap_or(false)
        {
            if let Some(res_part) = first_affected_resource_part(&subject) {
                parts.push(res_part);
            }
        }
        if rule.try_get::<bool, _>("groupBySeverity").unwrap_or(false) {
            if let Some(sev) = alert_severity_id {
                parts.push(format!("severity:{}", sev.to_string().to_lowercase()));
            }
        }
        if rule
            .try_get::<bool, _>("groupByAlertTitle")
            .unwrap_or(false)
        {
            parts.push(EpisodeGroupingKey::get_title_part(&title));
        }
        if rule
            .try_get::<bool, _>("groupByAlertLabels")
            .unwrap_or(false)
        {
            let mut l: Vec<String> = subject
                .label_ids
                .iter()
                .map(|u| u.to_string().to_lowercase())
                .collect();
            l.sort();
            if !l.is_empty() {
                parts.push(format!("alertLabels:{}", l.join(",")));
            }
        }
        if rule
            .try_get::<bool, _>("groupByMonitorLabels")
            .unwrap_or(false)
        {
            let mut ml: Vec<String> = subject
                .monitors
                .iter()
                .flat_map(|m| m.label_ids.iter().map(|u| u.to_string().to_lowercase()))
                .collect();
            ml.sort();
            ml.dedup();
            if !ml.is_empty() {
                parts.push(format!("monitorLabels:{}", ml.join(",")));
            }
        }
        let raw_key = if parts.is_empty() {
            format!("rule:{}", rule_id.to_string().to_lowercase())
        } else {
            parts.join("|")
        };
        let (sk, mks) = EpisodeGroupingKey::keys_for_record(
            &raw_key,
            effective_secret,
            &project_id.to_string().to_lowercase(),
            &title,
            is_private,
        );
        (
            Some(sk),
            mks,
            Some(format!("{project_id}-{rule_id}-{raw_key}")),
        )
    } else {
        (None, Vec::new(), None)
    };

    // Serialize concurrent alerts matching the same grouping key across replicas.
    let mut lock_tx = if let Some(ref lk) = lock_key {
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| pg_failed("AlertIncidentRule.lock_begin", e))?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(advisory_lock_key("AlertIncidentRuleGrouping", lk))
            .execute(&mut *tx)
            .await
            .map_err(|e| pg_failed("AlertIncidentRule.lock", e))?;
        Some(tx)
    } else {
        None
    };

    // Re-check link status under lock.
    if lock_tx.is_some() {
        let linked_now: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "IncidentAlert"
                   WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(alert_id)
        .fetch_one(pool)
        .await
        .map_err(|e| pg_failed("AlertIncidentRule.recheck_linked", e))?;
        if linked_now {
            drop(lock_tx.take());
            clear_next_incident_rule_check(pool, alert_id).await?;
            return Ok(AlertIncidentRuleResult::AlreadyLinked);
        }
    }

    // Try linking to an existing open incident created by this rule when grouping is enabled.
    if group_into_existing && !match_keys.is_empty() {
        let enable_window: bool = rule.try_get("enableGroupingTimeWindow").unwrap_or(true);
        let window_mins: i64 = i64::from(
            rule.try_get::<Option<i32>, _>("groupingTimeWindowMinutes")
                .ok()
                .flatten()
                .filter(|&m| m > 0)
                .unwrap_or(DEFAULT_ALERT_INCIDENT_GROUPING_WINDOW_MINUTES as i32),
        );
        let cutoff = enable_window.then(|| now - Duration::minutes(window_mins));
        let inc_states = load_state_definitions(pool, "IncidentState", project_id).await?;
        let unresolved_inc_state_ids: Vec<Uuid> = inc_states
            .iter()
            .filter(|s| !is_resolved_among(&inc_states, &s.id))
            .filter_map(|s| Uuid::parse_str(&s.id).ok())
            .collect();

        if !unresolved_inc_state_ids.is_empty() {
            let existing_inc: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "Incident"
                   WHERE "projectId" = $1
                     AND "alertIncidentRuleId" = $2
                     AND "alertIncidentGroupingKey" = ANY($3)
                     AND "currentIncidentStateId" = ANY($4)
                     AND "deletedAt" IS NULL
                     AND ($5::timestamptz IS NULL OR COALESCE("lastAlertLinkedAt", "createdAt") >= $5)
                   ORDER BY COALESCE("lastAlertLinkedAt", "createdAt") DESC
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(rule_id)
            .bind(&match_keys)
            .bind(&unresolved_inc_state_ids)
            .bind(cutoff)
            .fetch_optional(pool)
            .await
            .map_err(|e| pg_failed("AlertIncidentRule.find_existing_incident", e))?;

            if let Some(existing_inc_id) = existing_inc {
                // Release advisory lock before calling PgService (safe on small pools).
                drop(lock_tx.take());
                if let Some(link_table) = ou_db_pg::metadata::find_table("IncidentAlert") {
                    let mut link = Map::new();
                    link.insert("projectId".to_string(), json!(project_id.to_string()));
                    link.insert("incidentId".to_string(), json!(existing_inc_id.to_string()));
                    link.insert("alertId".to_string(), json!(alert_id.to_string()));
                    service
                        .create_with(link_table, CreateBy::new(link, InteractionProps::root()))
                        .await
                        .map_err(|e| DomainError::Internal(e.to_string()))?;
                }
                sqlx::query(
                    r#"UPDATE "Incident"
                       SET "lastAlertLinkedAt" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(existing_inc_id)
                .bind(now)
                .execute(pool)
                .await
                .map_err(|e| pg_failed("AlertIncidentRule.bump_last_alert_linked", e))?;
                clear_next_incident_rule_check(pool, alert_id).await?;
                return Ok(AlertIncidentRuleResult::LinkedToExistingIncident(
                    existing_inc_id,
                ));
            }
        }
    }

    // Resolve target incident severity: rule's severity -> matched order -> first project severity.
    let rule_sev: Option<Uuid> = rule.try_get("incidentSeverityId").ok().flatten();
    let target_sev = match rule_sev {
        Some(s) => Some(s),
        None => resolve_fallback_incident_severity(pool, project_id, alert_severity_id).await?,
    };
    let Some(inc_severity_id) = target_sev else {
        drop(lock_tx.take());
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    // Collect non-archived alert labels to copy onto the declared incident.
    let label_ids_vec: Vec<Uuid> = subject.label_ids.iter().copied().collect();
    let active_labels: Vec<Uuid> = if label_ids_vec.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "Label"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE"#,
        )
        .bind(project_id)
        .bind(&label_ids_vec)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("AlertIncidentRule.labels", e))?
    };

    let Some(inc_table) = ou_db_pg::metadata::find_table("Incident") else {
        return Err(DomainError::Internal(
            "Incident table not found in metadata.".to_string(),
        ));
    };

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("title".to_string(), json!(title));
    if let Some(desc) = description.filter(|d| !d.is_empty()) {
        data.insert("description".to_string(), json!(desc));
    }
    data.insert(
        "incidentSeverityId".to_string(),
        json!(inc_severity_id.to_string()),
    );
    data.insert("isPrivate".to_string(), json!(is_private));
    data.insert(
        "isVisibleOnStatusPage".to_string(),
        json!(!is_private && show_on_status),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
        json!(!is_private && show_on_status),
    );
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    data.insert("declaredAt".to_string(), json!(now.to_rfc3339()));
    data.insert(
        "alertIncidentRuleId".to_string(),
        json!(rule_id.to_string()),
    );
    if let Some(sk) = store_key {
        data.insert("alertIncidentGroupingKey".to_string(), json!(sk));
    }
    data.insert("lastAlertLinkedAt".to_string(), json!(now.to_rfc3339()));
    data.insert(
        "rootCause".to_string(),
        json!(format!(
            "Incident automatically declared by alert incident rule \"{rule_name}\"."
        )),
    );
    if let Some(mid) = monitor_id {
        data.insert("monitors".to_string(), json!([{"_id": mid.to_string()}]));
    }
    if !active_labels.is_empty() {
        data.insert(
            "labels".to_string(),
            Value::Array(
                active_labels
                    .iter()
                    .map(|id| json!({"_id": id.to_string()}))
                    .collect(),
            ),
        );
    }
    for (col, ids) in [
        ("hosts", &subject.host_ids),
        ("kubernetesClusters", &subject.k8s_cluster_ids),
        ("dockerHosts", &subject.docker_host_ids),
        ("podmanHosts", &subject.podman_host_ids),
        ("services", &subject.service_ids),
    ] {
        if !ids.is_empty() {
            data.insert(
                col.to_string(),
                Value::Array(
                    ids.iter()
                        .map(|id| json!({"_id": id.to_string()}))
                        .collect(),
                ),
            );
        }
    }

    let mut create_by = CreateBy::new(data, InteractionProps::root());
    create_by
        .misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id.to_string()]));
    create_by
        .misc_data_props
        .insert("carryOverAlertOwners".to_string(), json!(true));
    // Named in the incident's "Declared from 1 alert" entry, and so in its channels.
    create_by.misc_data_props.insert(
        crate::hooks::DECLARED_BY_ALERT_INCIDENT_RULE_KEY.to_string(),
        json!(rule_name.as_str()),
    );

    // Release advisory lock before full PgService::create pipeline (prevents pool starvation on small pools).
    drop(lock_tx.take());

    let created = service
        .create_with(inc_table, create_by)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    clear_next_incident_rule_check(pool, alert_id).await?;

    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| DomainError::Internal("Declared incident missing _id".to_string()))?;
    Ok(AlertIncidentRuleResult::DeclaredIncident(created_id))
}

fn first_affected_resource_part(subject: &RuleSubject) -> Option<String> {
    if let Some(id) = subject.host_ids.first() {
        return Some(format!("host:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.k8s_cluster_ids.first() {
        return Some(format!("k8s:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.docker_host_ids.first() {
        return Some(format!("docker:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.podman_host_ids.first() {
        return Some(format!("podman:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.service_ids.first() {
        return Some(format!("service:{}", id.to_string().to_lowercase()));
    }
    None
}

async fn resolve_fallback_incident_severity(
    pool: &PgPool,
    project_id: Uuid,
    alert_severity_id: Option<Uuid>,
) -> Result<Option<Uuid>, DomainError> {
    let inc_sevs: Vec<(Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT "_id", "name", COALESCE("order", 1)
           FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSeverity.fallback", e))?;

    if inc_sevs.is_empty() {
        return Ok(None);
    }
    if let Some(asev_id) = alert_severity_id {
        let asev: Option<(String, i32)> = sqlx::query_as(
            r#"SELECT "name", COALESCE("order", 1)
               FROM "AlertSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(asev_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| pg_failed("AlertSeverity.lookup", e))?;
        if let Some((aname, aorder)) = asev {
            if let Some((id, _, _)) = inc_sevs
                .iter()
                .find(|(_, name, _)| name.eq_ignore_ascii_case(&aname))
            {
                return Ok(Some(*id));
            }
            if let Some((id, _, _)) = inc_sevs.iter().find(|(_, _, ord)| *ord == aorder) {
                return Ok(Some(*id));
            }
        }
    }
    Ok(inc_sevs.first().map(|(id, _, _)| *id))
}

async fn clear_next_incident_rule_check(pool: &PgPool, alert_id: Uuid) -> Result<(), DomainError> {
    sqlx::query(
        r#"UPDATE "Alert"
           SET "nextIncidentRuleCheckAt" = NULL, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "nextIncidentRuleCheckAt" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("Alert.clear_next_incident_rule_check", e))?;
    Ok(())
}

// ============================================================================
// 6. Unresolved Reminder Rules (`*ReminderRuleService`)
// ============================================================================

/// Which record family a reminder rule governs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderRecordKind {
    Incident,
    Alert,
    ScheduledMaintenance,
}

/// First matching enabled reminder rule for a record.
#[derive(Debug, Clone)]
pub struct MatchedReminderRule {
    pub id: Uuid,
    pub interval_minutes: i64,
    pub stop_on_state: String,
    pub remind_while_scheduled: bool,
    pub reminder_target: String,
    pub reminder_message: Option<String>,
}

/// State metadata for order-based stop-state evaluation.
#[derive(Debug, Clone)]
pub struct OrderedStateRow {
    pub id: Uuid,
    pub order: i32,
    pub is_created: bool,
    pub is_acknowledged: bool,
    pub is_resolved: bool,
    pub is_scheduled: bool,
    pub is_ongoing: bool,
    pub is_ended: bool,
}

/// Loads all non-deleted states for `state_table` in ascending `(order, createdAt)` order.
pub async fn load_state_definitions(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Result<Vec<StateDefinition>, DomainError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "name", "order",
                  COALESCE("isCreatedState", FALSE) AS "isCreatedState",
                  COALESCE("isAcknowledgedState", FALSE) AS "isAcknowledgedState",
                  COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(state_table, e))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| pg_failed("state._id", e))?;
        let order: Option<i32> = row
            .try_get::<Option<i16>, _>("order")
            .ok()
            .flatten()
            .map(i32::from)
            .or_else(|| row.try_get::<Option<i32>, _>("order").ok().flatten());
        out.push(StateDefinition {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").unwrap_or_default(),
            order,
            is_created_state: row.try_get("isCreatedState").unwrap_or(false),
            is_acknowledged_state: row.try_get("isAcknowledgedState").unwrap_or(false),
            is_resolved_state: row.try_get("isResolvedState").unwrap_or(false),
        });
    }
    Ok(out)
}

/// Loads scheduled maintenance states in ascending `(order, createdAt)` order.
pub async fn load_maintenance_states(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<OrderedStateRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "order",
                  COALESCE("isScheduledState", FALSE) AS "isScheduledState",
                  COALESCE("isOngoingState", FALSE) AS "isOngoingState",
                  COALESCE("isEndedState", FALSE) AS "isEndedState",
                  COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("ScheduledMaintenanceState", e))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("maint_state._id", e))?;
        let order: i32 = row
            .try_get::<i16, _>("order")
            .map(i32::from)
            .or_else(|_| row.try_get::<i32, _>("order"))
            .unwrap_or(0);
        out.push(OrderedStateRow {
            id,
            order,
            is_created: false,
            is_acknowledged: false,
            is_resolved: row.try_get("isResolvedState").unwrap_or(false),
            is_scheduled: row.try_get("isScheduledState").unwrap_or(false),
            is_ongoing: row.try_get("isOngoingState").unwrap_or(false),
            is_ended: row.try_get("isEndedState").unwrap_or(false),
        });
    }
    Ok(out)
}

/// Returns whether `current_state_id` has reached or passed `stop_on_state` by state `order`.
pub async fn has_reached_reminder_stop_state(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    current_state_id: Uuid,
    stop_on_state: &str,
) -> Result<bool, DomainError> {
    let stop_lower = stop_on_state.trim().to_ascii_lowercase();
    match kind {
        ReminderRecordKind::Incident | ReminderRecordKind::Alert => {
            let state_table = match kind {
                ReminderRecordKind::Incident => "IncidentState",
                ReminderRecordKind::Alert => "AlertState",
                _ => "IncidentState",
            };
            let states = load_state_definitions(pool, state_table, project_id).await?;
            let id_str = current_state_id.to_string();
            if stop_lower == "acknowledged" {
                Ok(is_acknowledged_among(&states, &id_str) || is_resolved_among(&states, &id_str))
            } else {
                Ok(is_resolved_among(&states, &id_str))
            }
        }
        ReminderRecordKind::ScheduledMaintenance => {
            let states = load_maintenance_states(pool, project_id).await?;
            let Some(current) = states.iter().find(|s| s.id == current_state_id) else {
                return Ok(false);
            };
            let threshold_order = match stop_lower.as_str() {
                "ongoing" => states.iter().find(|s| s.is_ongoing).map(|s| s.order),
                "ended" => states.iter().find(|s| s.is_ended).map(|s| s.order),
                _ => states
                    .iter()
                    .find(|s| s.is_resolved)
                    .or_else(|| states.iter().find(|s| s.is_ended))
                    .map(|s| s.order),
            };
            Ok(match threshold_order {
                Some(ord) => current.order >= ord,
                None => current.is_resolved || current.is_ended,
            })
        }
    }
}

/// Finds the first matching enabled reminder rule (`order ASC, createdAt ASC`) for `record_id`.
pub async fn find_matching_reminder_rule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<MatchedReminderRule>, DomainError> {
    let (rule_table, rule_fk, sev_join, label_join, extra_cols, subject_kind) = match kind {
        ReminderRecordKind::Incident => (
            "IncidentReminderRule",
            "incidentReminderRuleId",
            Some(("IncidentReminderRuleIncidentSeverity", "incidentSeverityId")),
            "IncidentReminderRuleLabel",
            r#"FALSE AS "remindWhileScheduled",
               COALESCE("reminderTarget", 'OwnersAndWorkspaceChannels') AS "reminderTarget",
               "reminderMessage""#,
            RuleRecordKind::Incident,
        ),
        ReminderRecordKind::Alert => (
            "AlertReminderRule",
            "alertReminderRuleId",
            Some(("AlertReminderRuleAlertSeverity", "alertSeverityId")),
            "AlertReminderRuleLabel",
            r#"FALSE AS "remindWhileScheduled",
               'OwnersAndWorkspaceChannels'::text AS "reminderTarget",
               NULL::text AS "reminderMessage""#,
            RuleRecordKind::Alert,
        ),
        ReminderRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenanceReminderRule",
            "scheduledMaintenanceReminderRuleId",
            None,
            "ScheduledMaintenanceReminderRuleLabel",
            r#"COALESCE("remindWhileScheduled", FALSE) AS "remindWhileScheduled",
               'OwnersAndWorkspaceChannels'::text AS "reminderTarget",
               NULL::text AS "reminderMessage""#,
            RuleRecordKind::ScheduledMaintenance,
        ),
    };

    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "reminderIntervalInMinutes", "stopRemindersOnState",
                  "criteria", {extra_cols}
           FROM "{rule_table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", TRUE) = TRUE
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(rule_table, e))?;
    if rows.is_empty() {
        return Ok(None);
    }

    let Some(subject) = load_rule_subject(pool, subject_kind, project_id, record_id).await? else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("reminder_rule._id", e))?,
        );
    }
    let sevs = match sev_join {
        Some((tbl, col)) => load_rule_join_sets(pool, tbl, rule_fk, col, &rule_ids).await?,
        None => HashMap::new(),
    };
    let labels = load_rule_join_sets(pool, label_join, rule_fk, "labelId", &rule_ids).await?;

    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("reminder_rule.id", e))?;
        let interval: i32 = row.try_get("reminderIntervalInMinutes").unwrap_or(0);
        if interval <= 0 {
            continue;
        }
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&id).cloned().unwrap_or_default(),
            label_ids: labels.get(&id).cloned().unwrap_or_default(),
            ..LegacyRuleFilter::default()
        };
        if matches_rule(pool, &filter, &subject).await? {
            return Ok(Some(MatchedReminderRule {
                id,
                interval_minutes: i64::from(interval),
                stop_on_state: row
                    .try_get::<Option<String>, _>("stopRemindersOnState")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "Resolved".to_string()),
                remind_while_scheduled: row.try_get("remindWhileScheduled").unwrap_or(false),
                reminder_target: row
                    .try_get::<Option<String>, _>("reminderTarget")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "OwnersAndWorkspaceChannels".to_string()),
                reminder_message: row
                    .try_get::<Option<String>, _>("reminderMessage")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
            }));
        }
    }
    Ok(None)
}

/// Computes and persists `nextReminderNotificationAt` for `record_id` from its project's
/// matching reminder rule and current state.
pub async fn refresh_reminder_schedule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let (table_name, state_col, has_starts_at) = match kind {
        ReminderRecordKind::Incident => ("Incident", "currentIncidentStateId", false),
        ReminderRecordKind::Alert => ("Alert", "currentAlertStateId", false),
        ReminderRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            true,
        ),
    };
    let starts_expr = if has_starts_at {
        r#""startsAt""#
    } else {
        r#"NULL::timestamptz AS "startsAt""#
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("enableReminders", TRUE) AS "enableReminders",
                  "{state_col}" AS "stateId",
                  {starts_expr}
           FROM "{table_name}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed(table_name, e))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
    let state_id: Uuid = row
        .try_get("stateId")
        .map_err(|e| pg_failed("refresh_reminder_schedule.stateId", e))?;
    let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt").ok().flatten();

    let next_at = if !enable_reminders {
        None
    } else if let Some(rule) =
        find_matching_reminder_rule(pool, kind, project_id, record_id).await?
    {
        let stopped =
            has_reached_reminder_stop_state(pool, kind, project_id, state_id, &rule.stop_on_state)
                .await?;
        if stopped {
            None
        } else {
            let reference = if kind == ReminderRecordKind::ScheduledMaintenance
                && !rule.remind_while_scheduled
            {
                match starts_at {
                    Some(sa) if sa > now => sa,
                    _ => now,
                }
            } else {
                now
            };
            Some(reference + Duration::minutes(rule.interval_minutes))
        }
    } else {
        None
    };

    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table_name}"
           SET "nextReminderNotificationAt" = $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .bind(next_at)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("refresh_reminder_schedule.update", e))?;

    Ok(next_at)
}

/// Refreshes `nextReminderNotificationAt` on all currently open records in `project_id`
/// whenever a reminder rule is created, updated, or deleted.
pub async fn refresh_open_records_for_reminder_rule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<usize, DomainError> {
    let record_ids: Vec<Uuid> = match kind {
        ReminderRecordKind::Incident | ReminderRecordKind::Alert => {
            let (table_name, state_col, state_table) = match kind {
                ReminderRecordKind::Incident => {
                    ("Incident", "currentIncidentStateId", "IncidentState")
                }
                ReminderRecordKind::Alert => ("Alert", "currentAlertStateId", "AlertState"),
                _ => ("Incident", "currentIncidentStateId", "IncidentState"),
            };
            let states = load_state_definitions(pool, state_table, project_id).await?;
            let open_state_ids: Vec<Uuid> = states
                .iter()
                .filter(|s| !is_resolved_among(&states, &s.id))
                .filter_map(|s| Uuid::parse_str(&s.id).ok())
                .collect();
            if open_state_ids.is_empty() {
                Vec::new()
            } else {
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "_id"
                       FROM "{table_name}"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND "{state_col}" = ANY($2)
                       ORDER BY "createdAt" DESC
                       LIMIT 1000"#
                )))
                .bind(project_id)
                .bind(&open_state_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| pg_failed("refresh_open_records", e))?
            }
        }
        ReminderRecordKind::ScheduledMaintenance => {
            let states = load_maintenance_states(pool, project_id).await?;
            let resolved_ord = states.iter().find(|s| s.is_resolved).map(|s| s.order);
            let open_state_ids: Vec<Uuid> = states
                .iter()
                .filter(|s| match resolved_ord {
                    Some(ord) => s.order < ord,
                    None => !s.is_resolved,
                })
                .map(|s| s.id)
                .collect();
            if open_state_ids.is_empty() {
                Vec::new()
            } else {
                sqlx::query_scalar(
                    r#"SELECT "_id"
                       FROM "ScheduledMaintenance"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND "currentScheduledMaintenanceStateId" = ANY($2)
                       ORDER BY "createdAt" DESC
                       LIMIT 1000"#,
                )
                .bind(project_id)
                .bind(&open_state_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| pg_failed("refresh_open_maint_records", e))?
            }
        }
    };

    let mut refreshed = 0usize;
    for rec_id in record_ids {
        if let Err(err) = refresh_reminder_schedule(pool, kind, project_id, rec_id, now).await {
            tracing::error!(
                project_id = %project_id,
                record_id = %rec_id,
                error = %err,
                "Failed refreshing reminder schedule for open record"
            );
        } else {
            refreshed += 1;
        }
    }
    Ok(refreshed)
}
