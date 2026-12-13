//! nginx, configured for the primary host's certificate and reloaded: the
//! configuration is rendered again for the certificate when it does not name
//! it yet, and nginx is checked and reloaded then, or whenever a reload is
//! asked for. Each way of copying says its failures in its own words
//! ([`configure_primary_host`] as `CertificateFetch.js`, and
//! [`crate::from_database`] as `NginxConfigurator`).
//!
//! nginx runs with this process's own standard output and error, as
//! `Exec.executeCommandInheritStdio` runs it: `nginx.conf` logs errors to
//! `/var/log/nginx/error.log`, which the nginx image links to `/dev/stderr`,
//! and nginx cannot open that when its standard error is a pipe. What nginx
//! says goes to the container's log, beside the sidecar's lines.

use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::process::Command;

use crate::files::{error_code, node_error};
use crate::host_certificate::SERVER_CERTS_FOLDER;
use crate::{Env, Paths};

/// How long the script that renders the configuration, and each run of
/// nginx, may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// How a command failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandFailure {
    /// It could not be started: the code of why (`ENOENT`).
    Spawn(String),
    /// It ended with a status other than 0.
    Status(i32),
    /// A signal ended it: the signal's name (`SIGTERM`).
    Signal(String),
    /// It ran longer than [`COMMAND_TIMEOUT`], and was stopped.
    TimedOut,
}

/// A script's run: what it said, and how it failed, if it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRun {
    /// What it wrote to standard output.
    pub stdout: String,
    /// What it wrote to standard error.
    pub stderr: String,
    /// How it failed, or `None` when it did not.
    pub failure: Option<CommandFailure>,
}

/// A signal's name, as Node names it.
fn signal_name(signal: i32) -> String {
    [
        (1, "SIGHUP"),
        (2, "SIGINT"),
        (3, "SIGQUIT"),
        (6, "SIGABRT"),
        (9, "SIGKILL"),
        (11, "SIGSEGV"),
        (13, "SIGPIPE"),
        (15, "SIGTERM"),
    ]
    .iter()
    .find(|(number, _)| *number == signal)
    .map_or_else(|| signal.to_string(), |(_, name)| (*name).to_string())
}

/// How a command that ran ended, when it failed.
fn failure_of(status: ExitStatus) -> Option<CommandFailure> {
    match (status.code(), status.signal()) {
        (Some(0), _) => None,
        (Some(code), _) => Some(CommandFailure::Status(code)),
        (None, Some(signal)) => Some(CommandFailure::Signal(signal_name(signal))),
        (None, None) => Some(CommandFailure::Signal("null".to_string())),
    }
}

/// Runs a script to its end, its output kept, as `execFile` does.
pub async fn run_script(command: &Path, args: &[&str], environment: &Env) -> ScriptRun {
    let output = Command::new(command)
        .args(args)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let ran = |stdout: &[u8], stderr: &[u8], failure| ScriptRun {
        stdout: String::from_utf8_lossy(stdout).into_owned(),
        stderr: String::from_utf8_lossy(stderr).into_owned(),
        failure,
    };
    match tokio::time::timeout(COMMAND_TIMEOUT, output).await {
        Err(_) => ran(&[], &[], Some(CommandFailure::TimedOut)),
        Ok(Err(error)) => ran(&[], &[], Some(spawn_failure(error))),
        Ok(Ok(output)) => ran(&output.stdout, &output.stderr, failure_of(output.status)),
    }
}

/// A command that could not be started, or waited for.
fn spawn_failure(error: std::io::Error) -> CommandFailure {
    CommandFailure::Spawn(error_code(&error))
}

/// Runs a command with this process's own standard output and error, as
/// `spawn` with `stdio: inherit` does.
pub async fn run_inheriting(
    command: &Path,
    args: &[&str],
    environment: &Env,
) -> Result<(), CommandFailure> {
    let mut child = Command::new(command)
        .args(args)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(spawn_failure)?;
    match tokio::time::timeout(COMMAND_TIMEOUT, child.wait()).await {
        Ok(waited) => failure_of(waited.map_err(spawn_failure)?).map_or(Ok(()), Err),
        // Dropped, it is killed.
        Err(_) => Err(CommandFailure::TimedOut),
    }
}

/// The directive nginx's configuration names the primary host's
/// certificate with, when it serves it.
pub fn certificate_directive(paths: &Paths, hostname: &str) -> String {
    let certificate = paths
        .certificates_directory
        .join(SERVER_CERTS_FOLDER)
        .join(format!("{hostname}.crt"));
    format!("ssl_certificate {};", certificate.display())
}

/// Whether nginx's configuration names the primary host's certificate: a
/// configuration that cannot be read names none.
pub async fn names_certificate(paths: &Paths, hostname: &str) -> bool {
    tokio::fs::read(&paths.default_conf_path)
        .await
        .is_ok_and(|bytes| {
            String::from_utf8_lossy(&bytes).contains(&certificate_directive(paths, hostname))
        })
}

/// The log files nginx's configuration names: `nginx -t` fails without
/// them.
pub async fn ensure_log_files(paths: &Paths) -> Result<(), String> {
    tokio::fs::create_dir_all(&paths.log_directory)
        .await
        .map_err(|error| node_error(&error, "mkdir", &paths.log_directory))?;
    for name in ["access.log", "error.log"] {
        let log = paths.log_directory.join(name);
        if !tokio::fs::try_exists(&log).await.unwrap_or(false) {
            tokio::fs::write(&log, "")
                .await
                .map_err(|error| node_error(&error, "open", &log))?;
        }
    }
    Ok(())
}

/// The arguments nginx is checked with, then reloaded with.
pub fn check_and_reload_arguments(paths: &Paths) -> [Vec<String>; 2] {
    let conf = paths.nginx_conf_path.display().to_string();
    [
        vec!["-t".to_string(), "-c".to_string(), conf.clone()],
        vec![
            "-c".to_string(),
            conf,
            "-s".to_string(),
            "reload".to_string(),
        ],
    ]
}

/// The environment the configuration is rendered for `hostname` in.
pub fn rendering_environment(env: &Env, hostname: &str) -> Env {
    let mut environment = env.clone();
    environment.insert("PRIMARY_DOMAIN".to_string(), hostname.to_string());
    environment
}

/// nginx serves the primary host's certificate, as `CertificateFetch.js`'s
/// `configurePrimaryHost` has it: whether nginx was reloaded, or why not, in
/// its words.
pub async fn configure_primary_host(
    paths: &Paths,
    env: &Env,
    hostname: &str,
    reload: bool,
) -> Result<bool, String> {
    let names_it = names_certificate(paths, hostname).await;
    if names_it && !reload {
        return Ok(false);
    }
    let environment = rendering_environment(env, hostname);
    if !names_it {
        let script = &paths.envsubst_script;
        let ran = run_script(script, &[], &environment).await;
        if let Some(failure) = ran.failure {
            // `${command} ${args.join(" ")} failed: ${stderr.trim() || error.message}`
            let stderr = ou_admin::text::js_trim(&ran.stderr);
            let why = match failure {
                _ if !stderr.is_empty() => stderr.to_string(),
                CommandFailure::Spawn(code) => format!("spawn {} {code}", script.display()),
                _ => format!("Command failed: {}\n", script.display()),
            };
            return Err(format!("{}  failed: {why}", script.display()));
        }
    }
    ensure_log_files(paths).await?;
    for args in check_and_reload_arguments(paths) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if let Err(failure) = run_inheriting(&paths.nginx, &args, &environment).await {
            let why = match failure {
                CommandFailure::Spawn(code) => format!("spawn {} {code}", paths.nginx.display()),
                CommandFailure::Status(code) => {
                    format!("it exited with status {code}, and said why above")
                }
                CommandFailure::Signal(signal) => {
                    format!("it exited with signal {signal}, and said why above")
                }
                CommandFailure::TimedOut => {
                    "it exited with signal SIGTERM, and said why above".to_string()
                }
            };
            return Err(format!("nginx {} failed: {why}", args.join(" ")));
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_are_named_as_node_names_them() {
        assert_eq!(signal_name(15), "SIGTERM");
        assert_eq!(signal_name(64), "64");
        assert_eq!(failure_of(ExitStatus::from_raw(0)), None);
        assert_eq!(
            failure_of(ExitStatus::from_raw(9)),
            Some(CommandFailure::Signal("SIGKILL".to_string()))
        );
        assert_eq!(
            failure_of(ExitStatus::from_raw(3 << 8)),
            Some(CommandFailure::Status(3))
        );
        // Stopped, not ended: neither a status nor a signal it ended with.
        assert_eq!(
            failure_of(ExitStatus::from_raw(0x137f)),
            Some(CommandFailure::Signal("null".to_string()))
        );
    }
}
