//! Where the scan's findings are filed (Node's `InsightStore.upsertCandidates` and the
//! status writes of `InsightScanner.routeNewInsight`).
//!
//! Before upserting, co-occurring candidates and recently active open insights
//! are deterministically clustered into unified episodes via [`super::correlator`]:
//!
//! - Episode primaries are promoted within the impact-priority order so each
//!   episode's primary survives the per-scan cap and is routed before its
//!   secondary siblings.
//! - If an unopened episode primary is suppressed by human cooldown or fails to
//!   upsert, the first live sibling is promoted to primary so the episode is
//!   never left without a coordinated fix owner.
//! - Existing open insights whose episode grew this tick have their
//!   `evidence.correlation` refreshed on a best-effort basis.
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

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::about::{self, About};
use super::connected_services::read_adjacent_service_ids_by_service_id;
use super::correlator::{
    attach_correlation_evidence, correlate, parse_correlation_evidence, severity_rank,
    CorrelatableInsightInput, CorrelationEvidence, CorrelatorOptions, CorrelatorSource,
    InsightCorrelationResult, InsightEpisode, DEFAULT_CORRELATION_WINDOW_MINUTES,
};
use super::exception_text::slice_utf16;
use super::turns::turn_of;
use super::{InsightCandidate, SetApart};

/// The most new insights one scan files for a project; the rest come back on a later scan
/// while their signal lasts.
pub const MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN: usize = 10;

/// How long a finding a person dismissed stays quiet, unless it gets worse.
pub const DISMISSED_COOLDOWN_DAYS: i64 = 30;

/// How long a finding a person resolved stays quiet.
pub const RESOLVED_COOLDOWN_HOURS: i64 = 24;

/// Maximum open insights loaded for correlation per scan tick
/// (`MAX_OPEN_INSIGHTS_FOR_CORRELATION`).
pub const MAX_OPEN_INSIGHTS_FOR_CORRELATION: i64 = 200;

/// `AIInsight.fingerprint`, `title`, `serviceName` and `metricName` (`ColumnLength.LongText`).
pub const INSIGHT_LONG_TEXT_MAX_LENGTH: usize = 500;

/// `AIInsight.traceId` (`ColumnLength.ShortText`).
pub const INSIGHT_TRACE_ID_MAX_LENGTH: usize = 100;

/// `AIInsightStatus.Detected`: a new row, before the scan routes it.
pub const STATUS_DETECTED: &str = "Detected";
/// `AIInsightStatus.ActionRequired`.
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
    /// Multi-finding correlated episodes discovered this tick.
    pub correlated_episodes: Vec<InsightEpisode>,
}

/// Optional parameters for [`upsert_candidates_with_options`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UpsertOptions<'a> {
    pub skip_correlation: bool,
    pub window_minutes: Option<i64>,
    /// What an insight tells of its episode's other findings leaves out those of these resources.
    pub set_apart: Option<&'a SetApart>,
}

struct OpenInsightRow {
    id: Uuid,
    fingerprint: String,
    insight_type: String,
    title: String,
    severity: String,
    status: String,
    service_name: Option<String>,
    telemetry_service_id: Option<Uuid>,
    about: Option<About>,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    fix_ai_run_id: Option<Uuid>,
    evidence: Option<Value>,
}

/// What an insight's row says it is about: nothing while its kind is empty.
fn about_of(row: &PgRow) -> Option<About> {
    Some(About {
        kind: row.try_get::<Option<String>, _>("resourceType").ok()??,
        resource_id: row.try_get::<Option<Uuid>, _>("resourceId").ok()??,
        data_store_id: row.try_get("dataStoreId").ok()?,
    })
}

/// The id by which a finding names what it is about.
fn named_by(candidate: &InsightCandidate) -> Option<Uuid> {
    candidate.resource_id.or(candidate.telemetry_service_id)
}

struct OpenInsightCorrelationUpdate {
    insight_id: Uuid,
    evidence: Value,
}

struct CorrelateCandidatesResult {
    candidates: Vec<InsightCandidate>,
    correlation: InsightCorrelationResult,
    open_insight_updates: Vec<OpenInsightCorrelationUpdate>,
    open_insight_fingerprints: HashSet<String>,
}

fn clamp(value: &str, max: usize) -> String {
    slice_utf16(value, max).to_string()
}

fn is_terminal(status: &str) -> bool {
    status == STATUS_RESOLVED || status == STATUS_DISMISSED
}

fn candidate_has_correlatable_metadata(candidate: &InsightCandidate) -> bool {
    if candidate.telemetry_service_id.is_some()
        || candidate
            .service_name
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    let ev = Some(&candidate.evidence);
    [
        &["featureFlagRegression", "serviceId"][..],
        &["profile", "serviceId"][..],
        &["trace", "serviceId"][..],
        &["exception", "serviceId"][..],
        &["exceptionStackTrace", "serviceId"][..],
        &["log", "serviceId"][..],
        &["metric", "serviceId"][..],
        &["metricDrift", "primaryEntityId"][..],
        &["llmBadAnswer", "serviceId"][..],
        &["llmToolLoop", "serviceId"][..],
        &["llmCostRegression", "serviceId"][..],
        &["llmBadAnswer", "serviceName"][..],
        &["llmToolLoop", "serviceName"][..],
        &["llmCostRegression", "serviceName"][..],
        &["deployRegression", "response", "commitSha"][..],
        &["deployRegression", "commitSha"][..],
        &["deployRegression", "version"][..],
        &["llmCostRegression", "deployCommitSha"][..],
        &["llmCostRegression", "deployVersion"][..],
    ]
    .iter()
    .any(|path| json_str_at(ev, path).is_some())
}

fn json_str_at<'a>(value: Option<&'a Value>, path: &[&str]) -> Option<&'a str> {
    let mut current = value?;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    current.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn extract_service_id_from_fields(
    telemetry_service_id: Option<Uuid>,
    evidence: Option<&Value>,
) -> String {
    if let Some(id) = telemetry_service_id {
        return id.to_string().to_ascii_lowercase();
    }
    for path in [
        &["featureFlagRegression", "serviceId"][..],
        &["profile", "serviceId"][..],
        &["trace", "serviceId"][..],
        &["exception", "serviceId"][..],
        &["exceptionStackTrace", "serviceId"][..],
        &["log", "serviceId"][..],
        &["metric", "serviceId"][..],
        &["metricDrift", "primaryEntityId"][..],
        &["llmBadAnswer", "serviceId"][..],
        &["llmToolLoop", "serviceId"][..],
        &["llmCostRegression", "serviceId"][..],
    ] {
        if let Some(id) = json_str_at(evidence, path) {
            return id.to_ascii_lowercase();
        }
    }
    String::new()
}

/// Within each correlated episode, promote the primary candidate to the earliest
/// index already occupied by a member of that episode so the primary survives
/// per-scan caps and is routed before its secondary siblings, without reordering
/// unrelated episodes relative to impact-priority order.
pub(crate) fn promote_episode_primaries_within_order(
    candidates: Vec<InsightCandidate>,
) -> Vec<InsightCandidate> {
    let mut ordered = candidates;

    for i in 0..ordered.len() {
        let Some(corr) = parse_correlation_evidence(Some(&ordered[i].evidence)) else {
            continue;
        };
        if corr.episode_key.is_empty() || !corr.is_primary {
            continue;
        }
        let earliest_idx = ordered.iter().position(|entry| {
            parse_correlation_evidence(Some(&entry.evidence))
                .is_some_and(|c| c.episode_key == corr.episode_key)
        });
        if let Some(earliest_idx) = earliest_idx {
            if earliest_idx < i {
                let primary = ordered.remove(i);
                ordered.insert(earliest_idx, primary);
            }
        }
    }

    ordered
}

async fn correlate_candidates(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    abouts: &HashMap<Uuid, About>,
    now: DateTime<Utc>,
    options: UpsertOptions<'_>,
) -> CorrelateCandidatesResult {
    if candidates.is_empty() || !candidates.iter().any(candidate_has_correlatable_metadata) {
        return CorrelateCandidatesResult {
            candidates: candidates.to_vec(),
            correlation: InsightCorrelationResult::default(),
            open_insight_updates: Vec::new(),
            open_insight_fingerprints: HashSet::new(),
        };
    }

    let window_mins = options
        .window_minutes
        .filter(|&m| m >= 0)
        .unwrap_or(DEFAULT_CORRELATION_WINDOW_MINUTES);
    let open_lookback_minutes = (window_mins.saturating_mul(2)).max(120);
    let open_since = now - ChronoDuration::minutes(open_lookback_minutes);

    // Step 1: Best-effort read of recently active open insights for this project.
    let open_insights: Vec<OpenInsightRow> = match sqlx::query(
        r#"SELECT "_id", "fingerprint", "insightType", "title", "severity", "status",
                  "serviceName", "telemetryServiceId", "resourceId", "resourceType",
                  "dataStoreId", "firstSeenAt", "lastSeenAt", "fixAiRunId", "evidence"
           FROM "AIInsight"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Detected', 'ActionRequired', 'FixOpened')
             AND "lastSeenAt" >= $2
           ORDER BY "lastSeenAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(open_since)
    .bind(MAX_OPEN_INSIGHTS_FOR_CORRELATION)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let fingerprint: String =
                    row.try_get::<Option<String>, _>("fingerprint").ok()??;
                let insight_type: String =
                    row.try_get::<Option<String>, _>("insightType").ok()??;
                let title: String = row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| insight_type.clone());
                let severity: String = row
                    .try_get::<Option<String>, _>("severity")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "Medium".to_string());
                let status: String = row
                    .try_get::<Option<String>, _>("status")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| STATUS_DETECTED.to_string());
                Some(OpenInsightRow {
                    id,
                    fingerprint: fingerprint.trim().to_string(),
                    insight_type,
                    title,
                    severity,
                    status,
                    service_name: row.try_get("serviceName").ok().flatten(),
                    telemetry_service_id: row.try_get("telemetryServiceId").ok().flatten(),
                    about: about_of(&row),
                    first_seen_at: row.try_get("firstSeenAt").ok().flatten(),
                    last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
                    fix_ai_run_id: row.try_get("fixAiRunId").ok().flatten(),
                    evidence: row.try_get("evidence").ok().flatten(),
                })
            })
            .filter(|r| !r.fingerprint.is_empty())
            .collect(),
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: open-insight read for correlation failed — correlating current scan batch only"
            );
            Vec::new()
        }
    };

    // Step 2: Build normalized correlator inputs from candidates + open insights.
    let mut candidate_fingerprints: HashSet<String> = HashSet::new();
    let mut open_insight_fingerprints: HashSet<String> = HashSet::new();
    let mut inputs: Vec<CorrelatableInsightInput> =
        Vec::with_capacity(candidates.len() + open_insights.len());
    let mut distinct_service_ids: HashSet<String> = HashSet::new();

    for candidate in candidates {
        let clamped_fp = clamp(&candidate.fingerprint, INSIGHT_LONG_TEXT_MAX_LENGTH);
        candidate_fingerprints.insert(clamped_fp.clone());

        let service_id = extract_service_id_from_fields(
            candidate.telemetry_service_id,
            Some(&candidate.evidence),
        );
        if !service_id.is_empty() {
            distinct_service_ids.insert(service_id);
        }

        inputs.push(CorrelatableInsightInput {
            fingerprint: clamped_fp,
            insight_type: candidate.insight_type.to_string(),
            title: candidate.title.clone(),
            severity: candidate.severity.to_string(),
            source: CorrelatorSource::Candidate,
            insight_id: None,
            telemetry_service_id: candidate.telemetry_service_id.map(|id| id.to_string()),
            about: named_by(candidate)
                .and_then(|named| abouts.get(&named))
                .map(About::ids)
                .unwrap_or_default(),
            service_name: candidate.service_name.clone(),
            evidence: Some(candidate.evidence.clone()),
            impact_priority_score: None,
            commit_sha: None,
            release_version: None,
            detected_at: Some(now),
            first_seen_at: None,
            last_seen_at: None,
            has_fix_dispatched: false,
            fix_ai_run_id: None,
        });
    }

    for open in &open_insights {
        open_insight_fingerprints.insert(open.fingerprint.clone());
        let service_id =
            extract_service_id_from_fields(open.telemetry_service_id, open.evidence.as_ref());
        if !service_id.is_empty() {
            distinct_service_ids.insert(service_id);
        }

        inputs.push(CorrelatableInsightInput {
            fingerprint: open.fingerprint.clone(),
            insight_type: open.insight_type.clone(),
            title: open.title.clone(),
            severity: open.severity.clone(),
            source: CorrelatorSource::OpenInsight,
            insight_id: Some(open.id.to_string()),
            telemetry_service_id: open.telemetry_service_id.map(|id| id.to_string()),
            about: open.about.as_ref().map(About::ids).unwrap_or_default(),
            service_name: open.service_name.clone(),
            evidence: open.evidence.clone(),
            impact_priority_score: None,
            commit_sha: None,
            release_version: None,
            detected_at: None,
            first_seen_at: open.first_seen_at,
            last_seen_at: open.last_seen_at,
            has_fix_dispatched: open.fix_ai_run_id.is_some() || open.status == STATUS_FIX_OPENED,
            fix_ai_run_id: open.fix_ai_run_id.map(|id| id.to_string()),
        });
    }

    // Step 3: Best-effort 1-hop Service Map adjacency when >= 2 distinct services are involved.
    let connected_services = if distinct_service_ids.len() >= 2 {
        match read_adjacent_service_ids_by_service_id(pool, project_id, &distinct_service_ids).await
        {
            Ok(adj) => adj,
            Err(error) => {
                tracing::debug!(
                    project_id = %project_id,
                    error = %error,
                    "AI Insights: 1-hop service topology read failed — correlating without topology edges"
                );
                HashMap::new()
            }
        }
    } else {
        HashMap::new()
    };

    // Step 4: Run pure deterministic correlation.
    let correlation = correlate(
        &inputs,
        &CorrelatorOptions {
            connected_services,
            window_minutes: Some(window_mins),
            now: Some(now),
            set_apart: options.set_apart.cloned().unwrap_or_default(),
            ..Default::default()
        },
    );

    if correlation.correlated_episodes.is_empty() {
        return CorrelateCandidatesResult {
            candidates: candidates.to_vec(),
            correlation,
            open_insight_updates: Vec::new(),
            open_insight_fingerprints,
        };
    }

    // Step 5: Stamp evidence.correlation onto correlated candidates without mutating inputs.
    let stamped_candidates: Vec<InsightCandidate> = candidates
        .iter()
        .map(|candidate| {
            let clamped_fp = clamp(&candidate.fingerprint, INSIGHT_LONG_TEXT_MAX_LENGTH);
            let mut next = candidate.clone();
            if let Some(corr) = correlation.correlation_by_fingerprint.get(&clamped_fp) {
                attach_correlation_evidence(&mut next.evidence, corr);
            }
            next
        })
        .collect();

    let ordered_candidates = promote_episode_primaries_within_order(stamped_candidates);

    // Step 6: Collect best-effort correlation updates for existing open insights not re-emitted this tick.
    let mut open_insight_updates: Vec<OpenInsightCorrelationUpdate> = Vec::new();
    for open in &open_insights {
        if candidate_fingerprints.contains(&open.fingerprint) {
            continue;
        }
        let Some(corr) = correlation
            .correlation_by_fingerprint
            .get(&open.fingerprint)
        else {
            continue;
        };
        if parse_correlation_evidence(open.evidence.as_ref()).is_some_and(|prev| prev.same_as(corr))
        {
            continue;
        }
        let mut next_evidence = open
            .evidence
            .clone()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        attach_correlation_evidence(&mut next_evidence, corr);
        open_insight_updates.push(OpenInsightCorrelationUpdate {
            insight_id: open.id,
            evidence: next_evidence,
        });
    }

    CorrelateCandidatesResult {
        candidates: ordered_candidates,
        correlation,
        open_insight_updates,
        open_insight_fingerprints,
    }
}

/// Files a project's findings, in their order (Node's `InsightStore.upsertCandidates`).
/// One finding that cannot be written does not stop the others. An insight tells of the others in
/// its episode, those of `set_apart` left out.
pub async fn upsert_candidates(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
    set_apart: &SetApart,
) -> UpsertCandidatesResult {
    let options = UpsertOptions {
        set_apart: Some(set_apart),
        ..UpsertOptions::default()
    };
    upsert_candidates_with_options(pool, project_id, candidates, now, options).await
}

/// Files a project's findings with explicit correlation options. Each keeps what it is about; where
/// that cannot be read, a new insight says nothing of it, and one that is open keeps what it said.
pub async fn upsert_candidates_with_options(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
    options: UpsertOptions<'_>,
) -> UpsertCandidatesResult {
    let mut result = UpsertCandidatesResult::default();
    let mut dropped = Vec::new();
    let abouts = about::read(pool, project_id, candidates.iter().filter_map(named_by))
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%project_id, "AI Insights: could not read what the findings are about: {error}");
            HashMap::new()
        });

    let (candidates_to_upsert, open_insight_updates, open_insight_fingerprints) =
        if !options.skip_correlation && !candidates.is_empty() {
            let correlated =
                correlate_candidates(pool, project_id, candidates, &abouts, now, options).await;
            result.correlated_episodes = correlated.correlation.correlated_episodes;
            (
                correlated.candidates,
                correlated.open_insight_updates,
                correlated.open_insight_fingerprints,
            )
        } else {
            (candidates.to_vec(), Vec::new(), HashSet::new())
        };

    // Fail-safe recovery: if a correlated episode's unopened primary candidate
    // is suppressed by cooldown or fails to upsert, promote the first live
    // sibling so the remaining findings keep a coordinated fix owner.
    let mut suppressed_or_failed_primary_episodes: HashSet<String> = HashSet::new();
    let mut promoted_primary_by_episode: HashMap<String, String> = HashMap::new();

    for raw_candidate in &candidates_to_upsert {
        let mut candidate = raw_candidate.clone();
        let fingerprint = clamp(&candidate.fingerprint, INSIGHT_LONG_TEXT_MAX_LENGTH);
        let initial_corr = parse_correlation_evidence(Some(&candidate.evidence));
        let is_unopened_primary = initial_corr
            .as_ref()
            .is_some_and(|c| c.is_primary && !open_insight_fingerprints.contains(&fingerprint));

        if let Some(ref corr) = initial_corr {
            if !corr.is_primary && suppressed_or_failed_primary_episodes.contains(&corr.episode_key)
            {
                let mut updated_corr: CorrelationEvidence = corr.clone();
                if let Some(promoted_fp) = promoted_primary_by_episode.get(&corr.episode_key) {
                    updated_corr.is_primary = false;
                    let is_all_told = options.set_apart.is_none_or(SetApart::is_empty);
                    if is_all_told || corr.tells_of(promoted_fp) {
                        updated_corr.primary_fingerprint = promoted_fp.clone();
                    }
                    updated_corr.suppress_duplicate_fix_dispatch = true;
                } else {
                    updated_corr.is_primary = true;
                    updated_corr.primary_fingerprint = fingerprint.clone();
                    updated_corr.suppress_duplicate_fix_dispatch = false;
                }
                attach_correlation_evidence(&mut candidate.evidence, &updated_corr);
            }
        }

        let finding = Finding {
            candidate: &candidate,
            fingerprint: &fingerprint,
            about: named_by(&candidate).and_then(|named| abouts.get(&named)),
        };
        match upsert_candidate(pool, project_id, finding, now, &mut result).await {
            Ok(UpsertOutcome::Created | UpsertOutcome::Refreshed) => {
                if let Some(ref corr) = initial_corr {
                    if !corr.is_primary
                        && suppressed_or_failed_primary_episodes.contains(&corr.episode_key)
                        && !promoted_primary_by_episode.contains_key(&corr.episode_key)
                    {
                        promoted_primary_by_episode.insert(corr.episode_key.clone(), fingerprint);
                    }
                }
            }
            Ok(UpsertOutcome::Suppressed) => {
                if is_unopened_primary {
                    if let Some(ref corr) = initial_corr {
                        suppressed_or_failed_primary_episodes.insert(corr.episode_key.clone());
                    }
                }
            }
            Ok(UpsertOutcome::DroppedByCap(fp)) => {
                dropped.push(fp);
                if let Some(service) = candidate.telemetry_service_id {
                    let turn = turn_of(&service.to_string(), candidate.metric_name.as_deref());
                    result.past_cap.push((candidate.insight_type, turn));
                }
            }
            Err(error) => {
                if is_unopened_primary {
                    if let Some(ref corr) = initial_corr {
                        suppressed_or_failed_primary_episodes.insert(corr.episode_key.clone());
                    }
                }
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

    // Best-effort refresh of evidence.correlation on already-open insights whose episode grew this tick.
    if !result.created.is_empty() || result.refreshed > 0 {
        for open_update in open_insight_updates {
            if let Err(error) = sqlx::query(
                r#"UPDATE "AIInsight"
                   SET "evidence" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(open_update.insight_id)
            .bind(&open_update.evidence)
            .execute(pool)
            .await
            {
                tracing::debug!(
                    insight_id = %open_update.insight_id,
                    error = %error,
                    "AI Insights: failed to update correlation evidence on open insight — continuing"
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

enum UpsertOutcome {
    Created,
    Refreshed,
    Suppressed,
    DroppedByCap(String),
}

/// A finding to file: its row's fingerprint, and what it is about where that is known.
#[derive(Clone, Copy)]
struct Finding<'a> {
    candidate: &'a InsightCandidate,
    fingerprint: &'a str,
    about: Option<&'a About>,
}

/// Files one finding.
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
) -> Result<UpsertOutcome, sqlx::Error> {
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
            // The owners of its files are its triage's to say, not the detector's: they stay.
            sqlx::query(
                r#"UPDATE "AIInsight"
                   SET "lastSeenAt" = $2,
                       "occurrenceCount" = $3,
                       "severity" = $4,
                       "title" = $5,
                       "detailMarkdown" = $6,
                       "evidence" = CASE WHEN "evidence" ? 'codeOwners'
                            THEN $7::jsonb || jsonb_build_object('codeOwners', "evidence" -> 'codeOwners')
                            ELSE $7::jsonb END,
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
            return Ok(UpsertOutcome::Refreshed);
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
        let is_worse = within_cooldown
            && status == STATUS_DISMISSED
            && got_worse(pool, project_id, fingerprint, candidate.severity, now).await?;
        if within_cooldown && !is_worse {
            result.suppressed += 1;
            return Ok(UpsertOutcome::Suppressed);
        }
    }

    if result.created.len() >= MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN {
        result.dropped_by_cap += 1;
        return Ok(UpsertOutcome::DroppedByCap(fingerprint.to_string()));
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
    Ok(UpsertOutcome::Created)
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

/// Routes a new insight: it waits for a person, `ActionRequired` (Node's `routeNewInsight`).
/// A row someone already moved is left as it is.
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

/// Lists any insights in `project_id` left in `Detected` by a previous run
/// (`rerouteStrandedInsights`).
pub async fn find_stranded_detected_insights(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id"
           FROM "AIInsight"
           WHERE "projectId" = $1 AND "status" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(STATUS_DETECTED)
    .fetch_all(pool)
    .await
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

#[cfg(test)]
#[path = "store_tests.rs"]
mod coverage_tests;
