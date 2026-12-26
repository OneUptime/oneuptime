//! `openstack-propose-fix` workflow step (`ProposeFix.ts` / `OpenStackWorkflowFix.ts`,
//! `#14835` & `#14886`).
//!
//! Asks a person to approve one change to an OpenStack cloud. In production, `ou-app` wires an
//! [`OpenStackFixProposer`] backed by `ou_ai::auto_remediation::openstack_workflow_fix`, which
//! runs the full Node `OpenStackWorkflowFix.propose` flow (resource command policy, linked cloud
//! resolution, project AI gates, live agent readiness & write scope, deduplication, 20/hr
//! project brake, root `AIRun` + `AutoRemediationSuggestion` creation, OpenStack reach dry-run,
//! `AIRun.triggeredByAutoRemediationSuggestionId` linkage, and channel announcement with approval
//! buttons). A workflow never executes or auto-approves the proposed change.

use async_trait::async_trait;
use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::base_model::describe_refusal;
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::principal::RunPrincipal;
use crate::types::WorkflowError;

/// Maximum workflow-proposed OpenStack fixes per project per hour.
pub(crate) const MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR: usize = 20;

/// What the Builder calls the step.
const PROPOSE_FIX_TITLE: &str = "Propose an OpenStack fix";
const WORKFLOW_PROPOSAL_NAME_PREFIX: &str = "Workflow \"";
const OPEN_PROPOSALS_TO_READ: usize = 50;
const VERIFICATION_WINDOW_MINUTES: i64 = 15;
const DEFAULT_COMMAND_TIMEOUT_MS: i64 = 60_000;
const GENERIC_FAILURE_MESSAGE: &str = "The fix could not be proposed, and nothing changed. Run the workflow again, and see the logs if it keeps failing.";

/// Input passed from `openstack-propose-fix` to [`OpenStackFixProposer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackFixProposalRequest {
    /// Project owning the workflow and alert/incident.
    pub project_id: Uuid,
    /// Display name of the workflow proposing the fix (defaults to `"a workflow"`).
    pub workflow_name: String,
    /// Optional alert ID the fix is for.
    pub alert_id: Option<Uuid>,
    /// Optional incident ID the fix is for.
    pub incident_id: Option<Uuid>,
    /// Optional explicit OpenStack cloud ID.
    pub cloud_id: Option<Uuid>,
    /// Raw OpenStack command to propose.
    pub command: String,
    /// Optional operator reason explaining why the workflow proposes this fix.
    pub reason: String,
}

/// Outcome returned by [`OpenStackFixProposer::propose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenStackFixProposalOutcome {
    /// Fix proposed (or the same change on this cloud was already waiting for approval).
    Proposed {
        /// Created or existing `AutoRemediationSuggestion._id`.
        suggestion_id: String,
        /// `"Safe"` or `"Riskier"`.
        tier_name: String,
        /// `true` when an identical waiting suggestion already existed.
        was_already_waiting: bool,
    },
    /// Proposal refused cleanly with a user-facing reason.
    Refused(String),
}

/// Live backend implementing Node's `OpenStackWorkflowFix.propose` (wired from `ou-ai` by
/// `ou-app`).
#[async_trait]
pub trait OpenStackFixProposer: Send + Sync {
    /// Evaluates, records, links, and announces one OpenStack fix proposed by the run of
    /// `principal`: only one the run may propose, for an alert or an incident it finds.
    async fn propose(
        &self,
        request: OpenStackFixProposalRequest,
        principal: &RunPrincipal,
    ) -> Result<OpenStackFixProposalOutcome, WorkflowError>;
}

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

    fn stored_policy_tier(self) -> &'static str {
        match self {
            Self::Safe => "SafeWrite",
            Self::Riskier => "RiskyWrite",
        }
    }
}

/// Runs `openstack-propose-fix`.
pub(crate) async fn run_openstack_propose_fix(
    args: &Map<String, Value>,
    proposer: Option<&dyn OpenStackFixProposer>,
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

    let workflow_name = ctx
        .workflow_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("a workflow")
        .to_string();
    let command = read_trimmed(args, "command");
    let reason = read_trimmed(args, "reason");

    if let Some(proposer) = proposer {
        let project_id = match Uuid::parse_str(ctx.project_id.trim()) {
            Ok(id) => id,
            Err(_) => {
                return Ok(refuse(
                    format!("Project ID is not an ID: \"{}\".", ctx.project_id.trim()),
                    ctx,
                ));
            }
        };
        let request = OpenStackFixProposalRequest {
            project_id,
            workflow_name,
            alert_id,
            incident_id,
            cloud_id: explicit_cloud_id,
            command,
            reason,
        };
        return match proposer.propose(request, ctx.principal).await {
            Ok(OpenStackFixProposalOutcome::Proposed {
                suggestion_id,
                tier_name,
                was_already_waiting,
            }) => {
                ctx.logs.push(
                    if was_already_waiting {
                        "The same change on this cloud is already waiting for a person's approval."
                    } else {
                        "A person has been asked to approve this change."
                    }
                    .to_string(),
                );
                Ok(ComponentRunOutcome::ok(
                    "success",
                    json!({
                        "suggestion-id": suggestion_id,
                        "tier": tier_name,
                        "already-waiting": was_already_waiting,
                    }),
                ))
            }
            Ok(OpenStackFixProposalOutcome::Refused(refusal)) => Ok(refuse(refusal, ctx)),
            Err(err) => {
                if let Some(refusal) = describe_refusal(PROPOSE_FIX_TITLE, ctx.principal, &err) {
                    return Ok(refuse(refusal, ctx));
                }
                // What failed is for the logs: an answer here may hold what the cloud or database said.
                tracing::error!(%err, project_id = %ctx.project_id, "openstack-propose-fix failed");
                Ok(refuse(GENERIC_FAILURE_MESSAGE.to_string(), ctx))
            }
        };
    }

    run_in_memory_fallback(
        OpenStackFixFallbackInput {
            alert_id,
            incident_id,
            explicit_cloud_id,
            workflow_name: &workflow_name,
            command: &command,
            reason: &reason,
        },
        ctx,
    )
    .await
}

struct OpenStackFixFallbackInput<'a> {
    alert_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    explicit_cloud_id: Option<Uuid>,
    workflow_name: &'a str,
    command: &'a str,
    reason: &'a str,
}

/// Fallback used only in unit tests that run `StepHarness` without `ou-ai` wired. Writes exact
/// Node `AIRun` and `AutoRemediationSuggestion` schema columns and reports any write failure
/// rather than dropping it.
async fn run_in_memory_fallback(
    input: OpenStackFixFallbackInput<'_>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let OpenStackFixFallbackInput {
        alert_id,
        incident_id,
        explicit_cloud_id,
        workflow_name,
        command,
        reason,
    } = input;
    if command.is_empty() {
        return Ok(refuse(
            "The step has no command to propose.".to_string(),
            ctx,
        ));
    }

    let tier = match classify_openstack_command(command) {
        Ok(tier) => tier,
        Err(reason) => return Ok(refuse(reason, ctx)),
    };

    if alert_id.is_none() && incident_id.is_none() && explicit_cloud_id.is_none() {
        return Ok(refuse(
            "Say which alert or which incident this fix is for: one of them, not both.".to_string(),
            ctx,
        ));
    }

    let (cloud_id, cloud_name) =
        match resolve_cloud(explicit_cloud_id, alert_id, incident_id, ctx).await {
            Ok(found) => found,
            Err(reason) => return Ok(refuse(reason, ctx)),
        };

    let existing_rows = ctx
        .model_store
        .find_many(
            "AutoRemediationSuggestion",
            ctx.principal,
            &Map::new(),
            None,
            OPEN_PROPOSALS_TO_READ,
        )
        .await
        .map_err(|e| WorkflowError::Internal(format!("Could not read suggestions: {e}")))?;

    let one_hour_ago = Utc::now() - Duration::hours(1);
    let mut recent_workflow_proposals = 0usize;

    for row in &existing_rows {
        let status = row.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "Suggested" && matches_same_proposal(row, cloud_id.as_deref(), command) {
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

        let name = row
            .get("ruleNameSnapshot")
            .and_then(Value::as_str)
            .unwrap_or("");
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
                "This project's workflows have proposed {recent_workflow_proposals} fixes in the last hour, and each is a card somebody has to read. Try again later."
            ),
            ctx,
        ));
    }

    let now = Utc::now().to_rfc3339();
    let rule_name = format!("{WORKFLOW_PROPOSAL_NAME_PREFIX}{workflow_name}\"");

    // Create a finished AIRun with Node's exact columns, reporting any failure.
    let mut ai_run_data = Map::new();
    ai_run_data.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    ai_run_data.insert(
        "runType".to_string(),
        Value::String("RemediationExecution".to_string()),
    );
    ai_run_data.insert("status".to_string(), Value::String("Completed".to_string()));
    ai_run_data.insert(
        "codeFixRecommendation".to_string(),
        Value::String("NotRecommended".to_string()),
    );
    ai_run_data.insert(
        "title".to_string(),
        Value::String(format!("{rule_name} proposed a fix")),
    );
    ai_run_data.insert("startedAt".to_string(), Value::String(now.clone()));
    ai_run_data.insert("completedAt".to_string(), Value::String(now.clone()));
    if let Some(aid) = alert_id {
        ai_run_data.insert(
            "triggeredByAlertId".to_string(),
            Value::String(aid.to_string()),
        );
    }
    if let Some(iid) = incident_id {
        ai_run_data.insert(
            "triggeredByIncidentId".to_string(),
            Value::String(iid.to_string()),
        );
    }

    let ai_run = match ctx
        .model_store
        .create_one("AIRun", ctx.principal, ai_run_data)
        .await
    {
        Ok(rec) => rec,
        Err(err) => {
            tracing::error!(%err, "Failed to record AIRun for OpenStack workflow fix");
            return Ok(refuse(GENERIC_FAILURE_MESSAGE.to_string(), ctx));
        }
    };
    let Some(ai_run_id) = ai_run
        .get("_id")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(refuse(GENERIC_FAILURE_MESSAGE.to_string(), ctx));
    };

    let rationale = if reason.is_empty() {
        format!("The workflow {workflow_name} asked for it.")
    } else {
        reason.to_string()
    };
    let rationale_markdown = if reason.is_empty() {
        format!("Proposed by the workflow {workflow_name}.")
    } else {
        format!("Proposed by the workflow {workflow_name}: {reason}")
    };
    let cloud_id_str = cloud_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let command_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": cloud_id_str,
            "runnerNameSnapshot": "OpenStack AI agent",
            "resourceType": "OpenStackCloud",
            "resourceId": cloud_id_str,
            "resourceNameSnapshot": cloud_name.unwrap_or_else(|| "OpenStack cloud".to_string()),
            "resourceCommandTier": tier.stored_policy_tier(),
            "command": command,
            "timeoutInMs": DEFAULT_COMMAND_TIMEOUT_MS,
            "rationale": rationale,
            "expectedEffect": "What the command says, once a person approves it.",
            "policyVerdict": "RequiresApproval",
            "wasAutoExecuted": false,
        }],
        "executionStatus": "NotStarted",
    });

    let mut suggestion_data = Map::new();
    suggestion_data.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    suggestion_data.insert(
        "resourceType".to_string(),
        Value::String("OpenStackCloud".to_string()),
    );
    suggestion_data.insert("resourceId".to_string(), Value::String(cloud_id_str));
    suggestion_data.insert("ruleNameSnapshot".to_string(), Value::String(rule_name));
    suggestion_data.insert(
        "rationaleMarkdown".to_string(),
        Value::String(rationale_markdown),
    );
    suggestion_data.insert("status".to_string(), Value::String("Suggested".to_string()));
    suggestion_data.insert(
        "suggestionType".to_string(),
        Value::String("CommandPlan".to_string()),
    );
    suggestion_data.insert(
        "executionMode".to_string(),
        Value::String("Suggest".to_string()),
    );
    suggestion_data.insert(
        "verificationWindowMinutes".to_string(),
        json!(VERIFICATION_WINDOW_MINUTES),
    );
    suggestion_data.insert("autoResolveOnRecovery".to_string(), Value::Bool(false));
    suggestion_data.insert("aiRunId".to_string(), Value::String(ai_run_id.clone()));
    suggestion_data.insert("commandPlan".to_string(), command_plan);
    suggestion_data.insert("createdAt".to_string(), Value::String(now));
    if let Some(aid) = alert_id {
        suggestion_data.insert("alertId".to_string(), Value::String(aid.to_string()));
    }
    if let Some(iid) = incident_id {
        suggestion_data.insert("incidentId".to_string(), Value::String(iid.to_string()));
    }

    let created = match ctx
        .model_store
        .create_one("AutoRemediationSuggestion", ctx.principal, suggestion_data)
        .await
    {
        Ok(rec) => rec,
        Err(err) => {
            tracing::error!(%err, "Failed to record OpenStack fix proposal");
            return Ok(refuse(GENERIC_FAILURE_MESSAGE.to_string(), ctx));
        }
    };

    let suggestion_id = created
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if !suggestion_id.is_empty() {
        let mut run_query = Map::new();
        run_query.insert("_id".to_string(), Value::String(ai_run_id.clone()));
        let mut run_link = Map::new();
        run_link.insert(
            "triggeredByAutoRemediationSuggestionId".to_string(),
            Value::String(suggestion_id.clone()),
        );
        if let Err(err) = ctx
            .model_store
            .update_many("AIRun", ctx.principal, &run_query, &run_link, 0, 1)
            .await
        {
            tracing::error!(%err, "Failed to link AIRun to AutoRemediationSuggestion");
            return Ok(refuse(GENERIC_FAILURE_MESSAGE.to_string(), ctx));
        }
    }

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
        return_values: json!({ "error": reason }).into(),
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
) -> Result<Option<Uuid>, String> {
    let text = read_trimmed(args, key);
    if text.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(&text)
        .map(Some)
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

async fn resolve_cloud(
    explicit_cloud_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    ctx: &ComponentRunContext<'_>,
) -> Result<(Option<String>, Option<String>), String> {
    if let Some(cloud_id) = explicit_cloud_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(cloud_id.to_string()));
        let clouds = ctx
            .model_store
            .find_many("OpenStackCloud", ctx.principal, &q, None, 1)
            .await
            .map_err(|e| format!("Could not read OpenStack Cloud: {e}"))?;
        if let Some(cloud) = clouds.first() {
            check_cloud_allows_fixes(cloud)?;
            let name = cloud
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            return Ok((Some(cloud_id.to_string()), name));
        }
        return Err(format!("OpenStack Cloud {cloud_id} was not found."));
    }

    if let Some(aid) = alert_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(aid.to_string()));
        let alerts = ctx
            .model_store
            .find_many("Alert", ctx.principal, &q, None, 1)
            .await
            .map_err(|e| format!("Could not read Alert: {e}"))?;
        if alerts.is_empty() {
            return Err("There is no such alert in this project.".to_string());
        }
    }
    if let Some(iid) = incident_id {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(iid.to_string()));
        let incidents = ctx
            .model_store
            .find_many("Incident", ctx.principal, &q, None, 1)
            .await
            .map_err(|e| format!("Could not read Incident: {e}"))?;
        if incidents.is_empty() {
            return Err("There is no such incident in this project.".to_string());
        }
    }

    let clouds = ctx
        .model_store
        .find_many("OpenStackCloud", ctx.principal, &Map::new(), None, 2)
        .await
        .unwrap_or_default();
    if clouds.len() == 1 {
        check_cloud_allows_fixes(&clouds[0])?;
        let id = clouds[0]
            .get("_id")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let name = clouds[0]
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        return Ok((id, name));
    }

    if clouds.len() > 1 {
        return Err(
            "Multiple OpenStack clouds exist in this project. Specify OpenStack Cloud ID."
                .to_string(),
        );
    }

    Ok((None, None))
}

fn check_cloud_allows_fixes(cloud: &Value) -> Result<(), String> {
    if let Some(mode) = cloud
        .get("aiRemediationMode")
        .or_else(|| cloud.get("autoRemediationMode"))
        .and_then(Value::as_str)
    {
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
        Some(cid) => row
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
    use crate::components::BaseModelStore;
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

    /// A proposer that proposes nothing, for the reason it holds.
    struct ProposesNone(WorkflowError);

    #[async_trait]
    impl OpenStackFixProposer for ProposesNone {
        async fn propose(
            &self,
            _request: OpenStackFixProposalRequest,
            _principal: &RunPrincipal,
        ) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
            Err(self.0.clone())
        }
    }

    /// A fix that the workflow's role may not propose takes the Error output, which says why, as
    /// does the run's log; what failed in OneUptime is for the server's log alone.
    #[tokio::test]
    async fn a_fix_the_role_may_not_propose_takes_error_and_says_why() -> Result<(), WorkflowError>
    {
        let reason = "You do not have permission to read alerts.";
        for (answer, why) in [
            (
                WorkflowError::NotAuthorized(reason.to_string()),
                format!("\"Propose an OpenStack fix\" was refused. This workflow runs as the custom role \"Reporter\", so its steps can do only what that role allows: {reason}"),
            ),
            (
                WorkflowError::Internal("relation is missing".to_string()),
                GENERIC_FAILURE_MESSAGE.to_string(),
            ),
        ] {
            let mut harness = StepHarness::as_role("Reporter");
            let mut ctx = harness.context();
            ctx.project_id = "99999999-9999-4999-8999-999999999990";
            let args = Map::from_iter([("command".to_string(), json!("openstack server list"))]);
            let proposer = ProposesNone(answer);
            let ran = run_openstack_propose_fix(&args, Some(&proposer), &mut ctx).await?;
            assert_eq!(ran.execute_port, "error");
            assert_eq!(ran.execute_port_reason.as_deref(), Some(why.as_str()));
            assert_eq!(harness.logs.to_vec().last(), Some(&why));
        }
        Ok(())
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

        let first = run_openstack_propose_fix(&args, None, &mut harness.context())
            .await
            .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
        assert_eq!(first.execute_port, "success");
        assert_eq!(first.return_values["tier"], json!("Safe"));
        assert_eq!(first.return_values["already-waiting"], json!(false));

        // Verify exact Node schema columns on both AIRun and AutoRemediationSuggestion.
        let runs = harness
            .models
            .find_many("AIRun", &harness.principal, &Map::new(), None, 10)
            .await
            .unwrap_or_default();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["runType"], json!("RemediationExecution"));
        assert_eq!(runs[0]["status"], json!("Completed"));
        assert_eq!(runs[0]["codeFixRecommendation"], json!("NotRecommended"));
        assert_eq!(
            first.return_values["suggestion-id"],
            runs[0]["triggeredByAutoRemediationSuggestionId"]
        );

        let suggestions = harness
            .models
            .find_many(
                "AutoRemediationSuggestion",
                &harness.principal,
                &Map::new(),
                None,
                10,
            )
            .await
            .unwrap_or_default();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0]["status"], json!("Suggested"));
        assert_eq!(suggestions[0]["suggestionType"], json!("CommandPlan"));
        assert_eq!(suggestions[0]["executionMode"], json!("Suggest"));
        assert_eq!(suggestions[0]["resourceType"], json!("OpenStackCloud"));
        assert_eq!(suggestions[0]["resourceId"], json!(cloud_id));
        assert_eq!(
            suggestions[0]["commandPlan"]["commands"][0]["stepType"],
            json!("ResourceCommand")
        );
        assert_eq!(
            suggestions[0]["commandPlan"]["commands"][0]["policyVerdict"],
            json!("RequiresApproval")
        );

        let second = run_openstack_propose_fix(&args, None, &mut harness.context())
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
