//! Standalone `oneuptime-home` binary serving `oneuptime.com` (Phase 1).

use clap::Parser;
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_runtime::init_tracing;
use std::process::ExitCode;

/// CLI flags for `oneuptime-home`.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime-home",
    version,
    about = "OneUptime standalone marketing site and blog server"
)]
pub struct HomeCli {
    /// Listen port override (defaults to `PORT` / `HOME_PORT` / `1444`).
    #[arg(long)]
    pub port: Option<u16>,
    /// Validate configuration and exit.
    #[arg(long)]
    pub check_config: bool,
}

/// Runs `oneuptime-home` argument and configuration dispatch.
pub fn run_home_cli<I, T>(args: I, env: &EnvSource) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = HomeCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let _ = format!("{cli:?}");
    let config =
        AppConfig::from_env(env, Some(AppRole::Home), cli.port).map_err(|e| e.to_string())?;
    init_tracing(config.json_logs);
    Ok(serde_json::to_string(&config).unwrap_or_default())
}

fn main() -> ExitCode {
    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    match run_home_cli(std::env::args_os(), &env) {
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
    fn home_cli_parses_and_executes() -> Result<(), Box<dyn std::error::Error>> {
        let out = run_home_cli(["oneuptime-home", "--check-config"], &EnvSource::new())?;
        assert!(out.contains("\"role\":\"home\""));
        assert!(out.contains("\"port\":1444"));
        assert!(run_home_cli(["oneuptime-home", "--port", "0"], &EnvSource::new()).is_err());
        Ok(())
    }
}
