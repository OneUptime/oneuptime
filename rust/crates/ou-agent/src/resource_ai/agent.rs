//! A resource or host AI agent on the loop all AI agents share (`ai_agent`): what it says of
//! itself and its resource, and what runs beside that loop.

use super::client_and_proxmox::*;
use super::executor::{execute_resource_guarded_command, executor_refusal, executor_warning};
use super::settings::{known_kinds, problems_of, shared_name_warning, NamedSettings};
use super::*;
use crate::ai_agent::ingest::{as_sentence, without_login, IngestOutcomeKind, IngestResponse};
use crate::ai_agent::jobs::{JobReport, ReadyCommand, StopRequest};
use crate::ai_agent::session::AgentIdentity;
use crate::ai_agent::{stopped, AgentPace, AgentWords, AiAgent, AiAgentKind, RegistrationPace};
use crate::docker_ai::{SWARM_ROLE_DETAIL, SWARM_WORKER};
use crate::health::HealthState;
use crate::posture::{PostureProber, DEFAULT_PROBE_REFRESH};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use tracing::error;

/// What a key made for one cloud account's AI agent begins with.
const CLOUD_AI_AGENT_KEY_PREFIX: &str = "ouca_";

/// How long a running command has to end once the agent is told to stop: a container has 10
/// seconds until it is ended.
const STOP_GRACE: Duration = Duration::from_secs(6);

/// The kind of step a resource AI agent runs.
const RESOURCE_COMMAND_STEP: &str = "ResourceCommand";

/// The fields of a job that would carry a credential: the agent uses its own environment's.
const CREDENTIAL_FIELDS: [&str; 5] = [
    "credential",
    "credentialId",
    "kubernetesCredential",
    "kubernetesCredentialId",
    "kubernetesClusterId",
];

/// Why OneUptime did not register the agent, in OneUptime's own words, and what a person can do
/// about it (`describeRefusal`).
fn describe_refusal(
    config: &ResourceAiConfig,
    settings: &NamedSettings,
    refusal: &IngestResponse,
) -> String {
    let said = as_sentence(&refusal.said());
    let identity = &settings.identity;
    let refused = format!("OneUptime refused the registration: {said}");
    match refusal.text("reason") {
        Some("resource_type_invalid") => {
            let known = known_kinds();
            format!("{refused} Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE to one of: {known}.")
        }
        Some("resource_identifier_invalid") => format!("{refused} Fix {identity} on the agent."),
        Some("resource_not_found") => {
            let noun = noun_of(config);
            format!("{refused} Check {identity}: it must be the name of this {noun} in the project this key belongs to.")
        }
        // The cloud account has an agent with a key of its own.
        Some("agent_key_required") => format!("OneUptime refused the project's telemetry ingestion key for this Cloud AI agent: {said}"),
        None if refusal.kind == IngestOutcomeKind::Auth => {
            if config.ingestion_key.starts_with(CLOUD_AI_AGENT_KEY_PREFIX) {
                let refused = format!("OneUptime refused the agent's key ({}): {said}", settings.key);
                if said.contains("setup command") {
                    return refused;
                }
                return format!("{refused} Run the agent's setup command again: Change on the account's AI agent page in OneUptime shows it, with a new key.");
            }
            let key = settings.key;
            format!("OneUptime refused the agent's API key: {said} Check {key}, it must be an unpinned telemetry ingestion key of this project.")
        }
        _ => refused,
    }
}

/// What the agent's resource is called in the middle of a sentence.
fn noun_of(config: &ResourceAiConfig) -> &'static str {
    config
        .resource_type
        .map_or("resource", |kind| kind.info().sentence_name)
}

/// The sentences of the agent's log that name its resource.
fn words_of(config: &ResourceAiConfig, settings: &NamedSettings) -> AgentWords {
    let (noun, name) = (noun_of(config), &config.resource_identifier);
    let variable = &settings.identity;
    AgentWords {
        connected: format!("Connected to OneUptime as this {noun}'s AI agent."),
        api_missing: format!("This OneUptime server does not have the resource AI agent API (it needs the same OneUptime version as this agent, or newer). Upgrade OneUptime, or run the {RESOURCE_AI_AGENT_IMAGE} image version that matches your server."),
        no_identity: "OneUptime accepted the registration but did not send an agent id and key. Upgrade OneUptime to the version that matches this agent.".to_string(),
        waits_for: vec![(
            "previous_instance_online",
            format!("Waiting for this {noun}'s previous AI agent to go offline"),
        )],
        did_not_run: "The AI agent did not run this command".to_string(),
        not_run_while_stopping: "The AI agent did not run this command: it was shutting down (a restart or an upgrade). Try again in a minute.".to_string(),
        two_agents: Some(format!("Another AI agent has been online as this {noun} (\"{name}\") for over 10 minutes, so OneUptime keeps refusing this one: two agents register with the same identity. Give each {noun} its own {variable} (on the collector and the agent alike), or stop the other agent. Retrying every 5 minutes.")),
    }
}

/// One resource's AI agent, as the shared loop drives it.
pub(super) struct ResourceAgent {
    config: ResourceAiConfig,
    env: Arc<EnvSource>,
    settings: NamedSettings,
    client: ResourceAiIngestClient,
    /// What its settings and its executor protect from every change.
    protected_targets: Vec<String>,
    prober: PostureProber,
    /// Its node was a swarm worker when its engine last said which part it has.
    is_on_worker: AtomicBool,
    /// Stands in for the program of a command in tests.
    binary: Option<String>,
}

impl ResourceAgent {
    pub(super) fn new(
        config: ResourceAiConfig,
        env: Arc<EnvSource>,
        client: ResourceAiIngestClient,
    ) -> Self {
        let protected_targets = merge_targets(&[
            &crate::host_ai::executor_protected_targets(
                config.resource_type,
                &config.protected_targets,
                &env,
            ),
            &crate::cloud_ai::protected_targets(&config, &env),
        ]);
        Self {
            settings: NamedSettings::of(&env, config.resource_type),
            client,
            protected_targets,
            prober: PostureProber::new(&config, &env),
            is_on_worker: AtomicBool::new(false),
            binary: None,
            config,
            env,
        }
    }

    /// The same agent, starting `program` for its commands, and to look at a container engine,
    /// when one is given.
    #[cfg(test)]
    pub(super) fn starting(mut self, program: Option<&str>) -> Self {
        self.binary = program.map(str::to_string);
        if let Some(program) = program {
            self.prober = self.prober.starting(program);
        }
        self
    }

    /// Looks at its resource, as it does before it registers and then every minute.
    #[cfg(test)]
    pub(super) async fn look(&self) {
        self.prober.refresh().await;
    }

    pub(super) fn words(&self) -> AgentWords {
        words_of(&self.config, &self.settings)
    }

    /// What the agent never changes, as it knows it now: its settings' targets, what its
    /// executor protects of itself, and what the last look at the resource added, such as every
    /// name of its own container. Every check of a change asks with this list, and the reports
    /// show it.
    fn protected_targets(&self) -> Vec<String> {
        let seen = self.prober.latest().map(|look| look.protected_targets);
        merge_targets(&[&self.protected_targets, &seen.unwrap_or_default()])
    }

    /// Says once, as the agent starts, what it may do and whether it reaches its resource
    /// (`logPosture`), and takes that down for `/status`.
    fn say_posture(&self, health: &HealthState) {
        let (config, look) = (&self.config, self.prober.latest());
        let protected_targets = self.protected_targets();
        let posture = self.posture(&protected_targets);
        health.note_ai_agent(|status| status.take_posture(&posture));
        let writes = if !config.allow_writes {
            "off (read-only)".to_string()
        } else if config.write_targets.is_empty() {
            "any target except the protected ones".to_string()
        } else {
            config.write_targets.join(",")
        };
        let kind = config.resource_type.map(|kind| kind.info().display_name);
        info!(
            resource = %config.resource_identifier,
            %writes,
            ?protected_targets,
            reachable = look.as_ref().map(|look| look.reachable),
            version = look.as_ref().and_then(|look| look.tool_version.as_deref()),
            "{} access",
            kind.unwrap_or("Resource")
        );
        let (ai, noun) = (&config.ai_settings, noun_of(config));
        let set_by = if ai.is_configured {
            "this agent's .env (ONEUPTIME_AI_INVESTIGATION, ONEUPTIME_AI_FIXES)".to_string()
        } else {
            format!("the agent's defaults: the .env sets neither ONEUPTIME_AI_INVESTIGATION nor ONEUPTIME_AI_FIXES, so the settings chosen on this {noun}'s AI agent page are kept")
        };
        info!(
            investigation = if ai.investigation { "on" } else { "off" },
            fixes = ai.fixes.setting(),
            %set_by,
            "What OneUptime AI may do on this {noun}"
        );
        if let Some(look) = look.filter(|look| !look.reachable) {
            let why = look.reach_error.as_deref();
            let why = why.unwrap_or("no reason was given");
            warn!("The agent cannot reach this {noun} right now, so its commands will fail: {why}");
        }
    }

    /// What it reports of itself, with the last look at its resource.
    fn posture(&self, protected_targets: &[String]) -> Value {
        let look = self.prober.latest();
        self.config
            .build_posture_probed(protected_targets, look.as_ref(), Utc::now())
    }
}

/// Why a job is none for a resource AI agent, whatever its command.
fn job_refusal(job: &Value) -> Option<String> {
    let step = job.get("stepType").and_then(Value::as_str);
    if step != Some(RESOURCE_COMMAND_STEP) {
        let step = step.unwrap_or("(unknown)");
        return Some(format!(
            "it only runs resource commands, and this job is a \"{step}\" step."
        ));
    }
    let carries = |field: &&str| job.get(*field).is_some_and(|value| !value.is_null());
    let refusal = "the job carries a credential, but this agent only uses the credentials of its \
                   own environment.";
    CREDENTIAL_FIELDS
        .iter()
        .any(carries)
        .then(|| refusal.to_string())
}

/// A command the agent may run on its resource.
struct ResourceCommand {
    config: ResourceAiConfig,
    env: Arc<EnvSource>,
    guarded: GuardedCommand,
    binary: Option<String>,
}

#[async_trait]
impl ReadyCommand for ResourceCommand {
    fn shown(&self) -> String {
        self.guarded.display_command.clone()
    }

    fn tier(&self) -> &str {
        self.guarded.tier.as_str()
    }

    async fn run(&self, stop: StopRequest) -> JobReport {
        let binary = self.binary.as_deref();
        let (config, env, guarded) = (&self.config, &self.env, &self.guarded);
        let outcome = execute_resource_guarded_command(config, env, guarded, binary, &stop).await;
        report_of(guarded.resource_type, outcome)
    }
}

/// What came of a command, as OneUptime stores it. One that never started, of which the
/// executor has nothing but the reason, has no output.
fn report_of(resource_type: AiResourceType, outcome: ResourceCommandExecutionResult) -> JobReport {
    let output = if outcome.stdout.is_empty() && outcome.stderr.is_empty() {
        String::new()
    } else if resource_type.is_cloud() {
        // Its own lines, the first of which the server reads (the write path, the value a
        // change replaced), never a program's labelled streams.
        outcome.stdout
    } else if resource_type == AiResourceType::XcpNgPool {
        crate::xcp_ng_ai::format_xcp_ng_output(&outcome)
    } else {
        crate::openstack_ai::format_resource_output(&outcome)
    };
    JobReport {
        success: outcome.success,
        output,
        exit_code: (outcome.exit_code >= 0).then_some(outcome.exit_code),
        error_message: outcome.error,
    }
}

#[async_trait]
impl AiAgentKind for ResourceAgent {
    /// OneUptime keeps the agent that registers for a resource for as long as that one is
    /// online, and refuses every other. A Docker Swarm agent on a worker can run nothing, so it
    /// would only keep the manager's agent out. An engine that never said which part it has
    /// holds nobody back; one that does not say it any more leaves it at what it said.
    async fn held_back(&self) -> Option<String> {
        if self.config.resource_type != Some(AiResourceType::DockerSwarmCluster) {
            return None;
        }
        let was_on_worker = self.is_on_worker.load(Ordering::Relaxed);
        let look = if was_on_worker {
            // Its node may be a manager by now.
            self.prober.refresh().await
        } else {
            self.prober.latest()
        };
        let role = look.and_then(|look| look.details.get(SWARM_ROLE_DETAIL).cloned());
        let is_on_worker = role.map_or(was_on_worker, |role| role == SWARM_WORKER);
        self.is_on_worker.store(is_on_worker, Ordering::Relaxed);
        let name = &self.config.resource_identifier;
        let again = DEFAULT_PROBE_REFRESH.as_secs();
        is_on_worker.then(|| format!("This node is a swarm worker, and the Docker Swarm AI agent only works on a manager, so it does not register for the cluster \"{name}\" from here: a registered agent that cannot run anything would keep the manager's agent out. It checks again every {again}s and registers once this node is a manager. Run the AI agent on one manager node (install.sh leaves it out on the others)."))
    }

    fn registration(&self) -> Value {
        let protected_targets = self.protected_targets();
        let posture = self.posture(&protected_targets);
        registration_body(&self.config, &protected_targets, posture)
    }

    fn heartbeat(&self) -> Value {
        json!({
            "agentVersion": self.config.agent_version,
            "posture": self.posture(&self.protected_targets()),
        })
    }

    fn describe_refusal(&self, refusal: &IngestResponse) -> String {
        describe_refusal(&self.config, &self.settings, refusal)
    }

    fn identity_changed(&self, identity: Option<&AgentIdentity>) {
        self.client.set_identity(identity.cloned());
    }

    fn prepare(
        &self,
        identity: &AgentIdentity,
        job: &Value,
    ) -> Result<Box<dyn ReadyCommand>, String> {
        let refused = refusal_prefix(self.config.resource_type);
        if let Some(refusal) = job_refusal(job) {
            return Err(format!("{refused}: {refusal}"));
        }
        let job: ResourceCommandJob = serde_json::from_value(job.clone())
            .map_err(|_| format!("{refused}: the job arrived without a command."))?;
        let guarded = PrepareGuard::check(
            &self.config,
            &job,
            identity.resource_id.as_deref(),
            &self.protected_targets(),
        )?;
        if let Some(refusal) = executor_refusal(&self.config, &self.env, &guarded) {
            return Err(refusal);
        }
        Ok(Box::new(ResourceCommand {
            config: self.config.clone(),
            env: Arc::clone(&self.env),
            guarded,
            binary: self.binary.clone(),
        }))
    }
}

/// What the executor sees of its resource: once now, before the agent registers, then every
/// minute on a task of its own, so no heartbeat and no command waits for a slow resource.
async fn start_looks(
    beside: &mut JoinSet<()>,
    prober: &PostureProber,
    shutdown: &watch::Receiver<bool>,
) {
    prober.refresh().await;
    let (prober, stop) = (prober.clone(), shutdown.clone());
    beside.spawn(async move { prober.refresh_every(DEFAULT_PROBE_REFRESH, stop).await });
}

/// The Proxmox VE cluster whose guests' power tasks the agent reports, when it is set up to.
fn guest_power_source(
    config: &ResourceAiConfig,
    env: &EnvSource,
) -> Option<(ProxmoxClient, String)> {
    if !config.proxmox_guest_tasks_enabled {
        return None;
    }
    let candidates = parse_pve_candidates(env.get("PVE_HOST"), env.get("PVE_NODES"));
    if candidates.is_empty() {
        return None;
    }
    let setting = |own, shared| env.get_non_empty(own).or_else(|| env.get_non_empty(shared));
    let client = ProxmoxClient::new_with_ca(
        ProxmoxClientConfig {
            candidates,
            token_id: setting("ONEUPTIME_AI_PVE_API_TOKEN_ID", "PVE_API_TOKEN_ID"),
            token_secret: setting("ONEUPTIME_AI_PVE_API_TOKEN_SECRET", "PVE_API_TOKEN_SECRET"),
            verify_tls: env
                .get_non_empty("PVE_VERIFY_SSL")
                .is_some_and(|verify| verify.eq_ignore_ascii_case("true")),
            timeout: Duration::from_secs(15),
        },
        env.get_non_empty("PVE_CA_FILE").as_deref(),
    )
    .ok()?;
    let cluster = env
        .get_non_empty("PROXMOX_CLUSTER_NAME")
        .unwrap_or_else(|| config.resource_identifier.clone());
    Some((client, cluster))
}

/// Reports who stopped or started the guests of a Proxmox VE cluster, on a task of its own:
/// every `every`, whether the agent is registered yet or runs a command, and never twice for a
/// turn that has passed.
async fn report_guest_power_tasks(
    (client, cluster): (ProxmoxClient, String),
    exporter: Arc<OtlpExporter>,
    every: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut turns = tokio::time::interval(every);
    turns.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut cursor: usize = 0;
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            _ = turns.tick() => {}
        }
        let polled =
            poll_proxmox_guest_power_tasks_round_robin(&client, &cluster, &exporter, &mut cursor);
        if let Err(error) = polled.await {
            warn!(%error, "proxmox guest power task poll failed");
        }
    }
}

/// Says in the log and on `/status` which agent this is, as its settings have it.
fn introduce(config: &ResourceAiConfig, settings: &NamedSettings, health: &HealthState) {
    let kind = config.resource_type.map(|kind| kind.info().wire_name);
    let name = Some(&config.resource_identifier).filter(|name| !name.is_empty());
    info!(
        resource_type = kind,
        resource = name.map(String::as_str),
        identity_from = name.map(|_| settings.identity.as_str()),
        oneuptime_url = %without_login(&config.oneuptime_url),
        key_from = (!config.ingestion_key.is_empty()).then_some(settings.key),
        agent_version = %config.agent_version,
        "Starting the {}",
        agent_name(config.resource_type)
    );
    health.note_ai_agent(|status| {
        status.resource_type = kind.map(str::to_string);
        status.resource_identifier = name.cloned();
        status.agent_version = Some(config.agent_version.clone());
    });
}

/// Says what keeps the agent from starting, and stays up without doing anything
/// (`stayMisconfigured`): an agent that ended would start over and over again.
async fn stay_misconfigured(
    config: &ResourceAiConfig,
    problems: Vec<String>,
    health: &HealthState,
    shutdown: &mut watch::Receiver<bool>,
) {
    for problem in &problems {
        error!("{problem}");
    }
    let agent = agent_name(config.resource_type);
    error!("The {agent} cannot start until the settings above are fixed. It stays up (so the container does not restart in a loop) but does nothing.");
    health.set_phase("misconfigured");
    health.note_ai_agent(|status| status.config_problems = problems);
    stopped(shutdown).await;
    health.set_phase("stopping");
}

/// Which resource the agent serves, when no setting says it: a host's own name, the pool Xen
/// Orchestra manages, the cloud account the agent runs in. `None` when it is told to stop before
/// anything says it.
async fn find_resource(
    config: &ResourceAiConfig,
    ctx: &CollectorContext,
    shutdown: &mut watch::Receiver<bool>,
) -> Option<String> {
    let (env, health) = (&*ctx.env, &*ctx.health);
    match config.resource_type? {
        AiResourceType::XcpNgPool => {
            crate::xcp_ng_ai::await_pool_id(config, env, health, shutdown).await
        }
        AiResourceType::Host => {
            let host = crate::host_ai::HostProcess::system();
            crate::host_ai::await_hostname(&host, health, shutdown).await
        }
        _ => crate::cloud_ai::identity::await_account(config, env, health, shutdown).await,
    }
}

/// Runs a resource or host AI agent until `shutdown` says stop. Without a setting it needs it
/// stays up, says so and does nothing.
pub(super) async fn run_resource_ai_loop(
    collector_name: &'static str,
    mut config: ResourceAiConfig,
    ctx: CollectorContext,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), AgentError> {
    let settings = NamedSettings::of(&ctx.env, config.resource_type);
    introduce(&config, &settings, &ctx.health);
    let problems = problems_of(&config, &ctx.env);
    if !problems.is_empty() {
        stay_misconfigured(&config, problems, &ctx.health, &mut shutdown).await;
        return Ok(());
    }
    if config.resource_identifier.is_empty() {
        match find_resource(&config, &ctx, &mut shutdown).await {
            Some(served) => config.adopt_resource_identifier(&served),
            None => return Ok(()),
        }
    }
    let warnings = [
        shared_name_warning(&config, &settings.identity),
        executor_warning(&config, &ctx.env),
    ];
    for warning in warnings.into_iter().flatten() {
        warn!("{warning}");
    }
    // Each request to OneUptime has a limit of its own; this one is for the rest.
    let http = build_http_client_with_proxy(
        ctx.config.http_proxy.as_deref(),
        ctx.config.https_proxy.as_deref(),
        ctx.config.no_proxy.as_deref(),
        crate::ai_agent::ingest::ANSWER_LIMIT,
        false,
    )?;
    // What a previous life of the agent left behind: the private directories of the commands
    // it was running when it stopped.
    let swept = spawn_sandbox::sweep_orphaned_job_dirs_in(&spawn_sandbox::job_dir_parent());
    if swept > 0 {
        info!(swept, "removed job directories an earlier run left behind");
    }

    let client = ResourceAiIngestClient::of_version(
        &config.oneuptime_url,
        &config.ingestion_key,
        &config.agent_version,
        http,
    );
    let ingest = client.ingest();
    let agent = ResourceAgent::new(config.clone(), Arc::clone(&ctx.env), client);
    let words = agent.words();

    // What runs beside the loop: dropped, and so stopped, with it.
    let mut beside = JoinSet::new();
    if let Some(cluster) = guest_power_source(&config, &ctx.env) {
        beside.spawn(report_guest_power_tasks(
            cluster,
            Arc::clone(&ctx.otlp),
            config.proxmox_guest_tasks_interval,
            shutdown.clone(),
        ));
    }
    // Only while its owner turned it on: an agent that is off asks for nothing. No heartbeat
    // and no command waits for a database of thousands of tables to be read.
    if config.data_observability.is_on {
        info!(
            collector = collector_name,
            "Reading this database server's databases for Data Observability when OneUptime asks"
        );
        let collect = DatabaseAgentCollect::new(config.data_observability.clone(), &ctx.env);
        beside.spawn(run_data_observability_rounds(
            agent.client.clone(),
            Arc::new(collect),
            shutdown.clone(),
            FIRST_ROUND_DELAY,
            DEFAULT_DATA_OBSERVABILITY_POLL_INTERVAL,
        ));
    }
    let stop = shutdown.clone();
    tokio::select! {
        biased;
        () = stopped(&mut shutdown) => return Ok(()),
        () = start_looks(&mut beside, &agent.prober, &stop) => {}
    }
    agent.say_posture(&ctx.health);

    let pace = AgentPace {
        claim_every: config.poll_interval,
        claim_wait_seconds: config.claim_wait_seconds,
        heartbeat_every: config.heartbeat_interval,
        renew_every: DEFAULT_RESOURCE_JOB_HEARTBEAT_INTERVAL,
        stop_grace: STOP_GRACE,
        registration: RegistrationPace::default(),
    };
    let health = Arc::clone(&ctx.health);
    let agent = AiAgent::new(Arc::new(agent), ingest, words, pace, health);
    let ended = agent.run(shutdown).await;
    ctx.health.set_ready(false);
    ended
}
