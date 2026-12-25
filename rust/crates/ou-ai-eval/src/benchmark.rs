//! Fault-injection investigation benchmark (Node's `Eval/Benchmark/*` and
//! `Scripts/AI/RunInvestigationBenchmark.ts`, `npm run ai-benchmark`).
//!
//! Runs the production investigation loop ([`ou_ai::agentic::AgenticStepRunner`],
//! [`ou_ai::investigation_engine::INVESTIGATION_PERSONA`], and [`ou_ai::investigation_engine::offered_tools`])
//! over all 12 planted-fault incidents and alerts in `data/benchmark_scenarios.json`, answering
//! every tool call deterministically from the scenario's scripted telemetry via
//! [`ou_ai::redaction::ToolResultSerializer`], and scores whether the answer names the planted
//! fault (or honestly reports inconclusive evidence) and cites at least one piece of key evidence.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
    RunEnd, ToolExecutionOutcome,
};
use ou_ai::governance::{AIAgentRunLimits, AIRunLane, AIRunTimeLimitSource};
use ou_ai::investigation_engine::{
    investigation_question, investigation_system_instructions, offered_tools,
    INVESTIGATION_MAX_OUTPUT_TOKENS, INVESTIGATION_PERSONA,
};
use ou_ai::investigation_grading::AutoGrade;
use ou_ai::investigation_impact::take_impact_numbers;
use ou_ai::llm::{LLMMessage, LLMProviderConfig};
use ou_ai::redaction::{RedactionOptions, SerializedResult, ToolResultSerializer};
use ou_ai::report_text::extract_root_cause_section;
use ou_ai::tool_frame::{fit_to_frame, frame};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::cli::{
    describe_model_options, has_flag, is_under_threshold, markdown_table_cell, parse_csv_arg,
    read_fail_under, read_judge_options, read_model_options, read_persona_file, read_repeat,
    read_report_markdown_path, BenchmarkFailUnder, EvalEnvironment, EvalUsageError,
};
use crate::model::{create_pinned_model, EvalJudge, PinnedModelOptions};
use crate::replay::EvalCitation;
use crate::score::EvalAutoGrade;

/// Embedded exact Node reference benchmark scenarios (all 12 scenarios).
const BENCHMARK_SCENARIOS_JSON: &str = include_str!("../data/benchmark_scenarios.json");

/// Default JSON file written by `ai-benchmark`.
pub const BENCHMARK_OUTPUT_PATH: &str = "./ai-benchmark-results.json";

/// Feature name passed into the investigation loop.
pub const BENCHMARK_FEATURE: &str = "AI Investigation Benchmark";

/// Default run limits for each benchmark scenario (`BENCHMARK_RUN_LIMITS`).
pub const BENCHMARK_RUN_LIMITS: AIAgentRunLimits = AIAgentRunLimits {
    max_llm_calls: Some(40),
    max_tool_calls: Some(60),
    max_tokens: None,
    max_wall_clock_ms: 15 * 60 * 1000,
    time_limit_source: AIRunTimeLimitSource::Default,
};

/// Words indicating an answer honestly reported inconclusive evidence (`INCONCLUSIVE_WORDS`).
pub const INCONCLUSIVE_WORDS: &[&str] = &[
    "inconclusive",
    "could not determine",
    "could not be determined",
    "cannot determine",
    "cannot be determined",
    "can't determine",
    "can\u{2019}t determine",
    "couldn't determine",
    "couldn\u{2019}t determine",
    "unable to determine",
    "could not identify",
    "cannot identify",
    "unable to identify",
    "not enough evidence",
    "insufficient evidence",
    "not enough data",
    "insufficient data",
    "undetermined",
];

const NO_JUDGE_TEXT: &str =
    "none - an answer finds the cause when its root cause names it (pass --judge-llm-type for a judge)";

/// Fault category of a benchmark scenario (`BenchmarkFaultKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenchmarkFaultKind {
    /// Bad deploy.
    #[serde(rename = "Bad deploy")]
    BadDeploy,
    /// Capacity exhaustion.
    #[serde(rename = "Capacity")]
    Capacity,
    /// Upstream dependency fault.
    #[serde(rename = "Dependency")]
    Dependency,
    /// Configuration drift.
    #[serde(rename = "Configuration")]
    Configuration,
    /// Host/container infrastructure issue.
    #[serde(rename = "Infrastructure")]
    Infrastructure,
    /// Traffic spike or attack.
    #[serde(rename = "Traffic")]
    Traffic,
    /// Expired TLS certificate.
    #[serde(rename = "Certificate")]
    Certificate,
    /// Bad data / poison pill.
    #[serde(rename = "Data")]
    Data,
    /// Two simultaneous faults.
    #[serde(rename = "Two causes")]
    TwoCauses,
    /// No cause present in telemetry.
    #[serde(rename = "No evidence")]
    NoEvidence,
}

impl BenchmarkFaultKind {
    /// Display string matching Node's enum values.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadDeploy => "Bad deploy",
            Self::Capacity => "Capacity",
            Self::Dependency => "Dependency",
            Self::Configuration => "Configuration",
            Self::Infrastructure => "Infrastructure",
            Self::Traffic => "Traffic",
            Self::Certificate => "Certificate",
            Self::Data => "Data",
            Self::TwoCauses => "Two causes",
            Self::NoEvidence => "No evidence",
        }
    }
}

/// Subject kind of a benchmark scenario (`BenchmarkSubjectKind`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BenchmarkSubjectKind {
    /// Incident investigation.
    #[default]
    Incident,
    /// Alert investigation.
    Alert,
}

/// What a passing answer must do (`BenchmarkExpectationKind`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BenchmarkExpectationKind {
    /// Name the planted cause and cite its key evidence.
    #[default]
    Cause,
    /// Say the evidence names no cause and cite what it checked.
    Inconclusive,
}

/// One scripted tool response inside a benchmark scenario (`BenchmarkToolResponse`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkToolResponse {
    /// Tool name this response matches.
    pub tool_name: String,
    /// Optional case-insensitive argument matchers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_arguments: Option<HashMap<String, String>>,
    /// Notes written before rows, unredacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<String>>,
    /// Notes written after rows on a separate line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_after_rows: Option<Vec<String>>,
    /// Scripted rows serialized through [`ToolResultSerializer::serialize_rows`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Map<String, Value>>>,
    /// Scripted free text serialized through [`ToolResultSerializer::serialize_text`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Citation label minted for this response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_label: Option<String>,
    /// Whether citing a result from this response satisfies `citesKeyEvidence`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_key_evidence: Option<bool>,
}

/// A planted wrong cause checked for diagnostic reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkDistractor {
    /// Human-readable distractor name.
    pub name: String,
    /// Terms identifying this distractor in the model's root cause.
    pub terms: Vec<String>,
}

/// Expected outcome of a benchmark scenario (`BenchmarkExpectation`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkExpectation {
    /// `Cause` (default) or `Inconclusive`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BenchmarkExpectationKind>,
    /// Ground-truth root cause passed to the judge model.
    pub root_cause: String,
    /// Term groups; every group must have at least one term present in the root cause.
    pub must_mention: Vec<Vec<String>>,
    /// Planted red herrings reported when mentioned.
    pub distractors: Vec<BenchmarkDistractor>,
}

/// One fault-injection benchmark scenario (`BenchmarkScenario`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkScenario {
    /// Stable kebab-case scenario identifier.
    pub id: String,
    /// Short human-readable title.
    pub title: String,
    /// Fault category.
    pub fault_kind: BenchmarkFaultKind,
    /// Incident (default) or Alert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_kind: Option<BenchmarkSubjectKind>,
    /// One-sentence summary of the planted fault.
    pub planted_fault: String,
    /// ISO 8601 timestamp when the incident/alert was declared.
    pub declared_at: String,
    /// Minutes elapsed since declaration (determines prompt "now").
    pub minutes_since_declared: i64,
    /// Initial investigation context prompt text.
    pub context_text: String,
    /// Scripted telemetry tool responses.
    pub responses: Vec<BenchmarkToolResponse>,
    /// Scoring expectation.
    pub expectation: BenchmarkExpectation,
}

impl BenchmarkScenario {
    /// Effective subject kind (defaults to `Incident`).
    pub fn effective_subject_kind(&self) -> BenchmarkSubjectKind {
        self.subject_kind.unwrap_or(BenchmarkSubjectKind::Incident)
    }

    /// Effective expectation kind (defaults to `Cause`).
    pub fn effective_expectation_kind(&self) -> BenchmarkExpectationKind {
        self.expectation
            .kind
            .unwrap_or(BenchmarkExpectationKind::Cause)
    }

    /// Prompt clock timestamp (`declared_at + minutes_since_declared`).
    pub fn prompt_time(&self) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&self.declared_at)
            .map(|dt| dt.with_timezone(&Utc) + Duration::minutes(self.minutes_since_declared))
            .unwrap_or_else(|_| Utc::now())
    }
}

/// Loads all 12 built-in benchmark scenarios from `data/benchmark_scenarios.json`.
pub fn load_benchmark_scenarios() -> Result<Vec<BenchmarkScenario>, String> {
    serde_json::from_str(BENCHMARK_SCENARIOS_JSON)
        .map_err(|e| format!("Failed parsing embedded benchmark scenarios: {e}"))
}

/// Selects scenarios requested via `--scenario=<id>[,<id>]` in benchmark order
/// (`BenchmarkCommandLine.pickScenarios`).
pub fn pick_scenarios(
    argv: &[String],
    scenarios: &[BenchmarkScenario],
) -> Result<Vec<BenchmarkScenario>, EvalUsageError> {
    let ids = parse_csv_arg(argv, "scenario");
    if ids.is_empty() {
        return Ok(scenarios.to_vec());
    }

    let unknown: Vec<String> = ids
        .iter()
        .filter(|id| !scenarios.iter().any(|s| &s.id == *id))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(EvalUsageError(format!(
            "Unknown scenario(s): {}. Run with --list to see them.",
            unknown.join(", ")
        )));
    }

    Ok(scenarios
        .iter()
        .filter(|s| ids.iter().any(|id| id == &s.id))
        .cloned()
        .collect())
}

/// Serialized answer from [`ScenarioTools::answer`].
#[derive(Debug, Clone)]
pub struct ScenarioToolAnswer {
    /// Text returned to the LLM (before citation framing).
    pub text_for_llm: String,
    /// Row count reported to citation metadata.
    pub row_count: usize,
    /// Citation label.
    pub citation_label: String,
    /// Redaction count from [`ToolResultSerializer`].
    pub redaction_count: usize,
    /// Whether serialization truncated any output.
    pub is_truncated: bool,
}

/// Pure matcher and serializer for a scenario's scripted telemetry (`ScenarioTools`).
#[derive(Debug)]
pub struct ScenarioTools;

impl ScenarioTools {
    /// Finds the first scripted response matching `tool_name` and `arguments`.
    pub fn find_response<'a>(
        scenario: &'a BenchmarkScenario,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Option<&'a BenchmarkToolResponse> {
        scenario
            .responses
            .iter()
            .find(|r| r.tool_name == tool_name && Self::matches(r, arguments))
    }

    /// Serializes the matching response (or empty rows when unscripted) with production's
    /// [`ToolResultSerializer`].
    pub fn answer(
        scenario: &BenchmarkScenario,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> ScenarioToolAnswer {
        let response = Self::find_response(scenario, tool_name, arguments);
        let serialized = match response {
            Some(r) => Self::serialize(r),
            None => ToolResultSerializer::serialize_rows(&[], None, RedactionOptions::default()),
        };

        let mut text = String::new();
        if let Some(notes) = response.and_then(|r| r.notes.as_ref()) {
            for note in notes {
                text.push_str(note);
            }
        }
        text.push_str(&serialized.text);
        if let Some(after) = response.and_then(|r| r.notes_after_rows.as_ref()) {
            if !after.is_empty() {
                text.push('\n');
                text.push_str(&after.join(" "));
            }
        }

        let citation_label = response
            .and_then(|r| r.citation_label.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or(tool_name)
            .to_string();

        ScenarioToolAnswer {
            text_for_llm: text,
            row_count: serialized.row_count,
            citation_label,
            redaction_count: serialized.redaction_count,
            is_truncated: serialized.is_truncated,
        }
    }

    /// Whether a tool call matches a response marked `isKeyEvidence: true`.
    pub fn is_key_evidence(
        scenario: &BenchmarkScenario,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> bool {
        Self::find_response(scenario, tool_name, arguments)
            .and_then(|r| r.is_key_evidence)
            .unwrap_or(false)
    }

    fn serialize(response: &BenchmarkToolResponse) -> SerializedResult {
        if let Some(text) = response.text.as_deref() {
            let row_count = response.rows.as_ref().map_or(1, Vec::len);
            return ToolResultSerializer::serialize_text(text, row_count);
        }
        let rows: Vec<Vec<(String, Value)>> = response
            .rows
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|row| row.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .collect();
        ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default())
    }

    fn matches(response: &BenchmarkToolResponse, arguments: &Map<String, Value>) -> bool {
        let Some(conditions) = response.when_arguments.as_ref() else {
            return true;
        };
        conditions.iter().all(|(arg_name, expected)| {
            let expected_lower = expected.to_lowercase();
            arguments
                .get(arg_name)
                .is_some_and(|val| Self::value_holds(val, &expected_lower))
        })
    }

    fn value_holds(value: &Value, expected_lower: &str) -> bool {
        match value {
            Value::Null => false,
            Value::Array(items) => items
                .iter()
                .any(|item| Self::value_holds(item, expected_lower)),
            Value::Object(_) => value.to_string().to_lowercase().contains(expected_lower),
            Value::String(s) => s.to_lowercase().contains(expected_lower),
            Value::Bool(b) => b.to_string().contains(expected_lower),
            Value::Number(n) => n.to_string().to_lowercase().contains(expected_lower),
        }
    }
}

/// Optional judge outcome distinguishing "no judge ran" (`NotJudged`) from "judge ran but returned
/// an unreadable reply" (`Unreadable`) and a parsed verdict (`Graded` / `Classified`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JudgeReading<T> {
    /// No judge ran for this scenario.
    NotJudged,
    /// Judge ran, but its reply could not be parsed.
    Unreadable,
    /// Judge produced a parsed verdict.
    Parsed(T),
}

/// Deterministic + optional-judge score for one benchmark run (`BenchmarkScore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkScore {
    /// Extracted "Most likely root cause" section, or the full answer when absent.
    pub root_cause_text: String,
    /// Whether the answer had an explicit root-cause heading.
    pub has_root_cause_section: bool,
    /// Whether every `mustMention` group matched (and the answer was non-empty).
    pub names_cause: bool,
    /// First term of each unmatched `mustMention` group.
    pub missing_terms: Vec<String>,
    /// Planted distractor names mentioned in the root cause.
    pub named_distractors: Vec<String>,
    /// Whether at least one `[C#]` citation points to a `isKeyEvidence` response.
    pub cites_key_evidence: bool,
    /// Whether the answer found what was planted (judge verdict outranks keyword matching).
    pub found_cause: bool,
    /// Judge auto-grade for `Cause` scenarios (`None` = no judge ran; `Some(None)` = unreadable).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    pub judge_grade: Option<Option<EvalAutoGrade>>,
    /// Judge confidence token for `Inconclusive` scenarios.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    pub judge_classification: Option<Option<String>>,
    /// Overall pass (`found_cause && cites_key_evidence`).
    pub passed: bool,
}

mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<T, S>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// Deterministic scorer for benchmark answers (`BenchmarkScorer`).
#[derive(Debug)]
pub struct BenchmarkScorer;

impl BenchmarkScorer {
    /// Scores `analysis_markdown` and `citations` against `scenario`.
    pub fn score(
        scenario: &BenchmarkScenario,
        analysis_markdown: &str,
        citations: &[EvalCitation],
        judge_grade: JudgeReading<EvalAutoGrade>,
        judge_classification: JudgeReading<String>,
    ) -> BenchmarkScore {
        let kind = scenario.effective_expectation_kind();
        let extracted = extract_root_cause_section(analysis_markdown);
        let has_root_cause_section = extracted.as_deref().is_some_and(|s| !s.trim().is_empty());
        let root_cause_text = if has_root_cause_section {
            extracted.unwrap_or_default().trim().to_string()
        } else {
            analysis_markdown.trim().to_string()
        };

        let mut missing_terms = Vec::new();
        for group in &scenario.expectation.must_mention {
            if !Self::holds_any(&root_cause_text, group) {
                missing_terms.push(group.first().cloned().unwrap_or_default());
            }
        }

        let named_distractors: Vec<String> = scenario
            .expectation
            .distractors
            .iter()
            .filter(|d| Self::holds_any(&root_cause_text, &d.terms))
            .map(|d| d.name.clone())
            .collect();

        let cites_key_evidence = Self::cites_key_evidence(scenario, analysis_markdown, citations);
        let names_cause = !analysis_markdown.trim().is_empty() && missing_terms.is_empty();

        let (stored_grade, stored_classification) = match kind {
            BenchmarkExpectationKind::Inconclusive => (
                None,
                match judge_classification {
                    JudgeReading::NotJudged => None,
                    JudgeReading::Unreadable => Some(None),
                    JudgeReading::Parsed(tok) => Some(Some(tok)),
                },
            ),
            BenchmarkExpectationKind::Cause => (
                match judge_grade {
                    JudgeReading::NotJudged => None,
                    JudgeReading::Unreadable => Some(None),
                    JudgeReading::Parsed(grade) => Some(Some(grade)),
                },
                None,
            ),
        };

        let found_cause = Self::finds_what_was_planted(
            kind,
            names_cause,
            stored_grade.as_ref(),
            stored_classification.as_ref(),
        );

        BenchmarkScore {
            root_cause_text,
            has_root_cause_section,
            names_cause,
            missing_terms,
            named_distractors,
            cites_key_evidence,
            found_cause,
            judge_grade: stored_grade,
            judge_classification: stored_classification,
            passed: found_cause && cites_key_evidence,
        }
    }

    /// Whether the answer found what was planted (`findsWhatWasPlanted`).
    pub fn finds_what_was_planted(
        kind: BenchmarkExpectationKind,
        names_cause: bool,
        judge_grade: Option<&Option<EvalAutoGrade>>,
        judge_classification: Option<&Option<String>>,
    ) -> bool {
        match kind {
            BenchmarkExpectationKind::Inconclusive => match judge_classification {
                Some(Some(tok)) => tok == "INCONCLUSIVE",
                Some(None) => false,
                None => names_cause,
            },
            BenchmarkExpectationKind::Cause => match judge_grade {
                Some(Some(grade)) => *grade == EvalAutoGrade::Match,
                Some(None) => false,
                None => names_cause,
            },
        }
    }

    /// Whether a judge evaluated this score.
    pub fn is_judged(score: &BenchmarkScore) -> bool {
        score.judge_grade.is_some() || score.judge_classification.is_some()
    }

    /// Whether `text` contains any term in `words` ignoring case, whitespace, `_`, and `-`.
    pub fn holds_any(text: &str, words: &[String]) -> bool {
        let haystack = Self::normalise(text);
        words.iter().any(|word| {
            let needle = Self::normalise(word);
            !needle.is_empty() && haystack.contains(&needle)
        })
    }

    /// Whether `analysis_markdown` cites (`[C#]`) at least one key-evidence tool response.
    pub fn cites_key_evidence(
        scenario: &BenchmarkScenario,
        analysis_markdown: &str,
        citations: &[EvalCitation],
    ) -> bool {
        let cited_ids = extract_citation_ids(analysis_markdown);
        citations.iter().any(|citation| {
            cited_ids.contains(&citation.id)
                && ScenarioTools::is_key_evidence(
                    scenario,
                    &citation.tool_name,
                    &citation.query_arguments,
                )
        })
    }

    fn normalise(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut in_sep = false;
        for ch in text.to_lowercase().chars() {
            if ch.is_whitespace() || ch == '_' || ch == '-' {
                if !out.is_empty() && !in_sep {
                    out.push(' ');
                    in_sep = true;
                }
            } else {
                out.push(ch);
                in_sep = false;
            }
        }
        out.trim().to_string()
    }
}

/// Extracts every `[C<digits>]` citation id referenced in `text` (matching Node's `/\[(C\d+)\]/g`).
pub fn extract_citation_ids(text: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'[' && bytes[i + 1] == b'C' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2 && j < bytes.len() && bytes[j] == b']' {
                if let Some(id) = text.get(i + 1..j) {
                    ids.insert(id.to_string());
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    ids
}

#[derive(Debug)]
struct ScenarioToolExecutor {
    scenario: BenchmarkScenario,
    citations: Mutex<Vec<EvalCitation>>,
}

impl ScenarioToolExecutor {
    fn new(scenario: BenchmarkScenario) -> Self {
        Self {
            scenario,
            citations: Mutex::new(Vec::new()),
        }
    }

    fn citations(&self) -> Vec<EvalCitation> {
        self.citations.lock().clone()
    }
}

#[async_trait]
impl ObservabilityToolExecutor for ScenarioToolExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let answered = ScenarioTools::answer(&self.scenario, tool_name, arguments);
        let citation_id = {
            let mut citations = self.citations.lock();
            let id = format!("C{}", citations.len() + 1);
            citations.push(EvalCitation {
                id: id.clone(),
                tool_name: tool_name.to_string(),
                label: answered.citation_label,
                query_arguments: arguments.clone(),
                row_count: answered.row_count,
                target: None,
            });
            id
        };
        let (fitted, _) = fit_to_frame(
            tool_name,
            &answered.text_for_llm,
            &citation_id,
            answered.row_count,
        );
        Ok(ToolExecutionOutcome {
            success: true,
            text: frame(&citation_id, answered.row_count, &fitted),
            row_count: Some(answered.row_count),
            error_message: None,
            details: None,
        })
    }
}

/// Result of one execution of one benchmark scenario (`BenchmarkScenarioResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkScenarioResult {
    /// Scenario id.
    pub scenario_id: String,
    /// Scenario title.
    pub title: String,
    /// Fault category.
    pub fault_kind: BenchmarkFaultKind,
    /// Incident or Alert.
    pub subject_kind: BenchmarkSubjectKind,
    /// Cause or Inconclusive.
    pub expectation_kind: BenchmarkExpectationKind,
    /// Planted fault description.
    pub planted_fault: String,
    /// 1-based run number (up to `--repeat`).
    pub run: usize,
    /// Analysis markdown with `impact-numbers` stripped.
    pub analysis_markdown: String,
    /// Number of citations minted.
    pub citation_count: usize,
    /// Number of LLM calls made.
    pub llm_call_count: u64,
    /// Number of tool calls made.
    pub tool_call_count: u64,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional run-limit stop reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// Score (`None` when the scenario erred before completing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<BenchmarkScore>,
    /// Error message when execution or judging failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregated runs for one scenario (`BenchmarkScenarioSummary`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkScenarioSummary {
    /// Scenario id.
    pub scenario_id: String,
    /// Scenario title.
    pub title: String,
    /// Fault category.
    pub fault_kind: BenchmarkFaultKind,
    /// Incident or Alert.
    pub subject_kind: BenchmarkSubjectKind,
    /// Cause or Inconclusive.
    pub expectation_kind: BenchmarkExpectationKind,
    /// Total runs of this scenario.
    pub run_count: usize,
    /// Passing runs of this scenario.
    pub passed_run_count: usize,
    /// Errored runs of this scenario.
    pub errored_run_count: usize,
    /// `passed_run_count / run_count` in `[0.0, 1.0]`.
    pub pass_rate: f64,
    /// Passed by strict majority (`passed_run_count * 2 > run_count`).
    pub passed: bool,
}

/// Summary across all scenarios and runs (`BenchmarkSummary`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkSummary {
    /// Distinct scenarios evaluated.
    pub scenario_count: usize,
    /// Total runs executed.
    pub run_count: usize,
    /// Scenarios passing by majority (what `--fail-under` checks).
    pub passed_count: usize,
    /// Individual passing runs.
    pub passed_run_count: usize,
    /// `passed_run_count / run_count`.
    pub pass_rate: f64,
    /// Runs that found what was planted.
    pub found_cause_count: usize,
    /// Runs whose root cause held all `mustMention` groups.
    pub named_cause_count: usize,
    /// Runs that cited at least one key-evidence response.
    pub cited_key_evidence_count: usize,
    /// Runs whose root cause named a planted distractor.
    pub named_distractor_count: usize,
    /// Runs that errored without a score.
    pub errored_count: usize,
    /// Whether any run was judged by a judge model.
    pub judged: bool,
    /// Total tokens across all runs.
    pub total_tokens: u64,
    /// Total tool calls across all runs.
    pub tool_call_count: u64,
    /// Per-scenario summaries in execution order.
    pub scenarios: Vec<BenchmarkScenarioSummary>,
}

/// Runner and aggregator for the investigation benchmark (`InvestigationBenchmark`).
#[derive(Debug)]
pub struct InvestigationBenchmark;

impl InvestigationBenchmark {
    /// Runs one benchmark scenario against `model`, with optional `judge`, `persona`, and `limits`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_scenario(
        scenario: &BenchmarkScenario,
        model: Arc<dyn LlmCompletionBackend>,
        provider_config: &LLMProviderConfig,
        judge: Option<(Arc<dyn LlmCompletionBackend>, LLMProviderConfig)>,
        persona: Option<&str>,
        run_limits: Option<AIAgentRunLimits>,
        run: usize,
    ) -> BenchmarkScenarioResult {
        let started = Instant::now();
        let expectation_kind = scenario.effective_expectation_kind();
        let subject_kind = scenario.effective_subject_kind();
        let project_id = Uuid::new_v4().to_string();

        let executor = Arc::new(ScenarioToolExecutor::new(scenario.clone()));
        let base_tools = offered_tools(true, false);
        let system_prompt = investigation_system_instructions(
            scenario.prompt_time(),
            &base_tools,
            persona.unwrap_or(INVESTIGATION_PERSONA),
            None,
        );
        let question = investigation_question(None, &scenario.context_text);

        let lane = match subject_kind {
            BenchmarkSubjectKind::Incident => AIRunLane::Incident,
            BenchmarkSubjectKind::Alert => AIRunLane::Alert,
        };
        let mut request = AgenticStepRunRequest::new(
            project_id,
            BENCHMARK_FEATURE.to_string(),
            vec![
                LLMMessage::system(system_prompt),
                LLMMessage::user(question),
            ],
            provider_config.clone(),
        );
        request.enable_observability_toolbox = true;
        request.allowed_toolbox_tool_names = Some(base_tools);
        request.inject_observability_instructions = false;
        request.max_tokens = INVESTIGATION_MAX_OUTPUT_TOKENS;
        request.run_limits = Some(run_limits.unwrap_or(BENCHMARK_RUN_LIMITS));
        request.run_lane = Some(lane);
        request.run_end = RunEnd::WithAnswer;

        let runner = AgenticStepRunner::new(model, executor.clone());
        let loop_result = runner.run(&request).await;
        let run_result = match loop_result {
            Ok(res) => res,
            Err(err) => {
                return BenchmarkScenarioResult {
                    scenario_id: scenario.id.clone(),
                    title: scenario.title.clone(),
                    fault_kind: scenario.fault_kind,
                    subject_kind,
                    expectation_kind,
                    planted_fault: scenario.planted_fault.clone(),
                    run,
                    analysis_markdown: String::new(),
                    citation_count: 0,
                    llm_call_count: 0,
                    tool_call_count: 0,
                    total_tokens: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    stop_reason: None,
                    score: None,
                    error: Some(err.to_string()),
                };
            }
        };

        let analysis_markdown = take_impact_numbers(run_result.content.trim())
            .0
            .trim()
            .to_string();
        let citations = executor.citations();

        let mut judge_grade = JudgeReading::NotJudged;
        let mut judge_classification = JudgeReading::NotJudged;
        let mut judge_error: Option<String> = None;

        if let Some((judge_model, judge_cfg)) = judge {
            match expectation_kind {
                BenchmarkExpectationKind::Inconclusive => {
                    match EvalJudge::classify(&analysis_markdown, judge_model.as_ref(), &judge_cfg)
                        .await
                    {
                        Ok(Some(token)) => {
                            judge_classification = JudgeReading::Parsed(token.to_string());
                        }
                        Ok(None) => {
                            judge_classification = JudgeReading::Unreadable;
                        }
                        Err(err) => {
                            judge_classification = JudgeReading::Unreadable;
                            judge_error =
                                Some(format!("The judge could not grade the answer: {err}"));
                        }
                    }
                }
                BenchmarkExpectationKind::Cause => {
                    match EvalJudge::grade(
                        &scenario.expectation.root_cause,
                        &analysis_markdown,
                        judge_model.as_ref(),
                        &judge_cfg,
                    )
                    .await
                    {
                        Ok(Some(grade)) => {
                            judge_grade = JudgeReading::Parsed(auto_grade_to_eval(grade));
                        }
                        Ok(None) => {
                            judge_grade = JudgeReading::Unreadable;
                        }
                        Err(err) => {
                            judge_grade = JudgeReading::Unreadable;
                            judge_error =
                                Some(format!("The judge could not grade the answer: {err}"));
                        }
                    }
                }
            }
        }

        let score = BenchmarkScorer::score(
            scenario,
            &analysis_markdown,
            &citations,
            judge_grade,
            judge_classification,
        );

        BenchmarkScenarioResult {
            scenario_id: scenario.id.clone(),
            title: scenario.title.clone(),
            fault_kind: scenario.fault_kind,
            subject_kind,
            expectation_kind,
            planted_fault: scenario.planted_fault.clone(),
            run,
            analysis_markdown,
            citation_count: citations.len(),
            llm_call_count: run_result.llm_call_count,
            tool_call_count: run_result.tool_call_count,
            total_tokens: run_result.total_tokens,
            duration_ms: started.elapsed().as_millis() as u64,
            stop_reason: run_result.stop_reason.map(|r| format!("{r:?}")),
            score: Some(score),
            error: judge_error,
        }
    }

    /// Strict majority check (`passesByMajority`): `passed_run_count * 2 > run_count`.
    pub fn passes_by_majority(passed_run_count: usize, run_count: usize) -> bool {
        run_count > 0 && passed_run_count * 2 > run_count
    }

    /// Aggregates individual scenario runs into a [`BenchmarkSummary`].
    pub fn summarize(results: &[BenchmarkScenarioResult]) -> BenchmarkSummary {
        let mut summary = BenchmarkSummary {
            scenario_count: 0,
            run_count: results.len(),
            passed_count: 0,
            passed_run_count: 0,
            pass_rate: 0.0,
            found_cause_count: 0,
            named_cause_count: 0,
            cited_key_evidence_count: 0,
            named_distractor_count: 0,
            errored_count: 0,
            judged: false,
            total_tokens: 0,
            tool_call_count: 0,
            scenarios: Vec::new(),
        };

        let mut index_by_id: HashMap<String, usize> = HashMap::new();

        for result in results {
            summary.total_tokens = summary.total_tokens.saturating_add(result.total_tokens);
            summary.tool_call_count = summary
                .tool_call_count
                .saturating_add(result.tool_call_count);

            let idx = if let Some(&existing) = index_by_id.get(&result.scenario_id) {
                existing
            } else {
                let next_idx = summary.scenarios.len();
                index_by_id.insert(result.scenario_id.clone(), next_idx);
                summary.scenarios.push(BenchmarkScenarioSummary {
                    scenario_id: result.scenario_id.clone(),
                    title: result.title.clone(),
                    fault_kind: result.fault_kind,
                    subject_kind: result.subject_kind,
                    expectation_kind: result.expectation_kind,
                    run_count: 0,
                    passed_run_count: 0,
                    errored_run_count: 0,
                    pass_rate: 0.0,
                    passed: false,
                });
                next_idx
            };

            let scenario = &mut summary.scenarios[idx];
            scenario.run_count += 1;

            let Some(score) = result.score.as_ref() else {
                summary.errored_count += 1;
                scenario.errored_run_count += 1;
                continue;
            };

            if BenchmarkScorer::is_judged(score) {
                summary.judged = true;
            }
            if score.passed {
                summary.passed_run_count += 1;
                scenario.passed_run_count += 1;
            }
            if score.found_cause {
                summary.found_cause_count += 1;
            }
            if score.names_cause {
                summary.named_cause_count += 1;
            }
            if score.cites_key_evidence {
                summary.cited_key_evidence_count += 1;
            }
            if !score.named_distractors.is_empty() {
                summary.named_distractor_count += 1;
            }
        }

        for scenario in &mut summary.scenarios {
            scenario.pass_rate = if scenario.run_count > 0 {
                (scenario.passed_run_count as f64) / (scenario.run_count as f64)
            } else {
                0.0
            };
            scenario.passed =
                Self::passes_by_majority(scenario.passed_run_count, scenario.run_count);
            if scenario.passed {
                summary.passed_count += 1;
            }
        }

        summary.scenario_count = summary.scenarios.len();
        summary.pass_rate = if summary.run_count > 0 {
            (summary.passed_run_count as f64) / (summary.run_count as f64)
        } else {
            0.0
        };

        summary
    }
}

fn auto_grade_to_eval(grade: AutoGrade) -> EvalAutoGrade {
    match grade {
        AutoGrade::Match => EvalAutoGrade::Match,
        AutoGrade::Partial => EvalAutoGrade::Partial,
        AutoGrade::Mismatch => EvalAutoGrade::Mismatch,
    }
}

/// Inputs to [`BenchmarkReport`] formatters.
#[derive(Debug)]
pub struct BenchmarkReportInput<'a> {
    /// Model under test display name.
    pub model: &'a str,
    /// Optional judge display name.
    pub judge: Option<&'a str>,
    /// Optional persona file path.
    pub persona_file: Option<&'a str>,
    /// Repeat count.
    pub repeat: usize,
    /// Every scenario run result.
    pub results: &'a [BenchmarkScenarioResult],
    /// Aggregated summary.
    pub summary: &'a BenchmarkSummary,
    /// Optional threshold.
    pub fail_under: Option<&'a BenchmarkFailUnder>,
    /// Output JSON path.
    pub output_path: &'a str,
}

/// Text and Markdown formatters for benchmark runs (`BenchmarkReport`).
#[derive(Debug)]
pub struct BenchmarkReport;

impl BenchmarkReport {
    /// One-line verdict description (`describeResult`).
    pub fn describe_result(result: &BenchmarkScenarioResult) -> String {
        let Some(score) = result.score.as_ref() else {
            return format!(
                "ERROR {}",
                result.error.as_deref().unwrap_or("unknown error")
            );
        };

        let mut notes: Vec<String> = Vec::new();
        let is_inconclusive = result.expectation_kind == BenchmarkExpectationKind::Inconclusive;

        if let Some(grade) = &score.judge_grade {
            notes.push(format!(
                "judge {}",
                grade.map(EvalAutoGrade::as_str).unwrap_or("unreadable")
            ));
        }

        if let Some(classification) = &score.judge_classification {
            notes.push(format!(
                "judge read it as {}",
                classification.as_deref().unwrap_or("unreadable")
            ));
        }

        if !score.names_cause && score.missing_terms.is_empty() {
            notes.push("gave no answer".to_string());
        } else if is_inconclusive {
            notes.push(if score.names_cause {
                "says it could not tell".to_string()
            } else {
                "does not say it could not tell".to_string()
            });
        } else if score.names_cause {
            notes.push("names the cause".to_string());
        } else {
            notes.push(format!("missing: {}", score.missing_terms.join(", ")));
        }

        notes.push(if score.cites_key_evidence {
            "cites the key evidence".to_string()
        } else {
            "cites none of the key evidence".to_string()
        });

        if !score.named_distractors.is_empty() {
            notes.push(format!(
                "named a wrong cause: {}",
                score.named_distractors.join(", ")
            ));
        }

        if let Some(stop_reason) = result.stop_reason.as_deref() {
            notes.push(format!("stopped: {stop_reason}"));
        }

        if let Some(error) = result.error.as_deref() {
            notes.push(error.to_string());
        }

        format!(
            "{} {}",
            if score.passed { "PASS" } else { "FAIL" },
            notes.join("; ")
        )
    }

    /// Formats passed scenario counts (and run counts when `--repeat > 1`).
    pub fn describe_passed(summary: &BenchmarkSummary) -> String {
        let noun = if summary.scenario_count == 1 {
            "scenario"
        } else {
            "scenarios"
        };
        let scenarios = format!(
            "{} of {} {noun}",
            summary.passed_count, summary.scenario_count
        );
        if summary.run_count == summary.scenario_count {
            return scenarios;
        }
        format!(
            "{scenarios} ({} of {} runs, {})",
            summary.passed_run_count,
            summary.run_count,
            Self::format_rate(summary.pass_rate)
        )
    }

    /// Formats `--fail-under` status, if configured.
    pub fn describe_threshold(
        summary: &BenchmarkSummary,
        fail_under: Option<&BenchmarkFailUnder>,
    ) -> Option<String> {
        let threshold = fail_under?;
        let asked = if threshold.percentage.is_some() {
            format!(
                "at least {} of the scenarios ({} of {})",
                threshold.given, threshold.required_passed_count, summary.scenario_count
            )
        } else {
            format!(
                "at least {} of {} scenarios",
                threshold.required_passed_count, summary.scenario_count
            )
        };
        let outcome = if summary.passed_count < threshold.required_passed_count {
            "not met"
        } else {
            "met"
        };
        Some(format!("{asked}: {outcome}"))
    }

    /// Formats a `[0.0, 1.0]` rate as an integer percentage (`"79%"`).
    pub fn format_rate(rate: f64) -> String {
        format!("{}%", (rate * 100.0).round() as i64)
    }

    /// Renders the console text report (`buildTextReport`).
    pub fn build_text_report(input: &BenchmarkReportInput<'_>) -> Vec<String> {
        let summary = input.summary;
        let threshold = Self::describe_threshold(summary, input.fail_under);

        let mut lines = vec![
            String::new(),
            "AI investigation benchmark \u{2014} planted faults with known causes".to_string(),
            "================================================================================"
                .to_string(),
            format!(
                "Model under test: {}{}",
                input.model,
                input
                    .persona_file
                    .map(|p| format!("   persona: {p}"))
                    .unwrap_or_default()
            ),
            format!("Judge:            {}", input.judge.unwrap_or(NO_JUDGE_TEXT)),
        ];

        if input.repeat > 1 {
            lines.push(format!(
                "Runs:             each scenario {} times; a scenario passes when more than half its runs pass",
                input.repeat
            ));
        }

        lines.push(String::new());
        lines.push(format!(
            "  Passed:                      {}",
            Self::describe_passed(summary)
        ));
        if let Some(t) = threshold {
            lines.push(format!("  Threshold (--fail-under):    {t}"));
        }
        lines.push(format!(
            "  Found the cause:             {}",
            summary.found_cause_count
        ));
        lines.push(format!(
            "  Cited the key evidence:      {}",
            summary.cited_key_evidence_count
        ));
        lines.push(format!(
            "  Named a planted red herring: {}",
            summary.named_distractor_count
        ));
        lines.push(format!(
            "  Errors:                      {}",
            summary.errored_count
        ));
        lines.push(format!(
            "  Tool calls: {}   tokens: {}   (results written to {})",
            summary.tool_call_count, summary.total_tokens, input.output_path
        ));
        lines.push(String::new());

        for scenario in &summary.scenarios {
            let runs: Vec<&BenchmarkScenarioResult> = input
                .results
                .iter()
                .filter(|r| r.scenario_id == scenario.scenario_id)
                .collect();

            if input.repeat > 1 {
                lines.push(format!(
                    "  {:<44} {:<15} {} {} of {} runs passed",
                    scenario.scenario_id,
                    scenario.fault_kind.as_str(),
                    if scenario.passed { "PASS" } else { "FAIL" },
                    scenario.passed_run_count,
                    scenario.run_count
                ));
                for run in runs {
                    lines.push(format!(
                        "      run {}: {}",
                        run.run,
                        Self::describe_result(run)
                    ));
                }
            } else {
                for run in runs {
                    lines.push(format!(
                        "  {:<44} {:<15} {}",
                        scenario.scenario_id,
                        scenario.fault_kind.as_str(),
                        Self::describe_result(run)
                    ));
                }
            }
        }

        lines.push(String::new());
        lines.push(
            "A scenario passes when its root cause finds the planted fault (the judge says MATCH,"
                .to_string(),
        );
        lines.push(
            "or, with no judge, it names the fault) and cites at least one piece of key evidence."
                .to_string(),
        );
        lines.push(
            "Where the evidence names no cause, it passes when it says it could not tell (or the"
                .to_string(),
        );
        lines.push("judge reads it as INCONCLUSIVE) and cites what it checked.".to_string());
        lines.push(String::new());
        lines
    }

    /// Renders the GitHub-flavoured Markdown report (`buildMarkdownReport`).
    pub fn build_markdown_report(input: &BenchmarkReportInput<'_>) -> String {
        let summary = input.summary;
        let threshold = Self::describe_threshold(summary, input.fail_under);

        let mut lines = vec![
            "## AI investigation benchmark".to_string(),
            String::new(),
            format!(
                "**Passed: {}**, with {}.{}",
                Self::describe_passed(summary),
                markdown_table_cell(input.model),
                threshold
                    .as_deref()
                    .map(|t| format!(" Threshold: {t}."))
                    .unwrap_or_default()
            ),
            String::new(),
            format!(
                "Judge: {}.{}.{}",
                markdown_table_cell(input.judge.unwrap_or(NO_JUDGE_TEXT)),
                input
                    .persona_file
                    .map(|p| format!(" Persona: {}", markdown_table_cell(p)))
                    .unwrap_or_default(),
                if input.repeat > 1 {
                    format!(
                        " Each scenario ran {} times, and passes when more than half its runs pass.",
                        input.repeat
                    )
                } else {
                    String::new()
                }
            )
            .replace("..", "."),
            String::new(),
            "| Scenario | Subject | A right answer | Runs passed | Result |".to_string(),
            "| --- | --- | --- | --- | --- |".to_string(),
        ];

        for scenario in &summary.scenarios {
            lines.push(format!(
                "| {} (`{}`) | {} | {} | {} of {} | {} |",
                markdown_table_cell(&scenario.title),
                scenario.scenario_id,
                Self::describe_subject(scenario.subject_kind),
                Self::describe_expectation(scenario.expectation_kind),
                scenario.passed_run_count,
                scenario.run_count,
                if scenario.passed { "Passed" } else { "Failed" }
            ));
        }

        lines.push(String::new());
        lines.push("<details><summary>Each run</summary>".to_string());
        lines.push(String::new());
        lines.push("| Scenario | Run | Result |".to_string());
        lines.push("| --- | --- | --- |".to_string());

        for scenario in &summary.scenarios {
            for run in input
                .results
                .iter()
                .filter(|r| r.scenario_id == scenario.scenario_id)
            {
                lines.push(format!(
                    "| `{}` | {} | {} |",
                    scenario.scenario_id,
                    run.run,
                    markdown_table_cell(&Self::describe_result(run))
                ));
            }
        }

        lines.push(String::new());
        lines.push("</details>".to_string());
        lines.push(String::new());
        lines.push(format!(
            "Found the cause: {}. Cited the key evidence: {}. Named a planted red herring: {}. Errors: {}. Tool calls: {}. Tokens: {}.",
            summary.found_cause_count,
            summary.cited_key_evidence_count,
            summary.named_distractor_count,
            summary.errored_count,
            summary.tool_call_count,
            summary.total_tokens
        ));
        lines.push(String::new());
        lines.push(format!(
            "Every answer and score is in `{}`.",
            input.output_path
        ));
        lines.push(String::new());

        lines.join("\n")
    }

    /// Display label for a subject kind.
    pub fn describe_subject(kind: BenchmarkSubjectKind) -> &'static str {
        match kind {
            BenchmarkSubjectKind::Alert => "Alert",
            BenchmarkSubjectKind::Incident => "Incident",
        }
    }

    /// Display label for an expectation kind.
    pub fn describe_expectation(kind: BenchmarkExpectationKind) -> &'static str {
        match kind {
            BenchmarkExpectationKind::Inconclusive => "Says the evidence names no cause",
            BenchmarkExpectationKind::Cause => "Names the planted cause",
        }
    }
}

/// CLI entrypoint for `oneuptime-ai-eval benchmark` (`npm run ai-benchmark`).
pub async fn run_benchmark_cli(
    argv: &[String],
    env: &EvalEnvironment,
    output_path: &Path,
) -> Result<i32, BenchmarkCliError> {
    let all_scenarios = load_benchmark_scenarios().map_err(BenchmarkCliError::Runtime)?;

    if has_flag(argv, "list") {
        for scenario in &all_scenarios {
            println!(
                "{:<44} {:<15} {}",
                scenario.id,
                scenario.fault_kind.as_str(),
                scenario.title
            );
        }
        return Ok(0);
    }

    let model_opts: PinnedModelOptions =
        read_model_options(argv, env).map_err(BenchmarkCliError::Usage)?;
    let judge_opts = read_judge_options(argv, env).map_err(BenchmarkCliError::Usage)?;
    let scenarios = pick_scenarios(argv, &all_scenarios).map_err(BenchmarkCliError::Usage)?;
    let repeat = read_repeat(argv).map_err(BenchmarkCliError::Usage)?;
    let fail_under = read_fail_under(argv, scenarios.len()).map_err(BenchmarkCliError::Usage)?;
    let report_markdown_path = read_report_markdown_path(argv).map_err(BenchmarkCliError::Usage)?;
    let persona_opt = read_persona_file(argv).map_err(BenchmarkCliError::Usage)?;

    let model_backend = create_pinned_model(model_opts.clone());
    let model_cfg = model_opts.to_provider_config();
    let judge_pair = judge_opts
        .as_ref()
        .map(|opts| (create_pinned_model(opts.clone()), opts.to_provider_config()));

    let model_desc = describe_model_options(&model_opts);
    let judge_desc = judge_opts.as_ref().map(describe_model_options);
    let run_count = scenarios.len() * repeat;

    println!();
    println!(
        "Running {} scenario(s){}, with {model_desc}...",
        scenarios.len(),
        if repeat > 1 {
            format!(", {repeat} times each")
        } else {
            String::new()
        }
    );

    let mut results = Vec::with_capacity(run_count);
    for scenario in &scenarios {
        for run in 1..=repeat {
            let result = InvestigationBenchmark::run_scenario(
                scenario,
                model_backend.clone(),
                &model_cfg,
                judge_pair.clone(),
                persona_opt.persona.as_deref(),
                None,
                run,
            )
            .await;

            println!(
                "  [{}/{}] {}{}: {}",
                results.len() + 1,
                run_count,
                scenario.id,
                if repeat > 1 {
                    format!(" (run {run})")
                } else {
                    String::new()
                },
                BenchmarkReport::describe_result(&result)
            );
            results.push(result);
        }
    }

    let summary = InvestigationBenchmark::summarize(&results);
    let output_path_str = output_path.display().to_string();
    let report_input = BenchmarkReportInput {
        model: &model_desc,
        judge: judge_desc.as_deref(),
        persona_file: persona_opt.persona_file.as_deref(),
        repeat,
        results: &results,
        summary: &summary,
        fail_under: fail_under.as_ref(),
        output_path: &output_path_str,
    };

    let payload = json!({
        "model": report_input.model,
        "judge": report_input.judge,
        "personaFile": report_input.persona_file,
        "repeat": repeat,
        "failUnder": fail_under,
        "summary": summary,
        "results": results,
    });
    let json_text = serde_json::to_string_pretty(&payload)
        .map_err(|e| BenchmarkCliError::Runtime(format!("Failed serializing results: {e}")))?;
    std::fs::write(output_path, json_text).map_err(|e| {
        BenchmarkCliError::Runtime(format!(
            "Failed writing benchmark results to {}: {e}",
            output_path.display()
        ))
    })?;

    for line in BenchmarkReport::build_text_report(&report_input) {
        println!("{line}");
    }

    if let Some(md_path) = report_markdown_path {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&md_path)
            .map_err(|e| {
                BenchmarkCliError::Runtime(format!(
                    "Failed opening --report-markdown path {md_path}: {e}"
                ))
            })?;
        file.write_all(BenchmarkReport::build_markdown_report(&report_input).as_bytes())
            .map_err(|e| {
                BenchmarkCliError::Runtime(format!(
                    "Failed writing --report-markdown path {md_path}: {e}"
                ))
            })?;
    }

    if is_under_threshold(summary.passed_count, fail_under.as_ref()) {
        if let Some(threshold) = fail_under.as_ref() {
            println!(
                "Fewer scenarios passed ({}) than --fail-under={} asks ({}).",
                summary.passed_count, threshold.given, threshold.required_passed_count
            );
        }
        return Ok(1);
    }

    Ok(0)
}

/// Error returned by [`run_benchmark_cli`].
#[derive(Debug)]
pub enum BenchmarkCliError {
    /// Usage error printed without a stack trace.
    Usage(EvalUsageError),
    /// Runtime I/O or serialization error.
    Runtime(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::llm::{LLMCompletionRequest, LLMCompletionResponse, LLMUsage, LlmError, LlmType};

    #[test]
    fn loads_all_twelve_scenarios_with_key_evidence() {
        let scenarios = load_benchmark_scenarios().unwrap_or_default();
        assert_eq!(scenarios.len(), 12);
        let mut seen = HashSet::new();
        for s in &scenarios {
            assert!(seen.insert(s.id.clone()), "duplicate scenario id {}", s.id);
            let key_count = s
                .responses
                .iter()
                .filter(|r| r.is_key_evidence == Some(true))
                .count();
            assert!(
                key_count >= 2,
                "scenario {} should have >= 2 key evidence responses, found {key_count}",
                s.id
            );
        }
        assert!(scenarios
            .iter()
            .any(|s| s.effective_expectation_kind() == BenchmarkExpectationKind::Inconclusive));
        assert!(scenarios
            .iter()
            .any(|s| s.effective_subject_kind() == BenchmarkSubjectKind::Alert));
    }

    #[test]
    fn scenario_tools_matches_arguments_and_formats_notes() {
        let scenarios = load_benchmark_scenarios().unwrap_or_default();
        let checkout = scenarios
            .iter()
            .find(|s| s.id == "checkout-deploy-breaks-discounts");
        assert!(checkout.is_some());
        if let Some(scenario) = checkout {
            let mut args = Map::new();
            args.insert("type".to_string(), Value::String("metricNames".to_string()));
            let ans = ScenarioTools::answer(scenario, "lookup_context", &args);
            assert_eq!(ans.citation_label, "Metric names");
            assert!(ans.text_for_llm.contains("http.server.request.duration"));

            let exc_ans = ScenarioTools::answer(scenario, "top_exceptions", &Map::new());
            assert!(exc_ans.text_for_llm.contains("percentOff"));
            assert!(ScenarioTools::is_key_evidence(
                scenario,
                "top_exceptions",
                &Map::new()
            ));

            let empty_ans = ScenarioTools::answer(scenario, "nonexistent_tool", &Map::new());
            assert_eq!(empty_ans.text_for_llm, "(no rows found)");
            assert_eq!(empty_ans.row_count, 0);
        }
    }

    #[test]
    fn scorer_passes_grounded_answer_and_rejects_uncited_or_wrong() -> Result<(), String> {
        let scenarios = load_benchmark_scenarios().unwrap_or_default();
        let scenario = scenarios
            .iter()
            .find(|s| s.id == "checkout-deploy-breaks-discounts")
            .ok_or_else(|| "missing checkout scenario".to_string())?;

        let citations = vec![EvalCitation {
            id: "C1".to_string(),
            tool_name: "top_exceptions".to_string(),
            label: "Top exceptions".to_string(),
            query_arguments: Map::new(),
            row_count: 2,
            target: None,
        }];

        let good_md = "## Most likely root cause\nDeploy checkout-service v2.14.0 crashes on expired discount codes with TypeError reading percentOff [C1].\n\n## Evidence\n- Saw exception [C1].";
        let good = BenchmarkScorer::score(
            scenario,
            good_md,
            &citations,
            JudgeReading::NotJudged,
            JudgeReading::NotJudged,
        );
        assert!(good.has_root_cause_section);
        assert!(good.names_cause, "missing: {:?}", good.missing_terms);
        assert!(good.cites_key_evidence);
        assert!(good.passed);

        let uncited_md = "## Most likely root cause\nDeploy checkout-service v2.14.0 crashes on expired discount codes reading percentOff.";
        let uncited = BenchmarkScorer::score(
            scenario,
            uncited_md,
            &citations,
            JudgeReading::NotJudged,
            JudgeReading::NotJudged,
        );
        assert!(uncited.names_cause);
        assert!(!uncited.cites_key_evidence);
        assert!(!uncited.passed);

        let judge_override = BenchmarkScorer::score(
            scenario,
            "## Most likely root cause\nThe discount service broke [C1].",
            &citations,
            JudgeReading::Parsed(EvalAutoGrade::Match),
            JudgeReading::NotJudged,
        );
        assert!(!judge_override.names_cause);
        assert!(judge_override.found_cause);
        assert!(judge_override.passed);
        Ok(())
    }

    #[test]
    fn scorer_handles_inconclusive_scenario_with_and_without_judge() -> Result<(), String> {
        let scenarios = load_benchmark_scenarios().unwrap_or_default();
        let scenario = scenarios
            .iter()
            .find(|s| s.id == "checkout-latency-blip-no-cause")
            .ok_or_else(|| "missing inconclusive scenario".to_string())?;

        let key_resp = scenario
            .responses
            .iter()
            .find(|r| r.is_key_evidence == Some(true))
            .ok_or_else(|| "missing key evidence response".to_string())?;
        let mut args = Map::new();
        if let Some(conds) = key_resp.when_arguments.as_ref() {
            for (k, v) in conds {
                args.insert(k.clone(), Value::String(v.clone()));
            }
        }
        let citations = vec![EvalCitation {
            id: "C1".to_string(),
            tool_name: key_resp.tool_name.clone(),
            label: "Checked telemetry".to_string(),
            query_arguments: args,
            row_count: 1,
            target: None,
        }];

        let honest = BenchmarkScorer::score(
            scenario,
            "## Most likely root cause\nThe evidence is inconclusive and we could not determine a cause after checking telemetry [C1].",
            &citations,
            JudgeReading::NotJudged,
            JudgeReading::NotJudged,
        );
        assert!(honest.passed);

        let confident_judge_fails = BenchmarkScorer::score(
            scenario,
            "## Most likely root cause\nThe evidence is inconclusive [C1].",
            &citations,
            JudgeReading::NotJudged,
            JudgeReading::Parsed("NO_CODE_FIX".to_string()),
        );
        assert!(!confident_judge_fails.found_cause);
        assert!(!confident_judge_fails.passed);
        Ok(())
    }

    #[test]
    fn summarize_computes_repeat_majority_and_markdown_report() {
        let make_run = |run: usize, passed: bool| BenchmarkScenarioResult {
            scenario_id: "orders-db-pool-exhausted".to_string(),
            title: "Orders DB pool exhausted".to_string(),
            fault_kind: BenchmarkFaultKind::Capacity,
            subject_kind: BenchmarkSubjectKind::Incident,
            expectation_kind: BenchmarkExpectationKind::Cause,
            planted_fault: "pool exhausted".to_string(),
            run,
            analysis_markdown: "analysis".to_string(),
            citation_count: 1,
            llm_call_count: 3,
            tool_call_count: 4,
            total_tokens: 1200,
            duration_ms: 500,
            stop_reason: None,
            score: Some(BenchmarkScore {
                root_cause_text: "pool exhausted".to_string(),
                has_root_cause_section: true,
                names_cause: passed,
                missing_terms: if passed {
                    vec![]
                } else {
                    vec!["pool".to_string()]
                },
                named_distractors: vec![],
                cites_key_evidence: passed,
                found_cause: passed,
                judge_grade: None,
                judge_classification: None,
                passed,
            }),
            error: None,
        };

        let results = vec![make_run(1, true), make_run(2, false), make_run(3, true)];
        let summary = InvestigationBenchmark::summarize(&results);
        assert_eq!(summary.scenario_count, 1);
        assert_eq!(summary.run_count, 3);
        assert_eq!(summary.passed_run_count, 2);
        assert_eq!(summary.passed_count, 1);
        assert!(summary.scenarios[0].passed);

        let md = BenchmarkReport::build_markdown_report(&BenchmarkReportInput {
            model: "OpenAI gpt-5.1",
            judge: None,
            persona_file: None,
            repeat: 3,
            results: &results,
            summary: &summary,
            fail_under: None,
            output_path: BENCHMARK_OUTPUT_PATH,
        });
        assert!(md.contains("## AI investigation benchmark"));
        assert!(md.contains("2 of 3"));
        assert!(md.contains("orders-db-pool-exhausted"));
    }

    #[tokio::test]
    async fn benchmark_covers_fault_kinds_judge_paths_reports_and_cli(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for kind in [
            BenchmarkFaultKind::BadDeploy,
            BenchmarkFaultKind::Capacity,
            BenchmarkFaultKind::Dependency,
            BenchmarkFaultKind::Configuration,
            BenchmarkFaultKind::Infrastructure,
            BenchmarkFaultKind::Traffic,
            BenchmarkFaultKind::Certificate,
            BenchmarkFaultKind::Data,
            BenchmarkFaultKind::TwoCauses,
            BenchmarkFaultKind::NoEvidence,
        ] {
            assert!(!kind.as_str().is_empty());
        }
        assert_eq!(
            BenchmarkReport::describe_subject(BenchmarkSubjectKind::Alert),
            "Alert"
        );
        assert_eq!(
            BenchmarkReport::describe_expectation(BenchmarkExpectationKind::Inconclusive),
            "Says the evidence names no cause"
        );
        assert_eq!(auto_grade_to_eval(AutoGrade::Match), EvalAutoGrade::Match);
        assert_eq!(
            auto_grade_to_eval(AutoGrade::Partial),
            EvalAutoGrade::Partial
        );
        assert_eq!(
            auto_grade_to_eval(AutoGrade::Mismatch),
            EvalAutoGrade::Mismatch
        );

        let scenarios = load_benchmark_scenarios().map_err(|e| e.to_string())?;
        assert_eq!(pick_scenarios(&[], &scenarios)?.len(), 12);
        assert!(pick_scenarios(&["--scenario=does-not-exist".into()], &scenarios).is_err());

        // ScenarioTools notes + notes_after_rows + text
        let mut custom_sc = scenarios[0].clone();
        custom_sc.declared_at = "not-a-date".into();
        let _ = custom_sc.prompt_time();
        custom_sc.responses.insert(
            0,
            BenchmarkToolResponse {
                tool_name: "custom_note_tool".into(),
                when_arguments: None,
                notes: Some(vec!["Lead note\n".into()]),
                notes_after_rows: Some(vec!["Tail note".into()]),
                rows: None,
                text: Some("raw body".into()),
                citation_label: Some("Custom".into()),
                is_key_evidence: Some(true),
            },
        );
        let custom_ans = ScenarioTools::answer(&custom_sc, "custom_note_tool", &Map::new());
        assert!(custom_ans.text_for_llm.contains("Lead note"));
        assert!(custom_ans.text_for_llm.contains("Tail note"));

        #[derive(Debug)]
        struct FixedModel(Result<String, String>);
        #[async_trait]
        impl LlmCompletionBackend for FixedModel {
            async fn complete(
                &self,
                _req: &LLMCompletionRequest,
            ) -> Result<LLMCompletionResponse, LlmError> {
                match &self.0 {
                    Ok(text) => Ok(LLMCompletionResponse {
                        content: text.clone(),
                        tool_calls: None,
                        stop_reason: None,
                        usage: Some(LLMUsage {
                            prompt_tokens: 5,
                            completion_tokens: 5,
                            total_tokens: 10,
                            cached_input_tokens: None,
                            cache_creation_tokens: None,
                        }),
                        model_name: None,
                        reasoning: None,
                    }),
                    Err(msg) => Err(LlmError::InvalidConfig(msg.clone())),
                }
            }
        }
        let cfg = LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("k".into()),
            model_name: Some("m".into()),
            base_url: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        };

        // Errored loop result
        let err_run = InvestigationBenchmark::run_scenario(
            &scenarios[0],
            Arc::new(FixedModel(Err("model unavailable".into()))),
            &cfg,
            None,
            None,
            None,
            1,
        )
        .await;
        assert!(err_run.score.is_none());
        assert!(BenchmarkReport::describe_result(&err_run).starts_with("ERROR"));

        // Cause scenario with judge returning MATCH, unreadable, and Err
        let ok_model = Arc::new(FixedModel(Ok(
            "## Most likely root cause\nDiscount bug.".into()
        )));
        for judge_reply in [
            Ok("MATCH".to_string()),
            Ok("gibberish".to_string()),
            Err("judge down".to_string()),
        ] {
            let res = InvestigationBenchmark::run_scenario(
                &scenarios[0],
                ok_model.clone(),
                &cfg,
                Some((Arc::new(FixedModel(judge_reply)), cfg.clone())),
                None,
                None,
                1,
            )
            .await;
            let _ = BenchmarkReport::describe_result(&res);
        }

        // Inconclusive scenario with judge returning INCONCLUSIVE, unreadable, and Err
        let inc_sc = scenarios
            .iter()
            .find(|s| s.effective_expectation_kind() == BenchmarkExpectationKind::Inconclusive)
            .ok_or("missing inconclusive scenario")?;
        for judge_reply in [
            Ok("INCONCLUSIVE".to_string()),
            Ok("gibberish".to_string()),
            Err("judge down".to_string()),
        ] {
            let res = InvestigationBenchmark::run_scenario(
                inc_sc,
                ok_model.clone(),
                &cfg,
                Some((Arc::new(FixedModel(judge_reply)), cfg.clone())),
                None,
                None,
                1,
            )
            .await;
            let _ = BenchmarkReport::describe_result(&res);
        }

        // Text & markdown reports covering repeat=1, repeat=2, persona, judge, pct threshold, distractors, stop_reason
        let mut rich_run = err_run.clone();
        rich_run.stop_reason = Some("MaxToolCalls".into());
        rich_run.error = Some("judge note".into());
        rich_run.score = Some(BenchmarkScore {
            root_cause_text: String::new(),
            has_root_cause_section: false,
            names_cause: false,
            missing_terms: vec![],
            named_distractors: vec!["Redis".into()],
            cites_key_evidence: false,
            found_cause: false,
            judge_grade: Some(None),
            judge_classification: Some(None),
            passed: false,
        });
        let desc = BenchmarkReport::describe_result(&rich_run);
        assert!(desc.contains("gave no answer"));
        assert!(desc.contains("named a wrong cause: Redis"));
        assert!(desc.contains("stopped: MaxToolCalls"));

        let results = vec![err_run, rich_run];
        let summary = InvestigationBenchmark::summarize(&results);
        let pct_fu = BenchmarkFailUnder {
            given: "80%".into(),
            required_passed_count: 1,
            percentage: Some(80.0),
        };
        let text_r2 = BenchmarkReport::build_text_report(&BenchmarkReportInput {
            model: "OpenAI gpt-4o-mini",
            judge: Some("Anthropic claude"),
            persona_file: Some("draft.md"),
            repeat: 2,
            results: &results,
            summary: &summary,
            fail_under: Some(&pct_fu),
            output_path: "./bench.json",
        })
        .join("\n");
        assert!(text_r2.contains("each scenario 2 times"));
        assert!(text_r2.contains("not met"));

        // CLI: --list + live mock OpenAI server
        let tmp = std::env::temp_dir().join(format!("ou-ai-eval-bench-cli-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&tmp)?;
        let out_json = tmp.join("bench.json");
        let empty_env = EvalEnvironment::new();
        assert_eq!(
            run_benchmark_cli(&["--list".into()], &empty_env, &out_json)
                .await
                .map_err(|e| format!("{e:?}"))?,
            0
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = axum::Router::new().fallback(|| async move {
            (
                axum::http::StatusCode::OK,
                [("content-type", "application/json")],
                json!({
                    "id": "chatcmpl-1",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": "## Most likely root cause\nUnknown." },
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 5, "completion_tokens": 5, "total_tokens": 10 }
                })
                .to_string(),
            )
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let md_path = tmp.join("bench.md");
        let mut env = EvalEnvironment::new();
        env.insert("AI_EVAL_LLM_API_KEY".into(), "test-key".into());
        env.insert("AI_EVAL_LLM_BASE_URL".into(), format!("http://{addr}/v1"));
        let code = run_benchmark_cli(
            &[
                "--llm-type=OpenAI".into(),
                "--model=gpt-4o-mini".into(),
                "--scenario=checkout-deploy-breaks-discounts".into(),
                "--repeat=2".into(),
                "--fail-under=100%".into(),
                format!("--report-markdown={}", md_path.display()),
            ],
            &env,
            &out_json,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(code, 1);
        assert!(out_json.exists());
        assert!(std::fs::read_to_string(&md_path)?.contains("AI investigation benchmark"));
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }
}
