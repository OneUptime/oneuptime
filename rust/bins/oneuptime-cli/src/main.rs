//! Native Rust `oneuptime-cli` binary (Phase 2.7 `#13728`, replacing `packages/CLI`).

use ou_cli::{run_cli, CliOutput, CliRuntime};
use ou_config::EnvSource;
use std::io::{IsTerminal, Read};
use std::process::ExitCode;

/// Runs `oneuptime-cli` with explicit arguments and environment (testable entrypoint).
pub async fn run_oneuptime_cli_with_runtime(args: &[String], runtime: &CliRuntime) -> CliOutput {
    run_cli(args, runtime).await
}

#[tokio::main]
async fn main() -> ExitCode {
    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let args: Vec<String> = std::env::args().collect();
    let stdout_is_tty = std::io::stdout().is_terminal();
    let mut runtime = CliRuntime::from_process(env, stdout_is_tty);
    if !std::io::stdin().is_terminal() && args.iter().any(|a| a == "--api-key-stdin") {
        let mut buf = String::new();
        if std::io::stdin().read_to_string(&mut buf).is_ok() {
            runtime.stdin_data = Some(buf);
        }
    }
    let output = run_oneuptime_cli_with_runtime(&args, &runtime).await;
    if !output.stdout.is_empty() {
        println!("{}", output.stdout);
    }
    if !output.stderr.is_empty() {
        eprintln!("{}", output.stderr);
    }
    output.exit_code.to_process_code()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cli::CliExitCode;

    #[tokio::test]
    async fn binary_entrypoint_executes_commands() {
        let rt = CliRuntime::from_process(EnvSource::new(), false);
        let out = run_oneuptime_cli_with_runtime(&["oneuptime".into(), "info".into()], &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success);
        assert!(out.stdout.contains("oneuptime-cli"));

        let ver =
            run_oneuptime_cli_with_runtime(&["oneuptime".into(), "version".into()], &rt).await;
        assert_eq!(ver.exit_code, CliExitCode::Success);
        assert_eq!(ver.stdout, env!("CARGO_PKG_VERSION"));
    }
}
