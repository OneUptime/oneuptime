#![forbid(unsafe_code)]
//! OneUptime AI evaluation and benchmark suite (`Docs/ai/evals.md`, #15711).
//!
//! Covers all seven AI eval tools against the Rust server's real production AI engines:
//! 1. [`benchmark`] (`oneuptime-ai-eval benchmark` / `npm run ai-benchmark`) — planted-fault
//!    investigation benchmark (12 scenarios).
//! 2. [`replay`] (`oneuptime-ai-eval investigation --replay` / `npm run ai-eval -- --replay`) —
//!    replay of recorded investigations (`AIRunRecording` with Brotli `compressedRecording` and
//!    legacy `recording` jsonb).
//! 3. [`score`] (`oneuptime-ai-eval investigation` / `npm run ai-eval`) — read-only scoring of
//!    past labeled investigation runs and grader-vs-responder agreement.
//! 4. [`code_agent`] (`oneuptime-ai-eval code-agent` / `npm run ai-code-agent-benchmark`) —
//!    end-to-end Code agent benchmark (6 customer-shaped tasks through `ou_runbook::code_agent`).
//! 5. [`ask_ai`] (`oneuptime-ai-eval ask-ai` / `npm run ask-ai-eval`) — Ask AI setup requests
//!    and how-do-I questions across 99 cases using `ou_frontend_host`'s real `DocsAiReader`.
//! 6. [`data_security`] (`oneuptime-ai-eval data-security` / `npm run ai-data-security-eval`) —
//!    Data Security AI eval across all 21 features and 101 cases.
//! 7. [`fast_model`] (`oneuptime-ai-eval fast-model` / `npm run ai-fast-model-eval`) — fast
//!    model eval for confidence classification and auto-grading (18 cases).

pub mod ask_ai;
pub mod benchmark;
pub mod cli;
pub mod closed_loop;
pub mod code_agent;
pub mod data_security;
pub mod fast_model;
pub mod model;
pub mod replay;
pub mod score;

use crate::cli::{
    describe_model_options, get_arg_value, has_flag, read_judge_options, read_model_options,
    read_persona_file, read_positive_integer, EvalEnvironment, EvalUsageError,
};
use crate::model::{create_pinned_model, PinnedModelOptions};
use crate::replay::{
    format_replay_report, run_replay_case, summarize_replays, write_replay_results, PgReplayCorpus,
    DEFAULT_REPLAY_LIMIT,
};
use crate::score::{
    connect_read_only_postgres, format_score_report, run_score_mode, DEFAULT_CORPUS_LIMIT,
};
use ou_config::EnvSource;
use std::path::Path;
use uuid::Uuid;

/// CLI error for `oneuptime-ai-eval investigation` (score + `--replay`).
#[derive(Debug)]
pub enum InvestigationCliError {
    /// Usage error printed without stack trace.
    Usage(EvalUsageError),
    /// Runtime / database / I/O error.
    Runtime(String),
}

struct ReplayCliOptions {
    model: PinnedModelOptions,
    judge: Option<PinnedModelOptions>,
    persona_file: Option<String>,
    persona: Option<String>,
}

/// CLI entrypoint for `oneuptime-ai-eval investigation` (`npm run ai-eval` and `--replay`).
pub async fn run_investigation_eval_cli(
    argv: &[String],
    env: &EvalEnvironment,
    score_output_path: &Path,
    replay_output_path: &Path,
) -> Result<i32, InvestigationCliError> {
    let project_id: Option<Uuid> = match get_arg_value(argv, "project") {
        Some(raw) => {
            let trimmed = raw.trim();
            match Uuid::parse_str(trimmed) {
                Ok(id) => Some(id),
                Err(_) => {
                    return Err(InvestigationCliError::Usage(EvalUsageError(format!(
                        "--project must be a project's ID (a UUID), got \"{trimmed}\"."
                    ))));
                }
            }
        }
        None => None,
    };

    let is_replay = has_flag(argv, "replay");
    let replay_opts = if is_replay {
        let model = read_model_options(argv, env).map_err(InvestigationCliError::Usage)?;
        let judge = read_judge_options(argv, env).map_err(InvestigationCliError::Usage)?;
        let persona_opt = read_persona_file(argv).map_err(InvestigationCliError::Usage)?;
        Some(ReplayCliOptions {
            model,
            judge,
            persona_file: persona_opt.persona_file,
            persona: persona_opt.persona,
        })
    } else {
        None
    };

    let default_limit = if is_replay {
        DEFAULT_REPLAY_LIMIT
    } else {
        DEFAULT_CORPUS_LIMIT
    };
    let limit = read_positive_integer(argv, "limit", default_limit)
        .map_err(InvestigationCliError::Usage)?;

    let env_pairs: Vec<(String, String)> =
        env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let env_source = EnvSource::from_pairs(env_pairs);
    let pool = connect_read_only_postgres(&env_source)
        .await
        .map_err(InvestigationCliError::Runtime)?;

    let outcome = match replay_opts {
        Some(opts) => {
            let corpus = PgReplayCorpus::new(pool.clone());
            let cases = corpus
                .list_cases(project_id, limit)
                .await
                .map_err(InvestigationCliError::Runtime)?;
            println!(
                "\nReplaying {} recorded investigation(s) with {}...",
                cases.len(),
                describe_model_options(&opts.model)
            );
            let model_backend = create_pinned_model(opts.model.clone());
            let model_cfg = opts.model.to_provider_config();
            let judge_pair = opts
                .judge
                .as_ref()
                .map(|j| (create_pinned_model(j.clone()), j.to_provider_config()));

            let total = cases.len();
            let mut results = Vec::with_capacity(total);
            for (index, case) in cases.iter().enumerate() {
                let res = run_replay_case(
                    case,
                    &corpus,
                    model_backend.clone(),
                    &model_cfg,
                    judge_pair.clone(),
                    opts.persona.as_deref(),
                )
                .await;
                let status = if let Some(skip) = &res.skipped {
                    format!("skipped: {}", skip.as_str())
                } else if let Some(rep) = &res.replay {
                    let grade = rep.judge_grade.map(|g| g.as_str()).unwrap_or("-");
                    format!("replayed ({grade})")
                } else {
                    format!(
                        "failed: {}",
                        res.error.as_deref().unwrap_or("unknown error")
                    )
                };
                println!("  [{}/{total}] {} {status}", index + 1, res.run_id);
                results.push(res);
            }

            write_replay_results(replay_output_path, &results)
                .map_err(InvestigationCliError::Runtime)?;
            let summary = summarize_replays(&results);
            let output_display = replay_output_path.display().to_string();
            let lines = format_replay_report(
                &opts.model,
                opts.judge.as_ref(),
                opts.persona_file.as_deref(),
                &results,
                &summary,
                &output_display,
            );
            println!("{}", lines.join("\n"));
            Ok(0)
        }
        None => {
            let (_cases, report) = run_score_mode(&pool, project_id, limit, score_output_path)
                .await
                .map_err(InvestigationCliError::Runtime)?;
            let output_display = score_output_path.display().to_string();
            let lines = format_score_report(&report, &output_display);
            println!("{}", lines.join("\n"));
            Ok(0)
        }
    };

    pool.close().await;
    outcome
}
