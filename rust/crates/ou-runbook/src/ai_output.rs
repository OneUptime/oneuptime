//! What the output of a command OneUptime AI ran is stored as (Node's
//! `RunnerJobService.redactResourceCommandText` and `redactAiJobText`). The dashboard shows a
//! job's output as stored, on a cluster's or a resource's AI page and on the remediation card, so
//! an AI job's text never lands there, nor in front of a model, with its credentials intact:
//! - a resource command's text through its program's rules and the generic ones
//!   (`ResourceOutputRedactor`), whatever the agent already did;
//! - then every AI job's text through `KubectlOutputRedactor` and the model-facing redaction
//!   (`ToolResultSerializer.redact`, which the server installs with
//!   [`install_ai_job_text_redactor`]: it lives in the AI crate, which depends on this one).
//!
//! A runbook step's output is the operator's own script and is stored as it was.

use crate::governance::RunnerJob;
use ou_command_redaction::{redact_kubectl_output, redact_resource_command_output};
use ou_resource_policy::AiResourceType;
use std::sync::RwLock;

/// A pure text transform the server installs for the last pass.
pub type AiJobTextRedactor = fn(&str) -> String;

static INSTALLED: RwLock<Option<AiJobTextRedactor>> = RwLock::new(None);

/// Has every AI job's stored text also go through `redactor` (the server installs
/// `ToolResultSerializer::redact` once at start-up). The last installed is used.
pub fn install_ai_job_text_redactor(redactor: AiJobTextRedactor) {
    match INSTALLED.write() {
        Ok(mut installed) => *installed = Some(redactor),
        Err(poisoned) => *poisoned.into_inner() = Some(redactor),
    }
}

fn installed() -> Option<AiJobTextRedactor> {
    match INSTALLED.read() {
        Ok(installed) => *installed,
        Err(poisoned) => *poisoned.into_inner(),
    }
}

/// The resource type and program a resource command job ran, from its payload.
pub fn resource_command_of(job: &RunnerJob) -> Option<(AiResourceType, String)> {
    job.resource_ai_agent_id?;
    let resource_type = job
        .payload
        .get("resourceType")
        .and_then(serde_json::Value::as_str)
        .and_then(AiResourceType::parse)?;
    let program = job
        .payload
        .get("program")
        .and_then(serde_json::Value::as_str)?;
    Some((resource_type, program.to_string()))
}

/// One AI job's text as it is stored (Node's `redactAiJobText(redactResourceCommandText(...))`).
pub fn redact_ai_job_text(text: &str, resource_command: Option<(AiResourceType, &str)>) -> String {
    let text = match resource_command {
        Some((resource_type, program)) => {
            redact_resource_command_output(resource_type, program, text)
        }
        None => text.to_string(),
    };
    let text = redact_kubectl_output(&text).text;
    match installed() {
        Some(redactor) => redactor(&text),
        None => text,
    }
}

/// A job's result as it is stored: an AI job's output and error message redacted, any other
/// job's left as they are.
pub fn redact_ai_job_result(job: &RunnerJob, result: &mut crate::governance::RunnerJobResult) {
    if !job.origin.is_ai_origin() {
        return;
    }
    let resource_command = resource_command_of(job);
    let command = resource_command
        .as_ref()
        .map(|(resource_type, program)| (*resource_type, program.as_str()));
    result.output = redact_ai_job_text(&result.output, command);
    result.error_message = result
        .error_message
        .as_deref()
        .map(|message| redact_ai_job_text(message, command));
}
