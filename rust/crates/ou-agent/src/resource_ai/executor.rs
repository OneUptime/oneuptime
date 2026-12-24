//! Guarded resource command execution, Proxmox API executor, and Resource/Host AI collector loops.

use super::agent::run_resource_ai_loop;
use super::before_change::refusal_before_change;
use super::*;
use crate::ai_agent::jobs::StopRequest;
use crate::ai_agent::stopped;
use std::future::Future;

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
/// `stop` is asked where a change can still be held back: a cloud's, right before its call.
pub(crate) async fn execute_resource_guarded_command(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    program_override: Option<&str>,
    stop: &StopRequest,
) -> ResourceCommandExecutionResult {
    if guarded.tier != ResourceCommandTier::Read {
        if let Some(refusal) = refusal_before_change(config, env, guarded, program_override).await {
            return never_ran(format!(
                "{}: {refusal}",
                refusal_prefix(Some(guarded.resource_type))
            ));
        }
    }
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
            crate::docker_ai::DockerExecutor::new(guarded.resource_type, env, program_override)
                .run(guarded)
                .await
        }
        // Never a free-form aws, az or gcloud command: one operation of the catalog, carried
        // out as the API calls it maps to.
        AiResourceType::AwsAccount
        | AiResourceType::AzureSubscription
        | AiResourceType::GoogleCloudProject => {
            crate::cloud_ai::execute(config, env, guarded, stop.clone()).await
        }
    }
}

/// Why the executor itself refuses a command every `PrepareGuard` check allowed, with the
/// guard's prefix, by its own settings: nothing is asked of the resource yet
/// ([`refusal_before_change`] does that).
pub(super) fn executor_refusal(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> Option<String> {
    if guarded.resource_type.is_cloud() {
        return crate::cloud_ai::prepare_refusal(config, env, guarded);
    }
    if guarded.resource_type == AiResourceType::XcpNgPool {
        return crate::xcp_ng_ai::prepare_refusal(config, env, guarded);
    }
    None
}

/// How long an agent waits before it asks again which resource it serves: doubling from the
/// first wait to the last, for as long as it runs (`IDENTITY_RETRY_*_MS`).
const IDENTITY_RETRY_INITIAL: Duration = Duration::from_secs(5);
const IDENTITY_RETRY_MAX: Duration = Duration::from_secs(300);

/// Which resource the agent serves, asked with `ask` until something knows, and how often it was
/// asked: `None` when the agent shuts down first. `unknown` tells the log what is missing.
pub(crate) async fn await_identity<Answer>(
    unknown: &str,
    shutdown: &mut watch::Receiver<bool>,
    ask: impl Fn() -> Answer,
) -> Option<(String, u32)>
where
    Answer: Future<Output = Result<String, String>>,
{
    let mut wait = IDENTITY_RETRY_INITIAL;
    let mut attempts: u32 = 1;
    loop {
        let asked = tokio::select! {
            biased;
            () = stopped(shutdown) => return None,
            asked = ask() => asked,
        };
        match asked {
            Ok(identity) => return Some((identity, attempts)),
            Err(problem) => {
                warn!(error = %problem, "{unknown} It asks again, less and less often, until it can.");
            }
        }
        tokio::select! {
            biased;
            () = stopped(shutdown) => return None,
            () = tokio::time::sleep(wait) => {}
        }
        attempts += 1;
        wait = (wait * 2).min(IDENTITY_RETRY_MAX);
    }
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
