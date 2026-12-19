//! Where the scan's findings are filed (Node's `InsightStore.upsertCandidates` and the
//! status writes of `InsightScanner.routeNewInsight`).
//!
//! The most recent `AIInsight` row with a finding's fingerprint decides what happens to it:
//!
//! - none: a new row, `Detected` (at most [`MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN`] a scan);
//! - open (`Detected`, `ActionRequired`, `FixOpened`): refreshed - last seen, occurrence
//!   count, severity, title, detail and evidence - its status left alone;
//! - dismissed within [`DISMISSED_COOLDOWN_DAYS`] or resolved within
//!   [`RESOLVED_COOLDOWN_HOURS`] of the person closing it: nothing;
//! - closed longer ago: a new row (the problem came back).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::exception_text::slice_utf16;
use super::InsightCandidate;

/// The most new insights one scan files for a project; the rest come back on a later scan
/// while their signal lasts.
pub const MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN: usize = 10;

/// How long a finding a person dismissed stays quiet.
pub const DISMISSED_COOLDOWN_DAYS: i64 = 7;

/// How long a finding a person resolved stays quiet.
pub const RESOLVED_COOLDOWN_HOURS: i64 = 24;

/// `AIInsight.fingerprint`, `title`, `serviceName` and `metricName` (`ColumnLength.LongText`).
pub const INSIGHT_LONG_TEXT_MAX_LENGTH: usize = 500;

/// `AIInsight.traceId` (`ColumnLength.ShortText`).
pub const INSIGHT_TRACE_ID_MAX_LENGTH: usize = 100;

/// `AIInsightStatus.Detected`: a new row, before the scan routes it.
pub const STATUS_DETECTED: &str = "Detected";
/// `AIInsightStatus.ActionRequired`.
pub const STATUS_ACTION_REQUIRED: &str = "ActionRequired";
/// `AIInsightStatus.Resolved`.
pub const STATUS_RESOLVED: &str = "Resolved";
/// `AIInsightStatus.Dismissed`.
pub const STATUS_DISMISSED: &str = "Dismissed";

/// What one scan did with a project's findings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpsertCandidatesResult {
    /// The rows created, in the order the findings came.
    pub created: Vec<Uuid>,
    /// Open rows refreshed.
    pub refreshed: u64,
    /// Findings a person closed too recently.
    pub suppressed: u64,
    /// New findings past the per-scan cap.
    pub dropped_by_cap: u64,
    /// Findings that could not be written.
    pub failed: u64,
}

fn clamp(value: &str, max: usize) -> String {
    slice_utf16(value, max).to_string()
}

fn is_terminal(status: &str) -> bool {
    status == STATUS_RESOLVED || status == STATUS_DISMISSED
}

/// Files a project's findings, in their order (Node's `InsightStore.upsertCandidates`).
/// One finding that cannot be written does not stop the others.
pub async fn upsert_candidates(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
) -> UpsertCandidatesResult {
    let mut result = UpsertCandidatesResult::default();
    let mut dropped = Vec::new();

    for candidate in candidates {
        match upsert_candidate(pool, project_id, candidate, now, &mut result).await {
            Ok(Some(fingerprint)) => dropped.push(fingerprint),
            Ok(None) => {}
            Err(error) => {
                result.failed += 1;
                tracing::error!(
                    project_id = %project_id,
                    fingerprint = %candidate.fingerprint,
                    error = %error,
                    "AI Insights: could not file a finding; continuing with the others"
                );
            }
        }
    }

    if result.dropped_by_cap > 0 {
        tracing::info!(
            project_id = %project_id,
            dropped = result.dropped_by_cap,
            fingerprints = %dropped.join(", "),
            "AI Insights: per-scan new-insight cap ({MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN}) reached; findings that last come back on a later scan"
        );
    }
    result
}

/// Files one finding; answers its fingerprint when the cap dropped it.
async fn upsert_candidate(
    pool: &PgPool,
    project_id: Uuid,
    candidate: &InsightCandidate,
    now: DateTime<Utc>,
    result: &mut UpsertCandidatesResult,
) -> Result<Option<String>, sqlx::Error> {
    // The clamped fingerprint is the row's identity, for the lookup and the insert alike.
    let fingerprint = clamp(&candidate.fingerprint, INSIGHT_LONG_TEXT_MAX_LENGTH);
    let title = clamp(&candidate.title, INSIGHT_LONG_TEXT_MAX_LENGTH);

    let existing = sqlx::query(
        r#"SELECT "_id", "status", "occurrenceCount", "humanVerdictAt", "lastSeenAt"
           FROM "AIInsight"
           WHERE "projectId" = $1 AND "fingerprint" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&fingerprint)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = existing {
        let id: Uuid = row.try_get("_id")?;
        let status: String = row.try_get("status")?;

        if !is_terminal(&status) {
            let occurrence_count: Option<i32> = row.try_get("occurrenceCount")?;
            sqlx::query(
                r#"UPDATE "AIInsight"
                   SET "lastSeenAt" = $2,
                       "occurrenceCount" = $3,
                       "severity" = $4,
                       "title" = $5,
                       "detailMarkdown" = $6,
                       "evidence" = $7,
                       "updatedAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(now)
            .bind(
                occurrence_count
                    .filter(|count| *count > 0)
                    .unwrap_or(1)
                    .saturating_add(1),
            )
            .bind(candidate.severity)
            .bind(&title)
            .bind(&candidate.detail_markdown)
            .bind(&candidate.evidence)
            .execute(pool)
            .await?;
            result.refreshed += 1;
            return Ok(None);
        }

        // Quiet for a while after a person closed it, measured from their action - the
        // verdict's time, else the last time the scan saw it open - and inclusive at the
        // boundary. A closed row that cannot be dated stays quiet.
        let verdict_at: Option<DateTime<Utc>> = row.try_get("humanVerdictAt")?;
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let cooldown = if status == STATUS_DISMISSED {
            ChronoDuration::days(DISMISSED_COOLDOWN_DAYS)
        } else {
            ChronoDuration::hours(RESOLVED_COOLDOWN_HOURS)
        };
        let within_cooldown = verdict_at
            .or(last_seen_at)
            .is_none_or(|closed_at| now - closed_at <= cooldown);
        if within_cooldown {
            result.suppressed += 1;
            return Ok(None);
        }
    }

    if result.created.len() >= MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN {
        result.dropped_by_cap += 1;
        return Ok(Some(fingerprint));
    }

    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "createdAt", "updatedAt", "projectId", "insightType",
               "status", "severity", "fingerprint", "title", "detailMarkdown", "evidence",
               "firstSeenAt", "lastSeenAt", "occurrenceCount", "serviceName",
               "telemetryServiceId", "telemetryExceptionId", "traceId", "metricName",
               "createdByActorType"
           )
           VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $2, $2, 1, $11, $12, $13,
                   $14, $15, 'System')"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(candidate.insight_type)
    .bind(STATUS_DETECTED)
    .bind(candidate.severity)
    .bind(&fingerprint)
    .bind(&title)
    .bind(&candidate.detail_markdown)
    .bind(&candidate.evidence)
    .bind(
        candidate
            .service_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(|name| clamp(name, INSIGHT_LONG_TEXT_MAX_LENGTH)),
    )
    .bind(candidate.telemetry_service_id)
    .bind(candidate.telemetry_exception_id)
    .bind(
        candidate
            .trace_id
            .as_deref()
            .filter(|trace| !trace.is_empty())
            .map(|trace| clamp(trace, INSIGHT_TRACE_ID_MAX_LENGTH)),
    )
    .bind(
        candidate
            .metric_name
            .as_deref()
            .filter(|metric| !metric.is_empty())
            .map(|metric| clamp(metric, INSIGHT_LONG_TEXT_MAX_LENGTH)),
    )
    .execute(pool)
    .await?;
    result.created.push(id);
    Ok(None)
}

/// Routes a new insight: it waits for a person, `ActionRequired` (Node's `routeNewInsight`).
/// A latency regression's fix pull request is decided next, as it is filed
/// ([`crate::code_fix::insight_fix_routing::route_new_latency_fix`]); its triage starts at the
/// end of the project's scan. A row someone already moved is left as it is.
pub async fn route_new_insight(pool: &PgPool, insight_id: Uuid) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        r#"UPDATE "AIInsight"
           SET "status" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(STATUS_ACTION_REQUIRED)
    .bind(STATUS_DETECTED)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
}

/// Routes the project's insights an earlier scan left `Detected` - its process stopped
/// between the insert and the routing - as new ones (Node's `rerouteStrandedInsights`).
pub async fn reroute_stranded_insights(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        r#"UPDATE "AIInsight"
           SET "status" = $2, "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "status" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(STATUS_ACTION_REQUIRED)
    .bind(STATUS_DETECTED)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected())
}
