//! Where the scan's findings are filed (Node's `InsightStore.upsertCandidates`).
//!
//! The most recent `AIInsight` row with a finding's fingerprint decides what happens to it:
//!
//! - none: a new row, `Detected` (at most [`MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN`] a scan);
//! - open (`Detected`, `ActionRequired`, `FixOpened`): refreshed - last seen, occurrence
//!   count, severity, title, detail and evidence - its status left alone;
//! - dismissed within [`DISMISSED_COOLDOWN_DAYS`] or resolved within
//!   [`RESOLVED_COOLDOWN_HOURS`] of the person closing it: nothing, unless it was dismissed and
//!   has got worse since, which is a new row;
//! - closed longer ago: a new row (the problem came back).

use ou_runtime::job_failures::one_failed;
use std::collections::HashMap;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::about::{self, About};
use super::exception_text::slice_utf16;
use super::turns::turn_of;
use super::{severity_rank, InsightCandidate};

/// The most new insights one scan files for a project; the rest come back on a later scan
/// while their signal lasts.
pub const MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN: usize = 10;

/// How long a finding a person dismissed stays quiet, unless it gets worse.
pub const DISMISSED_COOLDOWN_DAYS: i64 = 30;

/// How long a finding a person resolved stays quiet.
pub const RESOLVED_COOLDOWN_HOURS: i64 = 24;

/// `AIInsight.fingerprint`, `title`, `serviceName` and `metricName` (`ColumnLength.LongText`).
pub const INSIGHT_LONG_TEXT_MAX_LENGTH: usize = 500;

/// `AIInsight.traceId` (`ColumnLength.ShortText`).
pub const INSIGHT_TRACE_ID_MAX_LENGTH: usize = 100;

/// `AIInsightStatus.Detected`: noted, as every finding is filed ([`super::attention`]).
pub const STATUS_DETECTED: &str = "Detected";
/// `AIInsightStatus.ActionRequired`: it asks for attention.
pub const STATUS_ACTION_REQUIRED: &str = "ActionRequired";
/// `AIInsightStatus.FixOpened`.
pub const STATUS_FIX_OPENED: &str = "FixOpened";
/// `AIInsightStatus.Resolved`.
pub const STATUS_RESOLVED: &str = "Resolved";
/// `AIInsightStatus.Dismissed`.
pub const STATUS_DISMISSED: &str = "Dismissed";

/// What one scan did with a project's findings.
#[derive(Debug, Clone, Default)]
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
    /// The kind of each finding past the cap, and whose turn found it ([`turn_of`]).
    pub past_cap: Vec<(&'static str, String)>,
}

/// The id by which a finding names what it is about.
fn named_by(candidate: &InsightCandidate) -> Option<Uuid> {
    candidate.resource_id.or(candidate.telemetry_service_id)
}

fn clamp(value: &str, max: usize) -> String {
    slice_utf16(value, max).to_string()
}

fn is_terminal(status: &str) -> bool {
    status == STATUS_RESOLVED || status == STATUS_DISMISSED
}

/// Files a project's findings, in their order (Node's `InsightStore.upsertCandidates`).
/// One finding that cannot be written does not stop the others. Each keeps what it is about; where
/// that cannot be read, a new insight says nothing of it, and one that is open keeps what it said.
pub async fn upsert_candidates(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
) -> UpsertCandidatesResult {
    let mut result = UpsertCandidatesResult::default();
    let mut dropped = Vec::new();
    let abouts = about::read(pool, project_id, candidates.iter().filter_map(named_by))
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%project_id, "AI Insights: could not read what the findings are about: {error}");
            HashMap::new()
        });
    for candidate in candidates {
        let fingerprint = clamp(&candidate.fingerprint, INSIGHT_LONG_TEXT_MAX_LENGTH);
        let finding = Finding {
            candidate,
            fingerprint: &fingerprint,
            about: named_by(candidate).and_then(|named| abouts.get(&named)),
        };
        match upsert_candidate(pool, project_id, finding, now, &mut result).await {
            Ok(true) => {}
            Ok(false) => {
                result.dropped_by_cap += 1;
                dropped.push(fingerprint);
                if let Some(service) = candidate.telemetry_service_id {
                    let turn = turn_of(&service.to_string(), candidate.metric_name.as_deref());
                    result.past_cap.push((candidate.insight_type, turn));
                }
            }
            Err(error) => {
                result.failed += 1;
                tracing::error!(
                    project_id = %project_id,
                    fingerprint = %candidate.fingerprint,
                    error = %error,
                    "AI Insights: could not file a finding; continuing with the others"
                );
                one_failed("insights", &error);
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

/// A finding to file: its row's fingerprint, and what it is about where that is known.
#[derive(Clone, Copy)]
struct Finding<'a> {
    candidate: &'a InsightCandidate,
    fingerprint: &'a str,
    about: Option<&'a About>,
}

/// Files one finding, unless it is a new one and the scan has filed as many of those as it may:
/// `false` then.
async fn upsert_candidate(
    pool: &PgPool,
    project_id: Uuid,
    Finding {
        candidate,
        fingerprint,
        about,
    }: Finding<'_>,
    now: DateTime<Utc>,
    result: &mut UpsertCandidatesResult,
) -> Result<bool, sqlx::Error> {
    let title = clamp(&candidate.title, INSIGHT_LONG_TEXT_MAX_LENGTH);
    let service_name = candidate
        .service_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(|name| clamp(name, INSIGHT_LONG_TEXT_MAX_LENGTH));

    let existing = sqlx::query(
        r#"SELECT "_id", "status", "occurrenceCount", "humanVerdictAt", "lastSeenAt"
           FROM "AIInsight"
           WHERE "projectId" = $1 AND "fingerprint" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = existing {
        let id: Uuid = row.try_get("_id")?;
        let status: String = row.try_get("status")?;

        if !is_terminal(&status) {
            let occurrence_count: Option<i32> = row.try_get("occurrenceCount")?;
            // The owners of its files are its triage's to say, and what it waits behind is said at
            // the end of the scan ([`super::attention`]): both stay.
            sqlx::query(
                r#"UPDATE "AIInsight"
                   SET "lastSeenAt" = $2,
                       "occurrenceCount" = $3,
                       "severity" = $4,
                       "title" = $5,
                       "detailMarkdown" = $6,
                       "evidence" = $7::jsonb
                            || CASE WHEN "evidence" ? 'codeOwners'
                               THEN jsonb_build_object('codeOwners', "evidence" -> 'codeOwners')
                               ELSE '{}'::jsonb END
                            || CASE WHEN "evidence" ? 'relatedTo'
                               THEN jsonb_build_object('relatedTo', "evidence" -> 'relatedTo')
                               ELSE '{}'::jsonb END,
                       "resourceId" = CASE WHEN $8::uuid IS NULL THEN "resourceId" ELSE $8 END,
                       "resourceType" = CASE WHEN $8::uuid IS NULL THEN "resourceType" ELSE $9 END,
                       "dataStoreId" = CASE WHEN $8::uuid IS NULL THEN "dataStoreId" ELSE $10 END,
                       "serviceName" = COALESCE($11, "serviceName"),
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
            .bind(about.map(|about| about.resource_id))
            .bind(about.map(|about| about.kind.as_str()))
            .bind(about.and_then(|about| about.data_store_id))
            .bind(&service_name)
            .execute(pool)
            .await?;
            result.refreshed += 1;
            return Ok(true);
        }

        // Quiet for a while after a person closed it, inclusive at the boundary. Dismissing always
        // dates the verdict; resolving keeps an earlier Confirmed verdict, so it counts from the
        // last time the scan saw it open where that is later. A closed row that cannot be dated
        // stays quiet.
        let verdict_at: Option<DateTime<Utc>> = row.try_get("humanVerdictAt")?;
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let (closed_at, cooldown) = if status == STATUS_DISMISSED {
            (
                verdict_at.or(last_seen_at),
                ChronoDuration::days(DISMISSED_COOLDOWN_DAYS),
            )
        } else {
            (
                verdict_at.max(last_seen_at),
                ChronoDuration::hours(RESOLVED_COOLDOWN_HOURS),
            )
        };
        let within_cooldown = closed_at.is_none_or(|closed_at| now - closed_at <= cooldown);
        let is_worse = within_cooldown
            && status == STATUS_DISMISSED
            && got_worse(pool, project_id, fingerprint, candidate.severity, now).await?;
        if within_cooldown && !is_worse {
            result.suppressed += 1;
            return Ok(true);
        }
    }

    if result.created.len() >= MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN {
        return Ok(false);
    }

    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "createdAt", "updatedAt", "projectId", "insightType",
               "status", "severity", "fingerprint", "title", "detailMarkdown", "evidence",
               "firstSeenAt", "lastSeenAt", "occurrenceCount", "serviceName",
               "telemetryServiceId", "telemetryExceptionId", "traceId", "metricName",
               "resourceId", "resourceType", "dataStoreId", "createdByActorType"
           )
           VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $2, $2, 1, $11, $12, $13,
                   $14, $15, $16, $17, $18, 'System')"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(candidate.insight_type)
    .bind(STATUS_DETECTED)
    .bind(candidate.severity)
    .bind(fingerprint)
    .bind(&title)
    .bind(&candidate.detail_markdown)
    .bind(&candidate.evidence)
    .bind(&service_name)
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
    .bind(about.map(|about| about.resource_id))
    .bind(about.map(|about| about.kind.as_str()))
    .bind(about.and_then(|about| about.data_store_id))
    .execute(pool)
    .await?;
    result.created.push(id);
    Ok(true)
}

/// Whether a finding of this `severity` is worse than when people dismissed it within the last
/// [`DISMISSED_COOLDOWN_DAYS`]. One that was filed again after a dismissal had got worse then,
/// whatever its severity was when it was closed: a finding whose severity goes up and down does
/// not come back after every dismissal.
async fn got_worse(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
    severity: &str,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let dismissed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "severity" FROM "AIInsight"
           WHERE "projectId" = $1 AND "fingerprint" = $2 AND "status" = $3
             AND COALESCE("humanVerdictAt", "lastSeenAt") >= $4 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .bind(STATUS_DISMISSED)
    .bind(now - ChronoDuration::days(DISMISSED_COOLDOWN_DAYS))
    .fetch_all(pool)
    .await?;
    let worst = dismissed
        .iter()
        .map(|severity| severity_rank(severity))
        .reduce(|worst, again| again.min(worst.saturating_sub(1)));
    Ok(worst.is_some_and(|worst| severity_rank(severity) < worst))
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod coverage_tests;
