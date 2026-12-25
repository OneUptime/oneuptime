//! The container engine a Docker, Podman or Docker Swarm AI agent works on: the address it
//! reaches the engine at, and one docker command run there, in the sandbox, with an environment
//! made for it alone.

use crate::posture::shown_limit;
use crate::resource_ai::{redact_output, run_sandboxed, ResourceCommandExecutionResult};
use crate::spawn_sandbox::{self, JobPaths, SandboxCapture, SandboxRequest, DEFAULT_SPAWN_PATH};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use std::time::Duration;
use url::Url;

/// The program the policy tiers and the output belongs to. Podman and Docker Swarm are driven
/// with it too.
pub(super) const DOCKER_PROGRAM: &str = "docker";

/// Inside each job directory: the empty, private `DOCKER_CONFIG`.
const DOCKER_CONFIG_DIR_NAME: &str = "docker-config";

/// Where each engine's socket is when nothing says otherwise.
const DEFAULT_DOCKER_ENGINE_HOST: &str = "unix:///var/run/docker.sock";
const DEFAULT_PODMAN_ENGINE_HOST: &str = "unix:///run/podman/podman.sock";

/// The engine as a refusal names it: a swarm is reached through a Docker engine.
pub(super) fn engine_label(resource_type: AiResourceType) -> &'static str {
    if resource_type == AiResourceType::PodmanHost {
        "Podman"
    } else {
        "Docker"
    }
}

fn default_engine_host(resource_type: AiResourceType) -> &'static str {
    if resource_type == AiResourceType::PodmanHost {
        DEFAULT_PODMAN_ENGINE_HOST
    } else {
        DEFAULT_DOCKER_ENGINE_HOST
    }
}

/// The settings that say where the engine is, the first one set winning.
fn engine_host_settings(resource_type: AiResourceType) -> &'static [&'static str] {
    if resource_type == AiResourceType::PodmanHost {
        &["DOCKER_HOST", "PODMAN_HOST", "CONTAINER_HOST"]
    } else {
        &["DOCKER_HOST"]
    }
}

fn has_blank_or_nul(text: &str) -> bool {
    text.chars().any(|c| c.is_whitespace() || c == '\0')
}

/// `unix://` and an absolute path.
fn is_unix_socket_address(value: &str) -> bool {
    value
        .strip_prefix("unix://")
        .is_some_and(|path| path.starts_with('/') && path.len() > 1 && !has_blank_or_nul(path))
}

/// `tcp://HOST[:PORT]` and nothing else: no login, no path, no query.
fn is_tcp_address(value: &str) -> bool {
    if !value.starts_with("tcp://") || has_blank_or_nul(value) {
        return false;
    }
    Url::parse(value).is_ok_and(|url| {
        url.host_str().is_some_and(|host| !host.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

/// An engine address as a person may read it: never with the login somebody wrote into it.
pub(super) fn describe_engine_host(host: &str) -> String {
    let host = host.trim();
    if is_unix_socket_address(host) {
        return host.to_string();
    }
    let (scheme, rest) = host.split_at(host.find("://").map_or(0, |at| at + "://".len()));
    let rest = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
    format!("{scheme}{rest}")
}

/// Where the agent reaches its engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EngineAddress {
    pub host: String,
    /// Why the agent cannot use the address it was given, with what to set instead.
    pub problem: Option<String>,
}

/// The engine's address: what the agent's settings say, else the socket of its kind. Only a
/// socket or a plain `tcp://HOST:PORT`: an `ssh://` host needs keys the agent must not have, and
/// TLS client certificates are never handed to the CLI, whose environment is closed.
pub(super) fn resolve_engine_address(
    env: &EnvSource,
    resource_type: AiResourceType,
) -> EngineAddress {
    let fallback = default_engine_host(resource_type);
    let configured = engine_host_settings(resource_type)
        .iter()
        .find_map(|name| env.get_non_empty(name).map(|value| (*name, value)));
    let Some((name, host)) = configured else {
        return EngineAddress {
            host: fallback.to_string(),
            problem: None,
        };
    };
    if is_unix_socket_address(&host) || is_tcp_address(&host) {
        return EngineAddress {
            host,
            problem: None,
        };
    }
    let problem = format!(
        "{name}=\"{}\" is not an engine address this agent can use: it reaches the {} engine through its socket (unix:///path/to/socket) or plain tcp://HOST:PORT (no ssh://, no TLS client certificates). Set {name} on the AI agent to one of those, or leave it unset to use {fallback}.",
        describe_engine_host(&host),
        engine_label(resource_type)
    );
    EngineAddress {
        host,
        problem: Some(problem),
    }
}

/// Why the engine did not describe the objects it was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unanswered {
    /// What went wrong, as the docker CLI or the sandbox said it, credentials masked.
    pub said: String,
    /// The engine did answer: it knows no such object.
    pub unknown_object: bool,
}

/// The docker CLI as this agent runs it.
#[derive(Debug, Clone)]
pub(super) struct DockerCli {
    pub resource_type: AiResourceType,
    pub binary: String,
    /// The engine it talks to.
    pub host: String,
    /// The API version the operator pinned; without one the CLI negotiates it.
    pub api_version: Option<String>,
}

impl DockerCli {
    /// The CLI's COMPLETE environment: the engine it talks to and an empty, private
    /// `DOCKER_CONFIG`, so no registry login or context of anyone's is ever read, and nothing
    /// else the agent's own environment holds.
    fn environment(&self, paths: &JobPaths<'_>) -> Vec<(String, String)> {
        let mut environment = vec![
            ("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string()),
            ("HOME".to_string(), paths.job.home().display().to_string()),
            ("DOCKER_HOST".to_string(), self.host.clone()),
            ("DOCKER_CLI_HINTS".to_string(), "false".to_string()),
            ("NO_COLOR".to_string(), "1".to_string()),
        ];
        if let Some(config) = paths.private_dir(DOCKER_CONFIG_DIR_NAME) {
            environment.push(("DOCKER_CONFIG".to_string(), config.display().to_string()));
        }
        if let Some(version) = &self.api_version {
            environment.push(("DOCKER_API_VERSION".to_string(), version.clone()));
        }
        environment
    }

    /// Run one command the policy allowed, its arguments exactly as judged.
    pub(super) async fn run(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> ResourceCommandExecutionResult {
        run_sandboxed(
            self.resource_type,
            DOCKER_PROGRAM,
            &self.binary,
            args,
            &[DOCKER_CONFIG_DIR_NAME],
            timeout,
            |paths| self.environment(paths),
        )
        .await
    }

    /// What `docker KIND inspect TARGET...` prints: the agent's own question, never a command
    /// OneUptime sent.
    pub(super) async fn inspect(
        &self,
        kind: &str,
        targets: &[String],
        timeout: Duration,
    ) -> Result<String, Unanswered> {
        let mut args = vec![kind.to_string(), "inspect".to_string()];
        args.extend(targets.iter().cloned());
        let request = SandboxRequest {
            binary: self.binary.clone(),
            args,
            private_dirs: vec![DOCKER_CONFIG_DIR_NAME.to_string()],
            timeout,
            max_output_bytes: spawn_sandbox::MAX_OUTPUT_BYTES,
        };
        let captured = spawn_sandbox::capture(&request, |paths| self.environment(paths)).await;
        let command = format!("{DOCKER_PROGRAM} {kind} inspect");
        self.read_inspect(&command, timeout, captured)
    }

    fn read_inspect(
        &self,
        command: &str,
        timeout: Duration,
        captured: SandboxCapture,
    ) -> Result<String, Unanswered> {
        let unanswered = |said: String| {
            Err(Unanswered {
                said,
                unknown_object: false,
            })
        };
        if let Some(problem) = captured.setup_error {
            return unanswered(format!(
                "Could not prepare a private directory for {DOCKER_PROGRAM}: {problem}"
            ));
        }
        if let Some((not_found, message)) = captured.spawn_error {
            return unanswered(if not_found {
                format!(
                    "{DOCKER_PROGRAM} is not installed here ({} was not found)",
                    self.binary
                )
            } else {
                format!("Could not start {DOCKER_PROGRAM}: {message}")
            });
        }
        if captured.timed_out {
            return unanswered(format!(
                "{command} did not answer within {}",
                shown_limit(timeout)
            ));
        }
        if captured.exit_code == Some(0) {
            return Ok(captured.stdout);
        }
        let stderr = captured.stderr.to_lowercase();
        let reason = spawn_sandbox::last_stderr_line(&redact_output(
            self.resource_type,
            DOCKER_PROGRAM,
            &captured.stderr,
        ));
        Err(Unanswered {
            said: if reason.is_empty() {
                format!("{command} failed")
            } else {
                format!("{command}: {reason}")
            },
            unknown_object: ["no such container", "no such object"]
                .iter()
                .any(|known| stderr.contains(known)),
        })
    }
}
