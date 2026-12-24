//! Runs the docker CLI for a Docker host, a Podman host or a Docker Swarm cluster (Node's
//! `DockerExecutor`).
//!
//! Right before a change runs, the agent asks the engine two things: which container it runs in
//! itself, and what each target of the change really is. The object the engine finds is held to
//! the protected targets by its id, by every name it goes by and by what it belongs to, and to
//! the write targets by its own names; and a change its state makes more than its tier says is
//! left to a person. What the engine does not answer is not changed. A read is never looked up.

use super::engine::{
    describe_engine_host, engine_label, resolve_engine_address, DockerCli, EngineAddress,
    DOCKER_PROGRAM,
};
use super::targets::{
    parse_own_container_inspect, parse_target_inspect, short_id, OwnContainerFacts, TargetIdentity,
    TargetKind,
};
use super::{
    DockerProcess, ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES, ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES,
};
use crate::resource_ai::{
    merge_targets, never_ran, refusal_prefix, GuardedCommand, PrepareGuard, ResourceAiConfig,
    ResourceCommandExecutionResult, WRITE_TARGETS_ENV,
};
use ou_config::EnvSource;
use ou_resource_policy::{get_write_scope_refusal, AiResourceType};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// How long the engine may take to say what a change touches; never more than the command's own
/// budget.
const TARGET_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// How long it may take to describe the agent's own container for the agent's report.
const OWN_CONTAINER_REPORT_TIMEOUT: Duration = Duration::from_secs(4);

/// Whether a resource of this type is a container engine, driven with the docker CLI.
pub(crate) fn is_container_engine(resource_type: AiResourceType) -> bool {
    matches!(
        resource_type,
        AiResourceType::DockerHost
            | AiResourceType::PodmanHost
            | AiResourceType::DockerSwarmCluster
    )
}

/// The container the agent itself runs in, as its engine knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OwnContainer {
    /// Nothing of the agent's to protect on this engine: it does not run in a container, or the
    /// engine knows none by its id (which stays protected).
    NotHere(Option<String>),
    Here(String, OwnContainerFacts),
    /// The engine did not say: the id, and why.
    Unknown(String, String),
}

/// What OneUptime AI never changes through this agent: its own container (by its id, its name
/// and its Swarm service), OneUptime's docker-family agent containers and, in a stack, their
/// services, OneUptime's other agent containers on this engine, and the configured targets.
fn protected_with(own: &OwnContainer, configured: &[String]) -> Vec<String> {
    let mut mine: Vec<String> = Vec::new();
    let mut stack_services: Vec<String> = Vec::new();
    match own {
        OwnContainer::NotHere(id) => mine.extend(id.clone()),
        OwnContainer::Unknown(id, _) => mine.push(id.clone()),
        OwnContainer::Here(id, facts) => {
            mine.push(id.clone());
            mine.extend(facts.name.clone());
            mine.extend(facts.swarm_service.clone());
            // docker stack deploy names each service <stack>_<service>.
            if let Some(stack) = &facts.stack {
                stack_services = ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES
                    .iter()
                    .map(|name| format!("{stack}_{name}"))
                    .collect();
            }
        }
    }
    let named =
        |names: &[&str]| -> Vec<String> { names.iter().map(|name| (*name).to_string()).collect() };
    merge_targets(&[
        &mine,
        &named(ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES),
        &stack_services,
        &named(ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES),
        configured,
    ])
}

impl DockerProcess {
    /// What the agent protects before its engine has named its own container: the id `/proc`
    /// gives it, and the rest of [`protected_with`].
    pub fn protected_targets(&self, configured: &[String]) -> Vec<String> {
        protected_with(&OwnContainer::NotHere(self.own_container_id()), configured)
    }
}

/// The command's own time budget.
fn command_timeout(guarded: &GuardedCommand) -> Duration {
    Duration::from_millis(guarded.timeout_in_ms.clamp(1_000, 300_000))
}

/// The executor of one container engine.
#[derive(Debug, Clone)]
pub(crate) struct DockerExecutor {
    cli: DockerCli,
    /// Why the agent cannot use the engine address it was given.
    address_problem: Option<String>,
    /// The agent was told that its Swarm node is a worker.
    on_swarm_worker: bool,
    process: DockerProcess,
    lookup_timeout: Duration,
}

impl DockerExecutor {
    /// The executor of a `resource_type` with the agent's environment. `binary` stands in for
    /// the docker CLI in tests.
    pub(crate) fn new(
        resource_type: AiResourceType,
        env: &EnvSource,
        binary: Option<&str>,
    ) -> Self {
        let EngineAddress { host, problem } = resolve_engine_address(env, resource_type);
        Self {
            cli: DockerCli {
                resource_type,
                binary: binary.unwrap_or(DOCKER_PROGRAM).to_string(),
                host,
                api_version: env.get_non_empty("DOCKER_API_VERSION"),
            },
            address_problem: problem,
            on_swarm_worker: resource_type == AiResourceType::DockerSwarmCluster
                && env
                    .get_non_empty("DOCKER_SWARM_ROLE")
                    .is_some_and(|role| role.eq_ignore_ascii_case("worker")),
            process: DockerProcess::system(),
            lookup_timeout: TARGET_LOOKUP_TIMEOUT,
        }
    }

    /// The same, reading the agent's own container from another `/proc` and waiting less for the
    /// engine (tests).
    #[cfg(test)]
    pub(super) fn with_process(mut self, process: DockerProcess, lookup_timeout: Duration) -> Self {
        self.process = process;
        self.lookup_timeout = lookup_timeout;
        self
    }

    /// Runs one command, or says why the engine's address cannot be used.
    pub(crate) async fn run(&self, guarded: &GuardedCommand) -> ResourceCommandExecutionResult {
        if let Some(problem) = &self.address_problem {
            return never_ran(format!(
                "{}: {problem}",
                refusal_prefix(Some(self.cli.resource_type))
            ));
        }
        self.cli.run(&guarded.args, command_timeout(guarded)).await
    }

    /// Why this change does not run, by what the engine says of the agent's own container and of
    /// each target, or `None`.
    pub(crate) async fn refusal_before_change(
        &self,
        config: &ResourceAiConfig,
        guarded: &GuardedCommand,
    ) -> Option<String> {
        if let Some(problem) = &self.address_problem {
            return Some(problem.clone());
        }
        if self.on_swarm_worker {
            return Some(
                "Docker Swarm write commands require a manager node, but this agent is on a worker node."
                    .to_string(),
            );
        }
        let mut targets: Vec<String> = Vec::new();
        for target in &guarded.policy.targets {
            if !target.is_empty() && !targets.contains(target) {
                targets.push(target.clone());
            }
        }
        let budget = self.lookup_timeout.min(command_timeout(guarded));
        let (own, identities) = tokio::join!(
            self.own_container(budget),
            self.identify(guarded, &targets, budget)
        );
        if let OwnContainer::Unknown(id, said) = &own {
            return Some(format!(
                "\"{}\" changes the {}, and the agent could not look up its own container ({}) on the {} engine at {} ({said}). It never changes itself, so it runs no change until the engine tells it which container it is.",
                guarded.display_command,
                self.cli.resource_type.info().sentence_name,
                short_id(id),
                engine_label(self.cli.resource_type),
                describe_engine_host(&self.cli.host),
            ));
        }
        let protected = protected_with(&own, &config.protected_targets);
        // The guard's check again, now that the agent's own container has its names.
        if let Some(refusal) = PrepareGuard::describe_write_refusal(
            config,
            &guarded.policy,
            &protected,
            self.cli.resource_type,
        ) {
            return Some(refusal);
        }
        let identities = match identities {
            Ok(identities) => identities,
            Err(refusal) => return Some(refusal),
        };
        identities
            .iter()
            .find_map(|identity| self.identity_refusal(config, guarded, identity, &protected))
            .or_else(|| {
                identities.iter().find_map(|identity| {
                    identity.state_refusal(&guarded.policy.verb, &guarded.display_command)
                })
            })
    }

    /// Which container the agent runs in, asked of the engine now.
    async fn own_container(&self, timeout: Duration) -> OwnContainer {
        let Some(id) = self.process.own_container_id() else {
            return OwnContainer::NotHere(None);
        };
        let answer = self
            .cli
            .inspect(
                TargetKind::Container.word(),
                std::slice::from_ref(&id),
                timeout,
            )
            .await;
        match answer {
            Ok(text) => match parse_own_container_inspect(&text) {
                Some(facts) => OwnContainer::Here(id, facts),
                None => {
                    OwnContainer::Unknown(id, "the engine's answer could not be read".to_string())
                }
            },
            Err(unanswered) if unanswered.unknown_object => OwnContainer::NotHere(Some(id)),
            Err(unanswered) => OwnContainer::Unknown(id, unanswered.said),
        }
    }

    /// What the engine finds for each target of the change, or why the change does not run.
    async fn identify(
        &self,
        guarded: &GuardedCommand,
        targets: &[String],
        timeout: Duration,
    ) -> Result<Vec<TargetIdentity>, String> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let kind = TargetKind::of_command(&guarded.args);
        let said = match self.cli.inspect(kind.word(), targets, timeout).await {
            Ok(text) => match parse_target_inspect(kind, targets, &text) {
                Some(identities) => return Ok(identities),
                None => format!(
                    "{DOCKER_PROGRAM} {} inspect did not describe every one of them",
                    kind.word()
                ),
            },
            Err(unanswered) => unanswered.said,
        };
        let (plural, them) = if targets.len() == 1 {
            ("", "it")
        } else {
            ("s", "them")
        };
        Err(format!(
            "\"{}\" changes {}, and the agent could not look up which {}{plural} docker resolves {them} to ({said}). It checks what a change really touches before running it, and runs no change it cannot check.",
            guarded.display_command,
            targets.join(", "),
            kind.word(),
        ))
    }

    /// Why this object may not be changed: it, or what it belongs to, is protected, or it is
    /// outside the write targets.
    fn identity_refusal(
        &self,
        config: &ResourceAiConfig,
        guarded: &GuardedCommand,
        identity: &TargetIdentity,
        protected: &[String],
    ) -> Option<String> {
        let resource_type = self.cli.resource_type;
        // Where the write scope stops a change to this one name.
        let scope_refusal = |name: &String, write_targets: &[String], protected: &[String]| {
            let mut change = guarded.policy.clone();
            change.targets = vec![name.clone()];
            get_write_scope_refusal(&change, true, write_targets, protected, resource_type)
        };
        let resolved = format!(
            "docker resolves {} to {}",
            identity.target,
            identity.describe()
        );
        let protected_as = std::iter::once(&identity.id)
            .chain(&identity.names)
            .chain(&identity.member_of)
            .find_map(|name| scope_refusal(name, &[], protected));
        if let Some(refusal) = protected_as {
            return Some(format!("{resolved}. {refusal}"));
        }
        if config.write_targets.is_empty() {
            return None;
        }
        let own_names: &[String] = if identity.names.is_empty() {
            std::slice::from_ref(&identity.id)
        } else {
            &identity.names
        };
        let in_scope = own_names
            .iter()
            .any(|name| scope_refusal(name, &config.write_targets, &[]).is_none());
        (!in_scope).then(|| {
            format!(
                "{resolved}, which is outside the targets the {} may change ({WRITE_TARGETS_ENV}={}). Add it to {WRITE_TARGETS_ENV} on the agent and restart it, or leave this change to a human.",
                resource_type.info().agent_display_name,
                config.write_targets.join(",")
            )
        })
    }
}

/// What the engine calls the agent's own container, as last asked, for the agent's report: its
/// name, its Swarm service and its stack's OneUptime services. No change relies on it - each
/// asks the engine anew.
#[derive(Debug, Clone)]
pub(crate) struct OwnContainerReport {
    executor: Option<DockerExecutor>,
    last: Arc<Mutex<Option<OwnContainer>>>,
}

impl OwnContainerReport {
    /// The report of an agent of this type; one of another kind of resource has nothing to ask.
    pub(crate) fn new(resource_type: Option<AiResourceType>, env: &EnvSource) -> Self {
        Self::of_executor(
            resource_type
                .filter(|resource_type| is_container_engine(*resource_type))
                .map(|resource_type| DockerExecutor::new(resource_type, env, None))
                .filter(|executor| executor.address_problem.is_none()),
        )
    }

    pub(super) fn of_executor(executor: Option<DockerExecutor>) -> Self {
        Self {
            executor,
            last: Arc::new(Mutex::new(None)),
        }
    }

    /// `protected` and what the engine last called the agent's own container.
    pub(crate) fn added_to(&self, protected: &[String]) -> Vec<String> {
        match &*self.last.lock() {
            Some(own) => merge_targets(&[&protected_with(own, &[]), protected]),
            None => protected.to_vec(),
        }
    }

    /// Asks the engine once. An answer it does not give leaves the last one.
    pub(crate) async fn refresh(&self) {
        let Some(executor) = &self.executor else {
            return;
        };
        let own = executor.own_container(OWN_CONTAINER_REPORT_TIMEOUT).await;
        if matches!(own, OwnContainer::Unknown(..)) {
            return;
        }
        *self.last.lock() = Some(own);
    }

    /// Asks every `every`, until `shutdown` says stop.
    pub(crate) async fn refresh_every(
        &self,
        every: Duration,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) {
        if self.executor.is_none() {
            return;
        }
        loop {
            tokio::select! {
                _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => return,
                () = tokio::time::sleep(every) => {}
            }
            self.refresh().await;
        }
    }
}
