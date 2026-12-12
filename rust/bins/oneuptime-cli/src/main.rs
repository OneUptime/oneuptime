//! OneUptime CLI binary skeleton (Phase 2 & Phase 8 ops CLI target).

use clap::{Parser, Subcommand};
use ou_config::EnvSource;
use serde_json::json;
use std::process::ExitCode;

/// Top-level CLI options for `oneuptime-cli`.
#[derive(Debug, Parser)]
#[command(name = "oneuptime-cli", version, about = "OneUptime CLI")]
pub struct OneUptimeCli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: CliCommand,
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum CliCommand {
    /// Print CLI version and configured endpoint.
    Info,
}

/// Executes `oneuptime-cli`.
pub fn run_oneuptime_cli<I, T>(args: I, env: &EnvSource) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = OneUptimeCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let CliCommand::Info = cli.command;
    let url = env
        .get_non_empty("ONEUPTIME_URL")
        .unwrap_or_else(|| "http://localhost".to_string());
    Ok(json!({
        "binary": "oneuptime-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "oneuptimeUrl": url,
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
    match run_oneuptime_cli(std::env::args_os(), &env) {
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
    fn cli_info_runs() -> Result<(), Box<dyn std::error::Error>> {
        let out = run_oneuptime_cli(["oneuptime-cli", "info"], &EnvSource::new())?;
        assert!(out.contains("oneuptime-cli"));
        Ok(())
    }
}
