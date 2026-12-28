//! Fast model evaluation (Node's `Eval/FastModel/*` and `Scripts/AI/RunFastModelEval.ts`,
//! `npm run ai-fast-model-eval`).
//!
//! Tests whether a smaller/cheaper model can safely take over the one-word production calls —
//! confidence classification after an investigation (`CODE_FIX`, `NO_CODE_FIX`, `INCONCLUSIVE`)
//! and auto-grading against a human-written root cause (`Match`, `Partial`, `Mismatch`) — by
//! asking every fixed case of both the primary model and the fast model via [`EvalJudge`].

use std::path::Path;
use std::sync::Arc;

use ou_ai::agentic::LlmCompletionBackend;
use ou_ai::investigation_grading::AutoGrade;
use ou_ai::llm::LLMProviderConfig;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{
    assert_no_key_arguments, describe_model_options, get_arg_value, has_flag, needs_api_key,
    parse_llm_type, read_model_options, EvalEnvironment, EvalUsageError, MODEL_API_KEY_ENV,
};
use crate::model::{create_pinned_model, EvalJudge, PinnedModelOptions};

/// Embedded exact Node reference fast-model cases (18 cases: 9 classification + 9 grade).
const FAST_MODEL_CASES_JSON: &str = include_str!("../data/fast_model_cases.json");

/// Default JSON file written by `ai-fast-model-eval`.
pub const FAST_MODEL_OUTPUT_PATH: &str = "./ai-fast-model-eval-results.json";

/// Minimum share of each call kind the fast model must answer correctly (`FAST_MODEL_EVAL_THRESHOLD`).
pub const FAST_MODEL_EVAL_THRESHOLD: f64 = 0.8;

/// Global provider environment variables matching `config.env` / `FastModelEvalCommandLine.ts`.
pub const GLOBAL_PROVIDER_TYPE_ENV: &str = "GLOBAL_LLM_PROVIDER_TYPE";
/// Global provider primary model name env var.
pub const GLOBAL_PROVIDER_MODEL_NAME_ENV: &str = "GLOBAL_LLM_PROVIDER_MODEL_NAME";
/// Global provider fast model name env var.
pub const GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV: &str = "GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME";
/// Global provider custom endpoint URL env var.
pub const GLOBAL_PROVIDER_BASE_URL_ENV: &str = "GLOBAL_LLM_PROVIDER_BASE_URL";
/// Global provider API key env var.
pub const GLOBAL_PROVIDER_API_KEY_ENV: &str = "GLOBAL_LLM_PROVIDER_API_KEY";

/// Which one-word production call a case exercises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FastModelEvalKind {
    /// Post-investigation confidence classification.
    Classification,
    /// Post-resolution auto-grade against human root cause.
    Grade,
}

impl FastModelEvalKind {
    /// Display name matching `FastModelEval.getKindName`.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Classification => "Confidence classification",
            Self::Grade => "Grade",
        }
    }
}

/// Ordered list of all fast-model eval kinds (`FAST_MODEL_EVAL_KINDS`).
pub const FAST_MODEL_EVAL_KINDS: &[FastModelEvalKind] =
    &[FastModelEvalKind::Classification, FastModelEvalKind::Grade];

/// One fixed case in `data/fast_model_cases.json` (`FastModelEvalCase`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FastModelEvalCase {
    /// Stable kebab-case case id.
    pub id: String,
    /// Classification or Grade.
    pub kind: FastModelEvalKind,
    /// Short human-readable description.
    pub title: String,
    /// Investigation analysis markdown fed to the model.
    pub analysis_markdown: String,
    /// Human-written root cause (present for `Grade` cases).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    /// Expected token (`CODE_FIX`, `NO_CODE_FIX`, `INCONCLUSIVE`, `Match`, `Partial`, `Mismatch`).
    pub expected: String,
}

/// Loads all 18 built-in fast-model cases.
pub fn load_fast_model_cases() -> Result<Vec<FastModelEvalCase>, String> {
    serde_json::from_str(FAST_MODEL_CASES_JSON)
        .map_err(|e| format!("Failed parsing embedded fast-model eval cases: {e}"))
}

/// Primary and fast models resolved for the fast-model eval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastModelEvalModels {
    /// Primary model.
    pub model: PinnedModelOptions,
    /// Candidate fast model on the same provider.
    pub fast_model: PinnedModelOptions,
}

/// Outcome of resolving models for `ai-fast-model-eval`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastModelEvalModelsRead {
    /// Ready to call both models.
    Models(FastModelEvalModels),
    /// Skipped cleanly with exit 0 (no provider configured or missing API key).
    Skipped(String),
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Resolves `--llm-type` + `--fast-model` (or `GLOBAL_LLM_PROVIDER_*` fallback)
/// (`readFastModelEvalModels`).
pub fn read_fast_model_eval_models(
    argv: &[String],
    env: &EvalEnvironment,
) -> Result<FastModelEvalModelsRead, EvalUsageError> {
    assert_no_key_arguments(argv)?;

    let fast_model_arg = non_empty(get_arg_value(argv, "fast-model").as_deref());

    if non_empty(get_arg_value(argv, "llm-type").as_deref()).is_some() {
        let model = read_model_options(argv, env)?;
        let Some(fast_name) = fast_model_arg else {
            return Err(EvalUsageError(
                "Name the fast model to try with --fast-model=<name>.".to_string(),
            ));
        };
        if needs_api_key(model.llm_type) && model.api_key.is_none() {
            return Ok(FastModelEvalModelsRead::Skipped(format!(
                "{MODEL_API_KEY_ENV} is not set, so no model was called."
            )));
        }
        let mut fast_model = model.clone();
        fast_model.model_name = Some(fast_name);
        return Ok(FastModelEvalModelsRead::Models(FastModelEvalModels {
            model,
            fast_model,
        }));
    }

    let Some(llm_type_raw) = non_empty(env.get(GLOBAL_PROVIDER_TYPE_ENV).map(String::as_str))
    else {
        return Ok(FastModelEvalModelsRead::Skipped(format!(
            "No provider is named: name one with --llm-type=<type> and --model=<name>, its key in {MODEL_API_KEY_ENV}, or set the server's own in config.env ({GLOBAL_PROVIDER_TYPE_ENV} and {GLOBAL_PROVIDER_API_KEY_ENV}). No model was called."
        )));
    };

    let fast_model_name = fast_model_arg.or_else(|| {
        non_empty(
            env.get(GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV)
                .map(String::as_str),
        )
    });
    let Some(fast_name) = fast_model_name else {
        return Err(EvalUsageError(format!(
            "Name the fast model to try with --fast-model=<name>, or set {GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV}."
        )));
    };

    let model = PinnedModelOptions {
        llm_type: parse_llm_type(&llm_type_raw)?,
        model_name: non_empty(env.get(GLOBAL_PROVIDER_MODEL_NAME_ENV).map(String::as_str)),
        base_url: non_empty(env.get(GLOBAL_PROVIDER_BASE_URL_ENV).map(String::as_str)),
        api_key: non_empty(env.get(GLOBAL_PROVIDER_API_KEY_ENV).map(String::as_str)),
        request_timeout_in_seconds: None,
    };

    if needs_api_key(model.llm_type) && model.api_key.is_none() {
        return Ok(FastModelEvalModelsRead::Skipped(format!(
            "{GLOBAL_PROVIDER_API_KEY_ENV} is not set, so no model was called."
        )));
    }

    let mut fast_model = model.clone();
    fast_model.model_name = Some(fast_name);
    Ok(FastModelEvalModelsRead::Models(FastModelEvalModels {
        model,
        fast_model,
    }))
}

/// Result of asking one case of both the primary model and the fast model (`FastModelEvalResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FastModelEvalResult {
    /// Case id.
    pub case_id: String,
    /// Classification or Grade.
    pub kind: FastModelEvalKind,
    /// Case title.
    pub title: String,
    /// Expected token.
    pub expected: String,
    /// Primary model answer (`None` if unreadable).
    pub model: Option<String>,
    /// Fast model answer (`None` if unreadable).
    pub fast_model: Option<String>,
}

/// Summary counts for one call kind (`FastModelEvalKindSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FastModelEvalKindSummary {
    /// Call kind.
    pub kind: FastModelEvalKind,
    /// Total cases of this kind.
    pub cases: usize,
    /// Cases where primary model matched expected.
    pub model_right: usize,
    /// Cases where fast model matched expected.
    pub fast_model_right: usize,
    /// Cases where both models produced the exact same parsed answer.
    pub agree: usize,
}

/// Runner and report builder for the fast-model eval (`FastModelEval`).
#[derive(Debug)]
pub struct FastModelEval;

impl FastModelEval {
    /// Calls one model on one case using production's exact prompt and parser.
    pub async fn answer(
        test_case: &FastModelEvalCase,
        model: &dyn LlmCompletionBackend,
        provider_config: &LLMProviderConfig,
    ) -> Result<Option<String>, String> {
        match test_case.kind {
            FastModelEvalKind::Classification => {
                let tok = EvalJudge::classify(&test_case.analysis_markdown, model, provider_config)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(tok.map(ToString::to_string))
            }
            FastModelEvalKind::Grade => {
                let root_cause = test_case.root_cause.as_deref().unwrap_or_default();
                let grade = EvalJudge::grade(
                    root_cause,
                    &test_case.analysis_markdown,
                    model,
                    provider_config,
                )
                .await
                .map_err(|e| e.to_string())?;
                Ok(grade.map(|g| auto_grade_name(g).to_string()))
            }
        }
    }

    /// Runs one case against both the primary model and the fast model.
    pub async fn run_case(
        test_case: &FastModelEvalCase,
        model: Arc<dyn LlmCompletionBackend>,
        model_cfg: &LLMProviderConfig,
        fast_model: Arc<dyn LlmCompletionBackend>,
        fast_model_cfg: &LLMProviderConfig,
    ) -> Result<FastModelEvalResult, String> {
        let model_answer = Self::answer(test_case, model.as_ref(), model_cfg).await?;
        let fast_answer = Self::answer(test_case, fast_model.as_ref(), fast_model_cfg).await?;
        Ok(FastModelEvalResult {
            case_id: test_case.id.clone(),
            kind: test_case.kind,
            title: test_case.title.clone(),
            expected: test_case.expected.clone(),
            model: model_answer,
            fast_model: fast_answer,
        })
    }

    /// Summarizes results by [`FAST_MODEL_EVAL_KINDS`].
    pub fn summarize(results: &[FastModelEvalResult]) -> Vec<FastModelEvalKindSummary> {
        FAST_MODEL_EVAL_KINDS
            .iter()
            .map(|&kind| {
                let of_kind: Vec<&FastModelEvalResult> =
                    results.iter().filter(|r| r.kind == kind).collect();
                let model_right = of_kind
                    .iter()
                    .filter(|r| r.model.as_deref() == Some(r.expected.as_str()))
                    .count();
                let fast_model_right = of_kind
                    .iter()
                    .filter(|r| r.fast_model.as_deref() == Some(r.expected.as_str()))
                    .count();
                let agree = of_kind
                    .iter()
                    .filter(|r| r.model.is_some() && r.model == r.fast_model)
                    .count();
                FastModelEvalKindSummary {
                    kind,
                    cases: of_kind.len(),
                    model_right,
                    fast_model_right,
                    agree,
                }
            })
            .collect()
    }

    /// Returns kinds where the fast model scored below [`FAST_MODEL_EVAL_THRESHOLD`].
    pub fn failing_kinds(summary: &[FastModelEvalKindSummary]) -> Vec<FastModelEvalKind> {
        summary
            .iter()
            .filter(|s| {
                s.cases > 0
                    && ((s.fast_model_right as f64) / (s.cases as f64)) < FAST_MODEL_EVAL_THRESHOLD
            })
            .map(|s| s.kind)
            .collect()
    }

    /// Whether the fast model met the threshold on every call kind.
    pub fn is_passing(summary: &[FastModelEvalKindSummary]) -> bool {
        Self::failing_kinds(summary).is_empty()
    }

    /// One-line description of a single case result (`describeResult`).
    pub fn describe_result(result: &FastModelEvalResult) -> String {
        if result.model.as_deref() == Some(result.expected.as_str())
            && result.fast_model.as_deref() == Some(result.expected.as_str())
        {
            return format!("both right ({})", result.expected);
        }
        format!(
            "expected {}; the model {}, the fast model {}",
            result.expected,
            result.model.as_deref().unwrap_or("(unreadable)"),
            result.fast_model.as_deref().unwrap_or("(unreadable)")
        )
    }

    /// Renders the text summary report (`buildTextReport`).
    pub fn build_text_report(
        model: &str,
        fast_model: &str,
        results: &[FastModelEvalResult],
        summary: &[FastModelEvalKindSummary],
        output_path: &str,
    ) -> Vec<String> {
        let pct = |right: usize, cases: usize| -> String {
            if cases == 0 {
                "-".to_string()
            } else {
                let p = (((right as f64) / (cases as f64)) * 100.0).round() as i64;
                format!("{right}/{cases} ({p}%)")
            }
        };

        let mut lines = vec![
            String::new(),
            format!("Fast model eval: {model} is the model, {fast_model} the fast model."),
            String::new(),
            format!(
                "{:<28}{:<16}{:<16}They agree",
                "Call", "The model", "The fast model"
            ),
        ];

        for s in summary {
            lines.push(format!(
                "{:<28}{:<16}{:<16}{}",
                s.kind.display_name(),
                pct(s.model_right, s.cases),
                pct(s.fast_model_right, s.cases),
                pct(s.agree, s.cases)
            ));
        }

        let wrong: Vec<&FastModelEvalResult> = results
            .iter()
            .filter(|r| {
                r.model.as_deref() != Some(r.expected.as_str())
                    || r.fast_model.as_deref() != Some(r.expected.as_str())
            })
            .collect();

        if !wrong.is_empty() {
            lines.push(String::new());
            lines.push("Wrong answers:".to_string());
            for r in wrong {
                lines.push(format!(
                    "  {} ({}): {}",
                    r.case_id,
                    r.kind.display_name(),
                    Self::describe_result(r)
                ));
            }
        }

        let threshold = format!("{}%", (FAST_MODEL_EVAL_THRESHOLD * 100.0).round() as i64);
        let failing = Self::failing_kinds(summary);
        lines.push(String::new());
        if failing.is_empty() {
            lines.push(format!(
                "The fast model passes: it answers at least {threshold} of each call's cases right."
            ));
        } else {
            let names: Vec<&str> = failing.iter().map(|k| k.display_name()).collect();
            lines.push(format!(
                "The fast model fails: it answers under {threshold} of the cases right for {}. Leave the Fast Model Name empty, or try another model.",
                names.join(" and ")
            ));
        }
        lines.push(format!("Every answer: {output_path}"));
        lines
    }
}

fn auto_grade_name(grade: AutoGrade) -> &'static str {
    match grade {
        AutoGrade::Match => "Match",
        AutoGrade::Partial => "Partial",
        AutoGrade::Mismatch => "Mismatch",
    }
}

/// Error returned by [`run_fast_model_cli`].
#[derive(Debug)]
pub enum FastModelCliError {
    /// Usage error printed cleanly without stack trace.
    Usage(EvalUsageError),
    /// Runtime / LLM / I/O error.
    Runtime(String),
}

/// CLI entrypoint for `oneuptime-ai-eval fast-model` (`npm run ai-fast-model-eval`).
pub async fn run_fast_model_cli(
    argv: &[String],
    env: &EvalEnvironment,
    output_path: &Path,
) -> Result<i32, FastModelCliError> {
    let cases = load_fast_model_cases().map_err(FastModelCliError::Runtime)?;

    if has_flag(argv, "list") {
        for tc in &cases {
            println!(
                "{:<40} {:<27} {:<13} {}",
                tc.id,
                tc.kind.display_name(),
                tc.expected,
                tc.title
            );
        }
        return Ok(0);
    }

    let models = match read_fast_model_eval_models(argv, env).map_err(FastModelCliError::Usage)? {
        FastModelEvalModelsRead::Skipped(reason) => {
            println!();
            println!("Fast model eval skipped: {reason}");
            return Ok(0);
        }
        FastModelEvalModelsRead::Models(m) => m,
    };

    let model_desc = describe_model_options(&models.model);
    let fast_desc = describe_model_options(&models.fast_model);
    let model_backend = create_pinned_model(models.model.clone());
    let model_cfg = models.model.to_provider_config();
    let fast_backend = create_pinned_model(models.fast_model.clone());
    let fast_cfg = models.fast_model.to_provider_config();

    println!();
    println!(
        "Asking {} cases of {model_desc} and of {fast_desc}...",
        cases.len()
    );

    let mut results = Vec::with_capacity(cases.len());
    for tc in &cases {
        let res = FastModelEval::run_case(
            tc,
            model_backend.clone(),
            &model_cfg,
            fast_backend.clone(),
            &fast_cfg,
        )
        .await
        .map_err(FastModelCliError::Runtime)?;

        println!(
            "  [{}/{}] {}: {}",
            results.len() + 1,
            cases.len(),
            tc.id,
            FastModelEval::describe_result(&res)
        );
        results.push(res);
    }

    let summary = FastModelEval::summarize(&results);
    let output_str = output_path.display().to_string();

    let payload = json!({
        "model": model_desc,
        "fastModel": fast_desc,
        "summary": summary,
        "results": results,
    });
    let json_text = serde_json::to_string_pretty(&payload)
        .map_err(|e| FastModelCliError::Runtime(format!("Failed serializing results: {e}")))?;
    std::fs::write(output_path, json_text).map_err(|e| {
        FastModelCliError::Runtime(format!(
            "Failed writing fast-model results to {}: {e}",
            output_path.display()
        ))
    })?;

    for line in
        FastModelEval::build_text_report(&model_desc, &fast_desc, &results, &summary, &output_str)
    {
        println!("{line}");
    }

    Ok(if FastModelEval::is_passing(&summary) {
        0
    } else {
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::llm::LlmType;
    use std::collections::HashMap;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn loads_all_eighteen_cases_balanced_across_verdicts() {
        let cases = load_fast_model_cases().unwrap_or_default();
        assert_eq!(cases.len(), 18);

        let mut counts: HashMap<String, usize> = HashMap::new();
        for tc in &cases {
            *counts.entry(tc.expected.clone()).or_insert(0) += 1;
            if tc.kind == FastModelEvalKind::Grade {
                assert!(
                    tc.root_cause.as_deref().is_some_and(|s| !s.is_empty()),
                    "grade case {} missing rootCause",
                    tc.id
                );
            }
        }
        for verdict in [
            "CODE_FIX",
            "NO_CODE_FIX",
            "INCONCLUSIVE",
            "Match",
            "Partial",
            "Mismatch",
        ] {
            assert_eq!(
                counts.get(verdict).copied(),
                Some(3),
                "expected 3 cases for {verdict}"
            );
        }
    }

    #[test]
    fn resolves_cli_or_global_env_and_skips_without_key() -> Result<(), String> {
        let empty = EvalEnvironment::new();
        let skipped = read_fast_model_eval_models(&[], &empty).ok();
        assert!(matches!(skipped, Some(FastModelEvalModelsRead::Skipped(_))));

        // --llm-type without key skips cleanly for OpenAI
        let skip_openai = read_fast_model_eval_models(
            &args(&["--llm-type=OpenAI", "--fast-model=gpt-5-mini"]),
            &empty,
        )
        .ok();
        assert!(matches!(
            skip_openai,
            Some(FastModelEvalModelsRead::Skipped(_))
        ));

        // Ollama needs no API key
        let ollama = read_fast_model_eval_models(
            &args(&[
                "--llm-type=Ollama",
                "--model=qwen3:32b",
                "--fast-model=qwen3:8b",
            ]),
            &empty,
        )
        .ok();
        assert!(matches!(
            ollama,
            Some(FastModelEvalModelsRead::Models(FastModelEvalModels {
                model: PinnedModelOptions {
                    llm_type: LlmType::Ollama,
                    ..
                },
                ..
            }))
        ));

        // Global fallback uses GLOBAL_LLM_PROVIDER_*
        let mut env = EvalEnvironment::new();
        env.insert(
            GLOBAL_PROVIDER_TYPE_ENV.to_string(),
            "Anthropic".to_string(),
        );
        env.insert(
            GLOBAL_PROVIDER_MODEL_NAME_ENV.to_string(),
            "claude-opus-4-6".to_string(),
        );
        env.insert(
            GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV.to_string(),
            "claude-haiku-4-5".to_string(),
        );
        env.insert(
            GLOBAL_PROVIDER_API_KEY_ENV.to_string(),
            "sk-ant".to_string(),
        );

        let global = read_fast_model_eval_models(&[], &env).ok();
        match global {
            Some(FastModelEvalModelsRead::Models(m)) => {
                assert_eq!(m.model.llm_type, LlmType::Anthropic);
                assert_eq!(m.model.model_name.as_deref(), Some("claude-opus-4-6"));
                assert_eq!(m.fast_model.model_name.as_deref(), Some("claude-haiku-4-5"));
                Ok(())
            }
            other => Err(format!("expected Models, got {other:?}")),
        }
    }

    #[test]
    fn summarize_enforces_eighty_percent_threshold_per_kind() {
        let mut results = Vec::new();
        for i in 0..5 {
            results.push(FastModelEvalResult {
                case_id: format!("c-{i}"),
                kind: FastModelEvalKind::Classification,
                title: "t".to_string(),
                expected: "CODE_FIX".to_string(),
                model: Some("CODE_FIX".to_string()),
                fast_model: Some(if i < 4 { "CODE_FIX" } else { "INCONCLUSIVE" }.to_string()),
            });
            results.push(FastModelEvalResult {
                case_id: format!("g-{i}"),
                kind: FastModelEvalKind::Grade,
                title: "t".to_string(),
                expected: "Match".to_string(),
                model: Some("Match".to_string()),
                fast_model: Some(if i < 3 { "Match" } else { "Partial" }.to_string()),
            });
        }
        let summary = FastModelEval::summarize(&results);
        assert_eq!(summary[0].fast_model_right, 4); // 80% -> pass
        assert_eq!(summary[1].fast_model_right, 3); // 60% -> fail
        assert_eq!(
            FastModelEval::failing_kinds(&summary),
            vec![FastModelEvalKind::Grade]
        );
        assert!(!FastModelEval::is_passing(&summary));
    }

    #[test]
    fn read_models_edge_branches_and_text_reports_cover_pass_fail_and_errors() {
        let empty_env = EvalEnvironment::new();
        // No provider configured -> Skipped
        assert!(matches!(
            read_fast_model_eval_models(&[], &empty_env),
            Ok(FastModelEvalModelsRead::Skipped(_))
        ));

        // --llm-type given without --fast-model -> error
        let argv_no_fast = vec![
            "--llm-type=openai".to_string(),
            "--model=gpt-4o".to_string(),
        ];
        assert!(read_fast_model_eval_models(&argv_no_fast, &empty_env).is_err());

        // --llm-type=openai + --fast-model without API key -> Skipped
        let argv_missing_key = vec![
            "--llm-type=openai".to_string(),
            "--model=gpt-4o".to_string(),
            "--fast-model=gpt-4o-mini".to_string(),
        ];
        assert!(matches!(
            read_fast_model_eval_models(&argv_missing_key, &empty_env),
            Ok(FastModelEvalModelsRead::Skipped(_))
        ));

        // Global provider without fast model name -> error
        let mut env_no_fast = EvalEnvironment::new();
        env_no_fast.insert(GLOBAL_PROVIDER_TYPE_ENV.to_string(), "openai".to_string());
        assert!(read_fast_model_eval_models(&[], &env_no_fast).is_err());

        // Global provider with fast model name but missing API key -> Skipped
        env_no_fast.insert(
            GLOBAL_PROVIDER_FAST_MODEL_NAME_ENV.to_string(),
            "gpt-4o-mini".to_string(),
        );
        assert!(matches!(
            read_fast_model_eval_models(&[], &env_no_fast),
            Ok(FastModelEvalModelsRead::Skipped(_))
        ));

        // describe_result + build_text_report passing vs failing & unreadable answers
        let ok_res = FastModelEvalResult {
            case_id: "c1".to_string(),
            kind: FastModelEvalKind::Classification,
            title: "t".to_string(),
            expected: "CODE_FIX".to_string(),
            model: Some("CODE_FIX".to_string()),
            fast_model: Some("CODE_FIX".to_string()),
        };
        assert_eq!(
            FastModelEval::describe_result(&ok_res),
            "both right (CODE_FIX)"
        );

        let bad_res = FastModelEvalResult {
            case_id: "g1".to_string(),
            kind: FastModelEvalKind::Grade,
            title: "t".to_string(),
            expected: "Match".to_string(),
            model: None,
            fast_model: Some("Mismatch".to_string()),
        };
        let desc = FastModelEval::describe_result(&bad_res);
        assert!(desc.contains("(unreadable)") && desc.contains("Mismatch"));

        let pass_summary = FastModelEval::summarize(std::slice::from_ref(&ok_res));
        let pass_report =
            FastModelEval::build_text_report("m1", "f1", &[ok_res], &pass_summary, "out.json")
                .join("\n");
        assert!(pass_report.contains("The fast model passes"));
        assert!(pass_report.contains("-")); // 0 cases for Grade

        let fail_summary = FastModelEval::summarize(std::slice::from_ref(&bad_res));
        let fail_report =
            FastModelEval::build_text_report("m1", "f1", &[bad_res], &fail_summary, "out.json")
                .join("\n");
        assert!(fail_report.contains("The fast model fails"));
        assert!(fail_report.contains("Wrong answers:"));

        assert_eq!(auto_grade_name(AutoGrade::Match), "Match");
        assert_eq!(auto_grade_name(AutoGrade::Partial), "Partial");
        assert_eq!(auto_grade_name(AutoGrade::Mismatch), "Mismatch");
    }
}
