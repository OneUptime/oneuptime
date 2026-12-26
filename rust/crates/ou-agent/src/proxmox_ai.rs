//! The executor for Proxmox VE clusters (Node's `ProxmoxExecutor`). There is no pvesh binary in
//! the agent: a pvesh command becomes one call to the Proxmox VE API, the one that the policy's
//! own analysis of it names, with an API token.
//!
//! - The token is the AI agent's own when one is set, else the collector's, which only reads.
//!   What Proxmox VE lets it do is the hard limit. Its secret goes into the Authorization header
//!   and nowhere else.
//! - While `PVE_HOST` cannot be reached, the next node of `PVE_NODES` is asked, and the one that
//!   answered is asked first from then on. Only a call that certainly never reached a node goes
//!   to another: a change is never carried out twice.
//! - A change is a task of Proxmox VE's, and is followed until that ends or the command's time
//!   is over. A task that fails fails the command.
//!
//! How a failure reads for OneUptime: a call that certainly never reached the API has no exit
//! code and no output, and never ran. One that may have has an exit code, or output that says
//! what happened, so that a change which may have been carried out is never forgotten.

mod connection;
mod guest_tasks;
mod posture;
mod render;
mod run;
mod words;

pub(crate) use guest_tasks::GuestTaskReporter;
pub(crate) use posture::probe_posture;

use crate::resource_ai::{
    never_ran, redact_output, redacted_exec_result, refusal_prefix, GuardedCommand,
    ResourceAiConfig, ResourceCommandExecutionResult, MAX_RESOURCE_OUTPUT_BYTES,
};
use connection::PveConnection;
use ou_config::js_json::JsValue;
use ou_config::EnvSource;
use ou_resource_policy::proxmox::{
    parse_proxmox_command, ProxmoxApiMethod, ProxmoxApiRequest, ProxmoxOutputFormat, PVESH_PROGRAM,
};
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use render::{render, Rendered};
use run::PveRuntime;
use std::collections::HashMap;
use std::time::Duration;

/// How much of an answer is printed before it is redacted and cut to what OneUptime keeps:
/// enough to fill that, without redacting megabytes nobody sees.
const RENDER_BUDGET_BYTES: usize = 4 * MAX_RESOURCE_OUTPUT_BYTES;

/// A command every check allowed, and what it sends.
#[derive(Debug)]
struct PveCall {
    connection: PveConnection,
    request: ProxmoxApiRequest,
    /// The command as OneUptime shows it.
    display_command: String,
    timeout: Duration,
}

impl PveCall {
    /// `GET /version`, as messages name it.
    fn shown_request(&self) -> String {
        format!("{} {}", method_name(self.request.method), self.request.path)
    }
}

fn method_name(method: ProxmoxApiMethod) -> &'static str {
    match method {
        ProxmoxApiMethod::Get => "GET",
        ProxmoxApiMethod::Post => "POST",
    }
}

/// Runs one guarded pvesh command.
pub(crate) async fn execute(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    execute_with(env, guarded, &PveRuntime::real(config)).await
}

async fn execute_with(
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: &PveRuntime,
) -> ResourceCommandExecutionResult {
    match prepare(env, guarded) {
        Ok(call) => runtime.run(&call).await,
        Err(refusal) => never_ran(refusal),
    }
}

/// Why the executor refuses a command that every check of the guard allowed, by its own
/// settings: nothing is sent.
pub(crate) fn prepare_refusal(env: &EnvSource, guarded: &GuardedCommand) -> Option<String> {
    prepare(env, guarded).err()
}

/// The call a command becomes, or why it is refused (`prepare`).
fn prepare(env: &EnvSource, guarded: &GuardedCommand) -> Result<PveCall, String> {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let shown = &guarded.display_command;
    // The analysis that gave the command its tier: its words are not read a second way.
    let request = parse_proxmox_command(&guarded.argv).map_err(|reason| {
        format!("{refused}: its pvesh translation refuses \"{shown}\": {reason}.")
    })?;
    let is_read = guarded.tier == ResourceCommandTier::Read;
    if (request.method == ProxmoxApiMethod::Get) != is_read {
        let (tier, method) = (guarded.tier.as_str(), method_name(request.method));
        return Err(format!("{refused}: its command policy reads \"{shown}\" as {tier} but it would be an HTTP {method}, so it does not run. Run the agent image version that matches your OneUptime server."));
    }
    let connection =
        PveConnection::from_env(env).map_err(|problem| format!("{refused}: {problem}"))?;
    Ok(PveCall {
        connection,
        request,
        display_command: shown.clone(),
        timeout: Duration::from_millis(guarded.timeout_in_ms.clamp(1_000, 300_000)),
    })
}

/// Text of the API's, redacted on its own before a sentence quotes it.
fn redact_text(text: &str) -> String {
    redact_output(AiResourceType::ProxmoxCluster, PVESH_PROGRAM, text)
}

/// What came of a command that the API answered. It went well when there is no `error`.
fn finish(
    exit_code: i32,
    stdout: &str,
    stderr: &str,
    error: Option<String>,
) -> ResourceCommandExecutionResult {
    redacted_exec_result(
        AiResourceType::ProxmoxCluster,
        PVESH_PROGRAM,
        error.is_none(),
        exit_code,
        stdout,
        stderr,
        error,
    )
}

/// The API's data in the format the command asks for, or as indented JSON.
fn shown_answer(data: &JsValue, format: Option<ProxmoxOutputFormat>) -> String {
    let mut known: HashMap<String, bool> = HashMap::new();
    // A name is a secret's when the redactor masks what stands behind it.
    let mut is_secret_name = |name: &str| {
        if let Some(is_secret) = known.get(name) {
            return *is_secret;
        }
        let line = format!("{name}: oneuptime-column-probe");
        let is_secret = redact_text(&line) != line;
        known.insert(name.to_string(), is_secret);
        is_secret
    };
    let format = format.unwrap_or(ProxmoxOutputFormat::JsonPretty);
    let Rendered { text, omitted } = render(data, format, RENDER_BUDGET_BYTES, &mut is_secret_name);
    if omitted == 0 {
        return text;
    }
    let left_out = if data.as_array().is_some() {
        "entries"
    } else {
        "fields"
    };
    format!("{text}\n... [{omitted} more {left_out} not shown: the answer is longer than the agent prints. Ask for less, e.g. with --limit.]")
}

#[cfg(test)]
mod tests;
