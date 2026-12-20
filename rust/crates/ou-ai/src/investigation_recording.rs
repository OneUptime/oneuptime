//! What an AI investigation saw, kept so it can be replayed later on the same data after a
//! prompt or model change (Node's `Types/AI/InvestigationRecording.ts`,
//! `Server/Utils/AI/Eval/InvestigationRecorder.ts`,
//! `Server/Utils/AI/SRE/InvestigationRecordingSample.ts`,
//! `Server/Utils/AI/SRE/InvestigationRecordingCompression.ts`, and
//! `Server/Services/AIRunRecordingService.ts`, #14717).
//!
//! Kept by the server only (`AIRunRecording`: no API reads it, no user can), compressed with
//! Brotli (`compressedRecording`), for [`INVESTIGATION_RECORDING_RETENTION_IN_DAYS`] (30 days,
//! swept by `ou-workers` retention on every install, billed or not), and held to the caps below.
//! Sampling is off (`0`) until the operator sets `AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`.

use std::collections::HashSet;
use std::io::{Read, Write};

use brotli::enc::backward_references::BrotliEncoderMode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::governance::{AIAgentRunLimits, AIRunTimeLimitSource};

/// The shape of a recording; a replay reads only the versions it knows
/// (`INVESTIGATION_RECORDING_VERSION`).
pub const INVESTIGATION_RECORDING_VERSION: u32 = 1;

/// How long a recording is kept (`INVESTIGATION_RECORDING_RETENTION_IN_DAYS`).
pub const INVESTIGATION_RECORDING_RETENTION_IN_DAYS: u32 = 30;

/// The most tool calls one recording keeps (`INVESTIGATION_RECORDING_MAX_TOOL_CALLS`).
pub const INVESTIGATION_RECORDING_MAX_TOOL_CALLS: usize = 300;

/// The most UTF-16 code units of one tool result kept
/// (`INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS`).
pub const INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS: usize = 100_000;

/// The most UTF-16 code units of tool results one recording keeps together
/// (`INVESTIGATION_RECORDING_MAX_TOTAL_CHARACTERS`).
pub const INVESTIGATION_RECORDING_MAX_TOTAL_CHARACTERS: usize = 1_000_000;

/// The most UTF-16 code units of one tool call's arguments, as JSON
/// (`INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS`).
pub const INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS: usize = 10_000;

/// Brotli compression quality (`RECORDING_BROTLI_QUALITY`): past 5, each step costs far more
/// time than it saves bytes.
pub const RECORDING_BROTLI_QUALITY: u32 = 5;

/// Default Brotli LZ77 window size (`lgwin = 22`, matching Node's `zlib.brotliCompress`).
const RECORDING_BROTLI_LGWIN: u32 = 22;

/// The most bytes a stored recording may inflate to (`MAX_INFLATED_RECORDING_BYTES`: 64 MiB).
pub const MAX_INFLATED_RECORDING_BYTES: usize = 64 * 1024 * 1024;

/// A run's id falls into one of this many equal parts: hundredths of a percent (`SAMPLE_PARTS`).
const SAMPLE_PARTS: u32 = 10_000;

/// Whether the run is among the runs that keep a recording
/// (`InvestigationRecordingSample.isRunRecorded`).
///
/// Deterministic by the run's lowercase UUID so every attempt of a run decides alike, and
/// raising `sample_percent` strictly adds runs.
pub fn is_run_recorded(run_id: Uuid, sample_percent: u8) -> bool {
    if sample_percent == 0 {
        return false;
    }
    if sample_percent >= 100 {
        return true;
    }
    let id = run_id.hyphenated().to_string();
    let digest = Sha256::digest(id.as_bytes());
    let head = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    let part = head % SAMPLE_PARTS;
    part < u32::from(sample_percent) * 100
}

/// A tool the run offered the model besides the standard read-only observability toolbox
/// (`InvestigationRecordedToolDefinition`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecordedToolDefinition {
    /// Tool name.
    pub name: String,
    /// Tool description.
    pub description: String,
    /// JSON Schema for the tool's arguments.
    pub input_schema: Value,
}

/// A run's limits serialized in the exact Node `AIAgentRunLimits` JSON shape (omitting unset
/// caps rather than writing `null`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecordingRunLimits {
    /// The most model calls the run may make; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_llm_calls: Option<u64>,
    /// The most tool calls the run may make; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_calls: Option<u64>,
    /// The most tokens the run may count; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Wall-clock time limit in milliseconds.
    pub max_wall_clock_ms: u64,
    /// What set the time limit.
    pub time_limit_source: AIRunTimeLimitSource,
}

impl From<&AIAgentRunLimits> for InvestigationRecordingRunLimits {
    fn from(limits: &AIAgentRunLimits) -> Self {
        Self {
            max_llm_calls: limits.max_llm_calls,
            max_tool_calls: limits.max_tool_calls,
            max_tokens: limits.max_tokens,
            max_wall_clock_ms: limits.max_wall_clock_ms,
            time_limit_source: limits.time_limit_source,
        }
    }
}

/// What the run was given before it called a tool (`InvestigationRecordingInputs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecordingInputs {
    /// The subject's context as the model read it, with embedded data left out.
    pub context_text: String,
    /// What the runner added to the persona (command access, MCP servers, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_instructions: Option<String>,
    /// Set only by engine users that override the default persona.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_override: Option<String>,
    /// Set only by engine users that override the default opening question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_override: Option<String>,
    /// The project's and its rules' AI context, as the run read it (`null` when none).
    pub ai_context: Option<Value>,
    /// The time the prompt named as now, as an ISO 8601 string with millisecond precision.
    pub prompt_time: String,
    /// How far the run was allowed to go.
    pub run_limits: InvestigationRecordingRunLimits,
    /// Output token cap per model call.
    pub max_output_tokens: u32,
    /// The toolbox's tools the run kept from the model.
    pub excluded_tool_names: Vec<String>,
    /// Tools the run offered besides the standard observability toolbox.
    pub extra_tools: Vec<InvestigationRecordedToolDefinition>,
    /// The LLM provider that answered, as the run's AI Logs name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    /// The model that answered, as the run's AI Logs name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// `Some(true)` only when the run read strictly what every reader of its subject may read,
    /// so its recorded tool results hold nothing the subject's readers may not see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_for_its_readers: Option<bool>,
}

/// One tool call the model made, and what it was handed back (`InvestigationRecordedToolCall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecordedToolCall {
    /// Tool name.
    pub tool_name: String,
    /// Arguments the tool ran with.
    pub arguments: Map<String, Value>,
    /// `false` when the call failed and `text` is the error the model read.
    pub success: bool,
    /// What the model read, before OneUptime framed it with its citation; `None` (`null`) when
    /// it exceeded the recording's result or total character cap.
    pub text: Option<String>,
    /// Number of rows returned, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<usize>,
    /// Citation label minted for the tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_label: Option<String>,
    /// Deep-link target minted for the citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_target: Option<Value>,
    /// Whether the tool result was truncated before being shown to the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_truncated: Option<bool>,
    /// Tool execution wall-clock duration in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Full investigation recording (`InvestigationRecording`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecording {
    /// Recording format version ([`INVESTIGATION_RECORDING_VERSION`]).
    pub version: u32,
    /// Starting context and configuration of the investigation.
    pub inputs: InvestigationRecordingInputs,
    /// Tool calls in the order the model made them.
    pub tool_calls: Vec<InvestigationRecordedToolCall>,
    /// Tool calls made after the recording reached its tool-call cap or whose arguments were
    /// too large (or not a JSON object) to keep.
    pub tool_calls_not_kept: usize,
}

/// One tool call outcome delivered to [`InvestigationRecorder::add`]
/// (`ObservabilityAssistantToolOutcome`).
#[derive(Debug, Clone)]
pub struct RecordedToolOutcome {
    /// Tool name.
    pub tool_name: String,
    /// Arguments passed to the tool.
    pub tool_arguments: Value,
    /// `false` on failure (`text_for_llm` holds the error shown to the model).
    pub success: bool,
    /// Text shown to the model, before citation framing.
    pub text_for_llm: String,
    /// Row count, on success.
    pub row_count: Option<usize>,
    /// Citation label, on success.
    pub citation_label: Option<String>,
    /// Citation deep-link target, on success.
    pub citation_target: Option<Value>,
    /// Whether the result was cut to fit the model's frame, on success.
    pub is_truncated: Option<bool>,
    /// Execution time in milliseconds.
    pub duration_ms: Option<u64>,
}

/// Collects what one investigation attempt was shown, tool call by tool call, held to Node's
/// exact caps (`InvestigationRecorder`).
#[derive(Debug, Default)]
pub struct InvestigationRecorder {
    tool_calls: Vec<InvestigationRecordedToolCall>,
    tool_calls_not_kept: usize,
    kept_characters: usize,
}

impl InvestigationRecorder {
    /// Creates an empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one tool call outcome if within the recording's caps.
    pub fn add(&mut self, outcome: RecordedToolOutcome) {
        if self.tool_calls.len() >= INVESTIGATION_RECORDING_MAX_TOOL_CALLS {
            self.tool_calls_not_kept += 1;
            return;
        }

        let Some(arguments) = copy_arguments(outcome.tool_arguments) else {
            self.tool_calls_not_kept += 1;
            return;
        };

        let text_len = outcome.text_for_llm.encode_utf16().count();
        let keeps_text = text_len <= INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS
            && self.kept_characters.saturating_add(text_len)
                <= INVESTIGATION_RECORDING_MAX_TOTAL_CHARACTERS;
        if keeps_text {
            self.kept_characters = self.kept_characters.saturating_add(text_len);
        }

        self.tool_calls.push(InvestigationRecordedToolCall {
            tool_name: outcome.tool_name,
            arguments,
            success: outcome.success,
            text: keeps_text.then_some(outcome.text_for_llm),
            row_count: outcome.row_count,
            citation_label: outcome.citation_label,
            citation_target: outcome.citation_target,
            is_truncated: outcome.is_truncated,
            duration_ms: outcome.duration_ms,
        });
    }

    /// How many tool calls the recording holds so far.
    pub fn tool_call_count(&self) -> usize {
        self.tool_calls.len()
    }

    /// Produces a snapshot [`InvestigationRecording`] with `inputs`. Subsequent calls to
    /// [`Self::add`] never mutate an already-taken recording.
    pub fn get_recording(&self, inputs: InvestigationRecordingInputs) -> InvestigationRecording {
        InvestigationRecording {
            version: INVESTIGATION_RECORDING_VERSION,
            inputs,
            tool_calls: self.tool_calls.clone(),
            tool_calls_not_kept: self.tool_calls_not_kept,
        }
    }
}

/// Copies tool arguments when they are a JSON object (or `Null`, normalized to `{}`) whose
/// serialized JSON fits within [`INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS`] UTF-16 code
/// units; otherwise returns `None`.
fn copy_arguments(value: Value) -> Option<Map<String, Value>> {
    let map = match value {
        Value::Null => Map::new(),
        Value::Object(map) => map,
        _ => return None,
    };
    let json = serde_json::to_string(&map).ok()?;
    if json.encode_utf16().count() > INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS {
        return None;
    }
    Some(map)
}

/// Replaces every NUL (`\u{0000}`) in strings and object keys with `U+FFFD` so the JSON holds
/// only characters PostgreSQL accepts (`PostgresStorableValue.toStorableJson`).
///
/// A replaced key never displaces an original key already present on the same object, and when
/// two keys map to the same replacement key the first is kept.
pub fn to_storable_json(value: Value) -> Value {
    match value {
        Value::String(text) => {
            if text.contains('\0') {
                Value::String(text.replace('\0', "\u{FFFD}"))
            } else {
                Value::String(text)
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(to_storable_json).collect()),
        Value::Object(map) => {
            let needs_new_keys = map.keys().any(|key| key.contains('\0'));
            if !needs_new_keys {
                let updated = map
                    .into_iter()
                    .map(|(k, v)| (k, to_storable_json(v)))
                    .collect();
                return Value::Object(updated);
            }
            let original_keys: HashSet<String> = map.keys().cloned().collect();
            let mut copy = Map::new();
            for (key, val) in map {
                let storable_key = if key.contains('\0') {
                    key.replace('\0', "\u{FFFD}")
                } else {
                    key.clone()
                };
                if storable_key != key && original_keys.contains(&storable_key) {
                    continue;
                }
                if copy.contains_key(&storable_key) {
                    continue;
                }
                copy.insert(storable_key, to_storable_json(val));
            }
            Value::Object(copy)
        }
        other => other,
    }
}

/// Compresses `recording` as PostgreSQL-storable JSON compressed with Brotli quality 5 in text
/// mode (`InvestigationRecordingCompression.compress`).
pub fn compress_recording(recording: &InvestigationRecording) -> Result<Vec<u8>, String> {
    let value = serde_json::to_value(recording)
        .map_err(|error| format!("failed to serialize recording: {error}"))?;
    let storable = to_storable_json(value);
    let json = serde_json::to_vec(&storable)
        .map_err(|error| format!("failed to encode recording JSON: {error}"))?;
    let params = brotli::enc::BrotliEncoderParams {
        mode: BrotliEncoderMode::BROTLI_MODE_TEXT,
        quality: i32::try_from(RECORDING_BROTLI_QUALITY).unwrap_or(5),
        lgwin: i32::try_from(RECORDING_BROTLI_LGWIN).unwrap_or(22),
        size_hint: json.len(),
        ..Default::default()
    };
    let mut out = Vec::with_capacity(json.len() / 4);
    let mut writer = brotli::CompressorWriter::with_params(&mut out, 4096, &params);
    writer
        .write_all(&json)
        .map_err(|error| format!("failed to compress recording: {error}"))?;
    writer
        .flush()
        .map_err(|error| format!("failed to flush compressed recording: {error}"))?;
    drop(writer);
    Ok(out)
}

/// Inflates a Brotli-compressed recording, rejecting non-Brotli payloads, payloads inflating
/// past [`MAX_INFLATED_RECORDING_BYTES`], and invalid JSON
/// (`InvestigationRecordingCompression.inflate`).
pub fn inflate_recording(compressed: &[u8]) -> Result<Value, String> {
    if compressed.is_empty() {
        return Err("compressed recording is empty".to_string());
    }
    let limit = (MAX_INFLATED_RECORDING_BYTES as u64).saturating_add(1);
    let mut decoder = brotli::Decompressor::new(compressed, 4096).take(limit);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|error| format!("failed to decompress recording: {error}"))?;
    if out.len() > MAX_INFLATED_RECORDING_BYTES {
        return Err(format!(
            "compressed recording inflated past the {MAX_INFLATED_RECORDING_BYTES}-byte limit"
        ));
    }
    serde_json::from_slice(&out)
        .map_err(|error| format!("decompressed recording is not valid JSON: {error}"))
}

/// Whether `value` is a recording of the version this server knows how to read
/// (`AIRunRecordingService.isRecording`).
pub fn is_valid_recording(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let version_ok = obj
        .get("version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v == u64::from(INVESTIGATION_RECORDING_VERSION));
    let tool_calls_ok = obj.get("toolCalls").is_some_and(Value::is_array);
    let context_ok = obj
        .get("inputs")
        .and_then(Value::as_object)
        .and_then(|inputs| inputs.get("contextText"))
        .is_some_and(Value::is_string);
    version_ok && tool_calls_ok && context_ok
}

/// Saves `recording` to `"AIRunRecording"` for `ai_run_id` in `project_id`, compressed as
/// Brotli in `"compressedRecording"` with `"recording"` left `NULL`
/// (`AIRunRecordingService.saveForRun`).
pub async fn save_for_run(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Uuid,
    recording: &InvestigationRecording,
) -> Result<(), String> {
    let cloned = recording.clone();
    let compressed = tokio::task::spawn_blocking(move || compress_recording(&cloned))
        .await
        .map_err(|error| format!("recording compression task failed: {error}"))??;

    sqlx::query(
        r#"INSERT INTO "AIRunRecording" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "compressedRecording"
           )
           VALUES ($1, now(), now(), 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ai_run_id)
    .bind(compressed)
    .execute(pool)
    .await
    .map_err(|error| format!("failed to insert AIRunRecording: {error}"))?;
    Ok(())
}

/// Reads the latest recording for `ai_run_id` in `project_id` (`AIRunRecordingService.getForRun`):
/// prefers `"compressedRecording"`, falling back to legacy `"recording"` jsonb only when no
/// compressed copy exists. Returns `Ok(None)` when absent, corrupt, or of an unknown version.
pub async fn get_for_run(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Uuid,
) -> Result<Option<InvestigationRecording>, String> {
    let row = sqlx::query(
        r#"SELECT "recording", "compressedRecording"
             FROM "AIRunRecording"
            WHERE "projectId" = $1 AND "aiRunId" = $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(ai_run_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("failed to read AIRunRecording: {error}"))?;

    let Some(row) = row else {
        return Ok(None);
    };

    let compressed: Option<Vec<u8>> = row.try_get("compressedRecording").ok().flatten();
    let value: Value = if let Some(bytes) = compressed.filter(|b| !b.is_empty()) {
        match tokio::task::spawn_blocking(move || inflate_recording(&bytes)).await {
            Ok(Ok(inflated)) => inflated,
            Ok(Err(error)) => {
                tracing::error!(
                    %ai_run_id,
                    "AI: the recording of run {ai_run_id} could not be read: {error}"
                );
                return Ok(None);
            }
            Err(error) => {
                tracing::error!(
                    %ai_run_id,
                    "AI: the recording of run {ai_run_id} could not be read: {error}"
                );
                return Ok(None);
            }
        }
    } else if let Some(legacy) = row.try_get::<Option<Value>, _>("recording").ok().flatten() {
        legacy
    } else {
        return Ok(None);
    };

    if !is_valid_recording(&value) {
        return Ok(None);
    }

    match serde_json::from_value::<InvestigationRecording>(value) {
        Ok(recording) => Ok(Some(recording)),
        Err(error) => {
            tracing::error!(
                %ai_run_id,
                "AI: the recording of run {ai_run_id} could not be read: {error}"
            );
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PROMPT_TIME: &str = "2026-11-10T08:30:00.000Z";

    fn sample_inputs() -> InvestigationRecordingInputs {
        InvestigationRecordingInputs {
            context_text: "# Incident\nTitle: Checkout is failing".to_string(),
            additional_instructions: None,
            persona_override: None,
            question_override: None,
            ai_context: None,
            prompt_time: PROMPT_TIME.to_string(),
            run_limits: InvestigationRecordingRunLimits::from(&AIAgentRunLimits::default()),
            max_output_tokens: 4096,
            excluded_tool_names: vec![
                "get_ai_investigation".to_string(),
                "start_investigation".to_string(),
            ],
            extra_tools: Vec::new(),
            provider_name: None,
            model_name: None,
            read_for_its_readers: None,
        }
    }

    fn success_outcome(text: &str, args: Value) -> RecordedToolOutcome {
        RecordedToolOutcome {
            tool_name: "search_logs".to_string(),
            tool_arguments: args,
            success: true,
            text_for_llm: text.to_string(),
            row_count: Some(12),
            citation_label: Some("Error logs of checkout".to_string()),
            citation_target: Some(json!({ "type": "Logs", "params": { "service": "checkout" } })),
            is_truncated: Some(false),
            duration_ms: Some(41),
        }
    }

    fn failure_outcome(text: &str) -> RecordedToolOutcome {
        RecordedToolOutcome {
            tool_name: "query_metrics".to_string(),
            tool_arguments: json!({ "metricName": "http.server.duration" }),
            success: false,
            text_for_llm: text.to_string(),
            row_count: None,
            citation_label: None,
            citation_target: None,
            is_truncated: None,
            duration_ms: Some(7),
        }
    }

    /// Deterministic v4-shaped UUIDs for sampling distribution tests.
    fn deterministic_run_ids(count: usize) -> Vec<Uuid> {
        let mut state: u64 = 12381;
        let mut next_u32 = || -> u32 {
            // LCG matching a reproducible PRNG stream.
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 32) as u32
        };
        (0..count)
            .map(|_| {
                let mut bytes = [0u8; 16];
                for chunk in bytes.as_chunks_mut::<4>().0 {
                    *chunk = next_u32().to_be_bytes();
                }
                bytes[6] = (bytes[6] & 0x0f) | 0x40;
                bytes[8] = (bytes[8] & 0x3f) | 0x80;
                Uuid::from_bytes(bytes)
            })
            .collect()
    }

    #[test]
    fn constants_match_node() {
        assert_eq!(INVESTIGATION_RECORDING_VERSION, 1);
        assert_eq!(INVESTIGATION_RECORDING_RETENTION_IN_DAYS, 30);
        assert_eq!(INVESTIGATION_RECORDING_MAX_TOOL_CALLS, 300);
        assert_eq!(INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS, 100_000);
        assert_eq!(INVESTIGATION_RECORDING_MAX_TOTAL_CHARACTERS, 1_000_000);
        assert_eq!(INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS, 10_000);
        assert_eq!(RECORDING_BROTLI_QUALITY, 5);
        assert_eq!(MAX_INFLATED_RECORDING_BYTES, 64 * 1024 * 1024);
    }

    #[test]
    fn sampling_matches_distribution_determinism_and_monotonicity() {
        let runs = deterministic_run_ids(20_000);
        assert_eq!(runs.iter().filter(|id| is_run_recorded(**id, 0)).count(), 0);
        assert_eq!(
            runs.iter().filter(|id| is_run_recorded(**id, 100)).count(),
            runs.len()
        );

        for percent in [1_u8, 5, 25, 50] {
            let count = runs
                .iter()
                .filter(|id| is_run_recorded(**id, percent))
                .count() as f64;
            let n = runs.len() as f64;
            let p = f64::from(percent) / 100.0;
            let expected = n * p;
            let allowed = 5.0 * (n * p * (1.0 - p)).sqrt();
            assert!(
                (count - expected).abs() <= allowed,
                "percent={percent}: count={count}, expected={expected}, allowed={allowed}"
            );
        }

        // Raising the percent strictly adds runs.
        for id in &runs {
            if is_run_recorded(*id, 5) {
                assert!(is_run_recorded(*id, 10));
            }
        }
    }

    #[test]
    fn recorder_keeps_success_and_failure_in_order_and_snapshots_cleanly() {
        let mut recorder = InvestigationRecorder::new();
        recorder.add(success_outcome(
            "12 errors: connection refused",
            json!({ "query": "checkout", "severity": "Error" }),
        ));
        recorder.add(failure_outcome(
            "Error: no metric named http.server.duration in this project.",
        ));
        assert_eq!(recorder.tool_call_count(), 2);

        let snapshot = recorder.get_recording(sample_inputs());
        recorder.add(success_outcome("later", json!({})));
        assert_eq!(snapshot.tool_calls.len(), 2);
        assert_eq!(recorder.tool_call_count(), 3);
        assert_eq!(snapshot.version, 1);
        assert_eq!(snapshot.tool_calls_not_kept, 0);
        assert_eq!(snapshot.tool_calls[0].tool_name, "search_logs");
        assert!(snapshot.tool_calls[0].success);
        assert_eq!(
            snapshot.tool_calls[0].text.as_deref(),
            Some("12 errors: connection refused")
        );
        assert_eq!(snapshot.tool_calls[0].row_count, Some(12));
        assert!(!snapshot.tool_calls[1].success);
        assert_eq!(snapshot.tool_calls[1].row_count, None);
    }

    #[test]
    fn recorder_enforces_argument_tool_call_result_and_total_caps() {
        // Argument cap: `{"q":""}` is 8 chars; exactly 10,000 fits, 10,001 is not kept.
        let mut rec = InvestigationRecorder::new();
        rec.add(success_outcome(
            "ok",
            json!({ "q": "a".repeat(INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS - 8) }),
        ));
        rec.add(success_outcome(
            "ok",
            json!({ "q": "a".repeat(INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS - 7) }),
        ));
        // Non-object arguments are not kept; null becomes {}.
        rec.add(success_outcome("ok", json!(["array"])));
        rec.add(success_outcome("ok", Value::Null));
        let built = rec.get_recording(sample_inputs());
        assert_eq!(built.tool_calls.len(), 2);
        assert_eq!(built.tool_calls_not_kept, 2);
        assert_eq!(built.tool_calls[1].arguments, Map::new());

        // Tool call cap: 300 kept, excess counted.
        let mut rec = InvestigationRecorder::new();
        for index in 0..(INVESTIGATION_RECORDING_MAX_TOOL_CALLS + 5) {
            rec.add(success_outcome("x", json!({ "page": index })));
        }
        let built = rec.get_recording(sample_inputs());
        assert_eq!(
            built.tool_calls.len(),
            INVESTIGATION_RECORDING_MAX_TOOL_CALLS
        );
        assert_eq!(built.tool_calls_not_kept, 5);
        assert_eq!(built.tool_calls[0].arguments.get("page"), Some(&json!(0)));

        // Result cap & total cap: result > 100k kept with text: null (not counted in not_kept)
        // and consumes none of the 1M total budget; small calls that still fit after a big miss
        // are still kept.
        let mut rec = InvestigationRecorder::new();
        rec.add(success_outcome(
            &"y".repeat(INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS + 1),
            json!({ "page": -1 }),
        ));
        for index in 0..9 {
            rec.add(success_outcome(
                &"x".repeat(INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS),
                json!({ "page": index }),
            ));
        }
        rec.add(success_outcome(
            &"x".repeat(INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS - 10),
            json!({ "page": 9 }),
        ));
        rec.add(success_outcome(&"z".repeat(20), json!({ "page": 10 })));
        rec.add(success_outcome(&"z".repeat(10), json!({ "page": 11 })));
        rec.add(success_outcome("z", json!({ "page": 12 })));

        let built = rec.get_recording(sample_inputs());
        assert_eq!(built.tool_calls_not_kept, 0);
        assert_eq!(built.tool_calls[0].text, None);
        assert_eq!(built.tool_calls[0].row_count, Some(12));
        assert_eq!(
            built.tool_calls[1].text.as_deref().map(str::len),
            Some(INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS)
        );
        assert_eq!(built.tool_calls[11].text, None);
        assert_eq!(built.tool_calls[12].text.as_deref().map(str::len), Some(10));
        assert_eq!(built.tool_calls[13].text, None);
    }

    #[test]
    fn to_storable_json_replaces_nul_in_keys_and_values_without_clobbering_existing_keys() {
        let input = json!({
            "query\0": "line one\0line two",
            "keep\u{FFFD}": "original",
            "keep\0": "colliding",
            "nested": [{ "a\0b": "c\0d" }],
        });
        let sanitized = to_storable_json(input);
        assert_eq!(
            sanitized,
            json!({
                "query\u{FFFD}": "line one\u{FFFD}line two",
                "keep\u{FFFD}": "original",
                "nested": [{ "a\u{FFFD}b": "c\u{FFFD}d" }],
            })
        );
    }

    #[test]
    fn compression_roundtrips_achieves_high_ratio_and_rejects_corrupt_bytes() -> Result<(), String>
    {
        let mut recorder = InvestigationRecorder::new();
        for index in 0..30 {
            let text: String = (0..50)
                .map(|line| {
                    format!(
                        r#"{{"time":"2026-11-10T08:{line:02}:00.000Z","severityText":"ERROR","serviceName":"checkout","body":"pool exhausted after {} ms"}}"#,
                        index * 50 + line
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            recorder.add(success_outcome(
                &text,
                json!({ "query": format!("checkout {index}") }),
            ));
        }
        let recording = recorder.get_recording(sample_inputs());
        let raw_json_len = serde_json::to_vec(&recording)
            .map_err(|e| e.to_string())?
            .len();
        let compressed = compress_recording(&recording)?;
        assert!(
            compressed.len() < raw_json_len / 5,
            "compressed {} should be < 20% of raw {}",
            compressed.len(),
            raw_json_len
        );

        let inflated = inflate_recording(&compressed)?;
        assert!(is_valid_recording(&inflated));
        let roundtripped: InvestigationRecording =
            serde_json::from_value(inflated).map_err(|e| e.to_string())?;
        assert_eq!(roundtripped, recording);

        assert!(inflate_recording(b"not brotli at all").is_err());
        assert!(inflate_recording(b"").is_err());

        // Brotli of non-JSON must also fail.
        let mut bad_json_br = Vec::new();
        {
            let mut w = brotli::CompressorWriter::new(&mut bad_json_br, 4096, 5, 22);
            w.write_all(b"{ not json").map_err(|e| e.to_string())?;
            w.flush().map_err(|e| e.to_string())?;
        }
        assert!(inflate_recording(&bad_json_br).is_err());
        Ok(())
    }

    #[test]
    fn is_valid_recording_checks_version_and_required_shape() {
        let valid =
            serde_json::to_value(InvestigationRecorder::new().get_recording(sample_inputs()))
                .unwrap_or(Value::Null);
        assert!(is_valid_recording(&valid));
        assert!(!is_valid_recording(&json!("string")));
        assert!(!is_valid_recording(&json!({
            "version": 2,
            "inputs": { "contextText": "" },
            "toolCalls": [],
        })));
        assert!(!is_valid_recording(&json!({
            "version": 1,
            "inputs": { "contextText": 7 },
            "toolCalls": [],
        })));
        assert!(!is_valid_recording(&json!({
            "version": 1,
            "inputs": { "contextText": "" },
            "toolCalls": {},
        })));
    }
}
