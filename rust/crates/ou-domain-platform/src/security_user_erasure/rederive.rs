//! Re-deriving case priority and alert/incident severity once an erased threat-intel match loses
//! its indicator confidence (`SecurityUserErasureRederive.ts`, #11535).
//!
//! Written directly with SQL on audited tables (`SecurityCase`, `Alert`, `Incident`, `AlertFeed`,
//! `IncidentFeed`) so the audit log keeps no trace of the prior confidence-derived values.

use crate::security_case_targets::{
    due_times_after_priority_change, next_due_at, next_target_check_at, PriorityTargets,
    TargetMoments,
};
use crate::security_case_values::{CaseValues, StateRow};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_event_alerting::{resolve_severity_id, SecurityRecordKind};
use crate::security_signals::{
    ocsf_severity_for_confidence, ERASED_THREAT_INTEL_SEVERITY, SEVERITY_CRITICAL, SEVERITY_HIGH,
};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_domain_incidents::rules::{
    recalculate_sla_for_incident, refresh_reminder_schedule, ReminderRecordKind,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::feed::GRAY_500;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Most cases or records re-derived per kind in one run (`MAX_REDERIVED_PER_KIND`).
pub const MAX_REDERIVED_PER_KIND: usize = 5000;

/// Prefix of an erasure's own case priority feed line (`ERASED_CASE_PRIORITY_LINE_START`).
pub const ERASED_CASE_PRIORITY_LINE_START: &str = "🚩 Priority set to";

/// Alert severity-change marker in `AlertFeed` (`ALERT_SEVERITY_CHANGE_MARKER`).
pub const ALERT_SEVERITY_CHANGE_MARKER: &str = "**⚠️ Alert Severity**";

/// Incident severity-change marker in `IncidentFeed` (`INCIDENT_SEVERITY_CHANGE_MARKER`).
pub const INCIDENT_SEVERITY_CHANGE_MARKER: &str = "**⚠️ Incident Severity**";

/// `SecurityCaseFeedEventType.PriorityChanged`.
const EVENT_PRIORITY_CHANGED: &str = "PriorityChanged";

/// `SecurityDetectionSource.Manual`.
const SOURCE_MANUAL: &str = "Manual";

/// A case priority feed line (`PriorityChangeLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityChangeLine {
    /// User who made the change, if any.
    pub user_id: Option<String>,
    /// Feed line markdown.
    pub markdown: Option<String>,
}

/// `isPriorityChangeNobodyChose`: true if the line is an automatic detection rise or an erasure
/// re-derivation (never chosen by a person, playbook, or OneUptime AI).
pub fn is_priority_change_nobody_chose(line: &PriorityChangeLine) -> bool {
    if line.user_id.as_deref().is_some_and(|s| !s.is_empty()) {
        return false;
    }
    let md = line.markdown.as_deref().map(str::trim).unwrap_or("");
    if md.starts_with(ERASED_CASE_PRIORITY_LINE_START) {
        return true;
    }
    // `^🚩 Priority changed from \*\*[\s\S]*\*\* to \*\*[\s\S]*\*\*\.$` without `(playbook **` / `(by **`.
    if let Some(rest) = md.strip_prefix("🚩 Priority changed from **") {
        if let Some(inner) = rest.strip_suffix("**.") {
            if inner.contains("** to **") && !md.contains("(playbook **") && !md.contains("(by **")
            {
                return true;
            }
        }
    }
    false
}

/// `getPriorityOfSeverities`: most urgent priority derived from a case's remaining detection
/// severities.
pub fn priority_of_severities<'a>(
    values: &'a CaseValues,
    severities: &[String],
) -> Option<&'a StateRow> {
    let mut derived_id: Option<Uuid> = None;
    for sev in severities {
        let Some(priority_id) = values.priority_for_severity(sev) else {
            continue;
        };
        if derived_id.is_none() || values.is_more_urgent(Some(priority_id), derived_id) {
            derived_id = Some(priority_id);
        }
    }
    values.priority(derived_id)
}

/// `getStatedConfidenceBand`: extracts `, confidence (\d{1,3})\)` and maps to OCSF severity band.
pub fn get_stated_confidence_band(description: Option<&str>) -> Option<&'static str> {
    let desc = description?;
    let mut search_from = 0usize;
    let marker = ", confidence ";
    while let Some(rel) = desc[search_from..].find(marker) {
        let num_start = search_from + rel + marker.len();
        let rest = &desc[num_start..];
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (1..=3).contains(&digits) && rest[digits..].starts_with(')') {
            if let Ok(score) = rest[..digits].parse::<f64>() {
                return Some(ocsf_severity_for_confidence(score));
            }
        }
        search_from = num_start;
    }
    None
}

/// `isSevereBand`: Critical or High.
pub fn is_severe_band(severity: &str) -> bool {
    severity == SEVERITY_CRITICAL || severity == SEVERITY_HIGH
}

/// `erasedCasePriorityMarkdown`.
pub fn erased_case_priority_markdown(priority_name: &str) -> String {
    FeedMarkdown::template(
        &[
            "",
            " **",
            "**: a threat intel match in this case was about a person erased from Security Events on request, and the indicator's confidence went with them, so the case takes the priority its detections give without it.",
        ],
        &[
            MarkdownArg::Text(ERASED_CASE_PRIORITY_LINE_START),
            MarkdownArg::Text(priority_name),
        ],
    )
    .into_string()
}

/// `erasedSeverityMarkdown`.
pub fn erased_severity_markdown(severity_name: &str, record_word: &str) -> String {
    FeedMarkdown::template(
        &[
            "⚠️ Severity set to **",
            "**: this ",
            " is about a threat intel match on a person erased from Security Events on request, and the indicator's confidence went with them, so it takes the severity a match with no confidence has. Nobody was notified.",
        ],
        &[
            MarkdownArg::Text(severity_name),
            MarkdownArg::Text(record_word),
        ],
    )
    .into_string()
}

/// `createdSeverityLine`.
pub fn created_severity_line(severity_name: &str) -> String {
    FeedMarkdown::template(
        &["⚠️ **Severity**: ", " \n\n"],
        &[MarkdownArg::Text(severity_name)],
    )
    .into_string()
}

struct CaseRow {
    id: Uuid,
    source: Option<String>,
    priority_id: Option<Uuid>,
    notified_priority_id: Option<Uuid>,
    moments: TargetMoments,
}

/// One alert or incident opened by a threat-intel match (`MatchSeriesRecord`).
#[derive(Debug, Clone)]
pub struct MatchSeriesRecord {
    /// Alert/Incident `_id`.
    pub id: Uuid,
    /// ThreatIntelFeed `_id` extracted from `seriesFingerprint`.
    pub feed_id: Option<Uuid>,
    /// Description before confidence is stripped.
    pub description: Option<String>,
}

/// `rederiveCasePriorities`: re-derives priorities for cases whose threat-intel matches lost
/// confidence. Never fails the caller — logs errors per case and returns how many moved.
pub async fn rederive_case_priorities(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    case_ids: &[Uuid],
    now: DateTime<Utc>,
) -> u64 {
    let mut unique_ids = Vec::new();
    let mut seen = HashSet::new();
    for &id in case_ids {
        if seen.insert(id) {
            unique_ids.push(id);
            if unique_ids.len() >= MAX_REDERIVED_PER_KIND {
                break;
            }
        }
    }
    if unique_ids.is_empty() {
        return 0;
    }

    let values = match CaseValues::read(pool, project_id).await {
        Ok(v) => v,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "SecurityUserErasureRederive: could not read case values"
            );
            return 0;
        }
    };

    let rows = match sqlx::query(
        r#"SELECT "_id", "source", "securityCasePriorityId", "notifiedSecurityCasePriorityId",
                  "createdAt", "acknowledgedAt", "containedAt", "closedAt",
                  "acknowledgeDueAt", "containDueAt", "acknowledgeWarnedAt", "acknowledgeMissedAt",
                  "containWarnedAt", "containMissedAt"
           FROM "SecurityCase"
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&unique_ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "SecurityUserErasureRederive: could not read cases"
            );
            return 0;
        }
    };

    let mut moved = 0u64;
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let at = |col: &str| row.try_get::<Option<DateTime<Utc>>, _>(col).ok().flatten();
        let case = CaseRow {
            id,
            source: row.try_get("source").ok().flatten(),
            priority_id: row.try_get("securityCasePriorityId").ok().flatten(),
            notified_priority_id: row.try_get("notifiedSecurityCasePriorityId").ok().flatten(),
            moments: TargetMoments {
                created_at: at("createdAt"),
                acknowledged_at: at("acknowledgedAt"),
                contained_at: at("containedAt"),
                closed_at: at("closedAt"),
                acknowledge_due_at: at("acknowledgeDueAt"),
                contain_due_at: at("containDueAt"),
                acknowledge_warned_at: at("acknowledgeWarnedAt"),
                acknowledge_missed_at: at("acknowledgeMissedAt"),
                contain_warned_at: at("containWarnedAt"),
                contain_missed_at: at("containMissedAt"),
            },
        };
        match rederive_one_case_priority(pool, service, project_id, &case, &values, now).await {
            Ok(true) => moved = moved.saturating_add(1),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    case_id = %case.id,
                    %error,
                    "SecurityUserErasureRederive: could not re-derive case priority"
                );
            }
        }
    }

    moved
}

async fn rederive_one_case_priority(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    case: &CaseRow,
    values: &CaseValues,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    if case.source.as_deref() == Some(SOURCE_MANUAL)
        || case.priority_id.is_none()
        || values.priority_level(case.priority_id).is_none()
    {
        return Ok(false);
    }

    let sev_rows = sqlx::query(
        r#"SELECT DISTINCT "severity"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(case.id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("read detection severities: {e}"))?;

    let severities: Vec<String> = sev_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("severity").ok().flatten())
        .collect();

    let Some(derived) = priority_of_severities(values, &severities) else {
        return Ok(false);
    };
    if Some(derived.id) == case.priority_id {
        return Ok(false);
    }

    let feed_rows = sqlx::query(
        r#"SELECT "userId", "feedInfoInMarkdown"
           FROM "SecurityCaseFeed"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "securityCaseFeedEventType" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(case.id)
    .bind(EVENT_PRIORITY_CHANGED)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("read case feed: {e}"))?;

    for row in feed_rows {
        let user_id: Option<Uuid> = row.try_get("userId").ok().flatten();
        let markdown: Option<String> = row.try_get("feedInfoInMarkdown").ok().flatten();
        if !is_priority_change_nobody_chose(&PriorityChangeLine {
            user_id: user_id.map(|u| u.to_string()),
            markdown,
        }) {
            return Ok(false);
        }
    }

    let is_rising = values.is_more_urgent(Some(derived.id), case.priority_id);
    let priority_targets = PriorityTargets::of(Some(derived));
    let target_write =
        due_times_after_priority_change(&case.moments, &priority_targets, is_rising, now);
    let updated_moments = target_write.apply_to(&case.moments);
    let next_due = next_due_at(&updated_moments);
    let next_check = next_target_check_at(&updated_moments, &priority_targets);

    let new_notified = match case.notified_priority_id {
        Some(notified) if values.is_more_urgent(Some(notified), Some(derived.id)) => {
            Some(derived.id)
        }
        other => other,
    };

    let updated = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "securityCasePriorityId" = $4,
               "notifiedSecurityCasePriorityId" = $5,
               "acknowledgeDueAt" = CASE WHEN $6 THEN $7 ELSE "acknowledgeDueAt" END,
               "acknowledgeWarnedAt" = CASE WHEN $8 THEN $9 ELSE "acknowledgeWarnedAt" END,
               "containDueAt" = CASE WHEN $10 THEN $11 ELSE "containDueAt" END,
               "containWarnedAt" = CASE WHEN $12 THEN $13 ELSE "containWarnedAt" END,
               "nextDueAt" = $14,
               "nextTargetCheckAt" = $15,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "securityCasePriorityId" IS NOT DISTINCT FROM $3
           RETURNING "_id""#,
    )
    .bind(case.id)
    .bind(project_id)
    .bind(case.priority_id)
    .bind(derived.id)
    .bind(new_notified)
    .bind(target_write.acknowledge_due_at.is_some())
    .bind(target_write.acknowledge_due_at.flatten())
    .bind(target_write.acknowledge_warned_at.is_some())
    .bind(target_write.acknowledge_warned_at.flatten())
    .bind(target_write.contain_due_at.is_some())
    .bind(target_write.contain_due_at.flatten())
    .bind(target_write.contain_warned_at.is_some())
    .bind(target_write.contain_warned_at.flatten())
    .bind(next_due)
    .bind(next_check)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("update SecurityCase priority: {e}"))?;

    if updated.is_none() {
        return Ok(false);
    }

    let project_str = project_id.to_string();
    let case_str = case.id.to_string();
    let markdown = erased_case_priority_markdown(&derived.name);
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id: &project_str,
            security_case_id: &case_str,
            feed_info_in_markdown: &markdown,
            event_type: EVENT_PRIORITY_CHANGED,
            more_information_in_markdown: None,
            display_color: Some(GRAY_500),
            user_id: None,
            posted_at: Some(now),
        },
    )
    .await;

    Ok(true)
}

/// `rederiveSeriesSeverity`: re-derives severity on an Alert or Incident opened by a threat-intel
/// match before its description loses the confidence score. Never fails the caller.
pub async fn rederive_series_severity(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityRecordKind,
    record: &MatchSeriesRecord,
    now: DateTime<Utc>,
) -> bool {
    match rederive_one_series_severity(pool, service, project_id, kind, record, now).await {
        Ok(moved) => moved,
        Err(error) => {
            tracing::error!(
                record_id = %record.id,
                %error,
                "SecurityUserErasureRederive: could not re-derive series severity"
            );
            false
        }
    }
}

struct SeriesKindSchema {
    table: &'static str,
    sev_col: &'static str,
    sev_table: &'static str,
    feed_table: &'static str,
    feed_id_col: &'static str,
    feed_type_col: &'static str,
    created_type: &'static str,
    updated_type: &'static str,
    change_marker: &'static str,
    feed_sev_col: &'static str,
    record_word: &'static str,
}

impl SeriesKindSchema {
    fn for_kind(kind: SecurityRecordKind) -> Self {
        match kind {
            SecurityRecordKind::Alert => Self {
                table: "Alert",
                sev_col: "alertSeverityId",
                sev_table: "AlertSeverity",
                feed_table: "AlertFeed",
                feed_id_col: "alertId",
                feed_type_col: "alertFeedEventType",
                created_type: AlertFeedEventType::ALERT_CREATED.as_str(),
                updated_type: AlertFeedEventType::ALERT_UPDATED.as_str(),
                change_marker: ALERT_SEVERITY_CHANGE_MARKER,
                feed_sev_col: "alertSeverityId",
                record_word: "alert",
            },
            SecurityRecordKind::Incident => Self {
                table: "Incident",
                sev_col: "incidentSeverityId",
                sev_table: "IncidentSeverity",
                feed_table: "IncidentFeed",
                feed_id_col: "incidentId",
                feed_type_col: "incidentFeedEventType",
                created_type: IncidentFeedEventType::INCIDENT_CREATED.as_str(),
                updated_type: IncidentFeedEventType::INCIDENT_UPDATED.as_str(),
                change_marker: INCIDENT_SEVERITY_CHANGE_MARKER,
                feed_sev_col: "incidentSeverityId",
                record_word: "incident",
            },
        }
    }
}

async fn rewrite_series_severity_feed(
    pool: &PgPool,
    project_id: Uuid,
    record_id: Uuid,
    schema: &SeriesKindSchema,
    from_band: Uuid,
    unscored: Uuid,
) -> Result<String, String> {
    let sev_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "name" FROM "{}"
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[])"#,
        schema.sev_table
    )))
    .bind(project_id)
    .bind(vec![from_band, unscored])
    .fetch_all(pool)
    .await
    .map_err(|e| format!("read {} names: {e}", schema.sev_table))?;

    let mut names: HashMap<Uuid, String> = HashMap::new();
    for row in sev_rows {
        if let Ok(id) = row.try_get::<Uuid, _>("_id") {
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default();
            names.insert(id, name);
        }
    }
    let from_name = names.get(&from_band).map(String::as_str).unwrap_or("");
    let unscored_name = names.get(&unscored).map(String::as_str).unwrap_or("");

    if !from_name.is_empty() && !unscored_name.is_empty() {
        let old_line = created_severity_line(from_name);
        let new_line = created_severity_line(unscored_name);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{}"
               SET "feedInfoInMarkdown" = replace("feedInfoInMarkdown", $4, $5)
               WHERE "projectId" = $1 AND "{}" = $2 AND "{}" = $3
                 AND strpos(COALESCE("feedInfoInMarkdown", ''), $4) > 0"#,
            schema.feed_table, schema.feed_id_col, schema.feed_type_col
        )))
        .bind(project_id)
        .bind(record_id)
        .bind(schema.created_type)
        .bind(&old_line)
        .bind(&new_line)
        .execute(pool)
        .await
        .map_err(|e| format!("rewrite {} severity line: {e}", schema.feed_table))?;
    }

    Ok(unscored_name.to_string())
}

async fn emit_series_severity_update(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityRecordKind,
    record_id: Uuid,
    markdown: String,
    now: DateTime<Utc>,
) {
    let record_str = record_id.to_string();
    let project_str = project_id.to_string();
    match kind {
        SecurityRecordKind::Alert => {
            let record_ref =
                WorkspaceRecord::new(project_str, WorkspaceEventType::Alert, record_str);
            let entry = RecordEntry::new(AlertFeedEventType::ALERT_UPDATED.as_str(), markdown)
                .color(GRAY_500);
            if let Err(error) = RecordFeeds::default()
                .write_checked(service, &record_ref, entry)
                .await
            {
                tracing::warn!(
                    %project_id,
                    alert_id = %record_id,
                    %error,
                    "SecurityUserErasureRederive: could not write alert severity feed item"
                );
            }
            if let Err(error) = refresh_reminder_schedule(
                pool,
                ReminderRecordKind::Alert,
                project_id,
                record_id,
                now,
            )
            .await
            {
                tracing::error!(
                    alert_id = %record_id,
                    %error,
                    "SecurityUserErasureRederive: could not refresh alert reminders"
                );
            }
        }
        SecurityRecordKind::Incident => {
            let record_ref =
                WorkspaceRecord::new(project_str, WorkspaceEventType::Incident, record_str);
            let entry =
                RecordEntry::new(IncidentFeedEventType::INCIDENT_UPDATED.as_str(), markdown)
                    .color(GRAY_500);
            if let Err(error) = RecordFeeds::default()
                .write_checked(service, &record_ref, entry)
                .await
            {
                tracing::warn!(
                    %project_id,
                    incident_id = %record_id,
                    %error,
                    "SecurityUserErasureRederive: could not write incident severity feed item"
                );
            }
            if let Err(error) = refresh_reminder_schedule(
                pool,
                ReminderRecordKind::Incident,
                project_id,
                record_id,
                now,
            )
            .await
            {
                tracing::error!(
                    incident_id = %record_id,
                    %error,
                    "SecurityUserErasureRederive: could not refresh incident reminders"
                );
            }
            if let Err(error) =
                recalculate_sla_for_incident(pool, service, project_id, record_id).await
            {
                tracing::error!(
                    incident_id = %record_id,
                    %error,
                    "SecurityUserErasureRederive: could not recalculate incident SLA deadlines"
                );
            }
        }
    }
}

async fn rederive_one_series_severity(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityRecordKind,
    record: &MatchSeriesRecord,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let Some(band) = get_stated_confidence_band(record.description.as_deref()) else {
        return Ok(false);
    };
    if band == ERASED_THREAT_INTEL_SEVERITY {
        return Ok(false);
    }

    let schema = SeriesKindSchema::for_kind(kind);

    let explicit_sev_id: Option<Uuid> = if let Some(feed_id) = record.feed_id {
        let sql = format!(
            r#"SELECT "{}" FROM "ThreatIntelFeed" WHERE "_id" = $1 AND "projectId" = $2"#,
            schema.feed_sev_col
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(feed_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("read ThreatIntelFeed severity: {e}"))?
            .and_then(|r| {
                r.try_get::<Option<Uuid>, _>(schema.feed_sev_col)
                    .ok()
                    .flatten()
            })
    } else {
        None
    };

    let from_band = resolve_severity_id(
        pool,
        kind,
        project_id,
        explicit_sev_id,
        band,
        is_severe_band(band),
    )
    .await?;
    let unscored = resolve_severity_id(
        pool,
        kind,
        project_id,
        explicit_sev_id,
        ERASED_THREAT_INTEL_SEVERITY,
        is_severe_band(ERASED_THREAT_INTEL_SEVERITY),
    )
    .await?;

    let (Some(from_band), Some(unscored)) = (from_band, unscored) else {
        return Ok(false);
    };
    if from_band == unscored {
        return Ok(false);
    }

    let current_sev: Option<Uuid> = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{}" FROM "{}" WHERE "_id" = $1 AND "projectId" = $2"#,
        schema.sev_col, schema.table
    )))
    .bind(record.id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("read {} severity: {e}", schema.table))?
    .and_then(|r| r.try_get::<Option<Uuid>, _>(schema.sev_col).ok().flatten());

    if current_sev != Some(from_band) {
        return Ok(false);
    }

    let manual_change = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "{}" = $2 AND "{}" = $3
             AND strpos(COALESCE("feedInfoInMarkdown", ''), $4) > 0
           LIMIT 1"#,
        schema.feed_table, schema.feed_id_col, schema.feed_type_col
    )))
    .bind(project_id)
    .bind(record.id)
    .bind(schema.updated_type)
    .bind(schema.change_marker)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("check {} manual severity change: {e}", schema.feed_table))?;

    if manual_change.is_some() {
        return Ok(false);
    }

    let written = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{}"
           SET "{}" = $3
           WHERE "_id" = $1 AND "projectId" = $2 AND "{}" = $4
           RETURNING "_id""#,
        schema.table, schema.sev_col, schema.sev_col
    )))
    .bind(record.id)
    .bind(project_id)
    .bind(unscored)
    .bind(from_band)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("update {} severity: {e}", schema.table))?;

    if written.is_none() {
        return Ok(false);
    }

    let unscored_name =
        rewrite_series_severity_feed(pool, project_id, record.id, &schema, from_band, unscored)
            .await?;
    let markdown = erased_severity_markdown(&unscored_name, schema.record_word);
    emit_series_severity_update(pool, service, project_id, kind, record.id, markdown, now).await;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_change_lines_distinguish_automatic_from_chosen() {
        assert!(is_priority_change_nobody_chose(&PriorityChangeLine {
            user_id: None,
            markdown: Some("🚩 Priority changed from **Medium** to **High**.".to_string()),
        }));
        assert!(is_priority_change_nobody_chose(&PriorityChangeLine {
            user_id: None,
            markdown: Some(erased_case_priority_markdown("Medium")),
        }));
        assert!(!is_priority_change_nobody_chose(&PriorityChangeLine {
            user_id: Some("user-1".to_string()),
            markdown: Some("🚩 Priority changed from **Medium** to **High**.".to_string()),
        }));
        assert!(!is_priority_change_nobody_chose(&PriorityChangeLine {
            user_id: None,
            markdown: Some(
                "🚩 Priority changed from **Medium** to **High** (by **OneUptime AI**)."
                    .to_string()
            ),
        }));
    }

    #[test]
    fn confidence_band_parses_indicator_score() {
        assert_eq!(
            get_stated_confidence_band(Some("Indicator `a` (email-addr, confidence 95) matched.")),
            Some("Critical")
        );
        assert_eq!(
            get_stated_confidence_band(Some("Indicator `a` (email-addr, confidence 75) matched.")),
            Some("High")
        );
        assert_eq!(
            get_stated_confidence_band(Some("Indicator `a` (email-addr) matched.")),
            None
        );
    }
}
