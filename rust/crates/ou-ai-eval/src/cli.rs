//! Shared command-line parsing for all OneUptime AI evals (Node's `EvalCommandLine.ts` and
//! `BenchmarkCommandLine.ts`).
//!
//! Every eval reads API keys ONLY from environment variables (`AI_EVAL_LLM_API_KEY`,
//! `AI_EVAL_JUDGE_API_KEY`, or `GLOBAL_LLM_PROVIDER_API_KEY` for the fast-model global fallback)
//! and refuses `--api-key`, `--apikey`, `--key`, `--judge-api-key`, `--judge-apikey`, and
//! `--judge-key` before calling anything, so secrets never sit in shell history or process lists.

use std::collections::BTreeMap;
use std::fmt;

use ou_ai::llm::LlmType;
use serde::{Deserialize, Serialize};

use crate::model::PinnedModelOptions;

/// Environment variable holding the model under test's API key.
pub const MODEL_API_KEY_ENV: &str = "AI_EVAL_LLM_API_KEY";
/// Environment variable holding an optional base URL for the model under test.
pub const MODEL_BASE_URL_ENV: &str = "AI_EVAL_LLM_BASE_URL";
/// Environment variable holding the judge model's API key.
pub const JUDGE_API_KEY_ENV: &str = "AI_EVAL_JUDGE_API_KEY";
/// Environment variable holding an optional base URL for the judge model.
pub const JUDGE_BASE_URL_ENV: &str = "AI_EVAL_JUDGE_BASE_URL";

/// Maximum `--repeat` count (Node's `MAX_BENCHMARK_REPEAT`).
pub const MAX_BENCHMARK_REPEAT: usize = 10;

/// Arguments that would put an API key on the command line (always refused).
const KEY_ARGUMENTS: &[&str] = &[
    "api-key",
    "apikey",
    "key",
    "judge-api-key",
    "judge-apikey",
    "judge-key",
];

/// Every supported `LlmType`, in Node's exact display order.
pub const ALL_LLM_TYPES: &[(LlmType, &str)] = &[
    (LlmType::OpenAI, "OpenAI"),
    (LlmType::AzureOpenAI, "AzureOpenAI"),
    (LlmType::Anthropic, "Anthropic"),
    (LlmType::Groq, "Groq"),
    (LlmType::Mistral, "Mistral"),
    (LlmType::Ollama, "Ollama"),
    (LlmType::OpenAICompatible, "OpenAICompatible"),
];

/// Environment key-value lookup passed into option parsers (pure for tests).
pub type EvalEnvironment = BTreeMap<String, String>;

/// Collects the current process environment into an [`EvalEnvironment`].
pub fn process_env() -> EvalEnvironment {
    std::env::vars().collect()
}

/// A command line the eval cannot run with: CLIs print its message alone, with no stack trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalUsageError(pub String);

impl fmt::Display for EvalUsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EvalUsageError {}

/// Returns the value of `--<name>=<value>`, using the last occurrence when repeated.
pub fn get_arg_value(argv: &[String], name: &str) -> Option<String> {
    let prefix = format!("--{name}=");
    let mut found: Option<String> = None;
    for arg in argv {
        if let Some(rest) = arg.strip_prefix(&prefix) {
            found = Some(rest.to_string());
        }
    }
    found
}

/// Returns whether `--<name>` was passed, either standalone or as `--<name>=...`.
pub fn has_flag(argv: &[String], name: &str) -> bool {
    let exact = format!("--{name}");
    let prefix = format!("--{name}=");
    argv.iter()
        .any(|arg| arg == &exact || arg.starts_with(&prefix))
}

/// Refuses any command-line flag that would pass an API key in argv.
pub fn assert_no_key_arguments(argv: &[String]) -> Result<(), EvalUsageError> {
    for &name in KEY_ARGUMENTS {
        if has_flag(argv, name) {
            let variable = if name.starts_with("judge-") {
                JUDGE_API_KEY_ENV
            } else {
                MODEL_API_KEY_ENV
            };
            return Err(EvalUsageError(format!(
                "Pass the API key in the {variable} environment variable, not as --{name}: an argument stays in the shell's history and shows in the process list."
            )));
        }
    }
    Ok(())
}

/// Canonical display name for an [`LlmType`].
pub fn llm_type_name(llm_type: LlmType) -> &'static str {
    for &(ty, name) in ALL_LLM_TYPES {
        if ty == llm_type {
            return name;
        }
    }
    "OpenAI"
}

/// Parses an [`LlmType`] case-insensitively (`EvalCommandLine.parseLlmType`).
pub fn parse_llm_type(value: &str) -> Result<LlmType, EvalUsageError> {
    let wanted = value.trim().to_ascii_lowercase();
    for &(ty, name) in ALL_LLM_TYPES {
        if name.to_ascii_lowercase() == wanted {
            return Ok(ty);
        }
    }
    let allowed: Vec<&str> = ALL_LLM_TYPES.iter().map(|(_, n)| *n).collect();
    Err(EvalUsageError(format!(
        "Unknown LLM type \"{value}\". Use one of: {}.",
        allowed.join(", ")
    )))
}

/// Whether `llm_type` requires an API key (Ollama and OpenAI-compatible self-hosted servers do not).
pub fn needs_api_key(llm_type: LlmType) -> bool {
    !matches!(llm_type, LlmType::Ollama | LlmType::OpenAICompatible)
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Reads the model-under-test options from argv and environment (`readModelOptions`).
pub fn read_model_options(
    argv: &[String],
    env: &EvalEnvironment,
) -> Result<PinnedModelOptions, EvalUsageError> {
    assert_no_key_arguments(argv)?;

    let raw_type = get_arg_value(argv, "llm-type");
    let Some(llm_type_str) = non_empty(raw_type.as_deref()) else {
        let allowed: Vec<&str> = ALL_LLM_TYPES.iter().map(|(_, n)| *n).collect();
        return Err(EvalUsageError(format!(
            "Name the model to run with --llm-type=<{}> (and --model=<name>), with its key in {MODEL_API_KEY_ENV}.",
            allowed.join("|")
        )));
    };

    let model_name = get_arg_value(argv, "model");
    let base_url = get_arg_value(argv, "base-url");

    Ok(PinnedModelOptions {
        llm_type: parse_llm_type(&llm_type_str)?,
        model_name: non_empty(model_name.as_deref()),
        base_url: non_empty(base_url.as_deref())
            .or_else(|| non_empty(env.get(MODEL_BASE_URL_ENV).map(String::as_str))),
        api_key: non_empty(env.get(MODEL_API_KEY_ENV).map(String::as_str)),
        request_timeout_in_seconds: None,
    })
}

/// Reads optional separate judge model options (`readJudgeOptions`).
pub fn read_judge_options(
    argv: &[String],
    env: &EvalEnvironment,
) -> Result<Option<PinnedModelOptions>, EvalUsageError> {
    assert_no_key_arguments(argv)?;

    let raw_type = get_arg_value(argv, "judge-llm-type");
    let judge_model = get_arg_value(argv, "judge-model");
    let judge_base_url = get_arg_value(argv, "judge-base-url");

    let Some(llm_type_str) = non_empty(raw_type.as_deref()) else {
        if non_empty(judge_model.as_deref()).is_some()
            || non_empty(judge_base_url.as_deref()).is_some()
        {
            return Err(EvalUsageError(
                "--judge-model and --judge-base-url need --judge-llm-type=<type> too.".to_string(),
            ));
        }
        return Ok(None);
    };

    Ok(Some(PinnedModelOptions {
        llm_type: parse_llm_type(&llm_type_str)?,
        model_name: non_empty(judge_model.as_deref()),
        base_url: non_empty(judge_base_url.as_deref())
            .or_else(|| non_empty(env.get(JUDGE_BASE_URL_ENV).map(String::as_str))),
        api_key: non_empty(env.get(JUDGE_API_KEY_ENV).map(String::as_str)),
        request_timeout_in_seconds: None,
    }))
}

/// Formats provider + model without leaking keys or endpoints (`describeModelOptions`).
pub fn describe_model_options(options: &PinnedModelOptions) -> String {
    let provider = llm_type_name(options.llm_type);
    match options.model_name.as_deref() {
        Some(model) if !model.trim().is_empty() => format!("{provider} {model}"),
        _ => format!("{provider} (its default model)"),
    }
}

/// Result of parsing `--persona-file=<path>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonaFileOption {
    /// File path passed on the command line, if any.
    pub persona_file: Option<String>,
    /// Trimmed persona text, if any.
    pub persona: Option<String>,
}

/// Reads an optional draft persona file (`readPersonaFile`).
pub fn read_persona_file(argv: &[String]) -> Result<PersonaFileOption, EvalUsageError> {
    read_persona_file_with(argv, |path| {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    })
}

/// Pure variant of [`read_persona_file`] taking a custom reader for tests.
pub fn read_persona_file_with<F>(
    argv: &[String],
    reader: F,
) -> Result<PersonaFileOption, EvalUsageError>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    let raw = get_arg_value(argv, "persona-file");
    let Some(persona_file) = non_empty(raw.as_deref()) else {
        return Ok(PersonaFileOption::default());
    };

    let text = reader(&persona_file).map_err(|err| {
        EvalUsageError(format!(
            "--persona-file {persona_file} cannot be read: {err}"
        ))
    })?;
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return Err(EvalUsageError(format!(
            "--persona-file {persona_file} is empty."
        )));
    }

    Ok(PersonaFileOption {
        persona_file: Some(persona_file),
        persona: Some(trimmed),
    })
}

/// Parses a positive integer flag `--<name>=<n>`, or returns `fallback`.
pub fn read_positive_integer(
    argv: &[String],
    name: &str,
    fallback: usize,
) -> Result<usize, EvalUsageError> {
    let Some(value) = get_arg_value(argv, name) else {
        return Ok(fallback);
    };
    if !is_digits_only(&value) {
        return Err(EvalUsageError(format!(
            "--{name} must be a positive whole number, got \"{value}\"."
        )));
    }
    let parsed: usize = value.parse().map_err(|_| {
        EvalUsageError(format!(
            "--{name} must be a positive whole number, got \"{value}\"."
        ))
    })?;
    if parsed == 0 {
        return Err(EvalUsageError(format!(
            "--{name} must be a positive whole number, got \"{value}\"."
        )));
    }
    Ok(parsed)
}

/// Parses a whole number within `[min, max]`, or returns `default_value` when absent.
pub fn read_whole_number(
    argv: &[String],
    name: &str,
    min: usize,
    max: usize,
    default_value: Option<usize>,
) -> Result<Option<usize>, EvalUsageError> {
    let Some(value) = get_arg_value(argv, name) else {
        return Ok(default_value);
    };
    if value.trim().is_empty() || !is_digits_only(value.trim()) {
        return Err(EvalUsageError(format!(
            "--{name} must be a whole number from {min} to {max}, got \"{value}\"."
        )));
    }
    let parsed: usize = value.trim().parse().map_err(|_| {
        EvalUsageError(format!(
            "--{name} must be a whole number from {min} to {max}, got \"{value}\"."
        ))
    })?;
    if parsed < min || parsed > max {
        return Err(EvalUsageError(format!(
            "--{name} must be a whole number from {min} to {max}, got \"{value}\"."
        )));
    }
    Ok(Some(parsed))
}

/// Parses `--repeat=<k>` (1 to [`MAX_BENCHMARK_REPEAT`], default 1).
pub fn read_repeat(argv: &[String]) -> Result<usize, EvalUsageError> {
    let Some(value) = get_arg_value(argv, "repeat") else {
        return Ok(1);
    };
    if !is_digits_only(&value) {
        return Err(EvalUsageError(format!(
            "--repeat must be a whole number from 1 to {MAX_BENCHMARK_REPEAT}, got \"{value}\"."
        )));
    }
    let parsed: usize = value.parse().map_err(|_| {
        EvalUsageError(format!(
            "--repeat must be a whole number from 1 to {MAX_BENCHMARK_REPEAT}, got \"{value}\"."
        ))
    })?;
    if !(1..=MAX_BENCHMARK_REPEAT).contains(&parsed) {
        return Err(EvalUsageError(format!(
            "--repeat must be a whole number from 1 to {MAX_BENCHMARK_REPEAT}, got \"{value}\"."
        )));
    }
    Ok(parsed)
}

/// Pass threshold parsed from `--fail-under=<n>|<p>%`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkFailUnder {
    /// Original value as passed (`"8"` or `"60%"`).
    pub given: String,
    /// Minimum number of scenarios/cases that must pass.
    pub required_passed_count: usize,
    /// Percentage if specified as `<p>%`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percentage: Option<f64>,
}

/// Parses `--fail-under=<n>|<p>%` against `scenario_count` (`BenchmarkCommandLine.readFailUnder`).
pub fn read_fail_under(
    argv: &[String],
    scenario_count: usize,
) -> Result<Option<BenchmarkFailUnder>, EvalUsageError> {
    let Some(value) = get_arg_value(argv, "fail-under") else {
        return Ok(None);
    };
    let given = value.trim().to_string();
    let usage = || {
        EvalUsageError(format!(
            "--fail-under must be a whole number of scenarios from 0 to {scenario_count}, or a percentage of them from 0% to 100%, got \"{value}\"."
        ))
    };

    if let Some(pct_str) = given.strip_suffix('%') {
        if !is_non_negative_decimal(pct_str) {
            return Err(usage());
        }
        let percentage: f64 = pct_str.parse().map_err(|_| usage())?;
        if !percentage.is_finite() || percentage > 100.0 {
            return Err(usage());
        }
        return Ok(Some(BenchmarkFailUnder {
            given,
            required_passed_count: required_passed_count_for_percentage(percentage, scenario_count),
            percentage: Some(percentage),
        }));
    }

    if !is_digits_only(&given) {
        return Err(usage());
    }
    let parsed: usize = given.parse().map_err(|_| usage())?;
    if parsed > scenario_count {
        return Err(usage());
    }
    Ok(Some(BenchmarkFailUnder {
        given,
        required_passed_count: parsed,
        percentage: None,
    }))
}

/// Computes how many scenarios a percentage asks to pass, rounded up (`60%` of `13` is `8`).
pub fn required_passed_count_for_percentage(percentage: f64, scenario_count: usize) -> usize {
    let raw = (percentage * (scenario_count as f64)) / 100.0;
    // Rounded to 9 decimal places first so 70% of 10 is 7, not 7.000000000000001 -> 8.
    let exact = (raw * 1e9).round() / 1e9;
    let needed = exact.ceil().max(0.0) as usize;
    needed.min(scenario_count)
}

/// Whether `passed_count` fell below `fail_under`.
pub fn is_under_threshold(passed_count: usize, fail_under: Option<&BenchmarkFailUnder>) -> bool {
    fail_under.is_some_and(|threshold| passed_count < threshold.required_passed_count)
}

/// Parses `--report-markdown=<path>` (`BenchmarkCommandLine.readReportMarkdownPath`).
pub fn read_report_markdown_path(argv: &[String]) -> Result<Option<String>, EvalUsageError> {
    let Some(value) = get_arg_value(argv, "report-markdown") else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(EvalUsageError(
            "--report-markdown needs a file to add the report to, such as --report-markdown=\"$GITHUB_STEP_SUMMARY\"."
                .to_string(),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

/// Splits a comma-separated CLI list (`--scenario=a,b`), trimming empties.
pub fn parse_csv_arg(argv: &[String], name: &str) -> Vec<String> {
    get_arg_value(argv, name)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Formats an integer with US-style thousands commas (`12,345`), matching `toLocaleString("en-US")`.
pub fn format_with_commas(value: u64) -> String {
    let digits = value.to_string();
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(char::from(b));
    }
    out
}

/// Escapes text for a GitHub-flavoured Markdown table cell.
pub fn markdown_table_cell(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    for ch in collapsed.chars() {
        if ch == '\\' || ch == '|' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn is_digits_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_non_negative_decimal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    match s.split_once('.') {
        Some((int_part, frac_part)) => is_digits_only(int_part) && is_digits_only(frac_part),
        None => is_digits_only(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn refuses_every_key_flag_on_command_line() {
        for flag in [
            "--api-key=secret",
            "--apikey=secret",
            "--key=secret",
            "--judge-api-key=secret",
            "--judge-apikey=secret",
            "--judge-key=secret",
        ] {
            let err = assert_no_key_arguments(&args(&[flag]))
                .err()
                .map(|e| e.0)
                .unwrap_or_default();
            assert!(
                err.contains("environment variable"),
                "expected refusal for {flag}, got {err}"
            );
            if flag.starts_with("--judge-") {
                assert!(err.contains(JUDGE_API_KEY_ENV));
            } else {
                assert!(err.contains(MODEL_API_KEY_ENV));
            }
        }
    }

    #[test]
    fn reads_model_and_judge_options_from_args_and_env() {
        let mut env = EvalEnvironment::new();
        env.insert(MODEL_API_KEY_ENV.to_string(), "sk-test".to_string());
        env.insert(
            MODEL_BASE_URL_ENV.to_string(),
            "http://127.0.0.1:8080/v1".to_string(),
        );
        env.insert(JUDGE_API_KEY_ENV.to_string(), "sk-judge".to_string());

        let argv = args(&[
            "--llm-type=anthropic",
            "--model=claude-opus-5-5",
            "--judge-llm-type=OpenAI",
            "--judge-model=gpt-5.1",
        ]);
        let model = read_model_options(&argv, &env).ok();
        assert_eq!(
            model,
            Some(PinnedModelOptions {
                llm_type: LlmType::Anthropic,
                model_name: Some("claude-opus-5-5".to_string()),
                base_url: Some("http://127.0.0.1:8080/v1".to_string()),
                api_key: Some("sk-test".to_string()),
                request_timeout_in_seconds: None,
            })
        );
        let judge = read_judge_options(&argv, &env).ok().flatten();
        assert_eq!(
            judge,
            Some(PinnedModelOptions {
                llm_type: LlmType::OpenAI,
                model_name: Some("gpt-5.1".to_string()),
                base_url: None,
                api_key: Some("sk-judge".to_string()),
                request_timeout_in_seconds: None,
            })
        );
        if let Some(m) = model.as_ref() {
            assert_eq!(describe_model_options(m), "Anthropic claude-opus-5-5");
        }
    }

    #[test]
    fn fail_under_handles_counts_and_percentages() {
        let count = read_fail_under(&args(&["--fail-under=8"]), 12)
            .ok()
            .flatten();
        assert_eq!(
            count,
            Some(BenchmarkFailUnder {
                given: "8".to_string(),
                required_passed_count: 8,
                percentage: None,
            })
        );

        let pct = read_fail_under(&args(&["--fail-under=60%"]), 13)
            .ok()
            .flatten();
        assert_eq!(pct.as_ref().map(|p| p.required_passed_count), Some(8));
        // 70% of 10 must be 7 (no IEEE-754 ceil drift to 8)
        assert_eq!(required_passed_count_for_percentage(70.0, 10), 7);
        assert!(read_fail_under(&args(&["--fail-under=101%"]), 12).is_err());
        assert!(read_fail_under(&args(&["--fail-under=13"]), 12).is_err());
    }

    #[test]
    fn persona_file_rejects_empty_and_missing() {
        let missing = read_persona_file_with(&args(&["--persona-file=nope.txt"]), |_| {
            Err("No such file".to_string())
        });
        assert!(missing.is_err());

        let empty = read_persona_file_with(&args(&["--persona-file=blank.txt"]), |_| {
            Ok("   \n ".to_string())
        });
        assert!(empty.is_err());

        let ok = read_persona_file_with(&args(&["--persona-file=draft.txt"]), |_| {
            Ok("  New persona text\n".to_string())
        })
        .ok();
        assert_eq!(
            ok,
            Some(PersonaFileOption {
                persona_file: Some("draft.txt".to_string()),
                persona: Some("New persona text".to_string()),
            })
        );
    }

    #[test]
    fn formatting_helpers_match_node() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(1234567), "1,234,567");
        assert_eq!(markdown_table_cell("a | b\\c\nd"), "a \\| b\\\\c d");
    }

    #[test]
    fn cli_parsers_cover_errors_env_numbers_and_persona_file() {
        let _ = process_env();
        assert_eq!(EvalUsageError("bad".into()).to_string(), "bad");
        assert!(parse_llm_type("UnknownProvider").is_err());
        let env = EvalEnvironment::new();
        assert!(read_model_options(&[], &env).is_err());
        assert!(read_judge_options(&args(&["--judge-model=foo"]), &env).is_err());
        assert_eq!(
            describe_model_options(&PinnedModelOptions {
                llm_type: LlmType::Ollama,
                model_name: None,
                base_url: None,
                api_key: None,
                request_timeout_in_seconds: None,
            }),
            "Ollama (its default model)"
        );
        assert_eq!(read_positive_integer(&[], "limit", 7), Ok(7));
        assert!(read_positive_integer(&args(&["--limit=abc"]), "limit", 7).is_err());
        assert!(read_positive_integer(&args(&["--limit=0"]), "limit", 7).is_err());
        assert!(read_whole_number(&args(&["--n=abc"]), "n", 1, 5, None).is_err());
        assert!(read_whole_number(&args(&["--n=9"]), "n", 1, 5, None).is_err());
        assert_eq!(
            read_whole_number(&args(&["--n=3"]), "n", 1, 5, None),
            Ok(Some(3))
        );
        assert!(read_repeat(&args(&["--repeat=abc"])).is_err());
        assert!(read_repeat(&args(&["--repeat=0"])).is_err());
        assert!(read_repeat(&args(&["--repeat=99"])).is_err());
        assert_eq!(read_repeat(&args(&["--repeat=3"])), Ok(3));
        assert!(
            read_persona_file(&args(&["--persona-file=/nonexistent/path/persona.txt"])).is_err()
        );
    }
}
