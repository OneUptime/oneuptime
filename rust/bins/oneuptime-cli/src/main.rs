//! Native Rust `oneuptime-cli` binary (Phase 2.7 `#13728`, replacing `packages/CLI`).

use ou_cli::{run_cli, CliOutput, CliRuntime};
use std::io::{IsTerminal, Read, Write};
use std::process::ExitCode;

/// Runs `oneuptime-cli` with explicit arguments and environment (testable entrypoint).
pub async fn run_oneuptime_cli_with_runtime(args: &[String], runtime: &CliRuntime) -> CliOutput {
    run_cli(args, runtime).await
}

fn main() -> ExitCode {
    ou_runtime::start_program();
    match tokio::runtime::Runtime::new() {
        Ok(runtime) => {
            let code = runtime.block_on(run_command());
            // What still runs is given up: a name lookup nobody answers would hold the end back.
            runtime.shutdown_background();
            code
        }
        Err(err) => {
            eprintln!("cannot start the CLI's runtime: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the command line's command, and prints what is left to print of it.
async fn run_command() -> ExitCode {
    let env = ou_cli::config::process_env();
    let args: Vec<String> = std::env::args().collect();
    let stdout_is_tty = std::io::stdout().is_terminal();
    let mut runtime = CliRuntime::from_process(env, stdout_is_tty);
    runtime.stderr_is_tty = std::io::stderr().is_terminal();
    // Help is wrapped to the terminal it is written to, as commander wraps it.
    if stdout_is_tty {
        runtime.stdout_columns = ou_cli::help::terminal_columns(std::io::stdout());
    }
    if runtime.stderr_is_tty {
        runtime.stderr_columns = ou_cli::help::terminal_columns(std::io::stderr());
    }
    runtime.stdin_is_tty = std::io::stdin().is_terminal();
    runtime.live_stdout = ou_cli::commands::LiveStdout::streaming();
    if args.iter().any(|a| a == "--api-key-stdin") {
        // `readStdinTrimmed`: all of standard input, to its end, read as UTF-8 with U+FFFD for
        // what is not, as a stream set to the utf8 encoding reads it.
        // A read that fails keeps what came before the failure.
        let mut bytes = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut bytes);
        runtime.stdin_data = Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    let output = run_oneuptime_cli_with_runtime(&args, &runtime).await;
    // Whatever reads the output may have gone (`incident list --all | head`): what it did
    // not read is lost quietly, as in Node, rather than ending in a panic.
    if !output.stdout.is_empty() {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{}", output.stdout).and_then(|()| stdout.flush());
    }
    if !output.stderr.is_empty() {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "{}", output.stderr).and_then(|()| stderr.flush());
    }
    output.exit_code.to_process_code()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cli::CliExitCode;
    use ou_config::EnvSource;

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
