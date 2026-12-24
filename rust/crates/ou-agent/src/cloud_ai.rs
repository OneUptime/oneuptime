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
pub mod aws_change;
pub mod azure;
pub mod azure_change;
pub mod gcp;
pub mod gcp_change;
pub mod http;
pub(crate) mod identity;
pub mod posture;
pub mod run;
pub mod settings;
pub mod xml;

use crate::ai_agent::jobs::StopRequest;
use crate::resource_ai::{
    evaluate_resource_argv, merge_targets, redact_output, refusal_prefix, GuardedCommand,
    PrepareGuard, ResourceAiConfig, ResourceCommandExecutionResult,
};
use http::CloudTransport;
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{
    format_cloud_dry_run_verdict, format_cloud_replaced_value, format_cloud_write_path,
    get_cloud_undo_command, is_cloud_change_operation, parse_cloud_command, CloudDryRunVerdict,
    CloudOperationRunsOn, CloudProvider, CloudUndoResult, ParsedCloudCommand, CLOUD_PROGRAM,
};
use ou_resource_policy::{
    glob_matches_target, render_resource_display_command, ResourceCommandTier,
    RESOURCE_AI_ALLOW_WRITES_ENV,
};
use run::{show_cloud_id, system_now_ms, CloudCommandRun, CloudError, CloudRuntime};
use settings::{
    describe_azure_write_identity_elsewhere, format_required_tag, get_service_account_project,
    parse_cloud_agent_settings, CloudAgentSettings, RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV,
    RESOURCE_AI_CLOUD_OPERATIONS_ENV, RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV,
    RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV,
};
use std::collections::BTreeMap;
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
pub(crate) fn account_id(config: &ResourceAiConfig, provider: CloudProvider) -> String {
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

/// Whether the agent carries the calls of this cloud's dry runs and changes.
fn carries_changes(provider: CloudProvider) -> bool {
    matches!(
        provider,
        CloudProvider::Aws | CloudProvider::Azure | CloudProvider::Gcp
    )
}

/// Why the agent refuses a cloud command every guard check allowed, or `None` when it may run
/// (`executor_refusal` asks this right after the guard, before anything is sent): the catalog's
/// refusals of [`prepare`], then for a change the agent's own settings
/// ([`describe_change_problem`]). A dry run or a change of a cloud whose calls the agent does not
/// carry yet is refused too.
pub fn prepare_refusal(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> Option<String> {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let command = match prepare(guarded) {
        Err(refusal) => return Some(refusal),
        Ok(command) => command,
    };
    let changes = command.dry_run_of.is_some() || is_cloud_change_operation(command.operation);
    if changes && !carries_changes(command.provider) {
        return Some(format!(
            "{refused}: it does not carry the calls that make cloud {} yet, so it sends nothing to {}.",
            command
                .dry_run_of
                .as_ref()
                .map_or(command.operation.name, |change| change.operation.name),
            command.provider.name()
        ));
    }
    if is_cloud_change_operation(command.operation) {
        let settings = parse_cloud_agent_settings(env, command.provider);
        let account = account_id(config, command.provider);
        if let Some(problem) = describe_change_problem(&command, &settings, &account) {
            return Some(format!("{refused}: {problem}"));
        }
    }
    None
}

/// Why the agent's own settings refuse this change, or `None` (`describeChangeProblem`).
pub fn describe_change_problem(
    command: &ParsedCloudCommand,
    settings: &CloudAgentSettings,
    account_id: &str,
) -> Option<String> {
    let name = command.operation.name;
    if !settings.enabled_operations.contains(&name) {
        return Some(format!(
            "cloud {name} is not one of the changes this agent may make ({RESOURCE_AI_CLOUD_OPERATIONS_ENV}={}). Add it to {RESOURCE_AI_CLOUD_OPERATIONS_ENV} on the agent (and its permissions to the agent's role) to let OneUptime AI make it.",
            if settings.enabled_operations.is_empty() {
                "nothing it knows".to_string()
            } else {
                settings.enabled_operations.join(",")
            }
        ));
    }
    if let Some(problem) = [
        &settings.required_tag_problem,
        &settings.aws_write_role_problem,
        &settings.gcp_write_service_account_problem,
        &settings.azure_write_identity_problem,
    ]
    .into_iter()
    .flatten()
    .next()
    {
        return Some(problem.clone());
    }
    let Some(resource) = &command.resource else {
        return Some(format!(
            "cloud {name} names no resource, so it does not run."
        ));
    };
    match command.provider {
        CloudProvider::Aws => {
            if account_id.len() != 12 || !account_id.bytes().all(|byte| byte.is_ascii_digit()) {
                return Some(
                    "it does not know which AWS account it serves, so it changes nothing."
                        .to_string(),
                );
            }
            if resource.account_id != account_id {
                return Some(format!(
                    "{} is in AWS account {}, and this agent acts in account {account_id} only.",
                    resource.id,
                    if resource.account_id.is_empty() {
                        "(none)"
                    } else {
                        &resource.account_id
                    }
                ));
            }
            if let Some(role) = &settings.aws_write_role_arn {
                let role_account = role.split(':').nth(4).unwrap_or_default();
                if role_account != account_id {
                    return Some(format!(
                        "{RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} names a role of account {role_account}, but the agent serves account {account_id}, so it changes nothing. Set it to a role of account {account_id}."
                    ));
                }
            }
            None
        }
        CloudProvider::Azure => {
            // The write identity is the served subscription's own, as its setup command makes it.
            if let Some(elsewhere) = settings
                .azure_write_identity
                .as_ref()
                .and_then(|identity| describe_azure_write_identity_elsewhere(identity, account_id))
            {
                return Some(format!("{elsewhere}."));
            }
            if resource.account_id.to_lowercase() != account_id.to_lowercase() {
                return Some(format!(
                    "{} is in subscription {}, and this agent acts in subscription {} only.",
                    show_cloud_id(CloudProvider::Azure, &resource.id),
                    resource.account_id,
                    if account_id.is_empty() {
                        "(unknown)"
                    } else {
                        account_id
                    }
                ));
            }
            None
        }
        CloudProvider::Gcp => {
            // The metadata server is read when a command runs: before that, neither the project's
            // id nor its number is known here, and `verifyGcpProject` checks the other form.
            let is_number = |text: &str| {
                (1..=20).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
            };
            if let Some(account) = &settings.gcp_write_service_account {
                let write_project = get_service_account_project(account);
                if write_project != account_id && !is_number(account_id) {
                    return Some(format!(
                        "{RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV} names a service account of project {write_project}, but the agent serves project {}, so it changes nothing. Set it to a service account of project {}.",
                        if account_id.is_empty() {
                            "(unknown)"
                        } else {
                            account_id
                        },
                        if account_id.is_empty() {
                            "the agent serves"
                        } else {
                            account_id
                        }
                    ));
                }
            }
            if !account_id.is_empty() && resource.account_id == account_id {
                return None;
            }
            if !account_id.is_empty() && is_number(&resource.account_id) != is_number(account_id) {
                return None;
            }
            Some(format!(
                "{} is in Google Cloud project {}, and this agent acts in project {} only.",
                resource.id,
                resource.account_id,
                if account_id.is_empty() {
                    "(unknown)"
                } else {
                    account_id
                }
            ))
        }
    }
}

/// The resources a cloud's setup command made for the agent, which it never changes
/// (`getCloudAiAgentOwnTargets`).
pub fn own_targets(provider: CloudProvider, account_id: &str) -> Vec<String> {
    let account = if account_id.trim().is_empty() {
        "*".to_string()
    } else {
        account_id.trim().to_string()
    };
    match provider {
        CloudProvider::Aws => vec![
            format!("arn:aws*:ecs:*:{account}:service/oneuptime-ai-agent/*"),
            format!("arn:aws*:ecs:*:{account}:cluster/oneuptime-ai-agent"),
            format!("arn:aws*:iam::{account}:role/OneUptimeAiAgentTask"),
            format!("arn:aws*:iam::{account}:role/OneUptimeAiAgentWrite"),
            format!("arn:aws*:cloudformation:*:{account}:stack/oneuptime-ai-agent/*"),
            format!("arn:aws*:cloudformation:*:{account}:stack/StackSet-oneuptime-ai-agent-*"),
        ],
        CloudProvider::Azure => vec![format!(
            "/subscriptions/{}/resourcegroups/oneuptime-ai-agent/*",
            account.to_lowercase()
        )],
        CloudProvider::Gcp => vec![
            format!("//run.googleapis.com/projects/{account}/locations/*/services/oneuptime-ai-agent"),
            format!("//compute.googleapis.com/projects/{account}/zones/*/instances/oneuptime-ai-agent"),
            format!("//iam.googleapis.com/projects/{account}/serviceAccounts/oneuptime-ai-agent@*"),
            format!("//iam.googleapis.com/projects/{account}/serviceAccounts/oneuptime-ai-agent-write@*"),
        ],
    }
}

/// What the agent never changes (`getProtectedTargets`): everything its setup command created,
/// under every name the account goes by, and its own service as a look found it where it runs
/// (its ECS service, its Cloud Run service, its Container App and write identity on Azure).
pub fn protected_targets(config: &ResourceAiConfig, env: &EnvSource) -> Vec<String> {
    let Some(provider) = config.resource_type.and_then(CloudProvider::of) else {
        return Vec::new();
    };
    let account = account_id(config, provider);
    let mut accounts: Vec<String> = vec![account.clone()];
    if provider == CloudProvider::Gcp {
        accounts.extend(posture::known_gcp_projects(&account, env));
    }
    let mut own: Vec<Vec<String>> = Vec::new();
    for (index, name) in accounts.iter().enumerate() {
        if !name.is_empty() && !accounts[..index].contains(name) {
            own.push(own_targets(provider, name));
        }
    }
    if own.is_empty() {
        own.push(own_targets(provider, ""));
    }
    let mut detected: Vec<String> = posture::detected_targets(
        provider,
        if provider == CloudProvider::Aws {
            ""
        } else {
            &account
        },
        env,
    );
    if provider == CloudProvider::Azure {
        let app = env
            .get("CONTAINER_APP_NAME")
            .map(|app| app.trim().to_lowercase())
            .unwrap_or_default();
        let is_app_name = (1..=32).contains(&app.len())
            && app.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && app
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !account.is_empty() && is_app_name {
            detected.push(format!(
                "/subscriptions/{account}/resourcegroups/*/providers/microsoft.app/containerapps/{app}"
            ));
        }
        let settings = parse_cloud_agent_settings(env, provider);
        if let Some(identity) = settings.azure_write_identity {
            let id = identity.resource_id.to_lowercase();
            if !own_targets(provider, &account)
                .iter()
                .any(|pattern| glob_matches_target(pattern, &id))
            {
                detected.push(id);
            }
        }
    }
    let mut lists: Vec<&[String]> = own.iter().map(Vec::as_slice).collect();
    lists.push(&detected);
    merge_targets(&lists)
}

/// A refusal says ", so nothing was changed" when it stops a change; a dry run's answer says
/// that once, up front (`withoutNothingChanged`).
pub fn without_nothing_changed(reason: &str) -> String {
    reason
        .split(", so nothing was changed")
        .collect::<Vec<_>>()
        .join("")
}

/// ", replacing count 2 and version web:41" for a dry run's sentence (`describeReplacedValue`).
pub fn describe_replaced_value(replaced: &BTreeMap<String, String>) -> String {
    let parts: Vec<String> = replaced
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| {
            let word = match key.as_str() {
                "value" => "limit",
                other => other,
            };
            format!("{word} {value}")
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(", replacing {}", parts.join(" and "))
    }
}

/// The undo line: the catalog's inverse with the value the change replaced, or why there is none
/// (`describeCloudUndo`).
pub fn describe_cloud_undo(
    command: &ParsedCloudCommand,
    replaced: &BTreeMap<String, String>,
) -> String {
    match get_cloud_undo_command(command, replaced) {
        CloudUndoResult::Command(mut argv) => {
            // An Azure id lowercased, so the redactor leaves it readable.
            if let Some(id) = argv.get_mut(2) {
                *id = show_cloud_id(command.provider, id);
            }
            format!("To undo it: {}", render_resource_display_command(&argv))
        }
        CloudUndoResult::Unknown(reason) => {
            format!("It cannot be undone exactly: {}", sentence(&reason))
        }
        CloudUndoResult::Nothing(reason) => {
            let prefix = format!("{CLOUD_PROGRAM} {}: ", command.operation.name);
            let mut reason = reason.strip_prefix(&prefix).unwrap_or(&reason).to_string();
            if let Some(rest) = reason.strip_prefix("nothing to undo") {
                reason = rest
                    .trim_start_matches(|c: char| c == ':' || c.is_whitespace())
                    .to_string();
            }
            if reason.is_empty() {
                "Nothing to undo.".to_string()
            } else {
                format!("Nothing to undo: {}", sentence(&reason))
            }
        }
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

/// What a failure reads as on the server (`describeFailure`): before the change call, nothing
/// ran - no exit code, no output; an error answer to the change call is exit code 1, no answer
/// in time "Killed (timeout ...)"; both have output, so a change that may have landed is never
/// forgotten or repeated.
fn describe_failure(
    guarded: &GuardedCommand,
    run: &CloudCommandRun,
    error: &CloudError,
) -> ResourceCommandExecutionResult {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let replaced_line: Vec<String> = if run.change_started {
        vec![format_cloud_replaced_value(
            &run.replaced.clone().unwrap_or_default(),
        )]
    } else {
        Vec::new()
    };
    match error {
        CloudError::NotRun {
            message,
            is_refusal: true,
        } => not_run(
            guarded.resource_type,
            &format!("{refused}: {}", sentence(message)),
        ),
        CloudError::NotRun { message, .. } => not_run(guarded.resource_type, &sentence(message)),
        CloudError::Change {
            message,
            answered,
            timed_out,
        } => {
            let message = sentence(message);
            let mut lines = replaced_line;
            lines.push(message.clone());
            if *answered {
                finish(
                    guarded.resource_type,
                    false,
                    Some(1),
                    &lines,
                    Some(format!("Exit code 1: {message}")),
                )
            } else {
                finish(
                    guarded.resource_type,
                    false,
                    None,
                    &lines,
                    Some(if *timed_out {
                        format!("Killed (timeout {}ms): {message}", guarded.timeout_in_ms)
                    } else {
                        message
                    }),
                )
            }
        }
        other => {
            // Not expected: every step reads its own failures.
            let message = sentence(&format!(
                "The {} failed while running \"{}\": {other}",
                refused.trim_start_matches("Refused by the "),
                guarded.display_command
            ));
            if !run.change_started {
                return not_run(guarded.resource_type, &message);
            }
            let mut lines = replaced_line;
            lines.push(message.clone());
            lines.push(
                "The change may have been carried out: read the resource's state before trying again."
                    .to_string(),
            );
            finish(guarded.resource_type, false, None, &lines, Some(message))
        }
    }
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
pub(crate) fn runtime_of(config: &ResourceAiConfig, transport: CloudTransport) -> CloudRuntime {
    let version = config.agent_version.trim();
    CloudRuntime {
        transport,
        now_ms: Arc::new(system_now_ms),
        sleep: run::tokio_sleep(),
        user_agent: format!(
            "{USER_AGENT_PREFIX}{}",
            if version.is_empty() { "dev" } else { version }
        ),
        stop: StopRequest::never(),
    }
}

/// A fresh 8-hex-digit id for an AWS write session's name.
fn random_id() -> String {
    format!("{:08x}", rand::random::<u32>())
}

/// The change this run is, carried out on its cloud (`change`).
async fn change(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    run: &mut CloudCommandRun,
    account: &str,
) -> Result<run::CloudChangeOutcome, CloudError> {
    match run.command.provider {
        CloudProvider::Aws => {
            aws_change::AwsChange::new(run, env, account, &random_id())?
                .run()
                .await
        }
        CloudProvider::Azure => {
            // The write scope of a second target a change must touch (an Azure SQL failover
            // group's other side): the same rule the guard applied to the one the command names
            // (`checkSecondTarget`).
            let protected =
                merge_targets(&[&config.protected_targets, &protected_targets(config, env)]);
            let check_target = |target: &str| {
                let mut result = guarded.policy.clone();
                result.targets = vec![target.to_string()];
                ou_resource_policy::get_write_scope_refusal(
                    &result,
                    config.allow_writes,
                    &config.write_targets,
                    &protected,
                    guarded.resource_type,
                )
                .map(|refusal| sentence(&refusal))
            };
            azure_change::AzureChange::new(run, env, account, &check_target)
                .await?
                .run()
                .await
        }
        CloudProvider::Gcp => {
            gcp_change::verify_gcp_project(run, account).await?;
            gcp_change::GcpChange::new(run, account).await?.run().await
        }
    }
}

/// Why the write switch or the write scope would refuse the change a dry run checks, or `None`:
/// the same rule the guard applies to the change itself, on the change's own policy reading
/// (`describeDryRunWriteRefusal`).
fn describe_dry_run_write_refusal(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    change: &ParsedCloudCommand,
) -> Option<String> {
    let mut argv = vec![CLOUD_PROGRAM.to_string()];
    argv.extend(change.canonical_args.iter().cloned());
    let result = evaluate_resource_argv(guarded.resource_type, &argv);
    match result.tier {
        ResourceCommandTier::Denied => Some(if result.reason.is_empty() {
            "its command policy denies the change".to_string()
        } else {
            result.reason
        }),
        ResourceCommandTier::Read => Some(
            "its command policy reads the change as changing nothing, so there is nothing to dry-run"
                .to_string(),
        ),
        _ => PrepareGuard::describe_write_refusal(
            config,
            &result,
            &merge_targets(&[&config.protected_targets, &protected_targets(config, env)]),
            guarded.resource_type,
        ),
    }
}

/// A dry run of one change (`dryRun`): every check the change would meet here, and the reads it
/// makes first, but never the call that makes it. A verdict either way is a dry run that worked
/// (exit code 0); a read it could not make is a dry run that could not answer.
async fn dry_run(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: CloudRuntime,
    change_command: ParsedCloudCommand,
    settings: &CloudAgentSettings,
    account: &str,
) -> ResourceCommandExecutionResult {
    let mut shown_argv = vec![CLOUD_PROGRAM.to_string()];
    shown_argv.extend(
        change_command
            .canonical_args
            .iter()
            .enumerate()
            .map(|(index, word)| {
                if index == 1 {
                    show_cloud_id(change_command.provider, word)
                } else {
                    word.clone()
                }
            }),
    );
    let shown = render_resource_display_command(&shown_argv);
    let refused = |reason: &str| {
        finish(
            guarded.resource_type,
            true,
            Some(0),
            &[
                format_cloud_dry_run_verdict(CloudDryRunVerdict::WouldBeRefused),
                format!(
                    "Dry run: nothing was changed. {shown} would be refused: {}",
                    sentence(&without_nothing_changed(reason))
                ),
            ],
            None,
        )
    };
    // 1. The write switch and the write scope, as the guard reads them for the change.
    if let Some(refusal) = describe_dry_run_write_refusal(config, env, guarded, &change_command) {
        return refused(&refusal);
    }
    // 2. The agent's own settings for the change: enabled, the tag, the role, the account.
    if let Some(problem) = describe_change_problem(&change_command, settings, account) {
        return refused(&problem);
    }
    // 3. The reads before the change, stopping at its call.
    let mut run = CloudCommandRun::new(
        runtime,
        change_command.clone(),
        settings.clone(),
        guarded.timeout_in_ms,
        true,
    );
    match change(config, env, guarded, &mut run, account).await {
        Err(CloudError::DryRunStop(replaced)) => finish(
            guarded.resource_type,
            true,
            Some(0),
            &[
                format_cloud_dry_run_verdict(CloudDryRunVerdict::WouldRun),
                format_cloud_replaced_value(&replaced),
                format!(
                    "Dry run: nothing was changed. {shown} would run{}.",
                    describe_replaced_value(&replaced)
                ),
                format!(
                    "It would make {}, and nothing else.",
                    change_command.kind_spec.api_call
                ),
                describe_cloud_undo(&change_command, &replaced),
            ],
            None,
        ),
        Err(CloudError::NotRun {
            message,
            is_refusal: true,
        }) => refused(&message),
        Err(error) => not_run(
            guarded.resource_type,
            &format!(
                "The dry run of {shown} could not be finished, and nothing was changed: {}",
                sentence(&error.to_string())
            ),
        ),
        // A change that returned without reaching its call: never claim it would run.
        Ok(_) => not_run(
            guarded.resource_type,
            &format!(
                "The dry run of {shown} did not reach the change's call, so it cannot say whether the change would run. Nothing was changed."
            ),
        ),
    }
}

/// Runs one guarded cloud command with this runtime (Node's `prepare` + `run`).
pub async fn execute_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: CloudRuntime,
) -> ResourceCommandExecutionResult {
    if let Some(refusal) = prepare_refusal(config, env, guarded) {
        return not_run(guarded.resource_type, &refusal);
    }
    let command = match prepare(guarded) {
        Ok(command) => command,
        Err(refusal) => return not_run(guarded.resource_type, &refusal),
    };
    let provider = command.provider;
    let settings = parse_cloud_agent_settings(env, provider);
    let account = account_id(config, provider);
    if let Some(change_command) = command.dry_run_of.clone() {
        return dry_run(
            config,
            env,
            guarded,
            runtime,
            *change_command,
            &settings,
            &account,
        )
        .await;
    }
    let mut run = CloudCommandRun::new(
        runtime,
        command,
        settings.clone(),
        guarded.timeout_in_ms,
        false,
    );
    if is_cloud_change_operation(run.command.operation) {
        let outcome = change(config, env, guarded, &mut run, &account).await;
        return match outcome {
            Ok(outcome) => {
                let replaced = run.replaced.clone().unwrap_or_default();
                let mut lines = vec![format_cloud_replaced_value(&replaced)];
                lines.extend(outcome.lines);
                lines.push(describe_cloud_undo(&run.command, &replaced));
                finish(guarded.resource_type, true, Some(0), &lines, None)
            }
            Err(error) => describe_failure(guarded, &run, &error),
        };
    }
    let lines = match provider {
        CloudProvider::Aws => aws::whoami(&mut run, env, &account, &random_id()).await,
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
        Err(error) => describe_failure(guarded, &run, &error),
    }
}

/// Runs one guarded cloud command over the network, as far as OneUptime does not want it stopped
/// before it changes anything.
pub(crate) async fn execute(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    stop: StopRequest,
) -> ResourceCommandExecutionResult {
    match http::cloud_transport(env) {
        Ok(transport) => {
            let runtime = CloudRuntime {
                stop,
                ..runtime_of(config, transport)
            };
            execute_with(config, env, guarded, runtime).await
        }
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
