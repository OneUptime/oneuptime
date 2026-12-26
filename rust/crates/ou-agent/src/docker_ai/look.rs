//! What the AI agent of a container engine sees of it: which engine answers and in which
//! version, its part in a swarm, whether the agent can work on it and, if not, what a person
//! can change (Node's `DockerExecutor.probePosture`).

use super::engine::{describe_engine_host, engine_label, DOCKER_PROGRAM};
use super::executor::{is_container_engine, protected_with, DockerExecutor, OwnContainer};
use crate::posture::RawProbe;
use crate::resource_ai::{redact_output, ResourceAiConfig};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

/// How long `docker version` and `docker info` may take, side by side.
const LOOK_TIMEOUT: Duration = Duration::from_secs(6);

/// How long the engine may take to describe the agent's own container.
const OWN_CONTAINER_TIMEOUT: Duration = Duration::from_secs(4);

/// Under which name a look says which part the engine has in a swarm.
pub(crate) const SWARM_ROLE_DETAIL: &str = "swarmRole";

/// The part of a node on which no swarm command works.
pub(crate) const SWARM_WORKER: &str = "worker";

/// A text that is not blank, trimmed.
fn text_of<'a>(object: &'a Value, name: &str) -> Option<&'a str> {
    let text = object.get(name)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

/// The JSON object the docker CLI printed.
fn read_object(text: &str) -> Option<Value> {
    let answer: Value = serde_json::from_str(text.trim()).ok()?;
    answer.is_object().then_some(answer)
}

/// The engine as `docker version` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EngineVersion {
    /// The engine's own: Docker Engine's, or Podman's.
    pub(super) version: Option<String>,
    pub(super) api_version: Option<String>,
    pub(super) is_podman: bool,
}

impl EngineVersion {
    /// Reads `docker version --format json`; the error says why it is no answer of an engine.
    pub(super) fn read(text: &str) -> Result<Self, &'static str> {
        let answer = read_object(text).ok_or("its output is not JSON")?;
        let server = answer.get("Server").filter(|server| server.is_object());
        let server = server.ok_or("it printed no Server section")?;
        let is_podman = |part: &Value| {
            text_of(part, "Name").is_some_and(|name| name.to_lowercase().contains("podman"))
        };
        // Podman's Docker-compatible API names itself among the server's components, or as its
        // platform.
        let components = server.get("Components").and_then(Value::as_array);
        let podman = components.and_then(|all| all.iter().find(|part| is_podman(part)));
        let version = podman
            .and_then(|podman| text_of(podman, "Version"))
            .or_else(|| text_of(server, "Version"));
        Ok(Self {
            version: version.map(str::to_string),
            api_version: text_of(server, "ApiVersion").map(str::to_string),
            is_podman: podman.is_some() || server.get("Platform").is_some_and(is_podman),
        })
    }
}

/// What `docker info` says of the engine's part in a swarm, and of who runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EngineInfo {
    /// `inactive`, `active`, `locked`, `pending` or `error`.
    pub(super) swarm_state: String,
    /// `manager`, `worker`, or `inactive` for an engine that is neither right now.
    pub(super) swarm_role: &'static str,
    pub(super) swarm_error: Option<String>,
    /// `None` when the engine does not say.
    pub(super) is_rootless: Option<bool>,
}

impl EngineInfo {
    /// Reads `docker info --format json`.
    pub(super) fn read(text: &str) -> Option<Self> {
        let info = read_object(text)?;
        let swarm = info.get("Swarm").unwrap_or(&Value::Null);
        let swarm_state = text_of(swarm, "LocalNodeState")
            .unwrap_or_default()
            .to_lowercase();
        let is_in_control = swarm.get("ControlAvailable") == Some(&Value::Bool(true));
        let swarm_role = match (swarm_state.as_str(), is_in_control) {
            ("active", true) => "manager",
            ("active", false) => SWARM_WORKER,
            _ => "inactive",
        };
        let says_rootless = |option: &Value| {
            let option = option.as_str().unwrap_or_default();
            option.split(',').any(|part| part == "name=rootless")
        };
        let options = info.get("SecurityOptions").and_then(Value::as_array);
        Some(Self {
            swarm_error: text_of(swarm, "Error").map(str::to_string),
            is_rootless: options.map(|options| options.iter().any(says_rootless)),
            swarm_role,
            swarm_state,
        })
    }

    /// Why a Docker Swarm agent cannot work from this engine; `None` on a manager.
    fn swarm_problem(&self) -> Option<String> {
        let problem = match (self.swarm_role, self.swarm_state.as_str()) {
            ("manager", _) => return None,
            (SWARM_WORKER, _) => "This Docker engine is a swarm worker, and swarm commands (docker node ls, docker service ...) only work on a manager. Run the Docker Swarm AI agent on a manager node, next to the collector.".to_string(),
            (_, "locked") => "The swarm is locked on this manager (autolock is on): unlock it with docker swarm unlock, and the Docker Swarm AI agent can reach it again.".to_string(),
            (_, state @ ("pending" | "error")) => {
                let swarm = AiResourceType::DockerSwarmCluster;
                let said = self.swarm_error.as_deref().map(|said| {
                    format!(": {}", redact_output(swarm, DOCKER_PROGRAM, said))
                });
                let said = said.unwrap_or_default();
                format!("This engine's swarm membership is \"{state}\"{said}. The Docker Swarm AI agent needs a healthy manager node.")
            }
            _ => "This Docker engine is not part of a swarm. Run the Docker Swarm AI agent on a manager node of the swarm it serves.".to_string(),
        };
        Some(problem)
    }
}

/// What the looks before found or said.
#[derive(Debug, Default)]
struct Known {
    /// The agent's own container, once the engine named it or said that it has none like it.
    own: Option<OwnContainer>,
    /// The log says that another engine answers than the agent is made for.
    has_said_other_engine: bool,
}

/// The looks an agent takes at its container engine.
#[derive(Debug, Clone)]
pub(crate) struct EngineLook {
    executor: DockerExecutor,
    /// What the agent's settings protect.
    configured: Vec<String>,
    timeout: Duration,
    known: Arc<Mutex<Known>>,
}

impl EngineLook {
    /// The looks of an agent with these settings; `None` when its resource is no container
    /// engine.
    pub(crate) fn new(config: &ResourceAiConfig, env: &EnvSource) -> Option<Self> {
        let resource_type = config
            .resource_type
            .filter(|kind| is_container_engine(*kind))?;
        let executor = DockerExecutor::new(resource_type, env, None);
        Some(Self::of(executor, &config.protected_targets, LOOK_TIMEOUT))
    }

    /// The same, asking `program` in place of the docker CLI.
    #[cfg(test)]
    pub(crate) fn starting(mut self, program: &str) -> Self {
        self.executor.cli.binary = program.to_string();
        self
    }

    pub(super) fn of(executor: DockerExecutor, configured: &[String], timeout: Duration) -> Self {
        Self {
            executor,
            configured: configured.to_vec(),
            timeout,
            known: Arc::default(),
        }
    }

    /// One look, never longer than ten seconds.
    pub(crate) async fn take(&self) -> RawProbe {
        let host = describe_engine_host(&self.executor.cli.host);
        let mut look = RawProbe {
            details: vec![("dockerHost".to_string(), json!(host))],
            ..RawProbe::default()
        };
        look.reach_error = self.ask_the_engine(&mut look).await.err();
        look.reachable = look.reach_error.is_none();
        look.protected_targets = self.protected_targets();
        look
    }

    /// Takes down in `look` what the engine says of itself. The error says why the agent cannot
    /// work on it.
    async fn ask_the_engine(&self, look: &mut RawProbe) -> Result<(), String> {
        if let Some(problem) = &self.executor.address_problem {
            return Err(problem.clone());
        }
        let cli = &self.executor.cli;
        let as_json = ["--format", "json"];
        let (version, info) = tokio::join!(
            cli.ask(&["version"], &as_json, self.timeout),
            cli.ask(&["info"], &as_json, self.timeout)
        );
        let version = version.map_err(|unanswered| unanswered.report)?;
        let version = EngineVersion::read(&version).map_err(|why| {
            let (host, engine) = (describe_engine_host(&cli.host), engine_label(cli.resource_type));
            format!("docker version answered, but not with the engine's version ({why}). Check that {host} is a {engine} engine.")
        })?;
        self.say_which_engine(&version);
        let mut note = |name: &str, value: Value| look.details.push((name.to_string(), value));
        let engine = if version.is_podman {
            "podman"
        } else {
            "docker"
        };
        note("engine", json!(engine));
        if let Some(api_version) = &version.api_version {
            note("apiVersion", json!(api_version));
        }
        let info = info
            .map_err(|unanswered| unanswered.report)
            .and_then(|text| {
                EngineInfo::read(&text).ok_or_else(|| "docker info did not print JSON.".to_string())
            });
        if let Ok(info) = &info {
            note(SWARM_ROLE_DETAIL, json!(info.swarm_role));
            if let Some(is_rootless) = info.is_rootless {
                note("rootless", json!(is_rootless));
            }
        }
        look.tool_version = version.version;
        self.look_up_own_container().await;
        if cli.resource_type != AiResourceType::DockerSwarmCluster {
            return Ok(());
        }
        let info = info.map_err(|why| format!("The agent could not read this engine's swarm state, so it cannot tell whether it runs on a manager: {why}"))?;
        info.swarm_problem().map_or(Ok(()), Err)
    }

    /// Asks the engine which container the agent runs in, until it said so once: a change asks
    /// anew, this is for the agent's report.
    async fn look_up_own_container(&self) {
        if self.known.lock().own.is_some() {
            return;
        }
        let own = self.executor.own_container(OWN_CONTAINER_TIMEOUT).await;
        if !matches!(own, OwnContainer::Unknown(..)) {
            self.known.lock().own = Some(own);
        }
    }

    /// What the agent never changes on this engine, as far as it knows its own container.
    fn protected_targets(&self) -> Vec<String> {
        match &self.known.lock().own {
            Some(own) => protected_with(own, &self.configured),
            None => self.executor.process.protected_targets(&self.configured),
        }
    }

    /// Says once when another engine answers than the agent's settings name.
    fn say_which_engine(&self, version: &EngineVersion) {
        let resource_type = self.executor.cli.resource_type;
        if version.is_podman == (resource_type == AiResourceType::PodmanHost) {
            return;
        }
        let has_said = std::mem::replace(&mut self.known.lock().has_said_other_engine, true);
        if !has_said {
            warn!("{}", self.describe_other_engine(version));
        }
    }

    pub(super) fn describe_other_engine(&self, version: &EngineVersion) -> String {
        let host = describe_engine_host(&self.executor.cli.host);
        let answers = if version.is_podman {
            "Podman"
        } else {
            "Docker"
        };
        let serves = self.executor.cli.resource_type.info().sentence_name;
        format!("The engine at {host} is {answers}, but this agent serves a {serves}. Check ONEUPTIME_AI_AGENT_RESOURCE_TYPE and DOCKER_HOST.")
    }
}
