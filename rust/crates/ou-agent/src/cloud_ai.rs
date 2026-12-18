//! The Cloud AI agent's executor (Node's `Executors/CloudExecutor.ts`): an AWS account, an Azure
//! subscription or a Google Cloud project. There is no `cloud` binary: a command OneUptime AI
//! composed from the closed catalog (`cloud whoami`, `cloud scale-out <ARN> --count 4`) is read
//! by the catalog's grammar - the SAME parse that tiered it - into one catalog operation, which
//! the agent carries out as the API calls it maps to, with the credentials of where it runs.
//! Never an aws, az or gcloud command.
//!
//! Where an operation runs is the catalog's: the reads (describe, recent-events, target-health,
//! quota-usage, read-logs) run on the OneUptime server through the account's read-only
//! connection, never on the agent, which refuses them as Node's did. `cloud whoami` - Test
//! connection - runs here: the account the agent acts in, who it signs in as, and whether a
//! change could run as it is set up (its first line, [`format_cloud_write_path`]).
//!
//! How a failure reads on the server: everything before a change call (a refusal, a credential,
//! a read) has no exit code and no output - "never ran".

pub mod aws;
pub mod azure;
pub mod gcp;
pub mod http;
pub mod run;
pub mod settings;
pub mod xml;

use crate::resource_ai::{
    redact_output, refusal_prefix, GuardedCommand, ResourceAiConfig, ResourceCommandExecutionResult,
};
use http::CloudTransport;
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{
    format_cloud_write_path, is_cloud_change_operation, parse_cloud_command, CloudOperationRunsOn,
    CloudProvider, ParsedCloudCommand, CLOUD_PROGRAM,
};
use ou_resource_policy::{ResourceCommandTier, RESOURCE_AI_ALLOW_WRITES_ENV};
use run::{system_now_ms, CloudCommandRun, CloudError, CloudRuntime};
use settings::{
    format_required_tag, parse_cloud_agent_settings, CloudAgentSettings,
    RESOURCE_AI_CLOUD_OPERATIONS_ENV, RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV,
};
use std::sync::Arc;

/// The most of a command's output the agent sends back (`MAX_RESOURCE_AGENT_OUTPUT_BYTES`).
pub const MAX_CLOUD_OUTPUT_BYTES: usize = 1024 * 1024;

/// What every request of the agent names itself as (`USER_AGENT_PREFIX`).
pub const USER_AGENT_PREFIX: &str = "oneuptime-resource-ai-agent/";

/// A message that already ends a sentence.
fn sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.ends_with(['.', '!', '?', ')']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// The account the agent serves: its identity (Azure lowercased) (`accountId`).
fn account_id(config: &ResourceAiConfig, provider: CloudProvider) -> String {
    let identity = config.resource_identifier.trim();
    if provider == CloudProvider::Azure {
        identity.to_lowercase()
    } else {
        identity.to_string()
    }
}

/// The operation a guarded command is, read by the catalog's own grammar, or why the agent
/// refuses it before anything is sent: an operation that runs on OneUptime, and a tier the
/// guard read lower than the catalog's (Node's `CloudExecutor.prepare`).
pub fn prepare(guarded: &GuardedCommand) -> Result<ParsedCloudCommand, String> {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let Some(provider) = CloudProvider::of(guarded.resource_type) else {
        return Err(format!(
            "{refused}: this agent does not serve a cloud account, so it runs no cloud command."
        ));
    };
    // The guard already asked the policy, so a refusal here means the two disagree.
    let command = parse_cloud_command(provider, &guarded.argv).map_err(|problem| {
        format!(
            "{refused}: its cloud catalog refuses \"{}\": {}",
            guarded.display_command,
            sentence(&problem)
        )
    })?;
    let name = command.operation.name;
    if command.operation.runs_on == CloudOperationRunsOn::Server {
        return Err(format!(
            "{refused}: cloud {name} runs on OneUptime through the account's read-only connection, not on the agent."
        ));
    }
    let catalog_rank = command.kind_spec.tier.rank().unwrap_or(u8::MAX);
    let guarded_rank = guarded.tier.rank().unwrap_or(0);
    if catalog_rank > guarded_rank || guarded.tier == ResourceCommandTier::Denied {
        return Err(format!(
            "{refused}: its command policy reads \"{}\" as {}, but cloud {name} is {} in its catalog, so it does not run. Run the agent image version that matches your OneUptime server.",
            guarded.display_command,
            guarded.tier.as_str(),
            command.kind_spec.tier.as_str()
        ));
    }
    Ok(command)
}

/// Why the agent refuses a cloud command every guard check allowed, or `None` when it may run
/// (`executor_refusal` asks this right after the guard, before anything is sent). A dry run or a
/// change is refused until the agent carries the calls that make them.
pub fn prepare_refusal(guarded: &GuardedCommand) -> Option<String> {
    match prepare(guarded) {
        Err(refusal) => Some(refusal),
        Ok(command) if command.dry_run_of.is_some() || is_cloud_change_operation(command.operation) => {
            Some(format!(
                "{}: it does not carry the calls that make cloud {} yet, so it sends nothing to {}.",
                refusal_prefix(Some(guarded.resource_type)),
                command
                    .dry_run_of
                    .as_ref()
                    .map_or(command.operation.name, |change| change.operation.name),
                command.provider.name()
            ))
        }
        Ok(_) => None,
    }
}

/// The result of a command that never ran: no exit code, no output, why.
fn not_run(
    resource_type: ou_resource_policy::AiResourceType,
    message: &str,
) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(redact_output(resource_type, CLOUD_PROGRAM, message)),
    }
}

/// The job result: the lines redacted and capped at [`MAX_CLOUD_OUTPUT_BYTES`] (at a line
/// boundary), the error message redacted too (`finish`).
fn finish(
    resource_type: ou_resource_policy::AiResourceType,
    success: bool,
    exit_code: Option<i32>,
    lines: &[String],
    error: Option<String>,
) -> ResourceCommandExecutionResult {
    let mut output = redact_output(resource_type, CLOUD_PROGRAM, &lines.join("\n"));
    let mut truncated = false;
    if output.len() > MAX_CLOUD_OUTPUT_BYTES {
        let marker = "\n... [output truncated]";
        let mut end = MAX_CLOUD_OUTPUT_BYTES - marker.len();
        while end > 0 && !output.is_char_boundary(end) {
            end -= 1;
        }
        let head = output.get(..end).unwrap_or_default();
        let kept = match head.rfind('\n') {
            Some(newline) if newline > 0 => head.get(..newline).unwrap_or_default(),
            _ => head,
        };
        output = format!("{kept}{marker}");
        truncated = true;
    }
    ResourceCommandExecutionResult {
        success,
        exit_code: exit_code.unwrap_or(-1),
        stdout: output,
        stderr: String::new(),
        truncated,
        error: error.map(|error| redact_output(resource_type, CLOUD_PROGRAM, &error)),
    }
}

/// What a failure reads as on the server (`describeFailure`): before any change call, nothing
/// ran.
fn describe_failure(
    guarded: &GuardedCommand,
    error: &CloudError,
) -> ResourceCommandExecutionResult {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let message = match error {
        CloudError::NotRun {
            message,
            is_refusal: true,
        } => format!("{refused}: {}", sentence(message)),
        CloudError::NotRun { message, .. } => sentence(message),
        other => sentence(&format!(
            "The {} failed while running \"{}\": {other}",
            refused.trim_start_matches("Refused by the "),
            guarded.display_command
        )),
    };
    not_run(guarded.resource_type, &message)
}

/// The lines every cloud's `cloud whoami` ends with: whether the agent may change anything, the
/// changes it may make and the tag a resource must carry.
fn common_whoami_lines(config: &ResourceAiConfig, settings: &CloudAgentSettings) -> Vec<String> {
    vec![
        format!(
            "Changes: {}",
            if config.allow_writes {
                format!("allowed ({RESOURCE_AI_ALLOW_WRITES_ENV}=true)")
            } else {
                format!(
                    "not allowed: the agent is read-only ({}{})",
                    match config.allow_writes_setting.as_deref() {
                        None => format!("{RESOURCE_AI_ALLOW_WRITES_ENV} is not set"),
                        Some(setting) => format!("{RESOURCE_AI_ALLOW_WRITES_ENV}=\"{setting}\""),
                    },
                    if config.writes_off_by_fixes {
                        ", and AI fixes are off"
                    } else {
                        ""
                    }
                )
            }
        ),
        format!(
            "Enabled changes: {} ({})",
            if settings.enabled_operations.is_empty() {
                "none".to_string()
            } else {
                settings.enabled_operations.join(", ")
            },
            if settings.operations_limited {
                RESOURCE_AI_CLOUD_OPERATIONS_ENV.to_string()
            } else {
                format!(
                    "every change of the catalog: {RESOURCE_AI_CLOUD_OPERATIONS_ENV} is not set"
                )
            }
        ),
        format!(
            "Required tag: {}",
            match (&settings.required_tag_problem, &settings.required_tag) {
                (Some(problem), _) => problem.clone(),
                (None, Some(tag)) => format!(
                    "{} (only resources that carry it are changed)",
                    format_required_tag(tag)
                ),
                (None, None) => format!("none ({RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV} is not set)"),
            }
        ),
    ]
}

/// The runtime a command runs with: the transport, the clock and the agent's User-Agent.
fn runtime_of(config: &ResourceAiConfig, transport: CloudTransport) -> CloudRuntime {
    let version = config.agent_version.trim();
    CloudRuntime {
        transport,
        now_ms: Arc::new(system_now_ms),
        user_agent: format!(
            "{USER_AGENT_PREFIX}{}",
            if version.is_empty() { "dev" } else { version }
        ),
    }
}

/// Runs one guarded cloud command with this transport (Node's `prepare` + `run`).
pub async fn execute_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: CloudRuntime,
) -> ResourceCommandExecutionResult {
    if let Some(refusal) = prepare_refusal(guarded) {
        return not_run(guarded.resource_type, &refusal);
    }
    let command = match prepare(guarded) {
        Ok(command) => command,
        Err(refusal) => return not_run(guarded.resource_type, &refusal),
    };
    let provider = command.provider;
    let settings = parse_cloud_agent_settings(env, provider);
    let account = account_id(config, provider);
    let mut run = CloudCommandRun::new(
        runtime,
        command,
        settings.clone(),
        guarded.timeout_in_ms,
        false,
    );
    let lines = match provider {
        CloudProvider::Aws => {
            aws::whoami(
                &mut run,
                env,
                &account,
                &format!("{:08x}", rand::random::<u32>()),
            )
            .await
        }
        CloudProvider::Azure => azure::whoami(&mut run, env, &account).await,
        CloudProvider::Gcp => gcp::whoami(&mut run, &account).await,
    };
    match lines {
        Ok(lines) => {
            let mut all: Vec<String> = Vec::new();
            // Its first line says whether a change can run as the agent is set up: Test
            // connection reads it.
            if let Some(path) = run.write_path {
                all.push(format_cloud_write_path(path));
            }
            all.push(format!("Cloud: {}", provider.name()));
            all.extend(lines);
            all.extend(common_whoami_lines(config, &settings));
            finish(guarded.resource_type, true, Some(0), &all, None)
        }
        Err(error) => describe_failure(guarded, &error),
    }
}

/// Runs one guarded cloud command over the network.
pub async fn execute(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    match http::cloud_transport(env) {
        Ok(transport) => execute_with(config, env, guarded, runtime_of(config, transport)).await,
        Err(problem) => not_run(
            guarded.resource_type,
            &format!(
                "{}: {}",
                refusal_prefix(Some(guarded.resource_type)),
                sentence(&problem)
            ),
        ),
    }
}

#[cfg(test)]
mod tests;
