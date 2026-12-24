//! Investigation scoring from recorded, labeled runs (Node's `EvalCorpus.ts`, `EvalScores.ts`,
//! and score mode of `Scripts/AI/RunInvestigationEval.ts`).
//!
//! Exports completed, labeled (`humanVerdict` or `autoGrade` set) `Investigation` runs and their
//! `AIRunEvent` trails from PostgreSQL (never calling any LLM, never running migrations), computes
//! the five G3 scores + grader-vs-responder agreement separately for incidents and alerts, writes
//! `./eval-corpus.json`, and prints the report.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::investigation_grading::AutoGrade;
use ou_config::{DatastoreConfig, EnvSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Default number of labeled runs exported when `--limit` is omitted.
pub const DEFAULT_CORPUS_LIMIT: usize = 200;

/// Maximum runs queried per export (Node's `LIMIT_MAX` cap).
pub const MAX_CORPUS_LIMIT: usize = 10_000;

/// Below this many labeled runs (or runs judged both ways), numbers are noise, not measurement.
pub const MINIMUM_TRUSTWORTHY_CORPUS_SIZE: usize = 20;

/// Default output file written by `ai-eval` score mode.
pub const SCORE_OUTPUT_PATH: &str = "./eval-corpus.json";

/// Connects to PostgreSQL using `ou_config::DatastoreConfig::from_env` without running migrations.
/// Respects `DATABASE_URL` if set; otherwise builds options from `DATABASE_HOST`, `DATABASE_PORT`,
/// `DATABASE_USERNAME`, `DATABASE_PASSWORD`, `DATABASE_NAME`, and `DATABASE_SSL_*`.
pub async fn connect_read_only_postgres(env: &EnvSource) -> Result<PgPool, String> {
    let connect_options = if let Some(url) = env.get_non_empty("DATABASE_URL") {
        url.parse::<PgConnectOptions>()
            .map_err(|e| format!("Invalid DATABASE_URL: {e}"))?
    } else {
        let settings = DatastoreConfig::from_env(env).postgres;
        let mut opts = PgConnectOptions::new()
            .host(&settings.host)
            .port(settings.port)
            .username(&settings.username)
            .password(&settings.password)
            .database(&settings.database);
        if let Some(tls) = &settings.tls {
            opts = opts.ssl_mode(if tls.verify {
                PgSslMode::VerifyCa
            } else {
                PgSslMode::Require
            });
            if let Some(ca) = &tls.ca_pem {
                opts = opts.ssl_root_cert_from_pem(ca.as_bytes().to_vec());
            }
        } else {
            opts = opts.ssl_mode(PgSslMode::Disable);
        }
        opts
    };

    PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(15))
        .connect_with(connect_options)
        .await
        .map_err(|e| format!("Failed to connect to PostgreSQL: {e}"))
}

/// Subject kind of an investigation run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoldenCaseSubjectType {
    /// An incident investigation.
    Incident,
    /// An alert investigation.
    Alert,
}

impl GoldenCaseSubjectType {
    /// Display string matching Node (`"Incident"` / `"Alert"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }
}

/// Responder panel verdict (`AIRunHumanVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HumanVerdict {
    /// Responder confirmed the root cause.
    Confirmed,
    /// Responder rejected the root cause.
    Rejected,
}

impl HumanVerdict {
    /// Parses a database string into a [`HumanVerdict`].
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw?.trim() {
            "Confirmed" => Some(Self::Confirmed),
            "Rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// Automatic on-resolve grade (`AIRunAutoGrade`), matching `ou_ai::investigation_grading::AutoGrade`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvalAutoGrade {
    /// Analysis matched the human-written root cause.
    Match,
    /// Analysis partially matched the root cause.
    Partial,
    /// Analysis missed the root cause.
    Mismatch,
}

impl EvalAutoGrade {
    /// Parses a database or judge string (`"Match"`, `"Partial"`, `"Mismatch"`, any case).
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw?.trim().to_ascii_lowercase().as_str() {
            "match" => Some(Self::Match),
            "partial" => Some(Self::Partial),
            "mismatch" => Some(Self::Mismatch),
            _ => None,
        }
    }

    /// Canonical string (`"Match"`, `"Partial"`, `"Mismatch"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Match => "Match",
            Self::Partial => "Partial",
            Self::Mismatch => "Mismatch",
        }
    }

    /// Rank for comparing replay vs original (`Match=2`, `Partial=1`, `Mismatch=0`).
    pub const fn rank(self) -> i32 {
        match self {
            Self::Match => 2,
            Self::Partial => 1,
            Self::Mismatch => 0,
        }
    }
}

impl From<AutoGrade> for EvalAutoGrade {
    fn from(value: AutoGrade) -> Self {
        match value {
            AutoGrade::Match => Self::Match,
            AutoGrade::Partial => Self::Partial,
            AutoGrade::Mismatch => Self::Mismatch,
        }
    }
}

/// Human verdict and/or automatic grade on a golden case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoldenCaseLabel {
    /// Responder verdict (`Confirmed` / `Rejected`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_verdict: Option<HumanVerdict>,
    /// Automatic on-resolve grade (`Match` / `Partial` / `Mismatch`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_grade: Option<EvalAutoGrade>,
}

/// Deterministic per-run evidence statistics derived from `AIRunEvent` rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoldenCaseConfidenceStats {
    /// Events carrying a server-minted `citationId`.
    pub citations_minted: usize,
    /// Successful tool calls whose `resultSummary.rowCount > 0`.
    pub data_bearing_tool_calls: usize,
    /// Total finished tool calls (`ToolCallCompleted` + `ToolCallFailed`).
    pub tool_calls_total: usize,
    /// Failed tool calls (`ToolCallFailed`).
    pub tool_calls_failed: usize,
}

/// Skeletal event entry exported into `eval-corpus.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoldenCaseEvent {
    /// Sequence number within the run.
    pub sequence: i32,
    /// Event type (`ToolCallCompleted`, `ToolCallFailed`, `LlmCallCompleted`, ...).
    pub event_type: String,
    /// Tool name, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// `Some(true)` for `ToolCallCompleted`, `Some(false)` for `ToolCallFailed`, `None` otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

/// One labeled completed investigation run exported to `eval-corpus.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoldenCase {
    /// `AIRun._id`.
    pub run_id: String,
    /// `AIRun.projectId`.
    pub project_id: String,
    /// `"Incident"` or `"Alert"`.
    pub subject_type: GoldenCaseSubjectType,
    /// ISO 8601 timestamp of completion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// Ground-truth labels recorded on the run.
    pub label: GoldenCaseLabel,
    /// Deterministic evidence stats derived from the event trail.
    pub confidence: GoldenCaseConfidenceStats,
    /// Whether an AI `RootCause` feed item exists for the run's subject.
    pub analysis_posted: bool,
    /// Skeletal event trail in ascending sequence order.
    pub events: Vec<GoldenCaseEvent>,
}

/// Structural projection of an `AIRunEvent` row for pure unit testing.
#[derive(Debug, Clone, Default)]
pub struct CorpusEventInput {
    /// Sequence number.
    pub sequence: i32,
    /// Event type string.
    pub event_type: String,
    /// Optional tool name.
    pub tool_name: Option<String>,
    /// Optional citation id.
    pub citation_id: Option<String>,
    /// Optional `resultSummary` JSON object.
    pub result_summary: Option<Value>,
}

/// Whether a tool result row count counts as data-bearing (`rowCount > 0`, matching
/// `AIConfidenceSignal.isDataBearingRowCount`).
pub fn is_data_bearing_row_count(row_count: Option<u64>) -> bool {
    row_count.is_some_and(|n| n > 0)
}

/// Derives deterministic evidence stats from a run's `AIRunEvent` trail (`EvalCorpus.deriveConfidenceStats`).
pub fn derive_confidence_stats(events: &[CorpusEventInput]) -> GoldenCaseConfidenceStats {
    let mut stats = GoldenCaseConfidenceStats::default();
    for event in events {
        if event.citation_id.as_deref().is_some_and(|s| !s.is_empty()) {
            stats.citations_minted += 1;
        }
        if event.event_type == "ToolCallCompleted" {
            stats.tool_calls_total += 1;
            let row_count = event
                .result_summary
                .as_ref()
                .and_then(|v| v.get("rowCount"))
                .and_then(Value::as_u64);
            if is_data_bearing_row_count(row_count) {
                stats.data_bearing_tool_calls += 1;
            }
        } else if event.event_type == "ToolCallFailed" {
            stats.tool_calls_total += 1;
            stats.tool_calls_failed += 1;
        }
    }
    stats
}

/// Projects raw event rows into skeletal [`GoldenCaseEvent`] entries.
pub fn to_golden_case_events(events: &[CorpusEventInput]) -> Vec<GoldenCaseEvent> {
    events
        .iter()
        .map(|event| {
            let ok = match event.event_type.as_str() {
                "ToolCallCompleted" => Some(true),
                "ToolCallFailed" => Some(false),
                _ => None,
            };
            GoldenCaseEvent {
                sequence: event.sequence,
                event_type: event.event_type.clone(),
                tool_name: event.tool_name.clone(),
                ok,
            }
        })
        .collect()
}

/// Exports the golden corpus of completed, labeled investigation runs from PostgreSQL
/// (`EvalCorpus.exportCorpus`).
pub async fn export_corpus(
    pool: &PgPool,
    project_id: Option<Uuid>,
    limit: usize,
) -> Result<Vec<GoldenCase>, String> {
    let clamped_limit = limit.clamp(1, MAX_CORPUS_LIMIT) as i64;

    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "completedAt", "humanVerdict", "autoGrade",
                  "triggeredByIncidentId", "triggeredByAlertId"
             FROM "AIRun"
            WHERE "runType" = 'Investigation'
              AND "status" = 'Completed'
              AND "deletedAt" IS NULL
              AND ("humanVerdict" IS NOT NULL OR "autoGrade" IS NOT NULL)
              AND ($1::uuid IS NULL OR "projectId" = $1)
            ORDER BY "completedAt" DESC NULLS LAST
            LIMIT $2"#,
    )
    .bind(project_id)
    .bind(clamped_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to query labeled AIRun rows: {e}"))?;

    let mut cases = Vec::with_capacity(rows.len());

    for row in rows {
        let run_id: Uuid = row
            .try_get("_id")
            .map_err(|e| format!("Failed reading AIRun._id: {e}"))?;
        let row_project_id: Uuid = row
            .try_get("projectId")
            .map_err(|e| format!("Failed reading AIRun.projectId: {e}"))?;
        let incident_id: Option<Uuid> = row
            .try_get("triggeredByIncidentId")
            .map_err(|e| format!("Failed reading AIRun.triggeredByIncidentId: {e}"))?;
        let alert_id: Option<Uuid> = row
            .try_get("triggeredByAlertId")
            .map_err(|e| format!("Failed reading AIRun.triggeredByAlertId: {e}"))?;

        let (subject_type, subject_id) = if let Some(id) = incident_id {
            (GoldenCaseSubjectType::Incident, id)
        } else if let Some(id) = alert_id {
            (GoldenCaseSubjectType::Alert, id)
        } else {
            continue;
        };

        let completed_at: Option<DateTime<Utc>> = row
            .try_get("completedAt")
            .map_err(|e| format!("Failed reading AIRun.completedAt: {e}"))?;
        let human_verdict_raw: Option<String> = row
            .try_get("humanVerdict")
            .map_err(|e| format!("Failed reading AIRun.humanVerdict: {e}"))?;
        let auto_grade_raw: Option<String> = row
            .try_get("autoGrade")
            .map_err(|e| format!("Failed reading AIRun.autoGrade: {e}"))?;

        let event_rows = sqlx::query(
            r#"SELECT "sequence", "eventType", "toolName", "citationId", "resultSummary"
                 FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
                ORDER BY "sequence" ASC
                LIMIT $2"#,
        )
        .bind(run_id)
        .bind(MAX_CORPUS_LIMIT as i64)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("Failed to query AIRunEvent for run {run_id}: {e}"))?;

        let mut event_inputs = Vec::with_capacity(event_rows.len());
        for ev in event_rows {
            event_inputs.push(CorpusEventInput {
                sequence: ev
                    .try_get::<Option<i32>, _>("sequence")
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                event_type: ev
                    .try_get::<Option<String>, _>("eventType")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                tool_name: ev.try_get::<Option<String>, _>("toolName").ok().flatten(),
                citation_id: ev.try_get::<Option<String>, _>("citationId").ok().flatten(),
                result_summary: ev
                    .try_get::<Option<Value>, _>("resultSummary")
                    .ok()
                    .flatten(),
            });
        }

        let analysis_posted = has_posted_analysis(pool, subject_type, subject_id).await?;

        cases.push(GoldenCase {
            run_id: run_id.to_string(),
            project_id: row_project_id.to_string(),
            subject_type,
            completed_at: completed_at.map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
            label: GoldenCaseLabel {
                human_verdict: HumanVerdict::parse(human_verdict_raw.as_deref()),
                auto_grade: EvalAutoGrade::parse(auto_grade_raw.as_deref()),
            },
            confidence: derive_confidence_stats(&event_inputs),
            analysis_posted,
            events: to_golden_case_events(&event_inputs),
        });
    }

    Ok(cases)
}

async fn has_posted_analysis(
    pool: &PgPool,
    subject_type: GoldenCaseSubjectType,
    subject_id: Uuid,
) -> Result<bool, String> {
    let exists: bool = match subject_type {
        GoldenCaseSubjectType::Incident => sqlx::query_scalar(
            r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentFeed"
                        WHERE "incidentId" = $1
                          AND "incidentFeedEventType" = 'RootCause'
                          AND "deletedAt" IS NULL
                   )"#,
        )
        .bind(subject_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("Failed checking IncidentFeed for {subject_id}: {e}"))?,
        GoldenCaseSubjectType::Alert => sqlx::query_scalar(
            r#"SELECT EXISTS(
                       SELECT 1 FROM "AlertFeed"
                        WHERE "alertId" = $1
                          AND "alertFeedEventType" = 'RootCause'
                          AND "deletedAt" IS NULL
                   )"#,
        )
        .bind(subject_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("Failed checking AlertFeed for {subject_id}: {e}"))?,
    };
    Ok(exists)
}

/// A ratio score with honest `None` when denominator is zero (`EvalScore`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalScore {
    /// `numerator / denominator`, or `None` when `denominator == 0`.
    pub value: Option<f64>,
    /// Numerator count.
    pub numerator: usize,
    /// Denominator count.
    pub denominator: usize,
}

impl EvalScore {
    /// Builds a score with `None` whenever `denominator == 0`.
    pub fn make(numerator: usize, denominator: usize) -> Self {
        Self {
            value: if denominator == 0 {
                None
            } else {
                Some((numerator as f64) / (denominator as f64))
            },
            numerator,
            denominator,
        }
    }
}

/// Grader-vs-responder agreement for one subject category (`GradeAgreement`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeAgreement {
    /// Agreement rate among runs graded `Match` or `Mismatch` and judged by a responder.
    pub agreement: EvalScore,
    /// Graded `Match`, rejected by responder (too generous).
    pub match_but_rejected_count: usize,
    /// Graded `Mismatch`, confirmed by responder (too strict).
    pub mismatch_but_confirmed_count: usize,
    /// Graded `Partial` and judged by responder (counted apart).
    pub partial_count: usize,
    /// True when fewer than [`MINIMUM_TRUSTWORTHY_CORPUS_SIZE`] runs were compared.
    pub sample_too_small: bool,
}

/// Agreement broken out across incidents, alerts, and all (`GradeAgreementReport`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeAgreementReport {
    /// All subjects combined.
    pub all: GradeAgreement,
    /// Incident investigations only.
    pub incidents: GradeAgreement,
    /// Alert investigations only.
    pub alerts: GradeAgreement,
}

/// Full G3 evaluation report computed purely from a [`GoldenCase`] slice (`EvalScoreReport`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalScoreReport {
    /// Total labeled cases in the corpus.
    pub case_count: usize,
    /// True when `case_count < MINIMUM_TRUSTWORTHY_CORPUS_SIZE`.
    pub sample_too_small: bool,
    /// Auto-graded `Match` / all auto-graded cases.
    pub top_hypothesis_precision: EvalScore,
    /// Human `Confirmed` / all human-labeled cases (never blended with auto-grade).
    pub human_confirmed_rate: EvalScore,
    /// Posted analyses backed by >=1 server-minted citation.
    pub citation_grounding_rate: EvalScore,
    /// Aggregated data-bearing tool calls / finished tool calls.
    pub tool_selection_accuracy: EvalScore,
    /// Fraction of human-rejected cases the deterministic evidence floor would have flagged.
    pub inconclusive_recall: EvalScore,
    /// Grader-vs-responder agreement split by incidents, alerts, and all.
    pub grade_agreement: GradeAgreementReport,
}

/// Whether the deterministic evidence floor would have flagged a run inconclusive
/// (zero citations minted AND zero data-bearing tool calls).
pub fn would_deterministic_floor_flag_inconclusive(confidence: &GoldenCaseConfidenceStats) -> bool {
    confidence.citations_minted == 0 && confidence.data_bearing_tool_calls == 0
}

/// Computes all G3 scores and grader-vs-responder agreement from a slice of [`GoldenCase`]s
/// (`EvalScores.computeScores`).
pub fn compute_scores(cases: &[GoldenCase]) -> EvalScoreReport {
    let mut graded_count = 0usize;
    let mut graded_match_count = 0usize;
    let mut human_labeled_count = 0usize;
    let mut human_confirmed_count = 0usize;
    let mut analysis_posted_count = 0usize;
    let mut analysis_posted_with_citation_count = 0usize;
    let mut tool_calls_total = 0usize;
    let mut data_bearing_tool_calls = 0usize;
    let mut human_rejected_count = 0usize;
    let mut human_rejected_floor_flagged_count = 0usize;

    for case in cases {
        if let Some(grade) = case.label.auto_grade {
            graded_count += 1;
            if grade == EvalAutoGrade::Match {
                graded_match_count += 1;
            }
        }
        if let Some(verdict) = case.label.human_verdict {
            human_labeled_count += 1;
            if verdict == HumanVerdict::Confirmed {
                human_confirmed_count += 1;
            }
            if verdict == HumanVerdict::Rejected {
                human_rejected_count += 1;
                if would_deterministic_floor_flag_inconclusive(&case.confidence) {
                    human_rejected_floor_flagged_count += 1;
                }
            }
        }
        if case.analysis_posted {
            analysis_posted_count += 1;
            if case.confidence.citations_minted > 0 {
                analysis_posted_with_citation_count += 1;
            }
        }
        tool_calls_total += case.confidence.tool_calls_total;
        data_bearing_tool_calls += case.confidence.data_bearing_tool_calls;
    }

    EvalScoreReport {
        case_count: cases.len(),
        sample_too_small: cases.len() < MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
        top_hypothesis_precision: EvalScore::make(graded_match_count, graded_count),
        human_confirmed_rate: EvalScore::make(human_confirmed_count, human_labeled_count),
        citation_grounding_rate: EvalScore::make(
            analysis_posted_with_citation_count,
            analysis_posted_count,
        ),
        tool_selection_accuracy: EvalScore::make(data_bearing_tool_calls, tool_calls_total),
        inconclusive_recall: EvalScore::make(
            human_rejected_floor_flagged_count,
            human_rejected_count,
        ),
        grade_agreement: compute_grade_agreement_report(cases),
    }
}

/// Computes grader-vs-responder agreement across all cases, incidents, and alerts.
pub fn compute_grade_agreement_report(cases: &[GoldenCase]) -> GradeAgreementReport {
    let incidents: Vec<&GoldenCase> = cases
        .iter()
        .filter(|c| c.subject_type == GoldenCaseSubjectType::Incident)
        .collect();
    let alerts: Vec<&GoldenCase> = cases
        .iter()
        .filter(|c| c.subject_type == GoldenCaseSubjectType::Alert)
        .collect();
    let all_refs: Vec<&GoldenCase> = cases.iter().collect();

    GradeAgreementReport {
        all: compute_grade_agreement(&all_refs),
        incidents: compute_grade_agreement(&incidents),
        alerts: compute_grade_agreement(&alerts),
    }
}

/// Computes grader-vs-responder agreement for a slice of case references.
pub fn compute_grade_agreement(cases: &[&GoldenCase]) -> GradeAgreement {
    let mut agreeing_count = 0usize;
    let mut compared_count = 0usize;
    let mut match_but_rejected_count = 0usize;
    let mut mismatch_but_confirmed_count = 0usize;
    let mut partial_count = 0usize;

    for case in cases {
        let (Some(grade), Some(verdict)) = (case.label.auto_grade, case.label.human_verdict) else {
            continue;
        };
        if grade == EvalAutoGrade::Partial {
            partial_count += 1;
            continue;
        }
        compared_count += 1;
        if (grade == EvalAutoGrade::Match && verdict == HumanVerdict::Confirmed)
            || (grade == EvalAutoGrade::Mismatch && verdict == HumanVerdict::Rejected)
        {
            agreeing_count += 1;
        } else if grade == EvalAutoGrade::Match {
            match_but_rejected_count += 1;
        } else {
            mismatch_but_confirmed_count += 1;
        }
    }

    GradeAgreement {
        agreement: EvalScore::make(agreeing_count, compared_count),
        match_but_rejected_count,
        mismatch_but_confirmed_count,
        partial_count,
        sample_too_small: compared_count < MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
    }
}

fn format_score(score: &EvalScore) -> String {
    match score.value {
        None => "not measurable (0 cases in denominator)".to_string(),
        Some(v) => format!(
            "{:5.1}%  ({}/{})",
            v * 100.0,
            score.numerator,
            score.denominator
        ),
    }
}

fn describe_grade_agreement(name: &str, agreement: &GradeAgreement) -> Vec<String> {
    let mut lines = vec![format!(
        "  {name}  {}   graded Match but rejected: {}, graded Mismatch but confirmed: {}, graded Partial: {}",
        format_score(&agreement.agreement),
        agreement.match_but_rejected_count,
        agreement.mismatch_but_confirmed_count,
        agreement.partial_count
    )];
    if agreement.sample_too_small {
        lines.push(format!(
            "             fewer than {MINIMUM_TRUSTWORTHY_CORPUS_SIZE} runs judged both ways: too few to rely on this grade yet"
        ));
    }
    lines
}

/// Formats the terminal score report matching Node's `RunInvestigationEval.ts`.
pub fn format_score_report(report: &EvalScoreReport, output_path: &str) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        "AI investigation eval — scored from recorded, labeled runs (no LLM re-run)".to_string(),
        "================================================================================"
            .to_string(),
        format!(
            "Labeled cases: {}   (corpus written to {output_path})",
            report.case_count
        ),
        String::new(),
        format!(
            "  Top-hypothesis precision   {}   autoGrade Match / graded (Match+Partial+Mismatch)",
            format_score(&report.top_hypothesis_precision)
        ),
        format!(
            "  Human confirmed rate       {}   humanVerdict Confirmed / (Confirmed+Rejected) — reported separately, never blended",
            format_score(&report.human_confirmed_rate)
        ),
        format!(
            "  Citation grounding rate    {}   posted analyses backed by >=1 server-minted citation",
            format_score(&report.citation_grounding_rate)
        ),
        format!(
            "  Tool selection accuracy    {}   data-bearing tool calls / finished tool calls, aggregated across the corpus",
            format_score(&report.tool_selection_accuracy)
        ),
        format!(
            "  Inconclusive recall        {}   human-Rejected cases the deterministic evidence floor would have flagged",
            format_score(&report.inconclusive_recall)
        ),
        String::new(),
        "Does the automatic grade agree with responders? (runs judged both ways: Match = Confirmed, Mismatch = Rejected)"
            .to_string(),
    ];
    lines.extend(describe_grade_agreement(
        "Incidents",
        &report.grade_agreement.incidents,
    ));
    lines.extend(describe_grade_agreement(
        "Alerts   ",
        &report.grade_agreement.alerts,
    ));
    lines.extend(describe_grade_agreement(
        "All      ",
        &report.grade_agreement.all,
    ));
    lines.push(String::new());

    if report.sample_too_small {
        lines.push(
            "********************************************************************************"
                .to_string(),
        );
        lines.push(format!(
            "*  WARNING: only {} labeled case(s) — fewer than {MINIMUM_TRUSTWORTHY_CORPUS_SIZE}.",
            report.case_count
        ));
        lines.push(
            "*  These numbers are noise, not measurement. Do NOT use them for any".to_string(),
        );
        lines.push("*  autonomy-graduation (G3) decision, threshold, or public claim.".to_string());
        lines.push(
            "*  Accumulate more labeled runs (panel verdicts + resolved-incident".to_string(),
        );
        lines.push("*  auto-grades) and re-run.".to_string());
        lines.push(
            "********************************************************************************"
                .to_string(),
        );
        lines.push(String::new());
    }
    lines
}

/// Runs score mode end-to-end against `pool`, writing `output_path` and returning the report.
pub async fn run_score_mode(
    pool: &PgPool,
    project_id: Option<Uuid>,
    limit: usize,
    output_path: &Path,
) -> Result<(Vec<GoldenCase>, EvalScoreReport), String> {
    let cases = export_corpus(pool, project_id, limit).await?;
    let json = serde_json::to_string_pretty(&cases)
        .map_err(|e| format!("Failed serializing eval corpus: {e}"))?;
    std::fs::write(output_path, json)
        .map_err(|e| format!("Failed writing {}: {e}", output_path.display()))?;
    let report = compute_scores(&cases);
    Ok((cases, report))
}

/// Small helper map for grouping counts by string keys.
pub fn count_by_key<I>(iter: I) -> HashMap<String, usize>
where
    I: IntoIterator<Item = String>,
{
    let mut map = HashMap::new();
    for item in iter {
        *map.entry(item).or_insert(0) += 1;
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{TestCa, TestError};
    use ou_testkit::{DatabaseProtocol, TlsDatabase};
    use serde_json::json;

    #[test]
    fn derives_confidence_stats_and_events_like_node() {
        let events = vec![
            CorpusEventInput {
                sequence: 1,
                event_type: "ToolCallStarted".to_string(),
                tool_name: Some("search_logs".to_string()),
                citation_id: None,
                result_summary: None,
            },
            CorpusEventInput {
                sequence: 2,
                event_type: "ToolCallCompleted".to_string(),
                tool_name: Some("search_logs".to_string()),
                citation_id: Some("C1".to_string()),
                result_summary: Some(json!({"rowCount": 4})),
            },
            CorpusEventInput {
                sequence: 3,
                event_type: "ToolCallCompleted".to_string(),
                tool_name: Some("query_metrics".to_string()),
                citation_id: Some("C2".to_string()),
                result_summary: Some(json!({"rowCount": 0})),
            },
            CorpusEventInput {
                sequence: 4,
                event_type: "ToolCallFailed".to_string(),
                tool_name: Some("get_trace".to_string()),
                citation_id: None,
                result_summary: Some(json!({"errorMessage": "timeout"})),
            },
        ];

        let stats = derive_confidence_stats(&events);
        assert_eq!(stats.citations_minted, 2);
        assert_eq!(stats.data_bearing_tool_calls, 1);
        assert_eq!(stats.tool_calls_total, 3);
        assert_eq!(stats.tool_calls_failed, 1);
        assert!(!would_deterministic_floor_flag_inconclusive(&stats));

        let projected = to_golden_case_events(&events);
        assert_eq!(projected[0].ok, None);
        assert_eq!(projected[1].ok, Some(true));
        assert_eq!(projected[3].ok, Some(false));
    }

    #[test]
    fn computes_scores_and_grade_agreement_separately_for_incidents_and_alerts() {
        let make_case = |subject: GoldenCaseSubjectType,
                         auto: Option<EvalAutoGrade>,
                         human: Option<HumanVerdict>,
                         citations: usize,
                         data_bearing: usize,
                         total_tools: usize,
                         posted: bool| GoldenCase {
            run_id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            subject_type: subject,
            completed_at: None,
            label: GoldenCaseLabel {
                human_verdict: human,
                auto_grade: auto,
            },
            confidence: GoldenCaseConfidenceStats {
                citations_minted: citations,
                data_bearing_tool_calls: data_bearing,
                tool_calls_total: total_tools,
                tool_calls_failed: 0,
            },
            analysis_posted: posted,
            events: Vec::new(),
        };

        let cases = vec![
            // Incident: Match + Confirmed (agree)
            make_case(
                GoldenCaseSubjectType::Incident,
                Some(EvalAutoGrade::Match),
                Some(HumanVerdict::Confirmed),
                2,
                2,
                3,
                true,
            ),
            // Incident: Match + Rejected (too generous) and floor flags inconclusive (0 citations, 0 data)
            make_case(
                GoldenCaseSubjectType::Incident,
                Some(EvalAutoGrade::Match),
                Some(HumanVerdict::Rejected),
                0,
                0,
                2,
                true,
            ),
            // Alert: Mismatch + Confirmed (too strict)
            make_case(
                GoldenCaseSubjectType::Alert,
                Some(EvalAutoGrade::Mismatch),
                Some(HumanVerdict::Confirmed),
                1,
                1,
                1,
                true,
            ),
            // Alert: Partial + Confirmed (counted apart)
            make_case(
                GoldenCaseSubjectType::Alert,
                Some(EvalAutoGrade::Partial),
                Some(HumanVerdict::Confirmed),
                1,
                1,
                1,
                false,
            ),
            // Alert: Mismatch + Rejected (agree)
            make_case(
                GoldenCaseSubjectType::Alert,
                Some(EvalAutoGrade::Mismatch),
                Some(HumanVerdict::Rejected),
                1,
                0,
                1,
                true,
            ),
        ];

        let report = compute_scores(&cases);
        assert_eq!(report.case_count, 5);
        assert!(report.sample_too_small);
        assert_eq!(report.top_hypothesis_precision.numerator, 2);
        assert_eq!(report.top_hypothesis_precision.denominator, 5);
        assert_eq!(report.human_confirmed_rate.numerator, 3);
        assert_eq!(report.human_confirmed_rate.denominator, 5);
        assert_eq!(report.citation_grounding_rate.numerator, 3);
        assert_eq!(report.citation_grounding_rate.denominator, 4);
        assert_eq!(report.tool_selection_accuracy.numerator, 4);
        assert_eq!(report.tool_selection_accuracy.denominator, 8);
        assert_eq!(report.inconclusive_recall.numerator, 1);
        assert_eq!(report.inconclusive_recall.denominator, 2);

        // Incidents: 1 agree (Match+Confirmed), 1 disagree (Match+Rejected) -> 1/2
        assert_eq!(report.grade_agreement.incidents.agreement.numerator, 1);
        assert_eq!(report.grade_agreement.incidents.agreement.denominator, 2);
        assert_eq!(report.grade_agreement.incidents.match_but_rejected_count, 1);
        assert_eq!(
            report
                .grade_agreement
                .incidents
                .mismatch_but_confirmed_count,
            0
        );

        // Alerts: 1 agree (Mismatch+Rejected), 1 disagree (Mismatch+Confirmed), 1 partial -> 1/2
        assert_eq!(report.grade_agreement.alerts.agreement.numerator, 1);
        assert_eq!(report.grade_agreement.alerts.agreement.denominator, 2);
        assert_eq!(
            report.grade_agreement.alerts.mismatch_but_confirmed_count,
            1
        );
        assert_eq!(report.grade_agreement.alerts.partial_count, 1);
        assert!(report.grade_agreement.alerts.sample_too_small);

        let text = format_score_report(&report, SCORE_OUTPUT_PATH).join("\n");
        assert!(text.contains("WARNING: only 5 labeled case(s)"));
        assert!(text.contains("Incidents"));
        assert!(text.contains("Alerts"));
    }

    #[tokio::test]
    async fn score_enums_and_postgres_connect_error_paths() {
        assert_eq!(GoldenCaseSubjectType::Incident.as_str(), "Incident");
        assert_eq!(GoldenCaseSubjectType::Alert.as_str(), "Alert");

        assert_eq!(
            HumanVerdict::parse(Some("Confirmed")),
            Some(HumanVerdict::Confirmed)
        );
        assert_eq!(
            HumanVerdict::parse(Some("Rejected")),
            Some(HumanVerdict::Rejected)
        );
        assert_eq!(HumanVerdict::parse(Some("Other")), None);
        assert_eq!(HumanVerdict::parse(None), None);

        assert_eq!(
            EvalAutoGrade::parse(Some("MATCH")),
            Some(EvalAutoGrade::Match)
        );
        assert_eq!(
            EvalAutoGrade::parse(Some("partial")),
            Some(EvalAutoGrade::Partial)
        );
        assert_eq!(
            EvalAutoGrade::parse(Some("Mismatch")),
            Some(EvalAutoGrade::Mismatch)
        );
        assert_eq!(EvalAutoGrade::parse(Some("bad")), None);
        assert_eq!(EvalAutoGrade::Match.as_str(), "Match");
        assert_eq!(EvalAutoGrade::Partial.as_str(), "Partial");
        assert_eq!(EvalAutoGrade::Mismatch.as_str(), "Mismatch");
        assert_eq!(EvalAutoGrade::Match.rank(), 2);
        assert_eq!(EvalAutoGrade::Partial.rank(), 1);
        assert_eq!(EvalAutoGrade::Mismatch.rank(), 0);
        assert_eq!(EvalAutoGrade::from(AutoGrade::Match), EvalAutoGrade::Match);
        assert_eq!(
            EvalAutoGrade::from(AutoGrade::Partial),
            EvalAutoGrade::Partial
        );
        assert_eq!(
            EvalAutoGrade::from(AutoGrade::Mismatch),
            EvalAutoGrade::Mismatch
        );

        // Invalid DATABASE_URL fails cleanly
        let bad_url_env = EnvSource::from_pairs([("DATABASE_URL", "not://[invalid")]);
        assert!(connect_read_only_postgres(&bad_url_env).await.is_err());

        // Unreachable host with TLS verify + CA PEM exercises DatastoreConfig TLS branches
        let tls_env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_SSL_REJECT_UNAUTHORIZED", "true"),
            (
                "DATABASE_SSL_CA",
                "-----BEGIN CERTIFICATE-----\nINVALID\n-----END CERTIFICATE-----",
            ),
        ]);
        assert!(connect_read_only_postgres(&tls_env).await.is_err());
    }

    #[tokio::test]
    async fn a_database_with_an_authority_of_its_own_is_reached() -> Result<(), TestError> {
        ou_runtime::choose_tls_cryptography();
        let ca = TestCa::new("Database CA")?;
        let tls = ca.server_config(&["127.0.0.1"])?;
        let database = TlsDatabase::start(DatabaseProtocol::Postgres, tls).await?;
        let port = database.port().to_string();
        for (authority, expected) in [
            (ca.pem(), TlsDatabase::REFUSAL),
            (TestCa::new("Another CA")?.pem(), "certificate"),
        ] {
            let env = EnvSource::from_pairs([
                ("DATABASE_HOST", "127.0.0.1"),
                ("DATABASE_PORT", port.as_str()),
                ("DATABASE_SSL_REJECT_UNAUTHORIZED", "true"),
                ("DATABASE_SSL_CA", authority.as_str()),
            ]);
            let error = connect_read_only_postgres(&env)
                .await
                .err()
                .ok_or("the database let someone in")?;
            assert!(error.contains(expected), "{error}");
        }
        Ok(())
    }
}
