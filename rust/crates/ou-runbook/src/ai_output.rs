//! What the text of a command OneUptime AI ran is stored as (Node's `RunnerJobService.submitResult`,
//! `redactResourceCommandText` and `redactAiJobText`). The Dashboard shows a job's output as it is
//! stored, on a cluster's or a resource's AI page and on the remediation card, and AI runs read it
//! back, so an AI job's text never lands there with its credentials intact, whatever the agent
//! that ran it already did:
//! - a resource AI agent's command, through its program's own rules and then the generic ones
//!   (`ResourceOutputRedactor`): a `docker inspect` Env list, a Ceph keyring, govc and Proxmox
//!   secrets, a database's literals;
//! - then every AI job's text, through `KubectlOutputRedactor` and the redaction a model is shown
//!   text with (`ToolResultSerializer.redact`), which the server hands this crate
//!   ([`AiJobTextRedactor`]): it lives in the AI crate, which depends on this one.
//!
//! A runbook step's output is the operator's own script and is stored as it was.

use crate::governance::{RunnerJob, RunnerJobResult};
use crate::kubectl_policy::js_trim;
use ou_command_redaction::{redact_kubectl_output, redact_resource_command_output};
use ou_resource_policy::AiResourceType;
use serde_json::Value;

/// The redaction a model is shown text with (Node's `ToolResultSerializer.redact(text).text`):
/// the last pass over every AI job's stored text.
pub type AiJobTextRedactor = fn(&str) -> String;

/// The resource type and program of the command a resource AI agent sends the result of (Node's
/// `ResourceAiAgentIngressAPI.getResourceCommandOf`), so its output is also read with that
/// program's own rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceCommand {
    /// The agent's own resource type, as its row names it.
    pub resource_type: AiResourceType,
    /// The job's `payload.program`, trimmed: "" when it names none.
    pub program: String,
}

impl ResourceCommand {
    /// The command of `job`, sent by an agent whose row names `agent_resource_type`; `None` when
    /// that is no resource type OneUptime knows, as Node answered. Node's registration stored the
    /// type `parseAiResourceType` read, which an agent's row here holds as it was sent, so the row
    /// is read the same way (an alias or another case names its type).
    pub fn of(agent_resource_type: &str, job: &RunnerJob) -> Option<Self> {
        let resource_type = AiResourceType::parse(agent_resource_type)?;
        let program = match job.payload.get("program") {
            Some(Value::String(program)) => js_trim(program).to_string(),
            _ => String::new(),
        };
        Some(Self {
            resource_type,
            program,
        })
    }
}

/// One AI job's text as it is stored: Node's
/// `redactAiJobText(redactResourceCommandText(text, resourceCommand))`.
pub fn redact_ai_job_text(
    text: &str,
    resource_command: Option<&ResourceCommand>,
    for_models: Option<AiJobTextRedactor>,
) -> String {
    let text = match resource_command {
        Some(command) => {
            redact_resource_command_output(command.resource_type, &command.program, text)
        }
        None => text.to_string(),
    };
    let text = redact_kubectl_output(&text).text;
    match for_models {
        Some(redact) => redact(&text),
        None => text,
    }
}

/// A job's result as it is stored: an AI job's output and error message through
/// [`redact_ai_job_text`] (Node picks them by the row's origin), any other job's as they are.
pub fn redact_ai_job_result(
    job: &RunnerJob,
    resource_command: Option<&ResourceCommand>,
    for_models: Option<AiJobTextRedactor>,
    result: &mut RunnerJobResult,
) {
    if !job.origin.is_ai_origin() {
        return;
    }
    result.output = redact_ai_job_text(&result.output, resource_command, for_models);
    result.error_message = result
        .error_message
        .as_deref()
        .map(|message| redact_ai_job_text(message, resource_command, for_models));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::{RunbookStepType, RunnerJobOrigin, RunnerJobStatus};
    use chrono::Utc;
    use serde_json::json;
    use uuid::Uuid;

    fn job(origin: RunnerJobOrigin, payload: Value) -> RunnerJob {
        RunnerJob {
            job_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            runbook_execution_id: None,
            runner_id: None,
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: Some(Uuid::new_v4()),
            cluster_identifier: None,
            resource_identifier: Some("db-1".to_string()),
            origin,
            step_id: "step".to_string(),
            step_type: RunbookStepType::ResourceCommand,
            status: RunnerJobStatus::Running,
            script: String::new(),
            payload,
            secret_variable_names: Vec::new(),
            external_mcp_server_id: None,
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 30_000,
            created_at: Utc::now(),
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        }
    }

    fn result(output: &str, error_message: Option<&str>) -> RunnerJobResult {
        RunnerJobResult {
            success: false,
            output: output.to_string(),
            structured_output: None,
            exit_code: Some(1),
            error_message: error_message.map(str::to_string),
        }
    }

    fn for_models(text: &str) -> String {
        text.replace("ghp_model", "[model]")
    }

    #[test]
    fn a_resource_command_is_the_agents_type_and_the_jobs_trimmed_program() {
        let docker = job(
            RunnerJobOrigin::AiInvestigation,
            json!({ "program": "  docker\n", "args": ["ps"] }),
        );
        assert_eq!(
            ResourceCommand::of("DockerHost", &docker),
            Some(ResourceCommand {
                resource_type: AiResourceType::DockerHost,
                program: "docker".to_string(),
            })
        );
        // The type as Node's registration read it: an alias or another case names it too.
        for alias in ["docker", "dockerhost", " DockerHost "] {
            assert_eq!(
                ResourceCommand::of(alias, &docker).map(|command| command.resource_type),
                Some(AiResourceType::DockerHost),
                "{alias}"
            );
        }
        for unknown in ["", "Docker Engine", "kubernetes"] {
            assert_eq!(ResourceCommand::of(unknown, &docker), None, "{unknown}");
        }
        // A program that is not text is none at all.
        let odd = job(RunnerJobOrigin::AiInvestigation, json!({ "program": 7 }));
        assert_eq!(
            ResourceCommand::of("Host", &odd).map(|command| command.program),
            Some(String::new())
        );
    }

    #[test]
    fn an_ai_jobs_text_loses_its_credentials_and_a_runbook_steps_keeps_them() {
        let text = "query: SELECT * FROM users WHERE email = 'ann@example.com'\nDB_PASSWORD=hunter2\ntoken ghp_model";
        let command = ResourceCommand {
            resource_type: AiResourceType::DatabaseServer,
            program: "db".to_string(),
        };
        for origin in [
            RunnerJobOrigin::AiInvestigation,
            RunnerJobOrigin::AiRemediation,
        ] {
            let mut stored = result(text, Some("AUTH hunter2 refused"));
            redact_ai_job_result(
                &job(origin, json!({ "program": "db" })),
                Some(&command),
                Some(for_models),
                &mut stored,
            );
            assert_eq!(
                stored.output,
                "query: SELECT * FROM users WHERE email = '?'\nDB_PASSWORD=[redacted]\ntoken [model]"
            );
            // An AUTH's arguments run to the end of the line, as Node read them.
            assert_eq!(stored.error_message.as_deref(), Some("AUTH [redacted]"));
        }

        let mut runbook_step = result(text, Some("AUTH hunter2 refused"));
        redact_ai_job_result(
            &job(RunnerJobOrigin::Runbook, json!({ "program": "db" })),
            Some(&command),
            Some(for_models),
            &mut runbook_step,
        );
        assert_eq!(runbook_step.output, text);
        assert_eq!(
            runbook_step.error_message.as_deref(),
            Some("AUTH hunter2 refused")
        );
    }

    #[test]
    fn without_a_resource_command_the_generic_rules_and_the_models_still_run() {
        let text = "apiVersion: v1\nkind: Secret\ndata:\n  password: aHVudGVyMg==\nnote: ghp_model\nuser: a@b.c";
        assert_eq!(
            redact_ai_job_text(text, None, Some(for_models)),
            "apiVersion: v1\nkind: Secret\ndata:\n  password: [redacted]\nnote: [model]\nuser: a@b.c"
        );
        // The program's own rules only run for its command: a database literal is left to them.
        assert_eq!(
            redact_ai_job_text("WHERE email = 'ann@example.com'", None, None),
            "WHERE email = 'ann@example.com'"
        );
    }
}
