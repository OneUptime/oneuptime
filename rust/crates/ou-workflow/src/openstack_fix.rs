//! `openstack-propose-fix` workflow step.
//!
//! Evaluates an OpenStack remediation command against OneUptime's safety policy, checks project
//! rate limits (20/hour) and duplicate pending proposals, and records a pending
//! `AutoRemediationSuggestion` (with `requiresApproval: true`) plus a finished `AIRun` row.
//! A workflow never executes or auto-approves the proposed change.

use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// Maximum workflow-proposed OpenStack fixes per project per hour.
pub const MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR: usize = 20;

const WORKFLOW_PROPOSAL_NAME_PREFIX: &str = "Workflow \"";
const OPEN_PROPOSALS_TO_READ: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandTier {
    Safe,
    Riskier,
}

impl CommandTier {
    fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "Safe",
            Self::Riskier => "Riskier",
        }
    }
}

/// Runs `openstack-propose-fix`.
pub async fn run_openstack_propose_fix(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let alert_id = match read_optional_uuid(args, "alert-id", "Alert ID") {
        Ok(v) => v,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };
    let incident_id = match read_optional_uuid(args, "incident-id", "Incident ID") {
        Ok(v) => v,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };
    let explicit_cloud_id = match read_optional_uuid(args, "cloud-id", "OpenStack Cloud ID") {
        Ok(v) => v,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };

    let command = read_trimmed(args, "command");
    if command.is_empty() {
        return Ok(refuse(
            "Command is empty. Enter the OpenStack command to propose for approval.".to_string(),
            ctx,
        ));
    }

    let tier = match classify_openstack_command(&command) {
        Ok(tier) => tier,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };

    if alert_id.is_none() && incident_id.is_none() && explicit_cloud_id.is_none() {
        return Ok(refuse(
            "Provide an Alert ID, Incident ID, or OpenStack Cloud ID so OneUptime knows which cloud the fix is for.".to_string(),
            ctx,
        ));
    }

    let cloud_id = match resolve_cloud_id(
        explicit_cloud_id,
        alert_id.as_deref(),
        incident_id.as_deref(),
        ctx,
    )
    .await
    {
        Ok(id) => id,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };

    // Inspect existing AutoRemediationSuggestion rows in this project for both deduplication
    // and the 20/hour workflow proposal brake.
    let existing_rows = ctx
        .model_store
        .find_many(
            "AutoRemediationSuggestion",
            ctx.principal,
            &Map::new(),
            OPEN_PROPOSALS_TO_READ,
        )
        .await
        .unwrap_or_default();

    let one_hour_ago = Utc::now() - Duration::hours(1);
    let mut recent_workflow_proposals = 0usize;

    for row in &existing_rows {
        let status = row.get("status").and_then(Value::as_str).unwrap_or("");
        if status.eq_ignore_ascii_case("Pending")
            && matches_same_proposal(row, cloud_id.as_deref(), &command)
        {
            if let Some(existing_id) = row.get("_id").and_then(Value::as_str) {
                ctx.logs.push(
                    "The same change on this cloud is already waiting for a person's approval."
                        .to_string(),
                );
                return Ok(ComponentRunOutcome::ok(
                    "success",
                    json!({
                        "suggestion-id": existing_id,
                        "tier": tier.as_str(),
                        "already-waiting": true,
                    }),
                ));
            }
        }

        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        if name.starts_with(WORKFLOW_PROPOSAL_NAME_PREFIX) {
            let is_recent = row
                .get("createdAt")
                .and_then(Value::as_str)
                .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
                .map(|dt| dt.with_timezone(&Utc) >= one_hour_ago)
                .unwrap_or(true);
            if is_recent {
                recent_workflow_proposals += 1;
            }
        }
    }

    if recent_workflow_proposals >= MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR {
        return Ok(refuse(
            format!(
                "This project already has {MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR} workflow-proposed OpenStack fixes in the last hour. Wait before proposing more."
            ),
            ctx,
        ));
    }

    let reason = read_trimmed(args, "reason");
    let workflow_name = ctx
        .workflow_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("a workflow");

    // Create a finished AIRun record for audit linkage (matching OpenStackWorkflowFix.ts).
    let mut ai_run_data = Map::new();
    ai_run_data.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    ai_run_data.insert("status".to_string(), Value::String("Completed".to_string()));
    ai_run_data.insert(
        "aiRunType".to_string(),
        Value::String("AutoRemediation".to_string()),
    );
    if let Some(ref aid) = alert_id {
        ai_run_data.insert("alertId".to_string(), Value::String(aid.clone()));
    }
    if let Some(ref iid) = incident_id {
        ai_run_data.insert("incidentId".to_string(), Value::String(iid.clone()));
    }
    let ai_run_id = ctx
        .model_store
        .create_one("AIRun", ctx.principal, ai_run_data)
        .await
        .ok()
        .and_then(|v| {
            v.get("_id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        });

    let suggestion_name = format!(
        "{WORKFLOW_PROPOSAL_NAME_PREFIX}{workflow_name}\": {}",
        truncate_title(&command, 120)
    );
    let description = if reason.is_empty() {
        format!("Proposed by workflow \"{workflow_name}\" for human approval.")
    } else {
        reason
    };

    let command_plan = json!({
        "resourceType": "OpenStackCloud",
        "resourceId": cloud_id,
        "commands": [{
            "command": command,
            "tier": tier.as_str(),
            "requiresApproval": true,
            "executionStatus": "PendingApproval",
        }],
        "requiresApproval": true,
    });

    let mut suggestion_data = Map::new();
    suggestion_data.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    suggestion_data.insert("name".to_string(), Value::String(suggestion_name));
    suggestion_data.insert("description".to_string(), Value::String(description));
    suggestion_data.insert("status".to_string(), Value::String("Pending".to_string()));
    suggestion_data.insert(
        "suggestionType".to_string(),
        Value::String("ResourceRemediation".to_string()),
    );
    suggestion_data.insert("commandPlan".to_string(), command_plan);
    suggestion_data.insert(
        "createdAt".to_string(),
        Value::String(Utc::now().to_rfc3339()),
    );
    if let Some(aid) = alert_id {
        suggestion_data.insert("alertId".to_string(), Value::String(aid));
    }
    if let Some(iid) = incident_id {
        suggestion_data.insert("incidentId".to_string(), Value::String(iid));
    }
    if let Some(run_id) = ai_run_id {
        suggestion_data.insert("aiRunId".to_string(), Value::String(run_id));
    }

    let created = match ctx
        .model_store
        .create_one("AutoRemediationSuggestion", ctx.principal, suggestion_data)
        .await
    {
        Ok(rec) => rec,
        Err(err) => {
            ctx.logs
                .push(format!("Failed to record OpenStack fix proposal: {err}"));
            return Ok(refuse(
                "The fix could not be proposed, and nothing changed. Run the workflow again, and see the logs if it keeps failing.".to_string(),
                ctx,
            ));
        }
    };

    let suggestion_id = created
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    ctx.logs
        .push("A person has been asked to approve this change.".to_string());

    Ok(ComponentRunOutcome::ok(
        "success",
        json!({
            "suggestion-id": suggestion_id,
            "tier": tier.as_str(),
            "already-waiting": false,
        }),
    ))
}

fn refuse(reason: String, ctx: &mut ComponentRunContext<'_>) -> ComponentRunOutcome {
    ctx.logs.push(reason.clone());
    ComponentRunOutcome {
        return_values: json!({ "error": reason }),
        execute_port: "error".to_string(),
        execute_port_reason: Some(reason),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    }
}

fn read_trimmed(args: &Map<String, Value>, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn read_optional_uuid(
    args: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<Option<String>, String> {
    let text = read_trimmed(args, key);
    if text.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(&text)
        .map(|u| Some(u.to_string()))
        .map_err(|_| format!("{label} is not an ID: \"{text}\"."))
}

fn classify_openstack_command(command: &str) -> Result<CommandTier, String> {
    if command.contains('\n')
        || command.contains('\r')
        || command.contains(';')
        || command.contains('|')
        || command.contains('&')
        || command.contains('`')
        || command.contains("$(")
        || command.contains('>')
        || command.contains('<')
    {
        return Err(
            "Command contains shell chaining or redirection syntax, which is refused for safety."
                .to_string(),
        );
    }

    let tokens: Vec<String> = command
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if tokens.len() < 3 || tokens[0] != "openstack" {
        return Err("Command must be a single `openstack ...` remediation command.".to_string());
    }

    // Never allow identity, credential, or destructive deletion verbs.
    let forbidden_tokens = [
        "delete",
        "purge",
        "destroy",
        "wipe",
        "token",
        "credential",
        "password",
        "secret",
        "role",
        "user",
        "project",
        "domain",
    ];
    if tokens
        .iter()
        .any(|t| forbidden_tokens.contains(&t.as_str()))
    {
        return Err(
            "This OpenStack command modifies identity or deletes resources and cannot be proposed by a workflow.".to_string(),
        );
    }

    let sub = (
        tokens[1].as_str(),
        tokens[2].as_str(),
        tokens.get(3).map(String::as_str).unwrap_or(""),
    );

    match sub {
        ("compute", "service", "set")
        | ("volume", "service", "set")
        | ("network", "agent", "set")
        | ("server", "start", _)
        | ("server", "unpause", _)
        | ("server", "resume", _) => Ok(CommandTier::Safe),
        ("server", "reboot", _) => {
            if tokens.iter().any(|t| t == "--hard") {
                Ok(CommandTier::Riskier)
            } else {
                Ok(CommandTier::Safe)
            }
        }
        ("server", "stop", _)
        | ("server", "pause", _)
        | ("server", "suspend", _)
        | ("server", "shelve", _)
        | ("server", "migrate", _)
        | ("server", "live-migrate", _)
        | ("server", "evacuate", _)
        | ("host", "evacuate", _)
        | ("port", "set", _)
        | ("router", "set", _)
        | ("loadbalancer", "failover", _) => Ok(CommandTier::Riskier),
        _ => Err(format!(
            "Command \"{}\" is not an allowlisted OpenStack remediation action.",
            truncate_title(command, 80)
        )),
    }
}

async fn resolve_cloud_id(
    explicit_cloud_id: Option<String>,
    alert_id: Option<&str>,
    incident_id: Option<&str>,
    ctx: &ComponentRunContext<'_>,
) -> Result<Option<String>, String> {
    if let Some(cloud_id) = explicit_cloud_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(cloud_id.clone()));
        let clouds = ctx
            .model_store
            .find_many("OpenStackCloud", ctx.principal, &q, 1)
            .await
            .map_err(|e| format!("Could not read OpenStack Cloud: {e}"))?;
        if let Some(cloud) = clouds.first() {
            check_cloud_allows_fixes(cloud)?;
            return Ok(Some(cloud_id));
        }
        return Err(format!("OpenStack Cloud {cloud_id} was not found."));
    }

    // Look for an explicit OpenStackCloud in the project (if there is exactly one, or via alert/incident).
    if let Some(aid) = alert_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(aid.to_string()));
        let alerts = ctx
            .model_store
            .find_many("Alert", ctx.principal, &q, 1)
            .await
            .map_err(|e| format!("Could not read Alert: {e}"))?;
        if alerts.is_empty() {
            return Err(format!("Alert {aid} was not found."));
        }
    }
    if let Some(iid) = incident_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(iid.to_string()));
        let incidents = ctx
            .model_store
            .find_many("Incident", ctx.principal, &q, 1)
            .await
            .map_err(|e| format!("Could not read Incident: {e}"))?;
        if incidents.is_empty() {
            return Err(format!("Incident {iid} was not found."));
        }
    }

    let clouds = ctx
        .model_store
        .find_many("OpenStackCloud", ctx.principal, &Map::new(), 2)
        .await
        .unwrap_or_default();
    if clouds.len() == 1 {
        check_cloud_allows_fixes(&clouds[0])?;
        return Ok(clouds[0]
            .get("_id")
            .and_then(Value::as_str)
            .map(ToString::to_string));
    }

    if clouds.len() > 1 {
        return Err(
            "Multiple OpenStack clouds exist in this project. Specify OpenStack Cloud ID."
                .to_string(),
        );
    }

    Ok(None)
}

fn check_cloud_allows_fixes(cloud: &Value) -> Result<(), String> {
    if let Some(mode) = cloud.get("autoRemediationMode").and_then(Value::as_str) {
        if mode.eq_ignore_ascii_case("Disabled") || mode.eq_ignore_ascii_case("ReadOnly") {
            return Err("Fixes are disabled on this OpenStack cloud.".to_string());
        }
    }
    Ok(())
}

fn matches_same_proposal(row: &Value, cloud_id: Option<&str>, command: &str) -> bool {
    let Some(plan) = row.get("commandPlan") else {
        return false;
    };
    let same_cloud = match cloud_id {
        Some(cid) => plan
            .get("resourceId")
            .and_then(Value::as_str)
            .is_some_and(|r| r.eq_ignore_ascii_case(cid)),
        None => true,
    };
    if !same_cloud {
        return false;
    }
    plan.get("commands")
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter().any(|c| {
                c.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|cmd| cmd.trim() == command)
            })
        })
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let head: String = chars[..max_chars.saturating_sub(3)].iter().collect();
        format!("{head}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;

    #[test]
    fn command_policy_classifies_safe_riskier_and_blocks_destructive() {
        assert_eq!(
            classify_openstack_command(
                "openstack compute service set --disable compute-01 nova-compute"
            ),
            Ok(CommandTier::Safe)
        );
        assert_eq!(
            classify_openstack_command("openstack server reboot --hard srv-1"),
            Ok(CommandTier::Riskier)
        );
        assert!(classify_openstack_command("openstack server delete srv-1").is_err());
        assert!(classify_openstack_command(
            "openstack compute service set --disable compute-01 nova-compute; rm -rf /"
        )
        .is_err());
    }

    #[tokio::test]
    async fn proposes_fix_and_deduplicates_already_waiting() {
        let mut harness = StepHarness::new();
        let cloud_id = Uuid::new_v4().to_string();
        harness.models.seed_record(
            "OpenStackCloud",
            "proj-1",
            &cloud_id,
            json!({ "_id": cloud_id, "projectId": "proj-1", "name": "prod-os" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );

        let args = json!({
            "cloud-id": cloud_id,
            "command": "openstack compute service set --disable compute-01 nova-compute",
            "reason": "Host unreachable"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let first = run_openstack_propose_fix(&args, &mut harness.context())
            .await
            .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
        assert_eq!(first.execute_port, "success");
        assert_eq!(first.return_values["tier"], json!("Safe"));
        assert_eq!(first.return_values["already-waiting"], json!(false));

        let second = run_openstack_propose_fix(&args, &mut harness.context())
            .await
            .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
        assert_eq!(second.execute_port, "success");
        assert_eq!(second.return_values["already-waiting"], json!(true));
        assert_eq!(
            second.return_values["suggestion-id"],
            first.return_values["suggestion-id"]
        );
    }
}
