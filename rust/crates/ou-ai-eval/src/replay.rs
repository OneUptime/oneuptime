//! Offline replay of recorded investigations (Node's `ReplayCorpus.ts`, `RecordedToolAnswers.ts`,
//! `ReplayInvestigation.ts`, `ReplayRunner.ts`, and `--replay` mode of `RunInvestigationEval.ts`).
//!
//! Reads `AIRunRecording` rows from PostgreSQL via [`ou_ai::investigation_recording::get_for_run`]
//! (supporting both Brotli `compressedRecording` and legacy jsonb `recording`), skips incidents or
//! alerts with no human-written root cause (filtering out OneUptime's own monitor criteria via
//! [`ou_ai::investigation_grading::is_written_by_oneuptime`]), replays each investigation through
//! the production [`ou_ai::agentic::AgenticStepRunner`] answering tool calls strictly from the
//! recording, grades original vs replayed analyses with [`crate::model::EvalJudge`], writes
//! `./eval-replays.json`, and prints the comparison report.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, ExternalMcpToolExecutor, ExternalReadOnlyMcpTool,
    LlmCompletionBackend, ObservabilityToolExecutor, RunEnd, ToolCallInterruption,
    ToolExecutionOutcome,
};
use ou_ai::ai_context::AiContextActivity;
use ou_ai::governance::{AIAgentRunLimits, AIRunLane};
use ou_ai::investigation_card::{posted_report_of, SubjectKind};
use ou_ai::investigation_engine::{
    investigation_question, investigation_system_instructions, offered_tools,
    INVESTIGATION_MAX_OUTPUT_TOKENS, INVESTIGATION_PERSONA,
};
use ou_ai::investigation_grading::is_written_by_oneuptime;
use ou_ai::investigation_impact::take_impact_numbers;
use ou_ai::investigation_recording::{
    get_for_run as get_recording_for_run, InvestigationRecordedToolCall, InvestigationRecording,
};
use ou_ai::investigation_report::humanize_tool_name;
use ou_ai::llm::{LLMMessage, LLMProviderConfig, LLMToolDefinition};
use ou_ai::report_text::with_ai_context;
use ou_ai::tool_frame::{fit_to_frame, frame};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::cli::describe_model_options;
use crate::model::{EvalJudge, PinnedModelOptions};
use crate::score::{EvalAutoGrade, GoldenCaseSubjectType, HumanVerdict, MAX_CORPUS_LIMIT};

/// Default number of recorded investigations replayed when `--limit` is omitted.
pub const DEFAULT_REPLAY_LIMIT: usize = 20;

/// Default JSON file written by `ai-eval --replay`.
pub const REPLAY_OUTPUT_PATH: &str = "./eval-replays.json";

/// Tolerance window for nearby-time matching of recorded tool calls (15 minutes in ms).
pub const APPROXIMATE_TIME_TOLERANCE_MS: i64 = 15 * 60 * 1000;

/// Error message recorded on an unrecorded tool call.
pub const NOT_RECORDED_ERROR_MESSAGE: &str = "No result recorded for this call";

/// How a replayed tool call was matched against the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordedAnswerMatch {
    /// Exact tool name and canonical arguments match.
    Exact,
    /// Same tool name and non-timestamp arguments with timestamps within 15 minutes.
    NearbyTime,
    /// No matching recorded result (or recorded result exceeded recording caps and was omitted).
    NotRecorded,
}

/// Counts of how replayed tool calls were answered from the recording.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedToolAnswerCounts {
    /// Exact argument matches.
    pub exact: usize,
    /// Nearby timestamp matches.
    pub nearby_time: usize,
    /// Calls not present in the recording (or omitted due to caps).
    pub not_recorded: usize,
}

/// One recorded citation minted during replay (or benchmark).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCitation {
    /// Citation id (`C1`, `C2`, ...).
    pub id: String,
    /// Tool name that produced this citation.
    pub tool_name: String,
    /// Human-readable citation label.
    pub label: String,
    /// Tool call arguments (used by benchmark scorer to check key evidence).
    pub query_arguments: Map<String, Value>,
    /// Row count returned by the tool.
    pub row_count: usize,
    /// Optional structured citation target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
}

/// Outcome of matching a recorded tool call (`ToolCallOutcome`).
#[derive(Debug, Clone)]
pub struct RecordedAnswer {
    /// Whether the recorded call succeeded.
    pub success: bool,
    /// Text shown to the model (already redacted/framed-safe from the recording, or error text).
    pub text_for_llm: String,
    /// Row count when successful.
    pub row_count: usize,
    /// Citation label when successful.
    pub citation_label: String,
    /// Optional citation target when successful.
    pub citation_target: Option<Value>,
    /// Error message when unsuccessful.
    pub error_message: Option<String>,
    /// Match kind.
    pub match_kind: RecordedAnswerMatch,
}

#[derive(Debug, Clone)]
struct RecordedEntry {
    call: InvestigationRecordedToolCall,
    without_times_key: String,
    times: BTreeMap<String, i64>,
}

#[derive(Debug, Default)]
struct ExactQueue {
    entries: Vec<RecordedEntry>,
    served: usize,
}

/// Stateful matcher answering a replayed investigation's tool calls strictly from its recording
/// (Node's `RecordedToolAnswers`).
#[derive(Debug)]
pub struct RecordedToolAnswers {
    exact: HashMap<String, ExactQueue>,
    by_tool_name: HashMap<String, Vec<RecordedEntry>>,
    counts: RecordedToolAnswerCounts,
}

impl RecordedToolAnswers {
    /// Indexes all recorded tool calls for exact and nearby-time lookup.
    pub fn new(tool_calls: &[InvestigationRecordedToolCall]) -> Self {
        let mut exact: HashMap<String, ExactQueue> = HashMap::new();
        let mut by_tool_name: HashMap<String, Vec<RecordedEntry>> = HashMap::new();

        for call in tool_calls {
            let args = Value::Object(call.arguments.clone());
            let mut times = BTreeMap::new();
            let without_times = take_times(&args, "", &mut times);
            let entry = RecordedEntry {
                call: call.clone(),
                without_times_key: canonical_json(&without_times),
                times,
            };
            let exact_key = exact_key(&call.tool_name, &args);
            exact
                .entry(exact_key)
                .or_default()
                .entries
                .push(entry.clone());
            by_tool_name
                .entry(call.tool_name.clone())
                .or_default()
                .push(entry);
        }

        Self {
            exact,
            by_tool_name,
            counts: RecordedToolAnswerCounts::default(),
        }
    }

    /// Returns cumulative match counts.
    pub fn counts(&self) -> RecordedToolAnswerCounts {
        self.counts.clone()
    }

    /// Answers a tool call from the recording, updating exact / nearby-time / not-recorded counts.
    pub fn answer(
        &mut self,
        tool_name: &str,
        tool_arguments: &Map<String, Value>,
    ) -> RecordedAnswer {
        let args_value = Value::Object(tool_arguments.clone());
        let key = exact_key(tool_name, &args_value);

        if let Some(queue) = self.exact.get_mut(&key) {
            if !queue.entries.is_empty() {
                let idx = queue.served.min(queue.entries.len() - 1);
                queue.served += 1;
                let entry = &queue.entries[idx];
                if entry.call.text.is_some() {
                    self.counts.exact += 1;
                    return to_recorded_answer(&entry.call, RecordedAnswerMatch::Exact);
                }
                // Original made this call, but its result exceeded recording caps and was omitted.
                // Never substitute a nearby call's result for it.
                return self.not_recorded(tool_name);
            }
        }

        if let Some(nearby) = self.find_nearby_time(tool_name, &args_value) {
            self.counts.nearby_time += 1;
            return to_recorded_answer(&nearby.call, RecordedAnswerMatch::NearbyTime);
        }

        self.not_recorded(tool_name)
    }

    fn not_recorded(&mut self, tool_name: &str) -> RecordedAnswer {
        self.counts.not_recorded += 1;
        RecordedAnswer {
            success: false,
            text_for_llm: format!(
                "Error: no data is available for {tool_name} with these arguments in this run. Answer with the data you already have, or try a different call."
            ),
            row_count: 0,
            citation_label: tool_name.to_string(),
            citation_target: None,
            error_message: Some(NOT_RECORDED_ERROR_MESSAGE.to_string()),
            match_kind: RecordedAnswerMatch::NotRecorded,
        }
    }

    fn find_nearby_time(&self, tool_name: &str, args: &Value) -> Option<RecordedEntry> {
        let candidates = self.by_tool_name.get(tool_name)?;
        if candidates.is_empty() {
            return None;
        }
        let mut times = BTreeMap::new();
        let without_times_key = canonical_json(&take_times(args, "", &mut times));
        if times.is_empty() {
            return None;
        }

        let mut best: Option<&RecordedEntry> = None;
        let mut best_distance = i64::MAX;

        for candidate in candidates {
            if candidate.call.text.is_none()
                || candidate.without_times_key != without_times_key
                || candidate.times.len() != times.len()
            {
                continue;
            }
            let mut distance: i64 = 0;
            let mut is_near = true;
            for (path, &time) in &times {
                let Some(&recorded_time) = candidate.times.get(path) else {
                    is_near = false;
                    break;
                };
                let apart = (recorded_time - time).abs();
                if apart > APPROXIMATE_TIME_TOLERANCE_MS {
                    is_near = false;
                    break;
                }
                distance = distance.saturating_add(apart);
            }
            if is_near && distance < best_distance {
                best = Some(candidate);
                best_distance = distance;
            }
        }
        best.cloned()
    }
}

fn to_recorded_answer(
    call: &InvestigationRecordedToolCall,
    match_kind: RecordedAnswerMatch,
) -> RecordedAnswer {
    let text = call.text.clone().unwrap_or_default();
    if !call.success {
        return RecordedAnswer {
            success: false,
            text_for_llm: text.clone(),
            row_count: 0,
            citation_label: call
                .citation_label
                .clone()
                .unwrap_or_else(|| call.tool_name.clone()),
            citation_target: None,
            error_message: Some(text),
            match_kind,
        };
    }
    RecordedAnswer {
        success: true,
        text_for_llm: text,
        row_count: call.row_count.unwrap_or(0),
        citation_label: call
            .citation_label
            .clone()
            .unwrap_or_else(|| humanize_tool_name(&call.tool_name)),
        citation_target: call.citation_target.clone(),
        error_message: None,
        match_kind,
    }
}

/// Canonical key combining tool name and key-sorted JSON arguments.
pub fn exact_key(tool_name: &str, args: &Value) -> String {
    format!("{tool_name}\u{0001}{}", canonical_json(args))
}

/// Deterministic JSON serialization with object keys sorted lexicographically.
pub fn canonical_json(value: &Value) -> String {
    serde_json::to_string(&sort_keys(value)).unwrap_or_else(|_| "null".to_string())
}

fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                if let Some(val) = map.get(key) {
                    sorted.insert(key.clone(), sort_keys(val));
                }
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

fn looks_like_iso_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 16
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && (b[10] == b'T' || b[10] == b't')
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
}

fn parse_timestamp_ms(s: &str) -> Option<i64> {
    if !looks_like_iso_timestamp(s) {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis());
    }
    // Support YYYY-MM-DDTHH:MM(:SS) without trailing Z (UTC fallback, matching JS Date.parse).
    let with_z = if s.ends_with('Z') || s.contains('+') {
        s.to_string()
    } else if s.len() == 16 {
        format!("{s}:00Z")
    } else {
        format!("{s}Z")
    };
    DateTime::parse_from_rfc3339(&with_z)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn take_times(value: &Value, path: &str, times: &mut BTreeMap<String, i64>) -> Value {
    match value {
        Value::String(s) => {
            if let Some(ms) = parse_timestamp_ms(s) {
                times.insert(path.to_string(), ms);
                Value::String("<time>".to_string())
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(idx, item)| take_times(item, &format!("{path}[{idx}]"), times))
                .collect(),
        ),
        Value::Object(map) => {
            let mut copy = Map::new();
            for (k, v) in map {
                copy.insert(k.clone(), take_times(v, &format!("{path}.{k}"), times));
            }
            Value::Object(copy)
        }
        other => other.clone(),
    }
}

/// Original run metadata attached to a [`ReplayCase`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayOriginalMeta {
    /// Stored automatic grade on the original run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_grade: Option<EvalAutoGrade>,
    /// Stored human verdict on the original run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_verdict: Option<HumanVerdict>,
    /// LLM call count of the original run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_call_count: Option<u64>,
    /// Tool call count of the original run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_count: Option<u64>,
    /// Total tokens of the original run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

/// One recorded investigation candidate for replay (`ReplayCase`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayCase {
    /// `AIRun._id`.
    pub run_id: String,
    /// `AIRun.projectId`.
    pub project_id: String,
    /// `"Incident"` or `"Alert"`.
    pub subject_type: GoldenCaseSubjectType,
    /// Incident or alert id.
    pub subject_id: String,
    /// Completion timestamp ISO 8601.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// Human-written root cause, or `None` when absent or still OneUptime-generated.
    pub root_cause: Option<String>,
    /// Original run metadata.
    pub original: ReplayOriginalMeta,
}

/// Source of recordings and original analyses for [`ReplayRunner`] (abstracted for tests).
#[async_trait]
pub trait ReplayCaseSource: Send + Sync {
    /// Loads the stored [`InvestigationRecording`] for `case`.
    async fn get_recording(
        &self,
        case: &ReplayCase,
    ) -> Result<Option<InvestigationRecording>, String>;
    /// Loads the analysis markdown originally posted for `case`.
    async fn get_original_analysis(&self, case: &ReplayCase) -> Result<Option<String>, String>;
}

/// Live PostgreSQL [`ReplayCaseSource`] using [`ou_ai::investigation_recording::get_for_run`] and
/// [`ou_ai::investigation_card::posted_report_of`].
#[derive(Debug, Clone)]
pub struct PgReplayCorpus {
    pool: PgPool,
}

impl PgReplayCorpus {
    /// Wraps an existing `PgPool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Lists the most recent completed incident/alert investigations that have a stored
    /// `AIRunRecording` (`ReplayCorpus.listCases`).
    pub async fn list_cases(
        &self,
        project_id: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<ReplayCase>, String> {
        let clamped_limit = limit.clamp(1, MAX_CORPUS_LIMIT) as i64;

        let rec_rows = sqlx::query(
            r#"SELECT "aiRunId", "projectId"
                 FROM "AIRunRecording"
                WHERE "deletedAt" IS NULL
                  AND ($1::uuid IS NULL OR "projectId" = $1)
                ORDER BY "createdAt" DESC
                LIMIT $2"#,
        )
        .bind(project_id)
        .bind(clamped_limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("Failed listing AIRunRecording rows: {e}"))?;

        let mut run_ids = Vec::new();
        let mut seen = HashSet::new();
        for row in rec_rows {
            if let Ok(Some(run_id)) = row.try_get::<Option<Uuid>, _>("aiRunId") {
                if seen.insert(run_id) {
                    run_ids.push(run_id);
                }
            }
        }
        if run_ids.is_empty() {
            return Ok(Vec::new());
        }

        let runs = sqlx::query(
            r#"SELECT "_id", "projectId", "completedAt", "humanVerdict", "autoGrade",
                      "triggeredByIncidentId", "triggeredByAlertId",
                      "llmCallCount", "toolCallCount", "totalTokens"
                 FROM "AIRun"
                WHERE "_id" = ANY($1)
                  AND "runType" = 'Investigation'
                  AND "status" = 'Completed'
                  AND "deletedAt" IS NULL
                ORDER BY "completedAt" DESC NULLS LAST"#,
        )
        .bind(&run_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("Failed querying AIRun rows for replay: {e}"))?;

        let mut cases = Vec::with_capacity(runs.len());
        for row in runs {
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

            let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();
            let root_cause = self.get_human_root_cause(subject_type, subject_id).await?;

            let auto_grade_raw: Option<String> = row.try_get("autoGrade").ok().flatten();
            let human_verdict_raw: Option<String> = row.try_get("humanVerdict").ok().flatten();
            let llm_calls: Option<i32> = row.try_get("llmCallCount").ok().flatten();
            let tool_calls: Option<i32> = row.try_get("toolCallCount").ok().flatten();
            let total_tokens: Option<i32> = row.try_get("totalTokens").ok().flatten();

            cases.push(ReplayCase {
                run_id: run_id.to_string(),
                project_id: row_project_id.to_string(),
                subject_type,
                subject_id: subject_id.to_string(),
                completed_at: completed_at
                    .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                root_cause,
                original: ReplayOriginalMeta {
                    auto_grade: EvalAutoGrade::parse(auto_grade_raw.as_deref()),
                    human_verdict: HumanVerdict::parse(human_verdict_raw.as_deref()),
                    llm_call_count: llm_calls.and_then(|v| u64::try_from(v).ok()),
                    tool_call_count: tool_calls.and_then(|v| u64::try_from(v).ok()),
                    total_tokens: total_tokens.and_then(|v| u64::try_from(v).ok()),
                },
            });
        }
        Ok(cases)
    }

    /// The root cause of a record when people wrote it. What OneUptime writes as it opens one has
    /// many forms; the record's Created entry has it word for word.
    async fn get_human_root_cause(
        &self,
        subject_type: GoldenCaseSubjectType,
        subject_id: Uuid,
    ) -> Result<Option<String>, String> {
        let raw: Option<String> = match subject_type {
            GoldenCaseSubjectType::Incident => sqlx::query_scalar(
                r#"SELECT r."rootCause" FROM "Incident" r
                   WHERE r."_id" = $1 AND r."deletedAt" IS NULL
                     AND (r."createdByUserId" IS NOT NULL OR NOT EXISTS (
                         SELECT 1 FROM "IncidentFeed" f
                         WHERE f."incidentId" = r."_id"
                           AND f."incidentFeedEventType" = 'IncidentCreated'
                           AND strpos(f."feedInfoInMarkdown", btrim(r."rootCause", E' \n')) > 0
                     ))"#,
            )
            .bind(subject_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("Failed reading Incident.rootCause: {e}"))?
            .flatten(),
            GoldenCaseSubjectType::Alert => sqlx::query_scalar(
                r#"SELECT r."rootCause" FROM "Alert" r
                   WHERE r."_id" = $1 AND r."deletedAt" IS NULL
                     AND (r."createdByUserId" IS NOT NULL OR NOT EXISTS (
                         SELECT 1 FROM "AlertFeed" f
                         WHERE f."alertId" = r."_id" AND f."alertFeedEventType" = 'AlertCreated'
                           AND strpos(f."feedInfoInMarkdown", btrim(r."rootCause", E' \n')) > 0
                     ))"#,
            )
            .bind(subject_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("Failed reading Alert.rootCause: {e}"))?
            .flatten(),
        };
        let trimmed = raw.as_deref().map(str::trim).unwrap_or_default();
        if trimmed.is_empty() || is_written_by_oneuptime(trimmed) {
            return Ok(None);
        }
        Ok(Some(trimmed.to_string()))
    }
}

#[async_trait]
impl ReplayCaseSource for PgReplayCorpus {
    async fn get_recording(
        &self,
        case: &ReplayCase,
    ) -> Result<Option<InvestigationRecording>, String> {
        let project_id = Uuid::parse_str(&case.project_id)
            .map_err(|e| format!("Invalid projectId {}: {e}", case.project_id))?;
        let run_id = Uuid::parse_str(&case.run_id)
            .map_err(|e| format!("Invalid runId {}: {e}", case.run_id))?;
        get_recording_for_run(&self.pool, project_id, run_id).await
    }

    async fn get_original_analysis(&self, case: &ReplayCase) -> Result<Option<String>, String> {
        let subject_id = Uuid::parse_str(&case.subject_id)
            .map_err(|e| format!("Invalid subjectId {}: {e}", case.subject_id))?;
        let run_id = Uuid::parse_str(&case.run_id)
            .map_err(|e| format!("Invalid runId {}: {e}", case.run_id))?;
        let completed_at = case
            .completed_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let kind = match case.subject_type {
            GoldenCaseSubjectType::Incident => SubjectKind::Incident,
            GoldenCaseSubjectType::Alert => SubjectKind::Alert,
        };
        posted_report_of(&self.pool, kind, subject_id, run_id, completed_at)
            .await
            .map_err(|e| format!("Failed reading original posted analysis: {e}"))
    }
}

/// Tool executor answering replay tool calls from [`RecordedToolAnswers`] while minting citations
/// and framing results with production's [`fit_to_frame`] and [`frame`].
#[derive(Debug)]
struct ReplayToolExecutor {
    answers: Mutex<RecordedToolAnswers>,
    citations: Mutex<Vec<EvalCitation>>,
}

impl ReplayToolExecutor {
    fn new(tool_calls: &[InvestigationRecordedToolCall]) -> Self {
        Self {
            answers: Mutex::new(RecordedToolAnswers::new(tool_calls)),
            citations: Mutex::new(Vec::new()),
        }
    }

    fn execute_any(&self, tool_name: &str, arguments: &Map<String, Value>) -> ToolExecutionOutcome {
        let answered = self.answers.lock().answer(tool_name, arguments);
        if !answered.success {
            return ToolExecutionOutcome {
                success: false,
                text: answered.text_for_llm,
                row_count: Some(0),
                error_message: answered.error_message,
                details: None,
            };
        }
        let citation_id = {
            let mut citations = self.citations.lock();
            let id = format!("C{}", citations.len() + 1);
            citations.push(EvalCitation {
                id: id.clone(),
                tool_name: tool_name.to_string(),
                label: answered.citation_label,
                query_arguments: arguments.clone(),
                row_count: answered.row_count,
                target: answered.citation_target,
            });
            id
        };
        let (fitted, _) = fit_to_frame(
            tool_name,
            &answered.text_for_llm,
            &citation_id,
            answered.row_count,
        );
        ToolExecutionOutcome {
            success: true,
            text: frame(&citation_id, answered.row_count, &fitted),
            row_count: Some(answered.row_count),
            error_message: None,
            details: None,
        }
    }

    fn counts(&self) -> RecordedToolAnswerCounts {
        self.answers.lock().counts()
    }

    fn citations(&self) -> Vec<EvalCitation> {
        self.citations.lock().clone()
    }
}

#[async_trait]
impl ObservabilityToolExecutor for ReplayToolExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Ok(self.execute_any(tool_name, arguments))
    }
}

#[async_trait]
impl ExternalMcpToolExecutor for ReplayToolExecutor {
    async fn execute_external_tool(
        &self,
        tool: &ExternalReadOnlyMcpTool,
        arguments: &Map<String, Value>,
        _run_deadline_at_ms: i64,
    ) -> Result<ToolExecutionOutcome, ToolCallInterruption> {
        Ok(self.execute_any(&tool.definition.name, arguments))
    }
}

/// Output of replaying a single recorded investigation (`ReplayResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayResult {
    /// Replayed analysis markdown with `impact-numbers` stripped, as live runs post it.
    pub analysis_markdown: String,
    /// Server-minted citations from the replay.
    pub citations: Vec<EvalCitation>,
    /// LLM calls made.
    pub llm_call_count: u64,
    /// Tool calls made.
    pub tool_call_count: u64,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Exact / nearby-time / not-recorded answer counts.
    pub answers: RecordedToolAnswerCounts,
    /// Shorthand for `answers.not_recorded`.
    pub unrecorded_tool_call_count: usize,
    /// Stop reason if a run limit stopped the replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// Provider name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    /// Model name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
}

/// Replays one recorded investigation using production's [`AgenticStepRunner`], prompt, and tools
/// (`ReplayInvestigation.replay`).
pub async fn replay_investigation(
    project_id: &str,
    recording: &InvestigationRecording,
    model: Arc<dyn LlmCompletionBackend>,
    provider_config: &LLMProviderConfig,
    persona_override: Option<&str>,
) -> Result<ReplayResult, String> {
    let inputs = &recording.inputs;
    let prompt_time = DateTime::parse_from_rfc3339(&inputs.prompt_time)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    let excluded: HashSet<&str> = inputs
        .excluded_tool_names
        .iter()
        .map(String::as_str)
        .collect();
    let base_tools: Vec<String> = offered_tools(true)
        .into_iter()
        .filter(|name| !excluded.contains(name.as_str()))
        .collect();

    let persona = persona_override
        .or(inputs.persona_override.as_deref())
        .unwrap_or(INVESTIGATION_PERSONA);

    let ai_context = inputs.ai_context.as_ref();
    let ai_context = ai_context.and_then(AiContextActivity::from_json);
    let instructions = investigation_system_instructions(
        prompt_time,
        &base_tools,
        persona,
        inputs.additional_instructions.as_deref(),
    );
    let system = with_ai_context(ai_context.as_ref(), instructions);
    let question =
        investigation_question(inputs.question_override.as_deref(), &inputs.context_text);

    let executor = Arc::new(ReplayToolExecutor::new(&recording.tool_calls));
    let runner =
        AgenticStepRunner::new(model, executor.clone()).with_external_mcp(executor.clone());

    let mut request = AgenticStepRunRequest::new(
        project_id.to_string(),
        "AI Investigation Replay".to_string(),
        vec![LLMMessage::system(system), LLMMessage::user(question)],
        provider_config.clone(),
    );
    request.enable_observability_toolbox = true;
    request.allowed_toolbox_tool_names = Some(base_tools);
    request.extra_tools = inputs
        .extra_tools
        .iter()
        .map(|def| ExternalReadOnlyMcpTool {
            definition: LLMToolDefinition {
                name: def.name.clone(),
                description: def.description.clone(),
                input_schema: def.input_schema.clone(),
            },
            is_read_only: true,
            server_label: "OneUptime".to_string(),
        })
        .collect();
    request.inject_observability_instructions = false;
    request.max_tokens = if inputs.max_output_tokens > 0 {
        inputs.max_output_tokens
    } else {
        INVESTIGATION_MAX_OUTPUT_TOKENS
    };
    request.run_lane = Some(AIRunLane::Incident);
    request.run_end = RunEnd::WithAnswer;
    let mut limits = AIAgentRunLimits::default();
    if let Some(v) = inputs.run_limits.max_llm_calls {
        limits.max_llm_calls = Some(v);
    }
    if let Some(v) = inputs.run_limits.max_tool_calls {
        limits.max_tool_calls = Some(v);
    }
    if let Some(v) = inputs.run_limits.max_tokens {
        limits.max_tokens = Some(v);
    }
    if inputs.run_limits.max_wall_clock_ms > 0 {
        limits.max_wall_clock_ms = inputs.run_limits.max_wall_clock_ms;
    }
    request.run_limits = Some(limits);

    let result = runner.run(&request).await.map_err(|e| e.to_string())?;

    let (stripped, _) = take_impact_numbers(result.content.trim());
    let answer_counts = executor.counts();
    let unrecorded = answer_counts.not_recorded;

    Ok(ReplayResult {
        analysis_markdown: stripped.trim().to_string(),
        citations: executor.citations(),
        llm_call_count: result.llm_call_count,
        tool_call_count: result.tool_call_count,
        total_tokens: result.total_tokens,
        answers: answer_counts,
        unrecorded_tool_call_count: unrecorded,
        stop_reason: result.stop_reason.map(|r| format!("{r:?}")),
        provider_name: None,
        model_name: (!result.model_name.is_empty()).then_some(result.model_name),
    })
}

/// Reason a replay case was skipped without spending model calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplaySkipReason {
    /// No recording row kept for this run.
    #[serde(rename = "No recording kept for this run")]
    NoRecording,
    /// Incident/alert has no human-written root cause yet.
    #[serde(rename = "No root cause written for the incident or alert yet")]
    NoRootCause,
}

impl ReplaySkipReason {
    /// Exact Node string description.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NoRecording => "No recording kept for this run",
            Self::NoRootCause => "No root cause written for the incident or alert yet",
        }
    }
}

/// Original run snapshot inside a [`ReplayCaseResult`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayCaseOriginal {
    /// Stored on-resolve auto-grade.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_grade: Option<EvalAutoGrade>,
    /// Stored human verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_verdict: Option<HumanVerdict>,
    /// Grade assigned now by the eval judge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_grade: Option<Option<EvalAutoGrade>>,
    /// Whether an original posted analysis was found.
    pub has_analysis: bool,
    /// Original LLM call count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_call_count: Option<u64>,
    /// Original tool call count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_count: Option<u64>,
    /// Original token count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

/// Replayed run snapshot inside a [`ReplayCaseResult`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayCaseReplay {
    /// Replayed analysis markdown.
    pub analysis_markdown: String,
    /// Grade assigned by the eval judge.
    pub judge_grade: Option<EvalAutoGrade>,
    /// Replay LLM call count.
    pub llm_call_count: u64,
    /// Replay tool call count.
    pub tool_call_count: u64,
    /// Replay token count.
    pub total_tokens: u64,
    /// Recording match breakdown.
    pub answers: RecordedToolAnswerCounts,
    /// Optional stop reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// Provider name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    /// Model name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
}

/// Complete result of replaying and comparing one recorded investigation (`ReplayCaseResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayCaseResult {
    /// `AIRun._id`.
    pub run_id: String,
    /// `AIRun.projectId`.
    pub project_id: String,
    /// Subject kind.
    pub subject_type: GoldenCaseSubjectType,
    /// Subject id.
    pub subject_id: String,
    /// Human-written root cause (or `None`).
    pub root_cause: Option<String>,
    /// Original run details and judge grade.
    pub original: ReplayCaseOriginal,
    /// Replayed run details and judge grade.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayCaseReplay>,
    /// Skip reason when skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<ReplaySkipReason>,
    /// Error message when a step failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Grade distribution across Match / Partial / Mismatch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGradeCounts {
    /// `Match` count.
    pub match_count: usize,
    /// `Partial` count.
    pub partial_count: usize,
    /// `Mismatch` count.
    pub mismatch_count: usize,
}

impl ReplayGradeCounts {
    fn add(&mut self, grade: EvalAutoGrade) {
        match grade {
            EvalAutoGrade::Match => self.match_count += 1,
            EvalAutoGrade::Partial => self.partial_count += 1,
            EvalAutoGrade::Mismatch => self.mismatch_count += 1,
        }
    }
}

/// Aggregated replay comparison summary (`ReplaySummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySummary {
    /// Total cases inspected.
    pub case_count: usize,
    /// Cases replayed.
    pub replayed_count: usize,
    /// Cases skipped.
    pub skipped_count: usize,
    /// Cases with errors.
    pub errored_count: usize,
    /// Cases where both original and replay received a grade.
    pub compared_count: usize,
    /// Original grade counts (on compared cases).
    pub original: ReplayGradeCounts,
    /// Replay grade counts (on compared cases).
    pub replay: ReplayGradeCounts,
    /// Cases whose replay graded higher than original.
    pub improved_count: usize,
    /// Cases whose replay matched original grade.
    pub unchanged_count: usize,
    /// Cases whose replay graded lower than original.
    pub worsened_count: usize,
    /// Total recording answer counts.
    pub answers: RecordedToolAnswerCounts,
    /// Sum of original tokens on replayed cases.
    pub original_tokens: u64,
    /// Sum of replay tokens on replayed cases.
    pub replay_tokens: u64,
}

/// Runs one replay case: fetches recording, skips if missing recording/root cause, grades original
/// analysis, replays investigation on recorded tool answers, and grades the replay.
pub async fn run_replay_case(
    case: &ReplayCase,
    source: &dyn ReplayCaseSource,
    model: Arc<dyn LlmCompletionBackend>,
    provider_config: &LLMProviderConfig,
    judge: Option<(Arc<dyn LlmCompletionBackend>, LLMProviderConfig)>,
    persona: Option<&str>,
) -> ReplayCaseResult {
    let mut result = ReplayCaseResult {
        run_id: case.run_id.clone(),
        project_id: case.project_id.clone(),
        subject_type: case.subject_type,
        subject_id: case.subject_id.clone(),
        root_cause: case.root_cause.clone(),
        original: ReplayCaseOriginal {
            auto_grade: case.original.auto_grade,
            human_verdict: case.original.human_verdict,
            judge_grade: None,
            has_analysis: false,
            llm_call_count: case.original.llm_call_count,
            tool_call_count: case.original.tool_call_count,
            total_tokens: case.original.total_tokens,
        },
        replay: None,
        skipped: None,
        error: None,
    };

    let recording = match source.get_recording(case).await {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            result.skipped = Some(ReplaySkipReason::NoRecording);
            return result;
        }
        Err(err) => {
            result.error = Some(err);
            return result;
        }
    };

    let Some(root_cause) = case.root_cause.as_deref() else {
        result.skipped = Some(ReplaySkipReason::NoRootCause);
        return result;
    };

    let (judge_model, judge_cfg) = match &judge {
        Some((m, cfg)) => (m.as_ref(), cfg),
        None => (model.as_ref(), provider_config),
    };

    let mut errors = Vec::new();

    match source.get_original_analysis(case).await {
        Ok(Some(original_analysis)) if !original_analysis.trim().is_empty() => {
            result.original.has_analysis = true;
            match EvalJudge::grade(root_cause, &original_analysis, judge_model, judge_cfg).await {
                Ok(grade) => {
                    result.original.judge_grade = Some(grade.map(EvalAutoGrade::from));
                }
                Err(err) => {
                    result.original.judge_grade = Some(None);
                    errors.push(format!("The original analysis could not be graded: {err}"));
                }
            }
        }
        Ok(_) => {
            result.original.has_analysis = false;
        }
        Err(err) => {
            result.original.judge_grade = Some(None);
            errors.push(format!("The original analysis could not be graded: {err}"));
        }
    }

    let replayed = match replay_investigation(
        &case.project_id,
        &recording,
        model.clone(),
        provider_config,
        persona,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            errors.push(format!("The replay failed: {err}"));
            result.error = Some(errors.join(" "));
            return result;
        }
    };

    let replay_grade = match EvalJudge::grade(
        root_cause,
        &replayed.analysis_markdown,
        judge_model,
        judge_cfg,
    )
    .await
    {
        Ok(grade) => grade.map(EvalAutoGrade::from),
        Err(err) => {
            errors.push(format!("The replay could not be graded: {err}"));
            None
        }
    };

    result.replay = Some(ReplayCaseReplay {
        analysis_markdown: replayed.analysis_markdown,
        judge_grade: replay_grade,
        llm_call_count: replayed.llm_call_count,
        tool_call_count: replayed.tool_call_count,
        total_tokens: replayed.total_tokens,
        answers: replayed.answers,
        stop_reason: replayed.stop_reason,
        provider_name: replayed.provider_name,
        model_name: replayed.model_name,
    });

    if !errors.is_empty() {
        result.error = Some(errors.join(" "));
    }
    result
}

/// Summarizes a batch of [`ReplayCaseResult`]s (`ReplayRunner.summarize`).
pub fn summarize_replays(results: &[ReplayCaseResult]) -> ReplaySummary {
    let mut summary = ReplaySummary {
        case_count: results.len(),
        ..ReplaySummary::default()
    };

    for result in results {
        if result.skipped.is_some() {
            summary.skipped_count += 1;
            continue;
        }
        if result.error.is_some() {
            summary.errored_count += 1;
        }
        let Some(replay) = &result.replay else {
            continue;
        };

        summary.replayed_count += 1;
        summary.replay_tokens += replay.total_tokens;
        summary.original_tokens += result.original.total_tokens.unwrap_or(0);
        summary.answers.exact += replay.answers.exact;
        summary.answers.nearby_time += replay.answers.nearby_time;
        summary.answers.not_recorded += replay.answers.not_recorded;

        let (Some(orig_grade), Some(replay_grade)) =
            (result.original.judge_grade.flatten(), replay.judge_grade)
        else {
            continue;
        };

        summary.compared_count += 1;
        summary.original.add(orig_grade);
        summary.replay.add(replay_grade);

        let change = replay_grade.rank() - orig_grade.rank();
        if change > 0 {
            summary.improved_count += 1;
        } else if change < 0 {
            summary.worsened_count += 1;
        } else {
            summary.unchanged_count += 1;
        }
    }

    summary
}

fn describe_grade(grade: Option<EvalAutoGrade>) -> String {
    format!("{:<9}", grade.map_or("-", EvalAutoGrade::as_str))
}

/// Formats the terminal replay comparison report matching Node's `RunInvestigationEval.ts`.
pub fn format_replay_report(
    model: &PinnedModelOptions,
    judge: Option<&PinnedModelOptions>,
    persona_file: Option<&str>,
    results: &[ReplayCaseResult],
    summary: &ReplaySummary,
    output_path: &str,
) -> Vec<String> {
    let persona_note = persona_file
        .map(|p| format!("   persona: {p}"))
        .unwrap_or_default();
    let judge_line = match judge {
        Some(j) => describe_model_options(j),
        None => "the model under test (pass --judge-llm-type for another)".to_string(),
    };

    let mut lines = vec![
        String::new(),
        "AI investigation replay — recorded runs, run again on the evidence they saw".to_string(),
        "================================================================================"
            .to_string(),
        format!("Model under test: {}{persona_note}", describe_model_options(model)),
        format!("Judge:            {judge_line}"),
        format!(
            "Cases: {}   replayed: {}   skipped: {}   with errors: {}   (written to {output_path})",
            summary.case_count,
            summary.replayed_count,
            summary.skipped_count,
            summary.errored_count
        ),
        String::new(),
        format!(
            "Graded against the root cause people wrote, both by the same judge ({} case(s) with both grades):",
            summary.compared_count
        ),
        "                    MATCH  PARTIAL  MISMATCH".to_string(),
        format!(
            "  Original run   {:>6} {:>8} {:>9}",
            summary.original.match_count,
            summary.original.partial_count,
            summary.original.mismatch_count
        ),
        format!(
            "  Replay         {:>6} {:>8} {:>9}",
            summary.replay.match_count,
            summary.replay.partial_count,
            summary.replay.mismatch_count
        ),
        String::new(),
        format!(
            "  Better: {}   Same: {}   Worse: {}",
            summary.improved_count, summary.unchanged_count, summary.worsened_count
        ),
        format!(
            "  Tool calls answered from the recording: {} exactly, {} at a nearby time, {} not recorded",
            summary.answers.exact, summary.answers.nearby_time, summary.answers.not_recorded
        ),
        format!(
            "  Tokens: original {}, replay {}",
            summary.original_tokens, summary.replay_tokens
        ),
        String::new(),
        "Per case (original grade -> replay grade):".to_string(),
    ];

    for result in results {
        let head = format!(
            "  {}  {:<8} {}",
            result.run_id,
            result.subject_type.as_str(),
            result.subject_id
        );
        if let Some(skipped) = &result.skipped {
            lines.push(format!("{head}  skipped: {}", skipped.as_str()));
            continue;
        }
        let Some(replay) = &result.replay else {
            lines.push(format!(
                "{head}  failed: {}",
                result.error.as_deref().unwrap_or("unknown error")
            ));
            continue;
        };
        let note = result
            .error
            .as_deref()
            .map(|e| format!("  note: {e}"))
            .unwrap_or_default();
        lines.push(format!(
            "{head}  {} -> {} tools {} ({} not recorded){note}",
            describe_grade(result.original.judge_grade.flatten()),
            describe_grade(replay.judge_grade),
            replay.tool_call_count,
            replay.answers.not_recorded
        ));
    }

    if summary.answers.not_recorded > 0 {
        lines.push(String::new());
        lines.push(
            "A tool call 'not recorded' is one the original run never made: the replay was told"
                .to_string(),
        );
        lines.push(
            "no data is available. The more of those a case has, the less its grade says."
                .to_string(),
        );
    }
    lines.push(String::new());
    lines
}

/// Writes replay results JSON to `output_path`.
pub fn write_replay_results(
    output_path: &Path,
    results: &[ReplayCaseResult],
) -> Result<(), String> {
    let json = serde_json::to_string_pretty(results)
        .map_err(|e| format!("Failed serializing replay results: {e}"))?;
    std::fs::write(output_path, json)
        .map_err(|e| format!("Failed writing {}: {e}", output_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn recorded_call(
        name: &str,
        arguments: Value,
        text: Option<&str>,
        success: bool,
    ) -> InvestigationRecordedToolCall {
        InvestigationRecordedToolCall {
            tool_name: name.to_string(),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
            success,
            text: text.map(ToString::to_string),
            row_count: Some(2),
            citation_label: Some(format!("{name} label")),
            citation_target: None,
            is_truncated: Some(false),
            duration_ms: Some(15),
        }
    }

    #[test]
    fn recorded_tool_answers_matches_exact_nearby_and_not_recorded() {
        let mut answers = RecordedToolAnswers::new(&[
            recorded_call(
                "search_logs",
                json!({
                    "service": "checkout",
                    "startTime": "2026-03-10T14:00:00.000Z",
                    "endTime": "2026-03-10T14:15:00.000Z"
                }),
                Some("log-row-1"),
                true,
            ),
            recorded_call(
                "query_metrics",
                json!({"metric": "cpu"}),
                None, // truncated / omitted during recording
                true,
            ),
        ]);

        // Exact match with different key order
        let mut args1 = Map::new();
        args1.insert("endTime".into(), json!("2026-03-10T14:15:00.000Z"));
        args1.insert("service".into(), json!("checkout"));
        args1.insert("startTime".into(), json!("2026-03-10T14:00:00.000Z"));
        let r1 = answers.answer("search_logs", &args1);
        assert!(r1.success);
        assert_eq!(r1.match_kind, RecordedAnswerMatch::Exact);
        assert_eq!(r1.text_for_llm, "log-row-1");

        // Nearby time match (3 minutes shifted)
        let mut args2 = Map::new();
        args2.insert("service".into(), json!("checkout"));
        args2.insert("startTime".into(), json!("2026-03-10T14:03:00.000Z"));
        args2.insert("endTime".into(), json!("2026-03-10T14:18:00.000Z"));
        let r2 = answers.answer("search_logs", &args2);
        assert!(r2.success);
        assert_eq!(r2.match_kind, RecordedAnswerMatch::NearbyTime);

        // Far timestamp (> 15 min) -> NotRecorded
        let mut args3 = Map::new();
        args3.insert("service".into(), json!("checkout"));
        args3.insert("startTime".into(), json!("2026-03-10T15:00:00.000Z"));
        args3.insert("endTime".into(), json!("2026-03-10T15:15:00.000Z"));
        let r3 = answers.answer("search_logs", &args3);
        assert!(!r3.success);
        assert_eq!(r3.match_kind, RecordedAnswerMatch::NotRecorded);

        // Exact match whose recorded text was omitted -> NotRecorded
        let mut args4 = Map::new();
        args4.insert("metric".into(), json!("cpu"));
        let r4 = answers.answer("query_metrics", &args4);
        assert!(!r4.success);
        assert_eq!(r4.match_kind, RecordedAnswerMatch::NotRecorded);

        let counts = answers.counts();
        assert_eq!(counts.exact, 1);
        assert_eq!(counts.nearby_time, 1);
        assert_eq!(counts.not_recorded, 2);
    }

    #[test]
    fn summarize_replays_counts_better_same_worse() {
        let make_res = |orig: EvalAutoGrade, repl: EvalAutoGrade| ReplayCaseResult {
            run_id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            subject_type: GoldenCaseSubjectType::Incident,
            subject_id: Uuid::new_v4().to_string(),
            root_cause: Some("Real bug".to_string()),
            original: ReplayCaseOriginal {
                judge_grade: Some(Some(orig)),
                has_analysis: true,
                total_tokens: Some(100),
                ..ReplayCaseOriginal::default()
            },
            replay: Some(ReplayCaseReplay {
                analysis_markdown: "Analysis".to_string(),
                judge_grade: Some(repl),
                llm_call_count: 2,
                tool_call_count: 1,
                total_tokens: 90,
                answers: RecordedToolAnswerCounts {
                    exact: 1,
                    nearby_time: 0,
                    not_recorded: 0,
                },
                stop_reason: None,
                provider_name: None,
                model_name: None,
            }),
            skipped: None,
            error: None,
        };

        let summary = summarize_replays(&[
            make_res(EvalAutoGrade::Mismatch, EvalAutoGrade::Match), // improved
            make_res(EvalAutoGrade::Match, EvalAutoGrade::Match),    // unchanged
            make_res(EvalAutoGrade::Match, EvalAutoGrade::Partial),  // worsened
        ]);
        assert_eq!(summary.compared_count, 3);
        assert_eq!(summary.improved_count, 1);
        assert_eq!(summary.unchanged_count, 1);
        assert_eq!(summary.worsened_count, 1);
        assert_eq!(summary.original_tokens, 300);
        assert_eq!(summary.replay_tokens, 270);
    }
}
