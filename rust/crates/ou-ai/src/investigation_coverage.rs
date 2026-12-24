//! Coalesces overlapping alert investigations into one in-flight `AIRun` (Node's
//! `Utils/AI/SRE/InvestigationCoverage.ts` and `InvestigationCoveredSeries.ts`, #14876).
//!
//! When a new non-private alert arrives for a monitor in a project that does not narrow read
//! audiences (`FixAudience::narrows_nobody`), and an `Investigation` `AIRun` (`Queued` or
//! `Running`, same `llmProviderId`) is already investigating another alert of the same
//! `(monitorId, createdCriteriaId)` or the same `alertEpisodeId`, the new alert is appended to
//! `"AIRun"."coveredAlertIds"` (capped at [`MAX_ALERTS_COVERED_PER_RUN`]) instead of queuing a
//! duplicate investigation.
//!
//! - The covered alert's `aiInvestigationDecision` records `covered_by_investigation`.
//! - When the covering investigation starts, it reads covered alerts' titles and series labels so
//!   OneUptime AI sees every firing series.
//! - When the covering investigation completes, its report is posted to every still-unrestricted,
//!   non-private covered alert with a short lead referencing the primary alert.
//! - When the covering investigation settles (completed, failed, expired, or stale), every
//!   covered alert is handed off to `evaluate_rules_for_alert`.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::auto_remediation::read_audience::FixAudience;
use crate::investigation_report::{not_started_reason, NotStartedDetails, ReasonSource};

/// Maximum alerts covered by a single in-flight investigation run (`MAX_ALERTS_COVERED_PER_RUN`).
pub const MAX_ALERTS_COVERED_PER_RUN: usize = 200;
/// Maximum candidate in-flight runs inspected per new alert.
const MAX_CANDIDATE_RUNS: i64 = 20;
/// Decision code written to `Alert.aiInvestigationDecision`.
pub const COVERED_BY_INVESTIGATION_CODE: &str = "covered_by_investigation";

/// Result when a new alert joins an in-flight investigation run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveredInvestigation {
    /// The existing in-flight `AIRun._id`.
    pub covering_run_id: Uuid,
    /// The primary alert `_id` that started the covering run.
    pub covering_alert_id: Uuid,
}

struct AlertCoverageRow {
    id: Uuid,
    monitor_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    created_criteria_id: Option<String>,
    is_private: bool,
    alert_number: Option<i32>,
    alert_number_with_prefix: Option<String>,
}

impl AlertCoverageRow {
    fn display_number(&self) -> Option<String> {
        self.alert_number_with_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.alert_number.map(|n| format!("#{n}")))
    }
}

async fn load_alert_row(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<AlertCoverageRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "monitorId", "alertEpisodeId", "createdCriteriaId",
                  COALESCE("isPrivate", FALSE) AS "isPrivate",
                  "alertNumber", "alertNumberWithPrefix"
             FROM "Alert"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(AlertCoverageRow {
        id: row.try_get("_id")?,
        monitor_id: row.try_get("monitorId")?,
        alert_episode_id: row.try_get("alertEpisodeId")?,
        created_criteria_id: row.try_get("createdCriteriaId")?,
        is_private: row.try_get("isPrivate")?,
        alert_number: row.try_get("alertNumber")?,
        alert_number_with_prefix: row.try_get("alertNumberWithPrefix")?,
    }))
}

/// Attempts to cover `alert_id` with an existing in-flight `Investigation` `AIRun` in
/// `project_id` (`coverOrEnqueue` coverage step). Returns `Ok(None)` when the alert must start
/// its own investigation.
pub async fn try_cover_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    llm_provider_id: Option<Uuid>,
) -> Result<Option<CoveredInvestigation>, sqlx::Error> {
    let Some(alert) = load_alert_row(pool, project_id, alert_id).await? else {
        return Ok(None);
    };
    if alert.is_private {
        return Ok(None);
    }
    let Some(monitor_id) = alert.monitor_id else {
        return Ok(None);
    };

    // Never share a report across alerts if any team, custom role, or API key narrows reads.
    let audience = FixAudience::read(pool, project_id, &[]).await?;
    if !audience.narrows_nobody() {
        return Ok(None);
    }

    // Serialize coverage decisions for this (project, monitor) so two bursts do not miss each other
    // or exceed MAX_ALERTS_COVERED_PER_RUN.
    let mut tx = pool.begin().await?;
    let lock_key = format!("{project_id}:{monitor_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('InvestigationCoverage'), hashtext($1))")
        .bind(&lock_key)
        .execute(&mut *tx)
        .await?;

    let candidates = sqlx::query(
        r#"SELECT r."_id" AS "runId",
                  r."triggeredByAlertId" AS "primaryAlertId",
                  r."coveredAlertIds" AS "coveredAlertIds",
                  a."monitorId" AS "monitorId",
                  a."alertEpisodeId" AS "alertEpisodeId",
                  a."createdCriteriaId" AS "createdCriteriaId",
                  COALESCE(a."isPrivate", FALSE) AS "isPrivate",
                  a."alertNumber" AS "alertNumber",
                  a."alertNumberWithPrefix" AS "alertNumberWithPrefix"
             FROM "AIRun" r
             INNER JOIN "Alert" a
               ON a."_id" = r."triggeredByAlertId"
              AND a."projectId" = r."projectId"
              AND a."deletedAt" IS NULL
            WHERE r."projectId" = $1
              AND r."runType" = 'Investigation'
              AND r."status" IN ('Queued', 'Running')
              AND r."triggeredByAlertId" IS NOT NULL
              AND r."triggeredByAlertId" <> $2
              AND r."followUpForAlertId" IS NULL
              AND COALESCE(r."ruleWaitMinutes", 0) <= 0
              AND r."llmProviderId" IS NOT DISTINCT FROM $3
              AND r."deletedAt" IS NULL
              AND COALESCE(a."isPrivate", FALSE) = FALSE
              AND (
                  (a."monitorId" = $4 AND a."createdCriteriaId" IS NOT DISTINCT FROM $5)
                  OR ($6::uuid IS NOT NULL AND a."alertEpisodeId" = $6)
              )
            ORDER BY r."createdAt" ASC
            LIMIT $7
            FOR UPDATE OF r"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .bind(llm_provider_id)
    .bind(monitor_id)
    .bind(&alert.created_criteria_id)
    .bind(alert.alert_episode_id)
    .bind(MAX_CANDIDATE_RUNS)
    .fetch_all(&mut *tx)
    .await?;

    for row in candidates {
        let run_id: Uuid = row.try_get("runId")?;
        let primary_alert_id: Uuid = row.try_get("primaryAlertId")?;
        let covered_val: Option<Value> = row.try_get("coveredAlertIds")?;
        let mut covered_ids = parse_covered_alert_ids(covered_val.as_ref());

        if covered_ids.contains(&alert_id) {
            tx.commit().await?;
            return Ok(Some(CoveredInvestigation {
                covering_run_id: run_id,
                covering_alert_id: primary_alert_id,
            }));
        }
        if covered_ids.len() >= MAX_ALERTS_COVERED_PER_RUN {
            continue;
        }

        covered_ids.push(alert_id);
        let stored_ids: Vec<String> = covered_ids.iter().map(Uuid::to_string).collect();
        sqlx::query(
            r#"UPDATE "AIRun"
                  SET "coveredAlertIds" = $2,
                      "updatedAt" = now(),
                      "version" = "version" + 1
                WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .bind(json!(stored_ids))
        .execute(&mut *tx)
        .await?;

        let primary_row = AlertCoverageRow {
            id: primary_alert_id,
            monitor_id: row.try_get("monitorId")?,
            alert_episode_id: row.try_get("alertEpisodeId")?,
            created_criteria_id: row.try_get("createdCriteriaId")?,
            is_private: row.try_get("isPrivate")?,
            alert_number: row.try_get("alertNumber")?,
            alert_number_with_prefix: row.try_get("alertNumberWithPrefix")?,
        };
        let primary_number = primary_row.display_number();
        let now = Utc::now();
        let reason = not_started_reason(
            COVERED_BY_INVESTIGATION_CODE,
            "alert",
            ReasonSource::Recorded,
            now,
            &NotStartedDetails::default(),
        );
        let decision = json!({
            "code": COVERED_BY_INVESTIGATION_CODE,
            "reason": reason,
            "decidedAt": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "coveringRunId": run_id.to_string(),
            "coveringAlertId": primary_alert_id.to_string(),
            "coveringAlertNumber": primary_number,
        });
        sqlx::query(
            r#"UPDATE "Alert"
                  SET "aiInvestigationDecision" = $2,
                      "updatedAt" = now(),
                      "version" = "version" + 1
                WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(alert.id)
        .bind(decision)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok(Some(CoveredInvestigation {
            covering_run_id: run_id,
            covering_alert_id: primary_alert_id,
        }));
    }

    tx.commit().await?;
    Ok(None)
}

/// Parses UUIDs from `"AIRun"."coveredAlertIds"` JSON array, preserving order and deduplicating.
pub fn parse_covered_alert_ids(value: Option<&Value>) -> Vec<Uuid> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()) {
            if seen.insert(id) {
                out.push(id);
            }
        }
    }
    out
}

/// Reads the covered alert IDs of `run_id`.
pub async fn read_covered_alert_ids(pool: &PgPool, run_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    let val: Option<Value> = sqlx::query_scalar(
        r#"SELECT "coveredAlertIds" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(parse_covered_alert_ids(val.as_ref()))
}

/// Builds a concise prompt note listing the other alerts covered by `run_id`, so OneUptime AI
/// investigates every firing series together (`InvestigationCoveredSeries`).
pub async fn load_covered_alerts_prompt_section(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Option<String> {
    let covered_ids = read_covered_alert_ids(pool, run_id).await.ok()?;
    if covered_ids.is_empty() {
        return None;
    }
    let audience = FixAudience::read(pool, project_id, &[]).await.ok()?;
    if !audience.narrows_nobody() {
        return None;
    }

    let rows = sqlx::query(
        r#"SELECT "_id", "title", "alertNumber", "alertNumberWithPrefix", "seriesLabels"
             FROM "Alert"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "deletedAt" IS NULL
              AND COALESCE("isPrivate", FALSE) = FALSE
            ORDER BY "createdAt" ASC
            LIMIT 25"#,
    )
    .bind(project_id)
    .bind(&covered_ids)
    .fetch_all(pool)
    .await
    .ok()?;
    if rows.is_empty() {
        return None;
    }

    let mut lines = vec![format!(
        "This investigation also covers {} other alert(s) firing together on the same monitor/episode:",
        covered_ids.len()
    )];
    for row in rows {
        let title: String = row.try_get("title").unwrap_or_default();
        let num_with_prefix: Option<String> = row.try_get("alertNumberWithPrefix").ok().flatten();
        let num: Option<i32> = row.try_get("alertNumber").ok().flatten();
        let label = num_with_prefix
            .filter(|s| !s.trim().is_empty())
            .or_else(|| num.map(|n| format!("#{n}")))
            .unwrap_or_else(|| "alert".to_string());
        let series: Option<Value> = row.try_get("seriesLabels").ok().flatten();
        let series_desc = series
            .as_ref()
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
            .map(|m| {
                let pairs: Vec<String> = m
                    .iter()
                    .take(6)
                    .map(|(k, v)| {
                        format!(
                            "{k}={}",
                            v.as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| v.to_string())
                        )
                    })
                    .collect();
                format!(" [{}]", pairs.join(", "))
            })
            .unwrap_or_default();
        lines.push(format!("- {label}: {title}{series_desc}"));
    }
    Some(lines.join("\n"))
}

/// Builds the lead line placed above a shared investigation report posted to a covered alert
/// (`buildReportLead`).
pub fn build_report_lead(primary_alert_number: Option<&str>) -> String {
    match primary_alert_number
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(num) => {
            format!("*This alert was covered by the in-flight investigation of alert {num}.*\n\n")
        }
        None => "*This alert was covered by an in-flight investigation of a related alert.*\n\n"
            .to_string(),
    }
}

/// Posts the completed investigation report to every non-private covered alert of `run_id`
/// using the server's installed [`RecordFeeds`], skipping everything if read-audience
/// narrowing was added while the run was in flight.
pub async fn post_report_to_covered_alerts(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    primary_alert_id: Uuid,
    report_markdown: &str,
    completed_at: DateTime<Utc>,
) {
    let feeds = crate::remediation::installed_record_feeds();
    post_report_to_covered_alerts_with_feeds(
        pool,
        &feeds,
        project_id,
        run_id,
        primary_alert_id,
        report_markdown,
        completed_at,
    )
    .await;
}

/// Like [`post_report_to_covered_alerts`], posting each covered alert's `RootCause` feed
/// entry through `feeds` so linked Slack, Microsoft Teams, Mattermost, and Matrix channels
/// receive the update (#16411).
pub async fn post_report_to_covered_alerts_with_feeds(
    pool: &PgPool,
    feeds: &RecordFeeds,
    project_id: Uuid,
    run_id: Uuid,
    primary_alert_id: Uuid,
    report_markdown: &str,
    completed_at: DateTime<Utc>,
) {
    let Ok(covered_ids) = read_covered_alert_ids(pool, run_id).await else {
        return;
    };
    if covered_ids.is_empty() {
        return;
    }
    let Ok(audience) = FixAudience::read(pool, project_id, &[]).await else {
        return;
    };
    if !audience.narrows_nobody() {
        return;
    }

    let primary_number = load_alert_row(pool, project_id, primary_alert_id)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.display_number());
    let lead = build_report_lead(primary_number.as_deref());
    let shared_markdown = format!("{lead}{report_markdown}");

    // Filter out any covered alert that became private or was deleted.
    let eligible_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id"
             FROM "Alert"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "deletedAt" IS NULL
              AND COALESCE("isPrivate", FALSE) = FALSE"#,
    )
    .bind(project_id)
    .bind(&covered_ids)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(%run_id, %error, "AI: could not load covered alerts to post shared report");
            return;
        }
    };

    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );

    for alert_id in eligible_ids {
        // Post RootCause feed item through RecordFeeds so workspace channels receive updates.
        let record = WorkspaceRecord::new(
            project_id.to_string(),
            WorkspaceEventType::Alert,
            alert_id.to_string(),
        );
        let entry = RecordEntry::new(
            AlertFeedEventType::ROOT_CAUSE.as_str(),
            shared_markdown.clone(),
        )
        .color("#3b82f6")
        .at(completed_at)
        .of_ai_run(&run_id.to_string())
        .posted();
        if let Err(error) = feeds.write_checked(&db, &record, entry).await {
            tracing::error!(%run_id, %alert_id, %error, "AI: could not post shared investigation feed item to covered alert");
        }

        let note_res = sqlx::query(
            r#"INSERT INTO "AlertInternalNote" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "alertId",
                   "note", "isOwnerNotified"
               )
               VALUES (gen_random_uuid(), $1, $1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(completed_at)
        .bind(project_id)
        .bind(alert_id)
        .bind(&shared_markdown)
        .execute(pool)
        .await;
        if let Err(error) = note_res {
            tracing::error!(%run_id, %alert_id, %error, "AI: could not post shared investigation internal note to covered alert");
        }
    }
}
