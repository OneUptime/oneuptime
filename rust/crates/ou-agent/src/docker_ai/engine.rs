//! The container engine a Docker, Podman or Docker Swarm AI agent works on: the address it
//! reaches the engine at, one docker command run there, in the sandbox, with an environment
//! made for it alone, and what a person can change when it fails.

use super::targets::TargetKind;
use crate::ai_agent::ingest::as_sentence;
use crate::posture::shown_limit;
use crate::resource_ai::{
    exec_result_from_capture, redact_output, GuardedCommand, ResourceCommandExecutionResult,
    RESOURCE_AI_AGENT_IMAGE,
};
use crate::spawn_sandbox::{self, JobPaths, SandboxCapture, SandboxRequest, DEFAULT_SPAWN_PATH};
use ou_config::EnvSource;
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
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

/// The two versions in what an engine says to a CLI that is too new or too old for it:
/// `client version A is too new. Maximum supported API version is B`.
fn api_versions<'a>(said: &'a str, too: &str, bound: &str) -> Option<(&'a str, &'a str)> {
    let version = |text: &'a str| {
        let is_part = |c: char| c.is_ascii_digit() || c == '.';
        let end = text.find(|c: char| !is_part(c)).unwrap_or(text.len());
        let version = text[..end].trim_end_matches('.');
        version.contains('.').then_some(version)
    };
    let (_, asked) = said.split_once("client version ")?;
    let (_, rest) = asked.split_once(too)?;
    let (_, spoken) = rest.split_once(bound)?;
    Some((version(asked)?, version(spoken)?))
}

/// Why the engine did not answer a question of the agent's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unanswered {
    /// What went wrong, as the docker CLI or the sandbox said it, credentials masked.
    pub said: String,
    /// The same as sentences of their own, with what a person can change.
    pub report: String,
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

    async fn capture(&self, args: Vec<String>, timeout: Duration) -> SandboxCapture {
        let request = SandboxRequest {
            binary: self.binary.clone(),
            args,
            private_dirs: vec![DOCKER_CONFIG_DIR_NAME.to_string()],
            timeout,
            max_output_bytes: spawn_sandbox::MAX_OUTPUT_BYTES,
        };
        spawn_sandbox::capture(&request, |paths| self.environment(paths)).await
    }

    /// Runs one command the policy allowed, its arguments exactly as judged. When it fails and
    /// a person can change something about that, the error says what.
    pub(super) async fn run(
        &self,
        guarded: &GuardedCommand,
        timeout: Duration,
    ) -> ResourceCommandExecutionResult {
        let captured = self.capture(guarded.args.clone(), timeout).await;
        let has_started = captured.setup_error.is_none() && captured.spawn_error.is_none();
        let timed_out = captured.timed_out;
        let advice = self.advice(&captured.stderr);
        let mut result = exec_result_from_capture(
            self.resource_type,
            DOCKER_PROGRAM,
            &self.binary,
            timeout,
            captured,
        );
        if result.success || !has_started {
            return result;
        }
        if timed_out {
            let has_printed = !(result.stdout.trim().is_empty() && result.stderr.trim().is_empty());
            result.error = Some(self.describe_time_limit(guarded, timeout, has_printed));
        }
        if let (Some(error), Some(advice)) = (&mut result.error, advice) {
            *error = format!("{} {advice}", as_sentence(error));
        }
        result
    }

    /// Why a command was stopped at its time limit. The engine goes on with a change when the
    /// command line that asked for it is gone.
    fn describe_time_limit(
        &self,
        guarded: &GuardedCommand,
        timeout: Duration,
        has_printed: bool,
    ) -> String {
        let killed = spawn_sandbox::describe_kill(timeout, true, DOCKER_PROGRAM);
        if guarded.tier != ResourceCommandTier::Read {
            let look = if guarded.policy.targets.is_empty() {
                "ps -a".to_string()
            } else {
                let kind = TargetKind::of_command(&guarded.args).word();
                format!("{kind} inspect {}", guarded.policy.targets.join(" "))
            };
            let engine = engine_label(self.resource_type);
            return format!("{killed}: the {engine} engine goes on with a change it was asked for when the command line is gone, so it may still be carried out. Check {DOCKER_PROGRAM} {look} before running it again.");
        }
        if has_printed {
            return killed;
        }
        let silence = self.describe_silence();
        format!("{killed}: {DOCKER_PROGRAM} produced no output at all, so {silence}.")
    }

    /// `the Docker engine at unix:///var/run/docker.sock`.
    fn engine(&self) -> String {
        let (engine, host) = (engine_label(self.resource_type), &self.host);
        format!("the {engine} engine at {}", describe_engine_host(host))
    }

    /// What it means that the engine says nothing at all.
    fn describe_silence(&self) -> String {
        let check = if is_unix_socket_address(&self.host) {
            "that the daemon is running and not hung"
        } else {
            "that it is up and that the network lets the agent reach it"
        };
        format!("{} never answered: check {check}", self.engine())
    }

    /// What a person can change about one of the engine's usual complaints (`stderr`), or
    /// `None`: a container that is missing is the command's business. Made of fixed words, the
    /// engine's address and version numbers, never of `stderr` itself, in which no credential
    /// is masked yet.
    fn advice(&self, stderr: &str) -> Option<String> {
        let said = stderr.to_lowercase();
        let says = |any_of: &[&str]| any_of.iter().any(|words| said.contains(words));
        let engine = engine_label(self.resource_type);
        let host = describe_engine_host(&self.host);

        if says(&["permission denied"]) && says(&["socket", "dial unix", "unix://"]) {
            return Some(format!("The AI agent may not open the {engine} engine socket ({host}): run the AI agent container as root (user: \"0:0\" in docker-compose.yml, --user 0:0 with docker run), as the collector does, because the socket is root-owned."));
        }
        let new = api_versions(&said, " is too new", "maximum supported api version is ");
        let old = api_versions(&said, " is too old", "minimum supported api version is ");
        let refused = new
            .map(|(asked, spoken)| {
                let speaks = format!("The {engine} engine speaks Docker API {spoken} at most");
                (speaks, asked, spoken)
            })
            .or(old.map(|(asked, spoken)| {
                let needs = format!("The {engine} engine needs Docker API {spoken} or newer");
                (needs, asked, spoken)
            }));
        if let Some((engine_says, asked, spoken)) = refused {
            let set = format!("set DOCKER_API_VERSION={spoken} on the AI agent");
            return Some(match &self.api_version {
                Some(pinned) => format!("{engine_says}, and DOCKER_API_VERSION={pinned} on the AI agent asks for {asked}: {set}, or leave it empty so the docker CLI negotiates the version itself."),
                None => format!("{engine_says}, and the docker CLI asked for {asked}: {set}."),
            });
        }
        if says(&["this node is not a swarm manager"]) {
            return Some("This engine is a swarm worker, and swarm commands only work on a manager: run the Docker Swarm AI agent on a manager node, next to the collector.".to_string());
        }
        if says(&["this node is not part of a swarm"]) {
            return Some("This engine is not part of a swarm: run the Docker Swarm AI agent on a manager node of the swarm it serves.".to_string());
        }
        let is_no_socket = says(&["dial unix "])
            && says(&[
                ": connect: no such file or directory",
                ": connect: connection refused",
            ]);
        let is_unreachable = is_no_socket
            || says(&[
                "cannot connect to the docker daemon",
                "failed to connect to the docker api",
                "error during connect",
            ]);
        if !is_unreachable {
            return None;
        }
        let unreachable = format!("The AI agent cannot reach the {engine} engine at {host}:");
        let Some(socket) = self.host.strip_prefix("unix://") else {
            return Some(format!("{unreachable} check that the engine listens there and that the network lets the agent reach it (or mount the engine socket and leave DOCKER_HOST unset)."));
        };
        let is_on = if self.resource_type == AiResourceType::PodmanHost {
            "that the Podman API socket is enabled (sudo systemctl enable --now podman.socket)"
        } else {
            "that the Docker daemon is running"
        };
        Some(format!("{unreachable} mount the socket into the AI agent container (-v {socket}:{socket}:ro, as the collector does) and check {is_on}."))
    }

    /// What `docker KIND inspect TARGET...` prints.
    pub(super) async fn inspect(
        &self,
        kind: &str,
        targets: &[String],
        timeout: Duration,
    ) -> Result<String, Unanswered> {
        let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
        self.ask(&[kind, "inspect"], &targets, timeout).await
    }

    /// What the docker CLI prints to a question of the agent's own, never to a command
    /// OneUptime sent.
    pub(super) async fn ask(
        &self,
        command: &[&str],
        rest: &[&str],
        timeout: Duration,
    ) -> Result<String, Unanswered> {
        let args = [command, rest].concat();
        let args = args.into_iter().map(str::to_string).collect();
        let captured = self.capture(args, timeout).await;
        let command = format!("{DOCKER_PROGRAM} {}", command.join(" "));
        self.read_answer(&command, timeout, captured)
    }

    fn read_answer(
        &self,
        command: &str,
        timeout: Duration,
        captured: SandboxCapture,
    ) -> Result<String, Unanswered> {
        let unanswered = |said: String, advice: Option<String>| {
            let advice = advice.map(|advice| format!(" {advice}"));
            Err(Unanswered {
                report: format!("{said}.{}", advice.unwrap_or_default()),
                said,
                unknown_object: false,
            })
        };
        if let Some(problem) = captured.setup_error {
            let said =
                format!("Could not prepare a private directory for {DOCKER_PROGRAM}: {problem}");
            return unanswered(said, None);
        }
        if let Some((not_found, message)) = captured.spawn_error {
            if !not_found {
                return unanswered(format!("Could not start {DOCKER_PROGRAM}: {message}"), None);
            }
            let binary = &self.binary;
            return unanswered(
                format!("{DOCKER_PROGRAM} is not installed here ({binary} was not found)"),
                Some(format!(
                    "Use the {RESOURCE_AI_AGENT_IMAGE} image, which includes it."
                )),
            );
        }
        if captured.timed_out {
            let said = format!("{command} did not answer within {}", shown_limit(timeout));
            return Err(Unanswered {
                report: format!("{said}: {}.", self.describe_silence()),
                said,
                unknown_object: false,
            });
        }
        if captured.exit_code == Some(0) {
            return Ok(captured.stdout);
        }
        if captured.signaled {
            return unanswered(format!("{command} was ended by a signal"), None);
        }
        let reason = spawn_sandbox::last_stderr_line(&redact_output(
            self.resource_type,
            DOCKER_PROGRAM,
            &captured.stderr,
        ));
        let said = if reason.is_empty() {
            format!("{command} failed")
        } else {
            format!("{command}: {reason}")
        };
        let advice = self.advice(&captured.stderr);
        let advice = advice.map(|advice| format!(" {advice}"));
        let stderr = captured.stderr.to_lowercase();
        Err(Unanswered {
            report: format!(
                "The agent cannot reach {} ({said}).{}",
                self.engine(),
                advice.unwrap_or_default()
            ),
            said,
            unknown_object: ["no such container", "no such object"]
                .iter()
                .any(|known| stderr.contains(known)),
        })
    }
}
