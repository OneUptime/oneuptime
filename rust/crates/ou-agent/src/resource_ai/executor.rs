//! Guarded resource command execution, Proxmox API executor, and Resource/Host AI collector loops.

use super::client_and_proxmox::*;
use super::*;

// ---------------------------------------------------------------------------

/// An API executor's answer as the job result OneUptime stores: stdout, stderr and the error
/// message each redacted as `program`'s on a `resource_type` (the message quotes the API), then
/// capped (Node's executors' `finish`).
pub(super) fn redacted_exec_result(
    resource_type: AiResourceType,
    program: &str,
    success: bool,
    exit_code: i32,
    raw_stdout: &str,
    raw_stderr: &str,
    error: Option<String>,
) -> ResourceCommandExecutionResult {
    let redacted_stdout = redact_output(resource_type, program, raw_stdout);
    let redacted_stderr = redact_output(resource_type, program, raw_stderr);
    let (stdout, out_trunc) = cap_output_bytes(&redacted_stdout, MAX_RESOURCE_OUTPUT_BYTES);
    let (stderr, err_trunc) = cap_output_bytes(&redacted_stderr, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success,
        exit_code,
        stdout,
        stderr,
        truncated: out_trunc || err_trunc,
        error: error.map(|message| redact_output(resource_type, program, &message)),
    }
}

/// Run a CLI in the sandbox with PATH, a private HOME and exactly the variables the executor
/// names for it (`extra_env`): nothing else of the agent's environment.
pub(super) async fn run_command_with_env(
    resource_type: AiResourceType,
    bin: &str,
    args: &[String],
    extra_env: &[(String, String)],
    timeout: Duration,
    redaction_program: &str,
) -> ResourceCommandExecutionResult {
    run_sandboxed(
        resource_type,
        redaction_program,
        bin,
        args,
        &[],
        timeout,
        |paths| {
            let mut env = vec![
                ("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string()),
                ("HOME".to_string(), paths.job.home().display().to_string()),
            ];
            env.extend(extra_env.iter().cloned());
            env
        },
    )
    .await
}

/// Translates `pvesh get/create/set/delete <path> [--key val ...]` into a Proxmox VE REST API call.
pub async fn execute_proxmox_api_command(
    env: &EnvSource,
    cmd: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    let candidates = parse_pve_candidates(env.get("PVE_HOST"), env.get("PVE_NODES"));
    if candidates.is_empty() {
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: Some("PVE_HOST or PVE_NODES is not configured for ProxmoxCluster".to_string()),
        };
    }
    let token_id = env
        .get_non_empty("ONEUPTIME_AI_PVE_API_TOKEN_ID")
        .or_else(|| env.get_non_empty("PVE_API_TOKEN_ID"));
    let token_secret = env
        .get_non_empty("ONEUPTIME_AI_PVE_API_TOKEN_SECRET")
        .or_else(|| env.get_non_empty("PVE_API_TOKEN_SECRET"));
    let verify_tls = env
        .get_non_empty("PVE_VERIFY_SSL")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let ca_file = env.get_non_empty("PVE_CA_FILE");
    let timeout = Duration::from_millis(cmd.timeout_in_ms.clamp(1_000, 300_000));
    let client = match ProxmoxClient::new_with_ca(
        ProxmoxClientConfig {
            candidates,
            token_id,
            token_secret,
            verify_tls,
            timeout,
        },
        ca_file.as_deref(),
    ) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err.to_string()),
            };
        }
    };
    // Exactly the request the policy judged: no second reading of the words.
    let request = match ou_resource_policy::proxmox::parse_proxmox_command(&cmd.argv) {
        Ok(request) => request,
        Err(reason) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!(
                    "{}: {reason}.",
                    refusal_prefix(Some(cmd.resource_type))
                )),
            };
        }
    };
    if request.output_format == Some(ProxmoxOutputFormat::Text) {
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: Some(format!(
                "{}: --output-format text is not available in this agent yet, so nothing was run; ask again with --output-format json or json-pretty.",
                refusal_prefix(Some(cmd.resource_type))
            )),
        };
    }
    let Some(candidate) = client.select_quorate_node(None).await else {
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: Some("no reachable Proxmox VE node".to_string()),
        };
    };
    let method = match request.method {
        ProxmoxApiMethod::Get => Method::GET,
        ProxmoxApiMethod::Post => Method::POST,
    };
    // Each segment encoded on its own: a task UPID holds ":", "@" and "!".
    let encoded_path = request
        .path
        .split('/')
        .map(|segment| utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string())
        .collect::<Vec<_>>()
        .join("/");
    let (api_path, form) = match method {
        Method::GET if !request.params.is_empty() => {
            let query = request
                .params
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}={}",
                        utf8_percent_encode(key, PATH_SEGMENT_ENCODE_SET),
                        utf8_percent_encode(value, PATH_SEGMENT_ENCODE_SET)
                    )
                })
                .collect::<Vec<_>>()
                .join("&");
            (format!("{encoded_path}?{query}"), None)
        }
        Method::GET => (encoded_path, None),
        _ => (encoded_path, Some(request.params.clone())),
    };
    match client
        .request_api_json(method, &candidate, &api_path, form.as_deref())
        .await
    {
        Ok(envelope) => {
            // The API wraps every answer as {"data": ...}: print the data, never the envelope.
            let data = envelope.get("data").cloned().unwrap_or(Value::Null);
            let text = if request.output_format == Some(ProxmoxOutputFormat::Json) {
                data.to_string()
            } else {
                serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
            };
            redacted_exec_result(cmd.resource_type, "pvesh", true, 0, &text, "", None)
        }
        Err(err) => redacted_exec_result(
            cmd.resource_type,
            "pvesh",
            false,
            1,
            "",
            &err.to_string(),
            Some(err.to_string()),
        ),
    }
}

/// Executes guarded commands across all 13 `AiResourceType` variants with real drivers,
/// credential env mapping, container `nsenter` support, and native API clients.
pub async fn execute_resource_guarded_command(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    program_override: Option<&str>,
) -> ResourceCommandExecutionResult {
    // A test seam: the binary each CLI executor starts in place of its own, in the same sandbox
    // and environment. Executors that speak an API run it as a host program would.
    let spawns_cli = matches!(
        guarded.resource_type,
        AiResourceType::Host
            | AiResourceType::DockerHost
            | AiResourceType::PodmanHost
            | AiResourceType::DockerSwarmCluster
            | AiResourceType::VMwareVCenter
            | AiResourceType::CephCluster
    );
    // A cloud command is one call of the catalog, an XCP-ng command one call of Xen Orchestra's
    // REST API, never a program: nothing stands in for either.
    let calls_an_api =
        guarded.resource_type.is_cloud() || guarded.resource_type == AiResourceType::XcpNgPool;
    if program_override.is_some() && !spawns_cli && !calls_an_api {
        return execute_guarded_command(guarded, program_override).await;
    }
    let binary = program_override.unwrap_or(guarded.program.as_str());
    let timeout = Duration::from_millis(guarded.timeout_in_ms.clamp(1_000, 300_000));
    match guarded.resource_type {
        AiResourceType::OpenStackCloud => {
            crate::openstack_ai::execute_openstack_guarded_command(config, env, guarded).await
        }
        AiResourceType::ProxmoxCluster => execute_proxmox_api_command(env, guarded).await,
        AiResourceType::XcpNgPool => crate::xcp_ng_ai::execute(config, env, guarded).await,
        AiResourceType::DatabaseServer => {
            crate::database_ai::execute_database_command(env, guarded).await
        }
        AiResourceType::Host => {
            let use_nsenter = program_override.is_none()
                && env
                    .get_non_empty("ONEUPTIME_HOST_NSENTER")
                    .is_none_or(|v| !v.eq_ignore_ascii_case("false"))
                && Path::new("/.dockerenv").exists()
                && Path::new("/proc/1/ns/mnt").exists();
            if use_nsenter {
                let mut ns_args = vec![
                    "-t".to_string(),
                    "1".to_string(),
                    "-m".to_string(),
                    "-u".to_string(),
                    "-i".to_string(),
                    "-n".to_string(),
                    "-p".to_string(),
                    "--".to_string(),
                    guarded.program.clone(),
                ];
                ns_args.extend(guarded.args.iter().cloned());
                run_sandboxed(
                    guarded.resource_type,
                    &guarded.program,
                    "nsenter",
                    &ns_args,
                    &[],
                    timeout,
                    |_| host_command_environment(),
                )
                .await
            } else {
                execute_guarded_command(guarded, program_override).await
            }
        }
        AiResourceType::VMwareVCenter => {
            let settings = crate::govc_ai::resolve_govc_settings(env);
            if let Some(problem) = settings.configuration_problem() {
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some(format!(
                        "{}: it cannot reach vCenter as configured. {problem}",
                        refusal_prefix(Some(AiResourceType::VMwareVCenter))
                    )),
                };
            }
            run_sandboxed(
                guarded.resource_type,
                "govc",
                binary,
                &guarded.args,
                &[crate::govc_ai::GOVMOMI_HOME_DIR_NAME],
                timeout,
                |paths| {
                    settings.environment(
                        paths.job.home(),
                        paths.private_dir(crate::govc_ai::GOVMOMI_HOME_DIR_NAME),
                    )
                },
            )
            .await
        }
        AiResourceType::CephCluster => {
            let mut args = Vec::new();
            if let Some(conf) = env.get_non_empty("CEPH_CONF") {
                args.push("--conf".to_string());
                args.push(conf);
            }
            if let Some(kr) = env.get_non_empty("CEPH_KEYRING") {
                args.push("--keyring".to_string());
                args.push(kr);
            }
            if let Some(cid) = env.get_non_empty("CEPH_CLIENT_ID") {
                args.push("--id".to_string());
                args.push(cid);
            }
            args.extend(guarded.args.iter().cloned());
            run_command_with_env(guarded.resource_type, binary, &args, &[], timeout, "ceph").await
        }
        AiResourceType::DockerHost
        | AiResourceType::PodmanHost
        | AiResourceType::DockerSwarmCluster => {
            if guarded.resource_type == AiResourceType::DockerSwarmCluster
                && guarded.tier != ResourceCommandTier::Read
                && env
                    .get_non_empty("DOCKER_SWARM_ROLE")
                    .is_some_and(|r| r.eq_ignore_ascii_case("worker"))
            {
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some(
                        "Refused: Docker Swarm write commands require a manager node, but this agent is on a worker node."
                            .to_string(),
                    ),
                };
            }
            // The docker CLI's COMPLETE environment (Node's `buildDockerEnvironment`): the engine
            // it talks to and an empty, private DOCKER_CONFIG, so no registry login or context of
            // the agent's is ever read.
            let docker_host = env
                .get_non_empty("DOCKER_HOST")
                .or_else(|| {
                    (guarded.resource_type == AiResourceType::PodmanHost)
                        .then(|| {
                            env.get_non_empty("PODMAN_HOST")
                                .or_else(|| env.get_non_empty("CONTAINER_HOST"))
                        })
                        .flatten()
                })
                .unwrap_or_else(|| {
                    if guarded.resource_type == AiResourceType::PodmanHost {
                        "unix:///run/podman/podman.sock".to_string()
                    } else {
                        "unix:///var/run/docker.sock".to_string()
                    }
                });
            let api_version = env.get_non_empty("DOCKER_API_VERSION");
            run_sandboxed(
                guarded.resource_type,
                &guarded.program,
                binary,
                &guarded.args,
                &["docker-config"],
                timeout,
                |paths| {
                    let mut docker = vec![
                        ("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string()),
                        ("HOME".to_string(), paths.job.home().display().to_string()),
                        ("DOCKER_HOST".to_string(), docker_host),
                        ("DOCKER_CLI_HINTS".to_string(), "false".to_string()),
                        ("NO_COLOR".to_string(), "1".to_string()),
                    ];
                    if let Some(config) = paths.private_dir("docker-config") {
                        docker.push(("DOCKER_CONFIG".to_string(), config.display().to_string()));
                    }
                    if let Some(version) = api_version {
                        docker.push(("DOCKER_API_VERSION".to_string(), version));
                    }
                    docker
                },
            )
            .await
        }
        // Never a free-form aws, az or gcloud command: one operation of the catalog, carried
        // out as the API calls it maps to.
        AiResourceType::AwsAccount
        | AiResourceType::AzureSubscription
        | AiResourceType::GoogleCloudProject => {
            crate::cloud_ai::execute(config, env, guarded).await
        }
    }
}

/// Per-invocation options for [`handle_resource_command_job_with_env`].
#[derive(Debug, Clone, Copy)]
pub struct ResourceCommandJobOptions<'a> {
    pub agent_resource_id: Option<&'a str>,
    pub executor_protected_targets: &'a [String],
    pub program_override: Option<&'a str>,
    pub job_heartbeat_interval: Duration,
}

impl Default for ResourceCommandJobOptions<'_> {
    fn default() -> Self {
        Self {
            agent_resource_id: None,
            executor_protected_targets: &[],
            program_override: None,
            job_heartbeat_interval: DEFAULT_RESOURCE_JOB_HEARTBEAT_INTERVAL,
        }
    }
}

/// Process a single claimed resource AI command job end-to-end:
/// `PrepareGuard` -> lease renewal + `stop` cancellation -> execute -> redact/cap -> `submit_job_result`.
pub async fn handle_resource_command_job(
    config: &ResourceAiConfig,
    client: &ResourceAiIngestClient,
    job: &ResourceCommandJob,
    agent_resource_id: Option<&str>,
    executor_protected_targets: &[String],
    program_override: Option<&str>,
) -> Result<ResourceCommandExecutionResult, AgentError> {
    let env = EnvSource::from_process_env().unwrap_or_default();
    handle_resource_command_job_with_env(
        config,
        &env,
        client,
        job,
        ResourceCommandJobOptions {
            agent_resource_id,
            executor_protected_targets,
            program_override,
            job_heartbeat_interval: DEFAULT_RESOURCE_JOB_HEARTBEAT_INTERVAL,
        },
    )
    .await
}

/// Environment-aware handler supporting periodic 10s lease renewal and `stop: true` abort.
pub async fn handle_resource_command_job_with_env(
    config: &ResourceAiConfig,
    env: &EnvSource,
    client: &ResourceAiIngestClient,
    job: &ResourceCommandJob,
    options: ResourceCommandJobOptions<'_>,
) -> Result<ResourceCommandExecutionResult, AgentError> {
    let ResourceCommandJobOptions {
        agent_resource_id,
        executor_protected_targets,
        program_override,
        job_heartbeat_interval,
    } = options;
    let checked = PrepareGuard::check(config, job, agent_resource_id, executor_protected_targets)
        .and_then(|guarded| {
            match executor_refusal(config, env, &guarded, executor_protected_targets) {
                Some(refusal) => Err(refusal),
                None => Ok(guarded),
            }
        });
    let (outcome, was_stopped) = match checked {
        Ok(guarded) => {
            // Check initial lease / stop signal before executing.
            if matches!(
                client
                    .job_heartbeat_check(&job.job_id, &config.agent_id)
                    .await,
                Ok(true)
            ) {
                return Ok(ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some("stopped by OneUptime before execution".to_string()),
                });
            }

            // Renew job lease every 10s while command runs; abort if `stop: true` or 404.
            let (stop_tx, mut stop_rx) = watch::channel(false);
            let (done_tx, mut done_rx) = watch::channel(false);
            let hb_client = client.clone();
            let hb_job_id = job.job_id.clone();
            let hb_agent_id = config.agent_id.clone();
            let hb_handle = tokio::spawn(async move {
                let mut tick = tokio::time::interval(job_heartbeat_interval);
                tick.tick().await;
                loop {
                    tokio::select! {
                        _ = done_rx.changed() => break,
                        _ = tick.tick() => {
                            match hb_client.job_heartbeat_check(&hb_job_id, &hb_agent_id).await {
                                Ok(true) => {
                                    let _ = stop_tx.send(true);
                                    break;
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    warn!(
                                        job_id = %hb_job_id,
                                        error = %err,
                                        "resource-ai periodic job heartbeat failed"
                                    );
                                }
                            }
                        }
                    }
                }
            });

            let mut stopped = false;
            let res = tokio::select! {
                _ = async {
                    let _ = stop_rx.wait_for(|v| *v).await;
                } => {
                    stopped = true;
                    ResourceCommandExecutionResult {
                        success: false,
                        exit_code: -1,
                        stdout: String::new(),
                        stderr: String::new(),
                        truncated: false,
                        error: Some("stopped by OneUptime".to_string()),
                    }
                }
                r = execute_resource_guarded_command(config, env, &guarded, program_override) => r,
            };
            let _ = done_tx.send(true);
            let _ = hb_handle.await;
            (res, stopped)
        }
        Err(refusal) => (
            ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: refusal.clone(),
                truncated: false,
                error: Some(refusal),
            },
            false,
        ),
    };

    if !was_stopped {
        // A cloud command's output is its own lines, the first of which the server reads (the
        // write path, the value a change replaced), never a program's labelled streams.
        if config.resource_type.is_some_and(AiResourceType::is_cloud) {
            client
                .submit_job_result_with_output(&job.job_id, &outcome, outcome.stdout.clone())
                .await?;
        } else if config.resource_type == Some(AiResourceType::XcpNgPool) {
            client
                .submit_job_result_with_output(
                    &job.job_id,
                    &outcome,
                    crate::xcp_ng_ai::format_xcp_ng_output(&outcome),
                )
                .await?;
        } else {
            client.submit_job_result(&job.job_id, &outcome).await?;
        }
    }
    Ok(outcome)
}

/// Why the executor itself refuses a command every `PrepareGuard` check allowed, with the
/// guard's prefix: a host's agent never changes a process that lives in a unit it protects, nor
/// one it cannot identify (Node's `HostExecutor.getProtectedProcessRefusal`).
pub(super) fn executor_refusal(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    executor_protected_targets: &[String],
) -> Option<String> {
    if guarded.resource_type.is_cloud() {
        return crate::cloud_ai::prepare_refusal(config, env, guarded);
    }
    if guarded.resource_type == AiResourceType::XcpNgPool {
        return crate::xcp_ng_ai::prepare_refusal(config, env, guarded);
    }
    if guarded.resource_type != AiResourceType::Host || guarded.tier == ResourceCommandTier::Read {
        return None;
    }
    let protected = merge_targets(&[&config.protected_targets, executor_protected_targets]);
    crate::host_ai::HostProcess::system()
        .protected_process_refusal(guarded, &protected)
        .map(|refusal| format!("{}: {refusal}", refusal_prefix(config.resource_type)))
}

/// Ids of jobs already handled, so a re-delivered job is not run twice. The whole
/// set is forgotten once it grows past `cap`.
#[derive(Debug)]
pub(super) struct RecentJobs {
    ids: HashSet<String>,
    cap: usize,
}

impl RecentJobs {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            ids: HashSet::new(),
            cap,
        }
    }

    /// `true` the first time `id` is seen since the set was last forgotten.
    pub(super) fn first_seen(&mut self, id: &str) -> bool {
        let fresh = self.ids.insert(id.to_string());
        if self.ids.len() > self.cap {
            self.ids.clear();
        }
        fresh
    }
}

/// Shared collector runner for both `resource-ai` and `host-ai`.
pub(super) async fn run_resource_ai_loop(
    collector_name: &'static str,
    config: ResourceAiConfig,
    ctx: CollectorContext,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), AgentError> {
    if config.ingestion_key.trim().is_empty() {
        return Err(AgentError::Config(ConfigError::MissingRequired(
            "ONEUPTIME_INGESTION_KEY".to_string(),
        )));
    }
    if let Some(problem) = &config.identity_problem {
        return Err(AgentError::Config(ConfigError::InvalidValue {
            key: crate::xcp_ng_ai::XCP_NG_POOL_ID_ENV.to_string(),
            reason: problem.clone(),
        }));
    }
    let mut config = config;
    if config.resource_type == Some(AiResourceType::XcpNgPool)
        && config.resource_identifier.is_empty()
    {
        ctx.health.set_phase("resolving identity");
        match crate::xcp_ng_ai::await_pool_id(&config, &ctx.env, &mut shutdown).await {
            Some(pool) => config.adopt_resource_identifier(&pool),
            // Shut down while it was still asking.
            None => return Ok(()),
        }
    }
    let http = build_http_client_with_proxy(
        ctx.config.http_proxy.as_deref(),
        ctx.config.https_proxy.as_deref(),
        ctx.config.no_proxy.as_deref(),
        Duration::from_secs(config.claim_wait_seconds + 15),
        true,
    )?;
    let client = ResourceAiIngestClient::new(&config.oneuptime_url, &config.ingestion_key, http);
    // What a previous life of the agent left behind: the private directories of the commands
    // it was running when it stopped.
    let swept = spawn_sandbox::sweep_orphaned_job_dirs_in(&spawn_sandbox::job_dir_parent());
    if swept > 0 {
        info!(swept, "removed job directories an earlier run left behind");
    }
    // What this agent never changes: the configured targets and what its executor protects of
    // itself (its own units, engine and process tree). Every check of a change asks with this
    // list, and the posture reports it.
    let protected_targets = merge_targets(&[
        &crate::host_ai::executor_protected_targets(
            config.resource_type,
            &config.protected_targets,
            &ctx.env,
        ),
        &crate::cloud_ai::protected_targets(&config, &ctx.env),
    ]);
    // What the executor sees of its resource: once before the agent registers, then every
    // minute on a task of its own, so no heartbeat and no command waits for a slow resource.
    let prober = crate::posture::PostureProber::new(&config, &ctx.env);
    prober.refresh().await;
    let mut posture_refresh = tokio::task::JoinSet::new();
    {
        let (prober, stop) = (prober.clone(), shutdown.clone());
        posture_refresh.spawn(async move {
            prober
                .refresh_every(crate::posture::DEFAULT_PROBE_REFRESH, stop)
                .await
        });
    }

    // Build Proxmox guest power-task poller up front so it runs even while registration retries.
    let pve_poller = if config.proxmox_guest_tasks_enabled {
        let candidates = parse_pve_candidates(ctx.env.get("PVE_HOST"), ctx.env.get("PVE_NODES"));
        if candidates.is_empty() {
            None
        } else {
            let pve_cfg = ProxmoxClientConfig {
                candidates,
                token_id: ctx
                    .env
                    .get_non_empty("ONEUPTIME_AI_PVE_API_TOKEN_ID")
                    .or_else(|| ctx.env.get_non_empty("PVE_API_TOKEN_ID")),
                token_secret: ctx
                    .env
                    .get_non_empty("ONEUPTIME_AI_PVE_API_TOKEN_SECRET")
                    .or_else(|| ctx.env.get_non_empty("PVE_API_TOKEN_SECRET")),
                verify_tls: ctx
                    .env
                    .get_non_empty("PVE_VERIFY_SSL")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true")),
                timeout: Duration::from_secs(15),
            };
            let ca_file = ctx.env.get_non_empty("PVE_CA_FILE");
            let cluster = ctx
                .env
                .get_non_empty("PROXMOX_CLUSTER_NAME")
                .unwrap_or_else(|| config.resource_identifier.clone());
            ProxmoxClient::new_with_ca(pve_cfg, ca_file.as_deref())
                .ok()
                .map(|c| (c, cluster, Arc::clone(&ctx.otlp)))
        }
    } else {
        None
    };

    // Only while its owner turned it on: an agent that is off asks for nothing. On a task of
    // its own, as Node's collector ran: no heartbeat and no command waits for a database of
    // thousands of tables to be read. Dropped, and so stopped, with the agent.
    let mut data_observability = tokio::task::JoinSet::new();
    if config.data_observability.is_on {
        info!(
            collector = collector_name,
            "Reading this database server's databases for Data Observability when OneUptime asks"
        );
        data_observability.spawn(run_data_observability_rounds(
            client.clone(),
            Arc::new(DatabaseAgentCollect::new(
                config.data_observability.clone(),
                &ctx.env,
            )),
            shutdown.clone(),
            FIRST_ROUND_DELAY,
            DEFAULT_DATA_OBSERVABILITY_POLL_INTERVAL,
        ));
    }

    let mut registered_agent_id: Option<String> = None;
    let mut resource_id: Option<String> = None;
    let mut previous_agent_key: Option<String> = None;
    let mut register_failures: u32 = 0;

    let mut heartbeat_tick = tokio::time::interval(config.heartbeat_interval);
    let mut poll_tick = tokio::time::interval(config.poll_interval);
    let mut pve_tick = tokio::time::interval(config.proxmox_guest_tasks_interval);
    let mut pve_cursor: usize = 0;
    let mut recent_jobs = RecentJobs::new(256);

    loop {
        if *shutdown.borrow() {
            break;
        }
        if registered_agent_id.is_none() {
            ctx.health.set_phase("registering");
            let posture = config.build_posture_probed(
                &protected_targets,
                prober.latest().as_ref(),
                chrono::Utc::now(),
            );
            match client
                .register_with_posture(
                    &config,
                    &protected_targets,
                    posture,
                    previous_agent_key.as_deref(),
                    resource_id.as_deref(),
                )
                .await
            {
                Ok(reg) => {
                    let agent_id = reg.agent_id.unwrap_or_else(|| config.agent_id.clone());
                    if let Some(k) = reg.agent_key {
                        previous_agent_key = Some(k);
                    }
                    if reg.resource_id.is_some() {
                        resource_id = reg.resource_id;
                    }
                    registered_agent_id = Some(agent_id.clone());
                    register_failures = 0;
                    ctx.health.set_agent_id(Some(agent_id.clone()));
                    ctx.health.set_ready(true);
                    ctx.health.set_phase("running");
                    let (collector, resource_type) = (collector_name, config.resource_type);
                    info!(collector, %agent_id, ?resource_type, "registered resource AI agent");
                }
                Err(err) => {
                    register_failures = register_failures.saturating_add(1);
                    ctx.health.set_last_export_error(Some(err.to_string()));
                    let shift = register_failures.saturating_sub(1).min(5);
                    let wait = config
                        .poll_interval
                        .saturating_mul(1u32 << shift)
                        .min(Duration::from_secs(60));
                    warn!(collector = collector_name, error = %err, "resource AI registration failed; retrying");
                    // Still tick Proxmox guest power tasks while waiting to register!
                    if let Some((pve_client, cluster, exporter)) = &pve_poller {
                        if let Err(pve_err) = poll_proxmox_guest_power_tasks_round_robin(
                            pve_client,
                            cluster,
                            exporter,
                            &mut pve_cursor,
                        )
                        .await
                        {
                            warn!(collector = collector_name, error = %pve_err, "proxmox guest power task poll failed");
                        }
                    }
                    tokio::select! {
                        _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => break,
                        _ = tokio::time::sleep(wait) => {}
                    }
                    continue;
                }
            }
        }

        let Some(agent_id) = registered_agent_id.clone() else {
            continue;
        };

        tokio::select! {
            // Stop on `true`, and also once the shutdown sender is gone.
            _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => {
                if let Err(err) = client.disconnect(&agent_id).await {
                    warn!(
                        collector = collector_name,
                        error = %err,
                        "resource-ai disconnect notification failed during shutdown"
                    );
                }
                ctx.health.set_ready(false);
                return Ok(());
            }
            _ = heartbeat_tick.tick() => {
                let posture = config.build_posture_probed(
                    &protected_targets,
                    prober.latest().as_ref(),
                    chrono::Utc::now(),
                );
                if let Err(err) = client
                    .heartbeat_with_posture(&agent_id, Some(&config.agent_version), Some(&posture))
                    .await
                {
                    warn!(collector = collector_name, error = %err, "resource AI heartbeat failed");
                }
            }
            _ = pve_tick.tick(), if pve_poller.is_some() => {
                if let Some((pve_client, cluster, exporter)) = &pve_poller {
                    if let Err(err) = poll_proxmox_guest_power_tasks_round_robin(
                        pve_client,
                        cluster,
                        exporter,
                        &mut pve_cursor,
                    )
                    .await
                    {
                        warn!(collector = collector_name, error = %err, "proxmox guest power task poll failed");
                    }
                }
            }
            _ = poll_tick.tick() => {
                match client.claim_next_job(&agent_id, config.claim_wait_seconds).await {
                    Ok(Some(job)) if recent_jobs.first_seen(&job.job_id) => {
                        let mut job_cfg = config.clone();
                        job_cfg.agent_id = agent_id.clone();
                        if let Err(err) = handle_resource_command_job_with_env(
                            &job_cfg,
                            &ctx.env,
                            &client,
                            &job,
                            ResourceCommandJobOptions {
                                agent_resource_id: resource_id.as_deref(),
                                executor_protected_targets: &protected_targets,
                                program_override: None,
                                job_heartbeat_interval: DEFAULT_RESOURCE_JOB_HEARTBEAT_INTERVAL,
                            },
                        ).await {
                            warn!(collector = collector_name, job_id = %job.job_id, error = %err, "failed to submit resource AI job result");
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(collector = collector_name, error = %err, "claim-next-job failed");
                    }
                }
            }
        }
    }
    if let Some(agent_id) = registered_agent_id {
        if let Err(err) = client.disconnect(&agent_id).await {
            warn!(
                collector = collector_name,
                error = %err,
                "resource-ai disconnect notification failed during shutdown"
            );
        }
    }
    ctx.health.set_ready(false);
    Ok(())
}

/// Modular `resource-ai` collector replacing `agents/ResourceAIAgent`.
#[derive(Debug, Default)]
pub struct ResourceAiCollector {
    override_config: Option<ResourceAiConfig>,
}

impl ResourceAiCollector {
    pub fn new() -> Self {
        Self {
            override_config: None,
        }
    }

    pub fn with_config(config: ResourceAiConfig) -> Self {
        Self {
            override_config: Some(config),
        }
    }
}

#[async_trait]
impl Collector for ResourceAiCollector {
    fn name(&self) -> &'static str {
        "resource-ai"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), AgentError> {
        let cfg = self
            .override_config
            .clone()
            .unwrap_or_else(|| ResourceAiConfig::from_env(&ctx.env, None));
        run_resource_ai_loop("resource-ai", cfg, ctx, shutdown).await
    }
}

/// Modular `host-ai` collector replacing `agents/HostAIAgent`.
#[derive(Debug, Default)]
pub struct HostAiCollector {
    override_config: Option<ResourceAiConfig>,
}

impl HostAiCollector {
    pub fn new() -> Self {
        Self {
            override_config: None,
        }
    }

    pub fn with_config(config: ResourceAiConfig) -> Self {
        Self {
            override_config: Some(config),
        }
    }
}

#[async_trait]
impl Collector for HostAiCollector {
    fn name(&self) -> &'static str {
        "host-ai"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), AgentError> {
        let cfg = self
            .override_config
            .clone()
            .unwrap_or_else(|| ResourceAiConfig::from_env(&ctx.env, Some(AiResourceType::Host)));
        run_resource_ai_loop("host-ai", cfg, ctx, shutdown).await
    }
}

/// Helper to summarize active resource AI posture for diagnostics/tests.
pub fn build_posture_summary(
    config: &ResourceAiConfig,
    executor_protected: &[String],
) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    map.insert(
        "resourceType".to_string(),
        Value::String(
            config
                .resource_type
                .map(|rt| rt.info().wire_name.to_string())
                .unwrap_or_default(),
        ),
    );
    map.insert(
        "resourceIdentifier".to_string(),
        Value::String(config.resource_identifier.clone()),
    );
    map.insert("allowWrites".to_string(), Value::Bool(config.allow_writes));
    map.insert(
        "protectedTargets".to_string(),
        json!(merge_targets(&[
            &config.protected_targets,
            executor_protected
        ])),
    );
    map.insert("writeTargets".to_string(), json!(config.write_targets));
    map
}
