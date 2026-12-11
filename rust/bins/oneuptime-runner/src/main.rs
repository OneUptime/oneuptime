//! OneUptime workflow and runbook runner binary skeleton (Phase 6 target).

use clap::Parser;
use ou_config::EnvSource;
use serde_json::json;
use std::process::ExitCode;

/// CLI flags for `oneuptime-runner`.
#[derive(Debug, Parser)]
#[command(name = "oneuptime-runner", version, about = "OneUptime Runner")]
pub struct RunnerCli {
    /// Print runner identity and configuration summary as JSON.
    #[arg(long)]
    pub check_config: bool,
}

/// Executes `oneuptime-runner` CLI.
pub fn run_runner_cli<I, T>(args: I, env: &EnvSource) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = RunnerCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let host = env
        .get_non_empty("ONEUPTIME_URL")
        .unwrap_or_else(|| "http://localhost".to_string());
    Ok(json!({
        "binary": "oneuptime-runner",
        "version": env!("CARGO_PKG_VERSION"),
        "checkConfig": cli.check_config,
        "oneuptimeUrl": host,
    })
    .to_string())
}

fn main() -> ExitCode {
    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    match run_runner_cli(std::env::args_os(), &env) {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_cli_works() -> Result<(), Box<dyn std::error::Error>> {
        let out = run_runner_cli(["oneuptime-runner", "--check-config"], &EnvSource::new())?;
        assert!(out.contains("oneuptime-runner"));
        Ok(())
    }
}
