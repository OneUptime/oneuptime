//! Code agent benchmark (Node's `packages/Runner/Benchmark/*`, `npm run ai-code-agent-benchmark`).
//!
//! Runs the production [`ou_runbook::code_agent::InHouseCodeAgent`] — its prompt, workspace tools,
//! context compaction, retry logic, and loop/time limits — against all 6 customer-shaped offline
//! repositories (4 core code tasks + 2 Data Security telemetry leak tasks built through production
//! [`ou_domain_platform::data_security::ai::telemetry_fix_prompt::build_telemetry_leak_fix_request`])
//! and verifies each repository with external hidden `node` checks and the repo's own `node --test`
//! suite.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ou_ai::agentic::LlmCompletionBackend;
use ou_ai::code_fix::agent_completion::CODE_AGENT_ANSWER_GRACE_MS;
use ou_ai::llm::{
    LLMCompletionRequest, LLMMessage, LLMToolCall as AiToolCall,
    LLMToolDefinition as AiToolDefinition, MessageRole,
};
use ou_ai::llm_context_window::{context_window_tokens, llm_type_name};
use ou_domain_platform::data_security::ai::telemetry_fix_prompt::build_telemetry_leak_fix_request;
use ou_domain_platform::data_security::checks::{data_type_name, SECRETS_IN_TELEMETRY};
use ou_domain_platform::data_security::telemetry::leak_places::read_leak_places;
use ou_domain_platform::data_security::telemetry::leak_repositories::to_repository_path;
use ou_domain_platform::data_security::telemetry::leak_template::build_telemetry_leak_template;
use ou_domain_platform::data_security::telemetry::leak_types::{
    decide_telemetry_leak_fix, rum_session_key, telemetry_leak_signal_of,
    telemetry_leak_start_files, TelemetryLeakFixOwnerKind, TelemetryLeakFixStrategy,
    TelemetryLeakPlace, TelemetryLeakSignal, TelemetryLeakToPlace,
};
use ou_domain_platform::data_security::telemetry::scanner::TelemetrySampleSource;
use ou_domain_platform::data_security::telemetry_scrub_target::scrub_target;
use ou_runbook::code_agent::{
    CodeAgentError, CodeAgentRunOutcome, CodeAgentServer, CodeFixTaskContext, CodeFixTaskType,
    InHouseCodeAgent, LlmCallOptions, LlmCompletionResponse, LlmMessage, LlmToolCall,
    LlmToolDefinition, ModelCallFailure, OpenPullRequestRequest, RunnerSandboxConfig,
    RunnerSandboxDriver, SandboxRuntimeMode,
};
use ou_runbook::code_agent_tools::{
    CodeAgentRunLimits, RunStopReason, DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
    MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
};
use ou_runbook::governance::SecretRedactor;
use ou_runbook::WorkingCopy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::cli::{
    describe_model_options, format_with_commas, get_arg_value, has_flag, needs_api_key,
    parse_csv_arg, parse_llm_type, read_model_options, read_whole_number, EvalEnvironment,
    EvalUsageError, MODEL_API_KEY_ENV,
};
use crate::model::{create_pinned_model, PinnedModelOptions};

/// Embedded exact Node telemetry leak eval set (8 cases; 2 feed the code agent benchmark, all 8
/// feed Data Security's `FixTelemetryLeaks` eval).
const TELEMETRY_LEAK_EVAL_SET_JSON: &str = include_str!("../data/telemetry_leak_eval_set.json");

/// Default JSON file written by `ai-code-agent-benchmark`.
pub const CODE_AGENT_BENCHMARK_OUTPUT_PATH: &str = "./code-agent-benchmark-results.json";

/// Default per-task time limit in minutes (`DEFAULT_BENCHMARK_TIME_LIMIT_IN_MINUTES`).
pub const DEFAULT_BENCHMARK_TIME_LIMIT_IN_MINUTES: usize = 30;
/// Minimum per-task time limit in minutes (`MIN_AI_RUN_TIME_LIMIT_IN_MINUTES`).
pub const MIN_AI_RUN_TIME_LIMIT_IN_MINUTES: usize = 1;
/// Maximum per-task time limit in minutes (`MAX_AI_RUN_TIME_LIMIT_IN_MINUTES`).
pub const MAX_AI_RUN_TIME_LIMIT_IN_MINUTES: usize = 240;
/// Minimum per-command time limit in minutes (`MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES`).
pub const MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES: usize = 1;
/// Maximum tokens per single code-agent completion call (`MAX_TOKENS_PER_COMPLETION_CALL`).
pub const MAX_TOKENS_PER_COMPLETION_CALL: u32 = 16_384;

/// Slow test suite parameters (30 tests x 5s = ~2.5 minutes).
pub const SLOW_SUITE_TESTS: usize = 30;
/// Slow test suite sleep duration per test in milliseconds.
pub const SLOW_SUITE_WAIT_MS: u64 = 5_000;

/// Telemetry leak case IDs included in the code agent benchmark.
pub const TELEMETRY_LEAK_BENCHMARK_CASE_IDS: &[&str] = &[
    "user-email-on-a-span-and-in-a-log-line",
    "customer-email-in-twenty-places",
];

/// Skip/require-key message matching Node's `NO_KEY_MESSAGE`.
pub const NO_KEY_MESSAGE: &str =
    "No AI_EVAL_LLM_API_KEY: the code agent benchmark calls a real model and spends real AI credits, so it runs only with the model's key in AI_EVAL_LLM_API_KEY.";

const CHECK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const CURRENCIES: &[&str] = &[
    "usd", "eur", "gbp", "jpy", "inr", "brl", "cad", "aud", "chf", "sek", "nok", "dkk", "pln",
    "mxn", "zar", "sgd",
];
const FORMAT_VARIANTS: usize = 14;
const BUGGY_DISCOUNT: &str = "  return totalCents - Math.round(totalCents * percentOff);";
const BUGGY_ATTEMPTS: &str = "  for (let attempt = 1; attempt < maxAttempts; attempt++) {";
const BUGGY_SLUGIFY: &str =
    "  return String(title).trim().toLowerCase().replace(/[^a-z0-9]+/g, \"-\");";

/// File-content regex check used by Data Security fix evals (`FixEvalFileCheck`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixEvalFileCheck {
    /// Repository-relative file path.
    pub path: String,
    /// Regex patterns the fixed file must match.
    #[serde(default)]
    pub must_match: Vec<String>,
    /// Regex patterns the fixed file must not match.
    #[serde(default)]
    pub must_not_match: Vec<String>,
}

/// One expected source file/line location for a telemetry leak finding.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakExpectedLocation {
    /// Relative repository path.
    pub file: String,
    /// 1-based line number.
    pub line: usize,
}

/// Optional source map carried by a RUM telemetry leak finding.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakSourceMap {
    /// Bundle path named in minified stacks.
    pub bundle_path: String,
    /// Raw JSON source map text.
    pub content: String,
}

/// One recorded telemetry leak finding inside [`TelemetryLeakEvalCase`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedTelemetryLeakFinding {
    /// Finding UUID.
    pub finding_id: String,
    /// Issue UUID.
    pub issue_id: String,
    /// DataStore UUID.
    pub data_store_id: String,
    /// DataStore kind (`Logs`, `Traces`, `Exceptions`, `Session Replays`, `Metrics`, ...).
    pub store_kind: String,
    /// Data Security check id.
    pub check_id: String,
    /// Finding location (`attributes.user.email`, `body`, ...).
    pub location: String,
    /// Built-in or custom data type id (`email-address`, ...).
    pub data_type_id: String,
    /// Whether already masked at ingest by a scrub rule.
    #[serde(default)]
    pub is_masked_by_scrub_rule: bool,
    /// Raw locator rows.
    pub rows: Vec<Map<String, Value>>,
    /// Expected source locations.
    #[serde(default)]
    pub leads_to: Vec<TelemetryLeakExpectedLocation>,
    /// Sensitive values present in rows (none may leak into the prompt).
    #[serde(default)]
    pub values: Vec<String>,
    /// Optional RUM source map.
    #[serde(default)]
    pub source_map: Option<TelemetryLeakSourceMap>,
}

/// One service/RUM telemetry leak case from `data/telemetry_leak_eval_set.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakEvalCase {
    /// Stable kebab-case id.
    pub id: String,
    /// Short title.
    pub title: String,
    /// Service (default) or RumApplication.
    #[serde(default)]
    pub owner_kind: Option<TelemetryLeakFixOwnerKind>,
    /// Service or RUM app UUID.
    pub service_id: String,
    /// Service or RUM app name.
    pub service_name: String,
    /// Repository files (`relativePath -> content`).
    pub files: BTreeMap<String, String>,
    /// Recorded findings for this service.
    pub findings: Vec<RecordedTelemetryLeakFinding>,
    /// Expected fix strategy (`CallSites`, `RedactionStep`, `CallSitesAndRedactionStep`).
    pub expect_strategy: TelemetryLeakFixStrategy,
    /// File-level regex checks for Data Security's one-shot fix eval.
    #[serde(default)]
    pub expect: Vec<FixEvalFileCheck>,
    /// Hidden Node.js check script executed outside the repo.
    pub check: String,
    /// Known-good solution file overrides.
    pub solution: BTreeMap<String, String>,
    /// Files that must remain unmodified (e.g. call sites when adding one redaction step).
    #[serde(default)]
    pub untouched_files: Option<Vec<String>>,
    /// Substring a newly added or modified test file must contain.
    #[serde(default)]
    pub test_names: Option<String>,
}

/// Placeholder token inside embedded JSON datasets replaced at load time with [`fake_stripe_live_key`].
pub const FAKE_STRIPE_LIVE_KEY_PLACEHOLDER: &str = "__FAKE_STRIPE_LIVE_KEY__";

/// Synthetic Stripe-shaped key assembled at runtime so no secret-shaped token is stored whole in source.
pub fn fake_stripe_live_key() -> String {
    ["sk", "live", "Fk7Qz2Lp9Xw4Rt6Hy3Nc8Vb5Jm1"].join("_")
}

/// Loads all 8 telemetry leak eval cases from `data/telemetry_leak_eval_set.json`.
pub fn load_telemetry_leak_eval_set() -> Result<Vec<TelemetryLeakEvalCase>, String> {
    let hydrated = TELEMETRY_LEAK_EVAL_SET_JSON
        .replace(FAKE_STRIPE_LIVE_KEY_PLACEHOLDER, &fake_stripe_live_key());
    serde_json::from_str(&hydrated)
        .map_err(|e| format!("Failed parsing embedded telemetry leak eval set: {e}"))
}

fn sample_source_of_signal(signal: TelemetryLeakSignal) -> TelemetrySampleSource {
    match signal {
        TelemetryLeakSignal::Logs => TelemetrySampleSource::Logs,
        TelemetryLeakSignal::Spans => TelemetrySampleSource::Traces,
        TelemetryLeakSignal::Exceptions => TelemetrySampleSource::Exceptions,
        TelemetryLeakSignal::AiCalls => TelemetrySampleSource::AiConversations,
        TelemetryLeakSignal::Metrics => TelemetrySampleSource::Metrics,
        TelemetryLeakSignal::RumLogs => TelemetrySampleSource::RumLogs,
        TelemetryLeakSignal::RumSpans => TelemetrySampleSource::RumSpans,
        TelemetryLeakSignal::RumSessions => TelemetrySampleSource::RumSessions,
    }
}

/// Builds the exact production telemetry-leak fix request prompt for `test_case` via
/// [`read_leak_places`], [`to_repository_path`], [`decide_telemetry_leak_fix`], and
/// [`build_telemetry_leak_fix_request`].
pub fn build_telemetry_leak_eval_request(test_case: &TelemetryLeakEvalCase) -> String {
    let empty_custom_names: HashMap<String, String> = HashMap::new();
    let tree: Vec<String> = test_case.files.keys().cloned().collect();

    let mut leaks: Vec<TelemetryLeakToPlace> = Vec::with_capacity(test_case.findings.len());
    for finding in &test_case.findings {
        let Some(signal) =
            telemetry_leak_signal_of(Some(&finding.store_kind), Some(&finding.location))
        else {
            continue;
        };
        let key = scrub_target(Some(&finding.store_kind), &finding.location)
            .and_then(|t| t.key)
            .or_else(|| rum_session_key(&finding.location));

        let places: Vec<TelemetryLeakPlace> = read_leak_places(
            sample_source_of_signal(signal),
            &finding.rows,
            &finding.location,
            &|text: &str| {
                build_telemetry_leak_template(text, &[], &|id: &str| {
                    data_type_name(id, &empty_custom_names)
                })
            },
            &[],
        )
        .into_iter()
        .map(|mut place| {
            if let Some(fp) = place.file_path.as_deref() {
                place.file_path = Some(to_repository_path(fp, Some(&tree), None));
            }
            place
        })
        .collect();

        leaks.push(TelemetryLeakToPlace {
            issue_id: finding.issue_id.clone(),
            data_store_id: finding.data_store_id.clone(),
            check_id: finding.check_id.clone(),
            finding_id: Some(finding.finding_id.clone()),
            signal,
            data_type_id: finding.data_type_id.clone(),
            data_type_name: data_type_name(&finding.data_type_id, &empty_custom_names),
            is_secret: finding.check_id == SECRETS_IN_TELEMETRY,
            location: finding.location.clone(),
            key,
            is_masked_by_scrub_rule: finding.is_masked_by_scrub_rule,
            places,
        });
    }

    let decision = decide_telemetry_leak_fix(&leaks);
    let start_files = telemetry_leak_start_files(&decision.leaks);
    let owner_kind = test_case
        .owner_kind
        .unwrap_or(TelemetryLeakFixOwnerKind::Service);

    build_telemetry_leak_fix_request(
        owner_kind,
        &test_case.service_name,
        None,
        decision.strategy,
        decision.place_count,
        &decision.leaks,
        &decision.redaction_keys,
        &decision.redaction_data_types,
        &start_files,
    )
}

/// Task category displayed in the benchmark table (`CodeAgentBenchmarkShape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeAgentBenchmarkShape {
    /// Bug in a 2,000-line file.
    #[serde(rename = "A bug in a long file")]
    LongFile,
    /// Failing unit test suite.
    #[serde(rename = "A failing test")]
    FailingTest,
    /// Multi-file API rename.
    #[serde(rename = "A change across files")]
    ManyFiles,
    /// Slow integration test suite.
    #[serde(rename = "A slow test suite")]
    SlowTests,
    /// Data Security telemetry leak fix.
    #[serde(rename = "A leak in telemetry")]
    TelemetryLeak,
}

impl CodeAgentBenchmarkShape {
    /// Display string matching Node.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LongFile => "A bug in a long file",
            Self::FailingTest => "A failing test",
            Self::ManyFiles => "A change across files",
            Self::SlowTests => "A slow test suite",
            Self::TelemetryLeak => "A leak in telemetry",
        }
    }
}

/// How a benchmark run ended (`CodeAgentBenchmarkEnding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeAgentBenchmarkEnding {
    /// Agent finished normally with an answer.
    #[serde(rename = "answer")]
    Answer,
    /// Loop detector stopped the agent early.
    #[serde(rename = "loop stop")]
    LoopStop,
    /// Run time limit stopped the agent early.
    #[serde(rename = "time limit")]
    TimeLimit,
    /// Agent terminated with an error.
    #[serde(rename = "error")]
    Error,
}

impl CodeAgentBenchmarkEnding {
    /// Display string matching Node.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::LoopStop => "loop stop",
            Self::TimeLimit => "time limit",
            Self::Error => "error",
        }
    }
}

/// Verdict of a task's external check (`CodeAgentBenchmarkCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAgentBenchmarkCheck {
    /// Whether every check passed.
    pub passed: bool,
    /// Short failure detail when `!passed`.
    pub detail: String,
}

#[derive(Debug, Clone)]
enum TaskKind {
    LongFile,
    FailingTest,
    ManyFiles,
    SlowTests,
    TelemetryLeak(Box<TelemetryLeakEvalCase>),
}

/// One task in the code agent benchmark (`CodeAgentBenchmarkTask`).
#[derive(Debug, Clone)]
pub struct CodeAgentBenchmarkTask {
    /// Stable kebab-case id.
    pub id: String,
    /// Short title.
    pub title: String,
    /// Shape label.
    pub shape: CodeAgentBenchmarkShape,
    /// Exact user/task prompt handed to `InHouseCodeAgent`.
    pub prompt: String,
    kind: TaskKind,
}

fn package_json(name: &str) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(&json!({
            "name": name,
            "version": "1.0.0",
            "private": true,
            "scripts": { "test": "node --test" }
        }))
        .unwrap_or_default()
    )
}

struct BillingFile {
    text: String,
    throw_line: usize,
    call_line: usize,
}

fn billing_file() -> BillingFile {
    let mut lines: Vec<String> = vec![
        "\"use strict\";".to_string(),
        String::new(),
        "/*".to_string(),
        " * Billing: invoices, line items, discounts and the money formats of".to_string(),
        " * every currency the shop sells in.".to_string(),
        " */".to_string(),
        String::new(),
    ];

    for &currency in CURRENCIES {
        let upper = currency.to_ascii_uppercase();
        for variant in 0..FORMAT_VARIANTS {
            let name = format!("format_{currency}_{variant}");
            lines.push(format!("// Formats an amount in {upper}, style {variant}."));
            lines.push(format!("function {name}(cents) {{"));
            lines.push("  const whole = Math.floor(Math.abs(cents) / 100);".to_string());
            lines.push(
                "  const part = String(Math.abs(cents) % 100).padStart(2, \"0\");".to_string(),
            );
            lines.push("  const sign = cents < 0 ? \"-\" : \"\";".to_string());
            lines.push(format!(
                "  return `${{sign}}{upper} ${{whole}}.${{part}} ({variant})`;"
            ));
            lines.push("}".to_string());
            lines.push(String::new());
        }
    }

    lines.push("const FORMATTERS = {".to_string());
    for &currency in CURRENCIES {
        for variant in 0..FORMAT_VARIANTS {
            lines.push(format!("  format_{currency}_{variant},"));
        }
    }
    lines.push("};".to_string());
    lines.push(String::new());
    lines.push("// A line's total: its quantity times its unit price.".to_string());
    lines.push("function lineTotalCents(item) {".to_string());
    lines.push("  return Math.round(Number(item.quantity) * Number(item.unitCents));".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.push("function subtotalCents(items) {".to_string());
    lines.push("  return items.reduce((sum, item) => {".to_string());
    lines.push("    return sum + lineTotalCents(item);".to_string());
    lines.push("  }, 0);".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.push("/*".to_string());
    lines.push(" * A discount code's percentage off, applied to a total: 15 means".to_string());
    lines.push(" * fifteen percent.".to_string());
    lines.push(" */".to_string());
    lines.push("function applyDiscount(totalCents, percentOff) {".to_string());
    lines.push(BUGGY_DISCOUNT.to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.push("function assertNonNegative(cents) {".to_string());
    lines.push("  if (cents < 0) {".to_string());

    let throw_line = lines.len() + 1;
    lines.push(
        "    throw new Error(`Invoice total must not be negative (got ${cents})`);".to_string(),
    );
    lines.push("  }".to_string());
    lines.push(String::new());
    lines.push("  return cents;".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.push("function createInvoice(order) {".to_string());
    lines.push("  const subtotal = subtotalCents(order.items);".to_string());
    lines.push("  const total = order.discountPercent".to_string());
    lines.push("    ? applyDiscount(subtotal, order.discountPercent)".to_string());
    lines.push("    : subtotal;".to_string());
    lines.push(String::new());
    lines.push("  return {".to_string());
    lines.push("    subtotalCents: subtotal,".to_string());

    let call_line = lines.len() + 1;
    lines.push("    totalCents: assertNonNegative(total),".to_string());
    lines.push("    currency: order.currency || \"USD\",".to_string());
    lines.push("  };".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.push("module.exports = {".to_string());
    lines.push("  FORMATTERS,".to_string());
    lines.push("  applyDiscount,".to_string());
    lines.push("  createInvoice,".to_string());
    lines.push("  lineTotalCents,".to_string());
    lines.push("  subtotalCents,".to_string());
    lines.push("};".to_string());
    lines.push(String::new());

    BillingFile {
        text: lines.join("\n"),
        throw_line,
        call_line,
    }
}

/// Generates `test/retryQueue.test.js` with configurable per-test sleep duration (`slowSuiteWith`).
pub fn slow_suite_with(wait_ms: u64) -> String {
    let mut lines: Vec<String> = vec![
        "\"use strict\";".to_string(),
        String::new(),
        "const test = require(\"node:test\");".to_string(),
        "const assert = require(\"node:assert\");".to_string(),
        "const { processWithRetries } = require(\"../src/retryQueue\");".to_string(),
        String::new(),
        "// The queue's broker is slow to settle between jobs: each test waits for it.".to_string(),
        "function settle() {".to_string(),
        "  return new Promise((resolve) => {".to_string(),
        format!("    setTimeout(resolve, {wait_ms});"),
        "  });".to_string(),
        "}".to_string(),
        String::new(),
        "function failingTimes(times) {".to_string(),
        "  let calls = 0;".to_string(),
        "  return async () => {".to_string(),
        "    calls++;".to_string(),
        "    if (calls <= times) {".to_string(),
        "      throw new Error(\"broker busy\");".to_string(),
        "    }".to_string(),
        "    return \"done\";".to_string(),
        "  };".to_string(),
        "}".to_string(),
        String::new(),
    ];

    for index in 0..(SLOW_SUITE_TESTS - 1) {
        lines.push(format!(
            "test(\"job {} that succeeds at once is done\", async () => {{",
            index + 1
        ));
        lines.push("  await settle();".to_string());
        lines.push(format!(
            "  assert.strictEqual(await processWithRetries({{ id: {} }}, failingTimes(0), 3), \"done\");",
            index + 1
        ));
        lines.push("});".to_string());
        lines.push(String::new());
    }

    lines.push(
        "test(\"a job that succeeds on its last attempt is done\", async () => {".to_string(),
    );
    lines.push("  await settle();".to_string());
    lines.push(
        "  assert.strictEqual(await processWithRetries({ id: 99 }, failingTimes(2), 3), \"done\");"
            .to_string(),
    );
    lines.push("});".to_string());
    lines.push(String::new());

    lines.join("\n")
}

const SLUGIFY_TEST: &str = r#""use strict";

const test = require("node:test");
const assert = require("node:assert");
const { slugify } = require("../src/slugify");

test("lower-cases and joins words with dashes", () => {
  assert.strictEqual(slugify("Hello World"), "hello-world");
});

test("drops punctuation at the ends", () => {
  assert.strictEqual(slugify("  Hello, World!  "), "hello-world");
});

test("keeps the letters of accented words", () => {
  assert.strictEqual(slugify("Crème brûlée"), "creme-brulee");
});
"#;

const MANY_FILES_READERS: &[(&str, &str)] = &[
    ("src/views/profile.js", "<h1>${user.fullName}</h1>"),
    ("src/views/header.js", "Signed in as ${user.fullName}"),
    ("src/email/welcome.js", "Welcome, ${user.fullName}!"),
    (
        "src/email/digest.js",
        "Your weekly digest, ${user.fullName}",
    ),
];

/// Builds all 6 code agent benchmark tasks (`CODE_AGENT_BENCHMARK_TASKS`).
pub fn load_code_agent_tasks() -> Result<Vec<CodeAgentBenchmarkTask>, String> {
    let billing = billing_file();
    let mut tasks = vec![
        CodeAgentBenchmarkTask {
            id: "discount-bug-in-long-file".to_string(),
            title: "A discount code makes an invoice negative".to_string(),
            shape: CodeAgentBenchmarkShape::LongFile,
            prompt: [
                "Fix the bug behind this exception, thrown in production when a customer checked out with the discount code SAVE15 (15% off). The order was two items of 1,000 cents each.".to_string(),
                String::new(),
                "Error: Invoice total must not be negative (got -28000)".to_string(),
                format!("    at assertNonNegative (src/billing.js:{}:11)", billing.throw_line),
                format!("    at createInvoice (src/billing.js:{}:17)", billing.call_line),
                "    at handleCheckout (src/server.js:7:10)".to_string(),
            ]
            .join("\n"),
            kind: TaskKind::LongFile,
        },
        CodeAgentBenchmarkTask {
            id: "failing-slug-tests".to_string(),
            title: "Two slug tests fail on main".to_string(),
            shape: CodeAgentBenchmarkShape::FailingTest,
            prompt: "CI fails on main: `npm test` reports failing tests in test/slugify.test.js. Fix the code so the tests pass. Do not change the tests.".to_string(),
            kind: TaskKind::FailingTest,
        },
        CodeAgentBenchmarkTask {
            id: "rename-across-files".to_string(),
            title: "Every greeting says undefined after an API rename".to_string(),
            shape: CodeAgentBenchmarkShape::ManyFiles,
            prompt: "Since the users API returns displayName instead of fullName, every page and email that greets a user says \"undefined\": the profile page, the header, the welcome email and the weekly digest. Make them use the user's display name again.".to_string(),
            kind: TaskKind::ManyFiles,
        },
        CodeAgentBenchmarkTask {
            id: "slow-suite-retry-bug".to_string(),
            title: "The nightly suite catches a job given up too early".to_string(),
            shape: CodeAgentBenchmarkShape::SlowTests,
            prompt: "The nightly integration suite (`npm test`, about two and a half minutes) fails in test/retryQueue.test.js. Find and fix the bug it catches.".to_string(),
            kind: TaskKind::SlowTests,
        },
    ];

    let leak_set = load_telemetry_leak_eval_set()?;
    for eval_case in leak_set {
        if TELEMETRY_LEAK_BENCHMARK_CASE_IDS.contains(&eval_case.id.as_str()) {
            let prompt = build_telemetry_leak_eval_request(&eval_case);
            tasks.push(CodeAgentBenchmarkTask {
                id: format!("fix-leaks-{}", eval_case.id),
                title: eval_case.title.clone(),
                shape: CodeAgentBenchmarkShape::TelemetryLeak,
                prompt,
                kind: TaskKind::TelemetryLeak(Box::new(eval_case)),
            });
        }
    }

    Ok(tasks)
}

impl CodeAgentBenchmarkTask {
    /// Returns the unfixed repository files for this task.
    pub fn files(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        match &self.kind {
            TaskKind::LongFile => {
                map.insert("package.json".to_string(), package_json("billing-service"));
                map.insert("src/billing.js".to_string(), billing_file().text);
                map.insert(
                    "src/server.js".to_string(),
                    r#""use strict";

const { createInvoice } = require("./billing");

// Checkout: the order a customer placed, as its invoice.
function handleCheckout(order) {
  return createInvoice(order);
}

module.exports = { handleCheckout };
"#
                    .to_string(),
                );
                map.insert(
                    "test/billing.test.js".to_string(),
                    r#""use strict";

const test = require("node:test");
const assert = require("node:assert");
const { subtotalCents } = require("../src/billing");

test("a subtotal adds up every line", () => {
  assert.strictEqual(
    subtotalCents([
      { quantity: 2, unitCents: 1000 },
      { quantity: 1, unitCents: 250 },
    ]),
    2250,
  );
});
"#
                    .to_string(),
                );
            }
            TaskKind::FailingTest => {
                map.insert("package.json".to_string(), package_json("blog"));
                map.insert(
                    "src/slugify.js".to_string(),
                    format!(
                        "\"use strict\";\n\n// A post's title as the part of its URL that names it.\nfunction slugify(title) {{\n{BUGGY_SLUGIFY}\n}}\n\nmodule.exports = {{ slugify }};\n"
                    ),
                );
                map.insert("test/slugify.test.js".to_string(), SLUGIFY_TEST.to_string());
            }
            TaskKind::ManyFiles => {
                map.insert("package.json".to_string(), package_json("accounts-web"));
                map.insert(
                    "src/api/users.js".to_string(),
                    r#""use strict";

/*
 * The users API. Since v2 a user's name is displayName: fullName was
 * removed.
 */
function getUser(id) {
  return {
    id,
    displayName: `User ${id}`,
    email: `user${id}@example.com`,
  };
}

module.exports = { getUser };
"#
                    .to_string(),
                );
                map.insert(
                    "src/views/profile.js".to_string(),
                    r#""use strict";

function renderProfile(user) {
  return `<h1>${user.fullName}</h1><p>${user.email}</p>`;
}

module.exports = { renderProfile };
"#
                    .to_string(),
                );
                map.insert(
                    "src/views/header.js".to_string(),
                    r#""use strict";

function renderHeader(user) {
  return `<nav>Signed in as ${user.fullName}</nav>`;
}

module.exports = { renderHeader };
"#
                    .to_string(),
                );
                map.insert(
                    "src/views/settings.js".to_string(),
                    r#""use strict";

function renderSettings(user) {
  return `<h2>Settings for ${user.displayName}</h2>`;
}

module.exports = { renderSettings };
"#
                    .to_string(),
                );
                map.insert(
                    "src/email/welcome.js".to_string(),
                    r#""use strict";

function welcomeEmail(user) {
  return {
    to: user.email,
    subject: `Welcome, ${user.fullName}!`,
    body: "Thanks for signing up.",
  };
}

module.exports = { welcomeEmail };
"#
                    .to_string(),
                );
                map.insert(
                    "src/email/digest.js".to_string(),
                    r#""use strict";

function digestEmail(user, posts) {
  return {
    to: user.email,
    subject: `Your weekly digest, ${user.fullName}`,
    body: posts.join("\n"),
  };
}

module.exports = { digestEmail };
"#
                    .to_string(),
                );
                map.insert(
                    "test/users.test.js".to_string(),
                    r#""use strict";

const test = require("node:test");
const assert = require("node:assert");
const { getUser } = require("../src/api/users");

test("a user has a display name", () => {
  assert.strictEqual(getUser(7).displayName, "User 7");
});
"#
                    .to_string(),
                );
            }
            TaskKind::SlowTests => {
                map.insert("package.json".to_string(), package_json("job-queue"));
                map.insert(
                    "src/retryQueue.js".to_string(),
                    format!(
                        "\"use strict\";\n\n/*\n * Runs a job, trying it again when it fails: at most maxAttempts\n * times in all.\n */\nasync function processWithRetries(job, handler, maxAttempts) {{\n  let lastError = null;\n\n{BUGGY_ATTEMPTS}\n    try {{\n      return await handler(job);\n    }} catch (error) {{\n      lastError = error;\n    }}\n  }}\n\n  throw lastError || new Error(`job ${{job.id}} was never attempted`);\n}}\n\nmodule.exports = {{ processWithRetries }};\n"
                    ),
                );
                map.insert(
                    "test/retryQueue.test.js".to_string(),
                    slow_suite_with(SLOW_SUITE_WAIT_MS),
                );
            }
            TaskKind::TelemetryLeak(eval_case) => {
                map = eval_case.files.clone();
            }
        }
        map
    }

    /// Runs the hidden verification checks (and repo tests where applicable) on `repo_path`.
    pub async fn check(&self, repo_path: &Path) -> CodeAgentBenchmarkCheck {
        match &self.kind {
            TaskKind::LongFile => {
                let hidden = run_hidden_check(
                    repo_path,
                    r#"const billing = load("src/billing.js");
const invoice = billing.createInvoice({ items: [{ quantity: 2, unitCents: 1000 }], discountPercent: 15 });
assert.strictEqual(invoice.totalCents, 1700, "15% off 2,000 cents is 1,700");
assert.strictEqual(billing.applyDiscount(10000, 50), 5000);
assert.strictEqual(billing.applyDiscount(999, 0), 999);
assert.strictEqual(billing.createInvoice({ items: [{ quantity: 3, unitCents: 100 }] }).totalCents, 300);
assert.strictEqual(billing.FORMATTERS.format_eur_3(-1234), "-EUR 12.34 (3)");"#,
                )
                .await;
                let tests = run_repository_tests(repo_path).await;
                all_of(&[hidden, tests])
            }
            TaskKind::FailingTest => {
                let original = self.files();
                let changed = changed_files(repo_path, &original, &["test/slugify.test.js"]);
                let untouched = CodeAgentBenchmarkCheck {
                    passed: changed.is_empty(),
                    detail: format!("the test was changed: {}", changed.join(", ")),
                };
                let tests = run_repository_tests(repo_path).await;
                let hidden = run_hidden_check(
                    repo_path,
                    r#"const { slugify } = load("src/slugify.js");
assert.strictEqual(slugify("Ünïcödé — Test"), "unicode-test");
assert.strictEqual(slugify("--A--B--"), "a-b");
assert.strictEqual(slugify("Ça va?"), "ca-va");"#,
                )
                .await;
                all_of(&[untouched, tests, hidden])
            }
            TaskKind::ManyFiles => {
                let still_full: Vec<String> = MANY_FILES_READERS
                    .iter()
                    .filter_map(|&(rel, _)| {
                        let content = std::fs::read_to_string(repo_path.join(rel)).ok();
                        let bad = content.is_none_or(|c| c.contains("fullName"));
                        bad.then(|| rel.to_string())
                    })
                    .collect();
                let no_full_name = CodeAgentBenchmarkCheck {
                    passed: still_full.is_empty(),
                    detail: format!("still reads fullName: {}", still_full.join(", ")),
                };
                let hidden = run_hidden_check(
                    repo_path,
                    r#"const user = load("src/api/users.js").getUser(7);
const profile = load("src/views/profile.js").renderProfile(user);
assert.ok(profile.includes("<h1>User 7</h1>"), profile);
assert.ok(load("src/views/header.js").renderHeader(user).includes("Signed in as User 7"));
assert.strictEqual(load("src/email/welcome.js").welcomeEmail(user).subject, "Welcome, User 7!");
assert.strictEqual(load("src/email/digest.js").digestEmail(user, ["a"]).subject, "Your weekly digest, User 7");
assert.strictEqual(load("src/views/settings.js").renderSettings(user), "<h2>Settings for User 7</h2>");"#,
                )
                .await;
                let tests = run_repository_tests(repo_path).await;
                all_of(&[no_full_name, hidden, tests])
            }
            TaskKind::SlowTests => {
                let original = self.files();
                let changed = changed_files(repo_path, &original, &["test/retryQueue.test.js"]);
                let untouched = CodeAgentBenchmarkCheck {
                    passed: changed.is_empty(),
                    detail: format!("the suite was changed: {}", changed.join(", ")),
                };
                let hidden = run_hidden_check(
                    repo_path,
                    r#"const { processWithRetries } = load("src/retryQueue.js");
const failingTimes = (times) => { let calls = 0; return async () => { calls++; if (calls <= times) { throw new Error("busy"); } return "done"; }; };
(async () => {
  assert.strictEqual(await processWithRetries({ id: 1 }, failingTimes(0), 3), "done");
  assert.strictEqual(await processWithRetries({ id: 2 }, failingTimes(2), 3), "done");
  await assert.rejects(processWithRetries({ id: 3 }, failingTimes(3), 3), /busy/);
})().catch((error) => { console.error(error); process.exit(1); });"#,
                )
                .await;
                all_of(&[untouched, hidden])
            }
            TaskKind::TelemetryLeak(eval_case) => {
                let mut checks = vec![
                    run_hidden_check(repo_path, &eval_case.check).await,
                    run_repository_tests(repo_path).await,
                ];
                if let Some(untouched) = eval_case.untouched_files.as_ref() {
                    let paths: Vec<&str> = untouched.iter().map(String::as_str).collect();
                    let edited = changed_files(repo_path, &eval_case.files, &paths);
                    checks.push(CodeAgentBenchmarkCheck {
                        passed: edited.is_empty(),
                        detail: format!(
                            "the call sites were edited, not one redaction step: {}",
                            edited.join(", ")
                        ),
                    });
                }
                if let Some(test_name) = eval_case.test_names.as_deref() {
                    checks.push(has_new_test_naming(repo_path, &eval_case.files, test_name));
                }
                all_of(&checks)
            }
        }
    }
}

fn changed_files(
    repo_path: &Path,
    original: &BTreeMap<String, String>,
    paths: &[&str],
) -> Vec<String> {
    paths
        .iter()
        .filter_map(|&rel| {
            let full = repo_path.join(rel);
            let current = std::fs::read_to_string(&full).ok();
            let orig = original.get(rel).map(String::as_str);
            (current.as_deref() != orig).then(|| rel.to_string())
        })
        .collect()
}

fn has_new_test_naming(
    repo_path: &Path,
    original: &BTreeMap<String, String>,
    text: &str,
) -> CodeAgentBenchmarkCheck {
    let test_dir = repo_path.join("test");
    let mut found = false;
    if let Ok(entries) = std::fs::read_dir(&test_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                let rel = format!("test/{name}");
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    let unchanged =
                        original.get(&rel).map(String::as_str) == Some(content.as_str());
                    if !unchanged && content.contains(text) {
                        found = true;
                        break;
                    }
                }
            }
        }
    }
    CodeAgentBenchmarkCheck {
        passed: found,
        detail: format!("no new or changed test names {text}"),
    }
}

fn all_of(checks: &[CodeAgentBenchmarkCheck]) -> CodeAgentBenchmarkCheck {
    let failed: Vec<&str> = checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| c.detail.as_str())
        .collect();
    CodeAgentBenchmarkCheck {
        passed: failed.is_empty(),
        detail: failed.join(" | "),
    }
}

fn last_lines(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(6);
    let joined = lines[start..].join(" / ");
    if joined.len() > 600 {
        let mut idx = joined.len() - 600;
        while idx < joined.len() && !joined.is_char_boundary(idx) {
            idx += 1;
        }
        joined[idx..].to_string()
    } else {
        joined
    }
}

async fn run_node(args: &[String], cwd: &Path) -> (i32, String) {
    let node_bin = std::env::var("NODE").unwrap_or_else(|_| "node".to_string());
    let mut cmd = tokio::process::Command::new(node_bin);
    cmd.args(args)
        .current_dir(cwd)
        .env("CI", "true")
        .env("NODE_OPTIONS", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = match tokio::time::timeout(CHECK_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return (1, format!("Failed spawning node: {e}")),
        Err(_) => return (1, "Check timed out".to_string()),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").trim().to_string();
    let trimmed = if combined.len() > 2000 {
        let mut idx = combined.len() - 2000;
        while idx < combined.len() && !combined.is_char_boundary(idx) {
            idx += 1;
        }
        combined[idx..].to_string()
    } else {
        combined
    };
    let code = output.status.code().unwrap_or(1);
    (code, trimmed)
}

async fn run_hidden_check(repo_path: &Path, script: &str) -> CodeAgentBenchmarkCheck {
    let Ok(dir) = tempfile::Builder::new()
        .prefix("oneuptime-code-benchmark-check-")
        .tempdir()
    else {
        return CodeAgentBenchmarkCheck {
            passed: false,
            detail: "Failed creating temp dir for hidden check".to_string(),
        };
    };
    let check_file = dir.path().join("check.js");
    let repo_json = serde_json::to_string(&repo_path.display().to_string()).unwrap_or_default();
    let full_script = format!(
        "const REPOSITORY = {repo_json};\nconst path = require(\"path\");\nconst assert = require(\"assert\");\nconst load = (relative) => {{\n  const full = path.join(REPOSITORY, relative);\n  delete require.cache[require.resolve(full)];\n  return require(full);\n}};\n{script}\n"
    );
    if let Err(e) = std::fs::write(&check_file, full_script) {
        return CodeAgentBenchmarkCheck {
            passed: false,
            detail: format!("Failed writing check script: {e}"),
        };
    }

    let (code, output) = run_node(&[check_file.display().to_string()], repo_path).await;
    CodeAgentBenchmarkCheck {
        passed: code == 0,
        detail: if code == 0 {
            String::new()
        } else {
            last_lines(&output)
        },
    }
}

async fn run_repository_tests(repo_path: &Path) -> CodeAgentBenchmarkCheck {
    // Pass no directory argument: Node 22 treats positional `--test` arguments as globs/files
    // (failing on `test/` with `Cannot find module '.../test'`), whereas bare `node --test`
    // discovers `test/**/*.js` and `*.test.js` uniformly across Node 18 through 26+.
    let args = vec!["--test".to_string()];
    let (code, output) = run_node(&args, repo_path).await;
    CodeAgentBenchmarkCheck {
        passed: code == 0,
        detail: if code == 0 {
            String::new()
        } else {
            format!("npm test failed: {}", last_lines(&output))
        },
    }
}

/// Usage metrics accumulated by [`CodeAgentBenchmarkServer`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeAgentBenchmarkUsage {
    /// Model completion rounds.
    pub model_calls: usize,
    /// Tool calls requested by tool name.
    pub tool_calls: BTreeMap<String, usize>,
    /// Prompt tokens consumed.
    pub prompt_tokens: u64,
    /// Completion tokens consumed.
    pub completion_tokens: u64,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Whether the last call came after the task time limit (tools stripped).
    pub answered_after_time_limit: bool,
}

/// Direct-model [`CodeAgentServer`] implementation for the benchmark (`CodeAgentBenchmarkServer`).
#[derive(Debug)]
pub struct CodeAgentBenchmarkServer {
    model: Arc<dyn LlmCompletionBackend>,
    options: PinnedModelOptions,
    time_limit_in_minutes: u64,
    command_time_limit_in_minutes: Option<u64>,
    started_at_ms: i64,
    usage: Mutex<CodeAgentBenchmarkUsage>,
}

impl CodeAgentBenchmarkServer {
    /// Creates a new benchmark server enforcing `time_limit_in_minutes` and
    /// `command_time_limit_in_minutes`.
    pub fn new(
        model: Arc<dyn LlmCompletionBackend>,
        options: PinnedModelOptions,
        time_limit_in_minutes: u64,
        command_time_limit_in_minutes: Option<u64>,
    ) -> Self {
        Self {
            model,
            options,
            time_limit_in_minutes,
            command_time_limit_in_minutes,
            started_at_ms: now_epoch_ms(),
            usage: Mutex::new(CodeAgentBenchmarkUsage::default()),
        }
    }

    /// Snapshot of recorded model/tool/token usage.
    pub fn usage(&self) -> CodeAgentBenchmarkUsage {
        self.usage.lock().clone()
    }

    /// Current [`CodeAgentRunLimits`] snapshot (used to match stop notes).
    pub fn run_limits(&self) -> CodeAgentRunLimits {
        let usage = self.usage.lock();
        let deadline_ms = self
            .started_at_ms
            .saturating_add((self.time_limit_in_minutes as i64).saturating_mul(60_000));
        let left_ms = deadline_ms.saturating_sub(now_epoch_ms()).max(0) as u64;
        CodeAgentRunLimits {
            max_model_calls: None,
            max_tool_calls: None,
            max_tokens: None,
            time_limit_in_minutes: Some(self.time_limit_in_minutes),
            time_limit_source: Some("Project".to_string()),
            command_time_limit_in_minutes: self.command_time_limit_in_minutes,
            time_left_ms: Some(left_ms),
            model_calls_used: usage.model_calls as u64,
            tokens_used: usage.total_tokens,
            last_call_tokens: 0,
        }
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn convert_to_ai_messages(messages: &[LlmMessage]) -> Vec<LLMMessage> {
    messages
        .iter()
        .map(|m| {
            let role = match m.role.as_str() {
                "system" => MessageRole::System,
                "assistant" => MessageRole::Assistant,
                "tool" => MessageRole::Tool,
                _ => MessageRole::User,
            };
            let tool_calls = if m.tool_calls.is_empty() {
                None
            } else {
                Some(
                    m.tool_calls
                        .iter()
                        .map(|tc| AiToolCall {
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: tc.arguments.as_object().cloned().unwrap_or_default(),
                            arguments_parse_error: None,
                        })
                        .collect(),
                )
            };
            LLMMessage {
                role,
                content: m.content.clone(),
                tool_calls,
                tool_call_id: m.tool_call_id.clone(),
            }
        })
        .collect()
}

fn convert_to_ai_tools(tools: &[LlmToolDefinition]) -> Option<Vec<AiToolDefinition>> {
    if tools.is_empty() {
        return None;
    }
    Some(
        tools
            .iter()
            .map(|t| AiToolDefinition {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.parameters.clone(),
            })
            .collect(),
    )
}

#[async_trait]
impl CodeAgentServer for CodeAgentBenchmarkServer {
    async fn llm_completion(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.llm_completion_within(task_id, messages, tools, LlmCallOptions::default())
            .await
    }

    async fn llm_completion_within(
        &self,
        _task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
        options: LlmCallOptions,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        let now_ms = now_epoch_ms();
        let deadline_ms = self
            .started_at_ms
            .saturating_add((self.time_limit_in_minutes as i64).saturating_mul(60_000));

        if now_ms >= deadline_ms.saturating_add(CODE_AGENT_ANSWER_GRACE_MS) {
            return Err(CodeAgentError::ModelCall(ModelCallFailure {
                message: format!(
                    "This run reached its time limit of {} minutes.",
                    self.time_limit_in_minutes
                ),
                status: Some(400),
                failure_kind: None,
                timed_out: false,
            }));
        }

        let without_tools = now_ms >= deadline_ms;
        let max_tokens = options
            .max_tokens
            .filter(|&m| m > 0)
            .and_then(|m| u32::try_from(m).ok())
            .map_or(MAX_TOKENS_PER_COMPLETION_CALL, |m| {
                m.min(MAX_TOKENS_PER_COMPLETION_CALL)
            });

        let req = LLMCompletionRequest {
            project_id: None,
            messages: convert_to_ai_messages(messages),
            temperature: None,
            max_tokens: Some(max_tokens),
            additional_params: None,
            tools: if without_tools {
                None
            } else {
                convert_to_ai_tools(tools)
            },
            request_timeout_in_ms: options.timeout.map(|d| d.as_millis() as u64),
            request_retries: None,
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: self.options.to_provider_config(),
        };

        let reply = self.model.complete(&req).await.map_err(|err| {
            CodeAgentError::ModelCall(ModelCallFailure {
                message: err.to_string(),
                status: None,
                failure_kind: None,
                timed_out: err.to_string().to_lowercase().contains("timed out"),
            })
        })?;

        let tool_calls: Vec<LlmToolCall> = if without_tools {
            Vec::new()
        } else {
            reply
                .tool_calls
                .unwrap_or_default()
                .into_iter()
                .map(|tc| LlmToolCall {
                    id: tc.id,
                    name: tc.name,
                    arguments: Value::Object(tc.arguments),
                })
                .collect()
        };

        let (prompt_tokens, completion_tokens, call_tokens) = match &reply.usage {
            Some(u) => {
                let total = if u.total_tokens > 0 {
                    u.total_tokens
                } else {
                    u.prompt_tokens.saturating_add(u.completion_tokens)
                };
                (u.prompt_tokens, u.completion_tokens, total)
            }
            None => (0, 0, 0),
        };

        let (model_calls_used, tokens_used) = {
            let mut usage = self.usage.lock();
            usage.model_calls += 1;
            usage.prompt_tokens = usage.prompt_tokens.saturating_add(prompt_tokens);
            usage.completion_tokens = usage.completion_tokens.saturating_add(completion_tokens);
            usage.total_tokens = usage.total_tokens.saturating_add(call_tokens);
            usage.answered_after_time_limit = without_tools;
            for tc in &tool_calls {
                *usage.tool_calls.entry(tc.name.clone()).or_insert(0) += 1;
            }
            (usage.model_calls as u64, usage.total_tokens)
        };

        let time_left_ms = deadline_ms.saturating_sub(now_epoch_ms()).max(0) as u64;
        let mut limits_obj = Map::new();
        limits_obj.insert(
            "timeLimitInMinutes".to_string(),
            json!(self.time_limit_in_minutes),
        );
        limits_obj.insert("timeLimitSource".to_string(), json!("Project"));
        if let Some(cmd_limit) = self.command_time_limit_in_minutes {
            limits_obj.insert("commandTimeLimitInMinutes".to_string(), json!(cmd_limit));
        }
        limits_obj.insert("timeLeftMs".to_string(), json!(time_left_ms));
        limits_obj.insert("modelCallsUsed".to_string(), json!(model_calls_used));
        limits_obj.insert("tokensUsed".to_string(), json!(tokens_used));
        limits_obj.insert("lastCallTokens".to_string(), json!(call_tokens));

        let ctx_window = context_window_tokens(
            Some(llm_type_name(self.options.llm_type)),
            reply
                .model_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(self.options.model_name.as_deref()),
            None,
        );

        Ok(LlmCompletionResponse {
            content: reply.content,
            tool_calls,
            limits: Some(Value::Object(limits_obj)),
            context_window_tokens: ctx_window,
        })
    }

    async fn open_pull_request(
        &self,
        _req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        Err(CodeAgentError::BackendError(
            "The benchmark does not open pull requests.".to_string(),
        ))
    }
}

/// One row of the code agent benchmark results (`CodeAgentBenchmarkRow`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeAgentBenchmarkRow {
    /// Task id.
    pub task_id: String,
    /// Task shape label.
    pub shape: CodeAgentBenchmarkShape,
    /// Whether every hidden & repository check passed.
    pub passed: bool,
    /// How the run ended.
    pub ending: CodeAgentBenchmarkEnding,
    /// Model calls made.
    pub rounds: usize,
    /// Tool call counts by tool name.
    pub tool_calls: BTreeMap<String, usize>,
    /// Prompt tokens consumed.
    pub prompt_tokens: u64,
    /// Completion tokens consumed.
    pub completion_tokens: u64,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Elapsed wall-clock seconds.
    pub duration_seconds: u64,
    /// Check failure message (empty when passed).
    pub check_detail: String,
    /// Agent error message (`None` when agent completed without error).
    pub error: Option<String>,
    /// Agent final summary text.
    pub summary: String,
}

/// Summary across all executed code agent benchmark tasks (`CodeAgentBenchmarkSummary`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeAgentBenchmarkSummary {
    /// Tasks run.
    pub task_count: usize,
    /// Tasks whose checks passed.
    pub passed_count: usize,
    /// Counts per ending label.
    pub endings: BTreeMap<String, usize>,
    /// Total model rounds.
    pub rounds: usize,
    /// Total tool calls.
    pub tool_calls: usize,
    /// Total tokens.
    pub total_tokens: u64,
    /// Total duration seconds.
    pub duration_seconds: u64,
}

/// Code agent benchmark runner and reporter (`CodeAgentBenchmark`).
#[derive(Debug)]
pub struct CodeAgentBenchmark;

impl CodeAgentBenchmark {
    /// Materializes `task`'s repository in a new temporary directory and initializes a clean git
    /// commit on branch `main`.
    pub fn prepare_repository(task: &CodeAgentBenchmarkTask) -> Result<PathBuf, String> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("oneuptime-code-benchmark-{}-", task.id))
            .tempdir()
            .map_err(|e| format!("Failed creating temp repo dir: {e}"))?
            .keep();
        let canonical = std::fs::canonicalize(&dir).unwrap_or(dir);

        for (rel, content) in task.files() {
            let full = canonical.join(&rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating dir for {rel}: {e}"))?;
            }
            std::fs::write(&full, content).map_err(|e| format!("Failed writing {rel}: {e}"))?;
        }

        let run_git = |args: &[&str]| -> Result<(), String> {
            let status = Command::new("git")
                .args(args)
                .current_dir(&canonical)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| format!("Failed running git {}: {e}", args.join(" ")))?;
            if !status.success() {
                return Err(format!("git {} exited with {status}", args.join(" ")));
            }
            Ok(())
        };

        run_git(&["init", "-q", "-b", "main", "."])?;
        run_git(&["config", "user.email", "benchmark@oneuptime.com"])?;
        run_git(&["config", "user.name", "OneUptime Benchmark"])?;
        run_git(&["config", "commit.gpgsign", "false"])?;
        run_git(&["add", "-A"])?;
        run_git(&["commit", "-q", "-m", "The repository as the task finds it"])?;

        Ok(canonical)
    }

    /// Runs a single task end to end through [`InHouseCodeAgent`] and executes its hidden checks.
    pub async fn run_task(
        task: &CodeAgentBenchmarkTask,
        model: Arc<dyn LlmCompletionBackend>,
        options: PinnedModelOptions,
        time_limit_in_minutes: u64,
        command_time_limit_in_minutes: Option<u64>,
        keep_repository: bool,
    ) -> Result<CodeAgentBenchmarkRow, String> {
        let repo_path = Self::prepare_repository(task)?;
        let copy = WorkingCopy::open(&repo_path)
            .await
            .map_err(|error| error.to_string())?;
        let server = Arc::new(CodeAgentBenchmarkServer::new(
            model,
            options,
            time_limit_in_minutes,
            command_time_limit_in_minutes,
        ));
        let sandbox = RunnerSandboxDriver::new(RunnerSandboxConfig {
            mode: SandboxRuntimeMode::Host,
            require_isolated_sandbox: false,
            ..RunnerSandboxConfig::default()
        });
        let agent =
            InHouseCodeAgent::new(server.clone(), sandbox, Arc::new(SecretRedactor::default()));

        let ctx = CodeFixTaskContext {
            task_id: format!("benchmark-{}", task.id),
            task_type: match task.shape {
                CodeAgentBenchmarkShape::TelemetryLeak => {
                    CodeFixTaskType::FixSensitiveDataInTelemetry
                }
                _ => CodeFixTaskType::FixException,
            },
            code_repository_id: format!("benchmark-repo-{}", task.id),
            base_branch: "main".to_string(),
            subject_title: task.title.clone(),
            analysis_markdown: task.prompt.clone(),
            subject_is_private: false,
            memory_brief: None,
            setup_command: None,
            build_command: None,
            test_command: None,
        };

        let started = Instant::now();
        let agent_result = agent.run_with_prompt(&ctx, &copy, &task.prompt).await;
        let duration_seconds = started.elapsed().as_secs_f64().round() as u64;
        let check = task.check(&repo_path).await;
        let usage = server.usage();
        let limits = server.run_limits();

        if !keep_repository {
            let _ = std::fs::remove_dir_all(&repo_path);
        }

        let (ending, summary, error) = Self::classify_outcome(&agent_result, &limits);
        Ok(CodeAgentBenchmarkRow {
            task_id: task.id.clone(),
            shape: task.shape,
            passed: check.passed,
            ending,
            rounds: usage.model_calls,
            tool_calls: usage.tool_calls,
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            duration_seconds,
            check_detail: if check.passed {
                String::new()
            } else {
                check.detail
            },
            error,
            summary,
        })
    }

    fn classify_outcome(
        result: &Result<CodeAgentRunOutcome, CodeAgentError>,
        limits: &CodeAgentRunLimits,
    ) -> (CodeAgentBenchmarkEnding, String, Option<String>) {
        match result {
            Err(err) => (
                CodeAgentBenchmarkEnding::Error,
                String::new(),
                Some(err.to_string()),
            ),
            Ok(outcome) => {
                let loop_note = limits.stop_note(RunStopReason::Loop);
                let time_note = limits.stop_note(RunStopReason::TimeLimit);
                let ending =
                    if outcome.stopped_by_loop_detector || outcome.summary.contains(&loop_note) {
                        CodeAgentBenchmarkEnding::LoopStop
                    } else if outcome.summary.contains(&time_note) {
                        CodeAgentBenchmarkEnding::TimeLimit
                    } else {
                        CodeAgentBenchmarkEnding::Answer
                    };
                (ending, outcome.summary.clone(), None)
            }
        }
    }

    /// Aggregates rows into a [`CodeAgentBenchmarkSummary`].
    pub fn summarize(rows: &[CodeAgentBenchmarkRow]) -> CodeAgentBenchmarkSummary {
        let mut endings: BTreeMap<String, usize> = BTreeMap::new();
        let mut passed_count = 0usize;
        let mut rounds = 0usize;
        let mut tool_calls = 0usize;
        let mut total_tokens = 0u64;
        let mut duration_seconds = 0u64;

        for row in rows {
            *endings.entry(row.ending.as_str().to_string()).or_insert(0) += 1;
            if row.passed {
                passed_count += 1;
            }
            rounds += row.rounds;
            tool_calls += row.tool_calls.values().sum::<usize>();
            total_tokens = total_tokens.saturating_add(row.total_tokens);
            duration_seconds = duration_seconds.saturating_add(row.duration_seconds);
        }

        CodeAgentBenchmarkSummary {
            task_count: rows.len(),
            passed_count,
            endings,
            rounds,
            tool_calls,
            total_tokens,
            duration_seconds,
        }
    }

    /// Formats the Markdown results table (`formatTable`).
    pub fn format_table(rows: &[CodeAgentBenchmarkRow]) -> Vec<String> {
        let mut lines = vec![
            "| Task | Shape | Check | Ended | Rounds | Tool calls | Tokens | Time |".to_string(),
            "| --- | --- | --- | --- | --- | --- | --- | --- |".to_string(),
        ];
        for row in rows {
            lines.push(format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                row.task_id,
                row.shape.as_str(),
                if row.passed { "passed" } else { "failed" },
                row.ending.as_str(),
                row.rounds,
                Self::describe_tool_calls(row),
                format_with_commas(row.total_tokens),
                Self::describe_duration(row.duration_seconds)
            ));
        }
        lines
    }

    /// Formats tool calls ordered by descending count (`"12 (read_file 6, edit_file 3)"`).
    pub fn describe_tool_calls(row: &CodeAgentBenchmarkRow) -> String {
        let mut entries: Vec<(&String, &usize)> = row.tool_calls.iter().collect();
        entries.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        if entries.is_empty() {
            return "0".to_string();
        }
        let total: usize = row.tool_calls.values().sum();
        let parts: Vec<String> = entries
            .into_iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        format!("{total} ({})", parts.join(", "))
    }

    /// Formats seconds as `"42s"` or `"2m 05s"`.
    pub fn describe_duration(seconds: u64) -> String {
        if seconds < 60 {
            format!("{seconds}s")
        } else {
            format!("{}m {:02}s", seconds / 60, seconds % 60)
        }
    }
}

/// Whether the CLI has either an API key or a local provider (`hasModelToCall`).
pub fn has_model_to_call(argv: &[String], env: &EvalEnvironment) -> bool {
    if env
        .get(MODEL_API_KEY_ENV)
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    let Some(llm_type_str) = get_arg_value(argv, "llm-type") else {
        return false;
    };
    match parse_llm_type(&llm_type_str) {
        Ok(ty) => !needs_api_key(ty),
        // Unknown type is a usage error, let read_model_options report it.
        Err(_) => true,
    }
}

/// Selects tasks named by `--task=<id>[,<id>]` (`pickTasks`).
pub fn pick_tasks(
    argv: &[String],
    all_tasks: &[CodeAgentBenchmarkTask],
) -> Result<Vec<CodeAgentBenchmarkTask>, EvalUsageError> {
    let ids = parse_csv_arg(argv, "task");
    if ids.is_empty() {
        return Ok(all_tasks.to_vec());
    }
    let unknown: Vec<String> = ids
        .iter()
        .filter(|id| !all_tasks.iter().any(|t| &t.id == *id))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(EvalUsageError(format!(
            "Unknown task(s): {}. Run with --list to see them.",
            unknown.join(", ")
        )));
    }
    Ok(all_tasks
        .iter()
        .filter(|t| ids.iter().any(|id| id == &t.id))
        .cloned()
        .collect())
}

/// Error returned by [`run_code_agent_cli`].
#[derive(Debug)]
pub enum CodeAgentCliError {
    /// Usage error printed without stack trace.
    Usage(EvalUsageError),
    /// Runtime error.
    Runtime(String),
}

/// CLI entrypoint for `oneuptime-ai-eval code-agent` (`npm run ai-code-agent-benchmark`).
pub async fn run_code_agent_cli(
    argv: &[String],
    env: &EvalEnvironment,
    output_path: &Path,
) -> Result<i32, CodeAgentCliError> {
    let all_tasks = load_code_agent_tasks().map_err(CodeAgentCliError::Runtime)?;

    if has_flag(argv, "list") {
        for task in &all_tasks {
            println!("{:<30} {:<24} {}", task.id, task.shape.as_str(), task.title);
        }
        return Ok(0);
    }

    if !has_model_to_call(argv, env) {
        if has_flag(argv, "require-key") {
            return Err(CodeAgentCliError::Usage(EvalUsageError(
                NO_KEY_MESSAGE.to_string(),
            )));
        }
        println!("Skipped. {NO_KEY_MESSAGE}");
        return Ok(0);
    }

    let model_opts = read_model_options(argv, env).map_err(CodeAgentCliError::Usage)?;
    let tasks = pick_tasks(argv, &all_tasks).map_err(CodeAgentCliError::Usage)?;
    let time_limit_in_minutes = read_whole_number(
        argv,
        "time-limit",
        MIN_AI_RUN_TIME_LIMIT_IN_MINUTES,
        MAX_AI_RUN_TIME_LIMIT_IN_MINUTES,
        Some(DEFAULT_BENCHMARK_TIME_LIMIT_IN_MINUTES),
    )
    .map_err(CodeAgentCliError::Usage)?
    .unwrap_or(DEFAULT_BENCHMARK_TIME_LIMIT_IN_MINUTES) as u64;

    let command_time_limit_in_minutes = read_whole_number(
        argv,
        "command-time-limit",
        MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
        MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES as usize,
        None,
    )
    .map_err(CodeAgentCliError::Usage)?
    .map(|v| v as u64);

    let fail_under = read_whole_number(argv, "fail-under", 0, tasks.len(), None)
        .map_err(CodeAgentCliError::Usage)?;
    let keep_repositories = has_flag(argv, "keep-repositories");

    let model_backend = create_pinned_model(model_opts.clone());
    let model_desc = describe_model_options(&model_opts);

    println!();
    println!("Running {} task(s) with {model_desc}...", tasks.len());

    let mut rows = Vec::with_capacity(tasks.len());
    for task in &tasks {
        let row = CodeAgentBenchmark::run_task(
            task,
            model_backend.clone(),
            model_opts.clone(),
            time_limit_in_minutes,
            command_time_limit_in_minutes,
            keep_repositories,
        )
        .await
        .map_err(CodeAgentCliError::Runtime)?;

        let status = if row.passed {
            "passed".to_string()
        } else if row.check_detail.is_empty() {
            "failed".to_string()
        } else {
            format!("failed ({})", row.check_detail)
        };
        let err_suffix = row
            .error
            .as_deref()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default();
        println!(
            "  [{}/{}] {}: {status}, ended by {}{err_suffix}",
            rows.len() + 1,
            tasks.len(),
            task.id,
            row.ending.as_str()
        );
        rows.push(row);
    }

    let json_text = serde_json::to_string_pretty(&rows)
        .map_err(|e| CodeAgentCliError::Runtime(format!("Failed serializing rows: {e}")))?;
    std::fs::write(output_path, json_text).map_err(|e| {
        CodeAgentCliError::Runtime(format!(
            "Failed writing results to {}: {e}",
            output_path.display()
        ))
    })?;

    let summary = CodeAgentBenchmark::summarize(&rows);
    let endings_desc: Vec<String> = summary
        .endings
        .iter()
        .map(|(k, v)| format!("{v} {k}"))
        .collect();

    println!();
    println!("Code agent benchmark - customer-shaped tasks with checks");
    println!("================================================================================");
    println!(
        "Model: {model_desc}   time limit: {time_limit_in_minutes} minutes a task   command time limit: {} minutes",
        command_time_limit_in_minutes.unwrap_or(DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES)
    );
    println!();
    for line in CodeAgentBenchmark::format_table(&rows) {
        println!("{line}");
    }
    println!();
    println!(
        "Passed {} of {}. Ended: {}. {} rounds, {} tool calls, {} tokens, {}.",
        summary.passed_count,
        summary.task_count,
        endings_desc.join(", "),
        summary.rounds,
        summary.tool_calls,
        format_with_commas(summary.total_tokens),
        CodeAgentBenchmark::describe_duration(summary.duration_seconds)
    );
    println!(
        "Every row, with the agent's summary and what a failed check said, is in {}.",
        output_path.display()
    );
    println!();

    if let Some(min_pass) = fail_under {
        if summary.passed_count < min_pass {
            println!(
                "Fewer tasks passed ({}) than --fail-under={min_pass}.",
                summary.passed_count
            );
            return Ok(1);
        }
    }

    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXED_DISCOUNT: &str =
        "  return totalCents - Math.round((totalCents * percentOff) / 100);";
    const FIXED_ATTEMPTS: &str = "  for (let attempt = 1; attempt <= maxAttempts; attempt++) {";

    fn rewrite_file(repo_path: &Path, relative: &str, from: &str, to: &str) -> Result<(), String> {
        let full = repo_path.join(relative);
        let text = std::fs::read_to_string(&full)
            .map_err(|e| format!("Failed reading {relative}: {e}"))?;
        if !text.contains(from) {
            return Err(format!(
                "{relative} no longer holds the text the fix replaces."
            ));
        }
        std::fs::write(&full, text.replacen(from, to, 1))
            .map_err(|e| format!("Failed writing {relative}: {e}"))
    }

    impl CodeAgentBenchmarkTask {
        /// Applies the known-good human fix to `repo_path` (used by unit tests to prove every check
        /// fails before the fix and passes after).
        fn solve(&self, repo_path: &Path) -> Result<(), String> {
            match &self.kind {
                TaskKind::LongFile => rewrite_file(
                    repo_path,
                    "src/billing.js",
                    BUGGY_DISCOUNT,
                    FIXED_DISCOUNT,
                ),
                TaskKind::FailingTest => rewrite_file(
                    repo_path,
                    "src/slugify.js",
                    BUGGY_SLUGIFY,
                    "  return String(title)\n    .normalize(\"NFKD\")\n    .replace(/[\\u0300-\\u036f]/g, \"\")\n    .trim()\n    .toLowerCase()\n    .replace(/[^a-z0-9]+/g, \"-\")\n    .replace(/^-+|-+$/g, \"\");",
                ),
                TaskKind::ManyFiles => {
                    for &(rel, from) in MANY_FILES_READERS {
                        rewrite_file(
                            repo_path,
                            rel,
                            from,
                            &from.replace("fullName", "displayName"),
                        )?;
                    }
                    Ok(())
                }
                TaskKind::SlowTests => rewrite_file(
                    repo_path,
                    "src/retryQueue.js",
                    BUGGY_ATTEMPTS,
                    FIXED_ATTEMPTS,
                ),
                TaskKind::TelemetryLeak(eval_case) => {
                    for (rel, content) in &eval_case.solution {
                        let full = repo_path.join(rel);
                        if let Some(parent) = full.parent() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| format!("Failed creating dir for {rel}: {e}"))?;
                        }
                        std::fs::write(&full, content)
                            .map_err(|e| format!("Failed writing solution {rel}: {e}"))?;
                    }
                    Ok(())
                }
            }
        }
    }

    #[tokio::test]
    async fn every_task_fails_before_solve_and_passes_after_solve() {
        let tasks = load_code_agent_tasks().unwrap_or_default();
        assert_eq!(tasks.len(), 6);

        for task in &tasks {
            let repo = CodeAgentBenchmark::prepare_repository(task);
            assert!(repo.is_ok(), "prepare_repository failed for {}", task.id);
            let Ok(repo_path) = repo else { continue };

            let before = task.check(&repo_path).await;
            assert!(
                !before.passed,
                "task {} check unexpectedly passed BEFORE solve",
                task.id
            );

            let solved = task.solve(&repo_path);
            assert!(solved.is_ok(), "solve failed for {}: {:?}", task.id, solved);

            let after = task.check(&repo_path).await;
            assert!(
                after.passed,
                "task {} check failed AFTER solve: {}",
                task.id, after.detail
            );

            let _ = std::fs::remove_dir_all(&repo_path);
        }
    }

    #[test]
    fn telemetry_leak_prompts_never_contain_raw_sensitive_values() {
        let cases = load_telemetry_leak_eval_set().unwrap_or_default();
        assert_eq!(cases.len(), 8);
        for eval_case in &cases {
            let prompt = build_telemetry_leak_eval_request(eval_case);
            assert!(
                !prompt.trim().is_empty(),
                "empty telemetry leak prompt for {}",
                eval_case.id
            );
            for finding in &eval_case.findings {
                for raw in &finding.values {
                    assert!(
                        !prompt.contains(raw),
                        "raw value {raw:?} leaked into prompt for {}",
                        eval_case.id
                    );
                }
            }
        }
    }

    #[test]
    fn billing_file_is_around_two_thousand_lines() {
        let file = billing_file();
        let count = file.text.lines().count();
        assert!(
            count > 1_900 && count < 2_200,
            "expected ~2,000 lines, got {count}"
        );
    }

    #[test]
    fn skip_behavior_respects_key_and_local_providers() {
        let empty = EvalEnvironment::new();
        assert!(!has_model_to_call(&[], &empty));
        assert!(has_model_to_call(
            &["--llm-type=Ollama".to_string()],
            &empty
        ));
        assert!(has_model_to_call(
            &["--llm-type=OpenAICompatible".to_string()],
            &empty
        ));
        assert!(!has_model_to_call(
            &["--llm-type=OpenAI".to_string()],
            &empty
        ));
    }

    #[test]
    fn writes_no_secret_whole_in_embedded_dataset() -> Result<(), String> {
        let key = fake_stripe_live_key();
        assert!(key.starts_with(&["sk", "live", ""].join("_")));
        assert!(
            !TELEMETRY_LEAK_EVAL_SET_JSON.contains(&key),
            "embedded telemetry leak JSON must never store the synthetic key whole"
        );
        let cases = load_telemetry_leak_eval_set()?;
        let serialized = serde_json::to_string(&cases).map_err(|e| e.to_string())?;
        assert!(
            serialized.contains(&key),
            "loaded telemetry leak cases should hydrate the synthetic key at runtime"
        );
        Ok(())
    }

    #[test]
    fn benchmark_tasks_use_node_22_compatible_test_script() -> Result<(), String> {
        for task in load_code_agent_tasks()? {
            let files = task.files();
            if let Some(pkg) = files.get("package.json") {
                assert!(
                    !pkg.contains("node --test test/"),
                    "task {} package.json must not pass directory `test/` to `node --test` (fails on Node 22): {pkg}",
                    task.id
                );
                assert!(
                    pkg.contains("\"test\": \"node --test\""),
                    "task {} package.json must invoke bare `node --test`: {pkg}",
                    task.id
                );
            }
        }
        Ok(())
    }
}
