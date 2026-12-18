//! The Cloud AI agent's executor (Node's `Executors/CloudExecutor.ts`): an AWS account, an Azure
//! subscription or a Google Cloud project. There is no `cloud` binary: a command OneUptime AI
//! composed from the closed catalog (`cloud whoami`, `cloud scale-out <ARN> --count 4`) is read
//! by the catalog's grammar - the SAME parse that tiered it - into one catalog operation, and
//! nothing else is ever run: never an aws, az or gcloud command.
//!
//! Where an operation runs is the catalog's: the reads (describe, recent-events, target-health,
//! quota-usage, read-logs) run on the OneUptime server through the account's read-only
//! connection, never on the agent, which refuses them as Node's did.

use crate::resource_ai::{refusal_prefix, GuardedCommand};
use ou_resource_policy::cloud_catalog::{
    parse_cloud_command, CloudOperationRunsOn, CloudProvider, ParsedCloudCommand,
};
use ou_resource_policy::ResourceCommandTier;

/// A message that already ends a sentence.
fn sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.ends_with(['.', '!', '?', ')']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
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
/// (`executor_refusal` asks this right after the guard, before anything is sent).
pub fn prepare_refusal(guarded: &GuardedCommand) -> Option<String> {
    match prepare(guarded) {
        Err(refusal) => Some(refusal),
        Ok(command) => Some(format!(
            "{}: it does not carry the call that makes cloud {} yet, so it sends nothing to {}.",
            refusal_prefix(Some(guarded.resource_type)),
            command.operation.name,
            command.provider.name()
        )),
    }
}
