//! Unified OneUptime host, container, Kubernetes, and AI daemon agent skeleton (Phase 2 target).

use clap::Parser;
use ou_config::EnvSource;
use serde_json::json;
use std::process::ExitCode;

/// Supported native collector modules per ADR-003.
pub const SUPPORTED_COLLECTORS: &[&str] = &[
    "host",
    "docker",
    "podman",
    "docker-swarm",
    "proxmox",
    "host-ai",
    "k8s-logs",
    "k8s-cost",
    "k8s-ai",
    "resource-ai",
];

/// CLI flags for `oneuptime-agent`.
#[derive(Debug, Parser)]
#[command(name = "oneuptime-agent", version, about = "Unified OneUptime Agent")]
pub struct AgentCli {
    /// Comma-separated collector modules to enable (default: `host`).
    #[arg(long, default_value = "host")]
    pub collector: String,
    /// Print agent configuration as JSON and exit.
    #[arg(long)]
    pub check_config: bool,
}

/// Parses and validates `oneuptime-agent` CLI arguments.
pub fn run_agent_cli<I, T>(args: I, env: &EnvSource) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = AgentCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let _ = format!("{cli:?}");
    let mut collectors = Vec::new();
    for item in cli
        .collector
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !SUPPORTED_COLLECTORS.contains(&item) {
            return Err(format!("unsupported collector '{item}'"));
        }
        collectors.push(item);
    }
    let endpoint = env
        .get_non_empty("ONEUPTIME_URL")
        .unwrap_or_else(|| "http://localhost".to_string());
    Ok(json!({
        "binary": "oneuptime-agent",
        "version": env!("CARGO_PKG_VERSION"),
        "collectors": collectors,
        "checkConfig": cli.check_config,
        "endpoint": endpoint,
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
    match run_agent_cli(std::env::args_os(), &env) {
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
    fn agent_cli_validates_collectors() -> Result<(), Box<dyn std::error::Error>> {
        let out = run_agent_cli(
            [
                "oneuptime-agent",
                "--collector",
                "host,k8s-logs",
                "--check-config",
            ],
            &EnvSource::new(),
        )?;
        assert!(out.contains("k8s-logs"));
        assert!(run_agent_cli(
            ["oneuptime-agent", "--collector", "vmware"],
            &EnvSource::new()
        )
        .is_err());
        assert!(run_agent_cli(["oneuptime-agent", "--unknown-flag"], &EnvSource::new()).is_err());
        Ok(())
    }
}
