#![forbid(unsafe_code)]
//! CLI binary `oneuptime-ai-eval` — runs all seven OneUptime AI eval tools (`Docs/ai/evals.md`).

use ou_ai_eval::ask_ai::{run_ask_ai_cli, AskAiCliError, ASK_AI_OUTPUT_PATH};
use ou_ai_eval::benchmark::{run_benchmark_cli, BenchmarkCliError, BENCHMARK_OUTPUT_PATH};
use ou_ai_eval::cli::process_env;
use ou_ai_eval::closed_loop::{run_closed_loop_cli, ClosedLoopCliError, CLOSED_LOOP_OUTPUT_PATH};
use ou_ai_eval::code_agent::{
    run_code_agent_cli, CodeAgentCliError, CODE_AGENT_BENCHMARK_OUTPUT_PATH,
};
use ou_ai_eval::data_security::{
    run_data_security_eval_cli, DataSecurityCliError, DATA_SECURITY_OUTPUT_PATH,
};
use ou_ai_eval::fast_model::{run_fast_model_cli, FastModelCliError, FAST_MODEL_OUTPUT_PATH};
use ou_ai_eval::replay::REPLAY_OUTPUT_PATH;
use ou_ai_eval::score::SCORE_OUTPUT_PATH;
use ou_ai_eval::{run_investigation_eval_cli, InvestigationCliError};
use std::path::Path;
use std::process::ExitCode;

fn print_usage() {
    eprintln!(
        concat!(
            "Usage: oneuptime-ai-eval <subcommand> [options]\n",
            "\n",
            "Subcommands (see Docs/ai/evals.md):\n",
            "  benchmark       Planted-fault investigation benchmark (npm run ai-benchmark)\n",
            "  investigation   Score past labeled runs or --replay recorded runs (npm run ai-eval)\n",
            "  code-agent      Code agent benchmark on 6 customer-shaped tasks (npm run ai-code-agent-benchmark)\n",
            "  ask-ai          Ask AI setup & how-do-I eval (npm run ask-ai-eval)\n",
            "  data-security   Data Security AI eval across 21 features (npm run ai-data-security-eval)\n",
            "  fast-model      Fast model eval for classification & grading (npm run ai-fast-model-eval)\n",
            "  closed-loop     Deterministic 8-scenario closed-loop reliability & chaos benchmark\n",
        )
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    ou_runtime::start_program();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let Some((subcommand, rest)) = raw_args.split_first() else {
        print_usage();
        return ExitCode::from(1);
    };

    if matches!(subcommand.as_str(), "-h" | "--help" | "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let env = process_env();
    let code = match subcommand.as_str() {
        "benchmark" => {
            match run_benchmark_cli(rest, &env, Path::new(BENCHMARK_OUTPUT_PATH)).await {
                Ok(code) => code,
                Err(BenchmarkCliError::Usage(err)) => {
                    eprintln!("{err}");
                    1
                }
                Err(BenchmarkCliError::Runtime(err)) => {
                    eprintln!("Investigation benchmark failed:\n{err}");
                    1
                }
            }
        }
        "investigation" => match run_investigation_eval_cli(
            rest,
            &env,
            Path::new(SCORE_OUTPUT_PATH),
            Path::new(REPLAY_OUTPUT_PATH),
        )
        .await
        {
            Ok(code) => code,
            Err(InvestigationCliError::Usage(err)) => {
                eprintln!("{err}");
                1
            }
            Err(InvestigationCliError::Runtime(err)) => {
                eprintln!("Investigation eval failed:\n{err}");
                1
            }
        },
        "code-agent" => {
            match run_code_agent_cli(rest, &env, Path::new(CODE_AGENT_BENCHMARK_OUTPUT_PATH)).await
            {
                Ok(code) => code,
                Err(CodeAgentCliError::Usage(err)) => {
                    eprintln!("{err}");
                    1
                }
                Err(CodeAgentCliError::Runtime(err)) => {
                    eprintln!("Code agent benchmark failed:\n{err}");
                    1
                }
            }
        }
        "ask-ai" => match run_ask_ai_cli(rest, &env, Path::new(ASK_AI_OUTPUT_PATH)).await {
            Ok(code) => code,
            Err(AskAiCliError::Usage(err)) => {
                eprintln!("{err}");
                1
            }
            Err(AskAiCliError::Runtime(err)) => {
                eprintln!("Ask AI eval failed:\n{err}");
                1
            }
        },
        "data-security" => {
            match run_data_security_eval_cli(rest, &env, Path::new(DATA_SECURITY_OUTPUT_PATH)).await
            {
                Ok(code) => code,
                Err(DataSecurityCliError::Usage(err)) => {
                    eprintln!("{err}");
                    1
                }
                Err(DataSecurityCliError::Runtime(err)) => {
                    eprintln!("Data Security AI eval failed:\n{err}");
                    1
                }
            }
        }
        "fast-model" => {
            match run_fast_model_cli(rest, &env, Path::new(FAST_MODEL_OUTPUT_PATH)).await {
                Ok(code) => code,
                Err(FastModelCliError::Usage(err)) => {
                    eprintln!("{err}");
                    1
                }
                Err(FastModelCliError::Runtime(err)) => {
                    eprintln!("Fast model eval failed:\n{err}");
                    1
                }
            }
        }
        "closed-loop" => match run_closed_loop_cli(rest, Path::new(CLOSED_LOOP_OUTPUT_PATH)) {
            Ok(code) => code,
            Err(ClosedLoopCliError::Usage(err)) => {
                eprintln!("{err}");
                1
            }
            Err(ClosedLoopCliError::Runtime(err)) => {
                eprintln!("Closed-loop benchmark failed:\n{err}");
                1
            }
        },
        other => {
            eprintln!("Unknown subcommand \"{other}\".");
            print_usage();
            1
        }
    };

    if code == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(u8::try_from(code).unwrap_or(1))
    }
}
