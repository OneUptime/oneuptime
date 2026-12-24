//! A workflow asks for an OpenStack fix, and a person says yes (Node's
//! `Utils/OpenStack/OpenStackWorkflowFix.ts`, `#14835` & `#14886`).
//!
//! A workflow's `openstack-propose-fix` step ends here. It takes the exact road a fix OneUptime
//! AI proposes takes: the same resource command policy, write scope, protected targets and live
//! OpenStack reach read via [`RemediationCommandToolkit`], into an `AutoRemediationSuggestion`
//! (`status: Suggested`, `suggestionType: CommandPlan`, `executionMode: Suggest`) linked to a
//! finished `AIRun` (`runType: RemediationExecution`, `status: Completed`,
//! `codeFixRecommendation: NotRecommended`, `triggeredByAutoRemediationSuggestionId`) written as
//! root — and announced on the alert/incident feed and in its Slack/Microsoft Teams channels
//! with approval buttons ([`announce_proposed_plan`]).
//!
//! Nothing here executes a write command or auto-approves the suggestion, whatever the cloud's
//! `aiRemediationMode` is.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_resource_policy::{evaluate_command, get_write_scope_refusal, ResourceCommandTier};
use ou_workflow::{
    OpenStackFixProposalOutcome, OpenStackFixProposalRequest, OpenStackFixProposer, WorkflowError,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_webhooks::ProductNameSource;
use crate::hooks::table;

use super::command_plan::{CommandPlan, PlanExecutionStatus};
use super::command_tools::{
    CommandToolkitConfig, RemediationCommandToolkit, ResourceTarget, ToolkitMode,
};
use super::execution_runner::announce_proposed_plan;
use super::resource_type::AiResourceType;
use super::suggestion::{Subject, Suggestion, SuggestionType};
use super::target_access::{
    get_resources_for_subject, get_status_for_resource, ResourceAiAccessStatus,
    ResourceAiAgentSummary,
};
use super::{iso_time, RemediationServices};

/// Maximum workflow-proposed OpenStack fixes per project per hour.
pub const MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR: i64 = 20;

const OPEN_PROPOSALS_TO_READ: i64 = 50;
const VERIFICATION_WINDOW_MINUTES: i32 = 15;
const WORKFLOW_PROPOSAL_NAME_PREFIX: &str = "Workflow \"";

/// Live PostgreSQL-backed [`OpenStackFixProposer`] wired into `ou_workflow::LiveIntegrationBackend`
/// by `ou-app`.
#[derive(Clone)]
pub struct PgOpenStackFixProposer {
    remediation: RemediationServices,
    /// Where the name the installation goes by is read, for the messages of a proposed fix.
    product_name: Option<Arc<dyn ProductNameSource>>,
}

impl fmt::Debug for PgOpenStackFixProposer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgOpenStackFixProposer")
            .field("remediation", &self.remediation)
            .field("product_name", &self.product_name)
            .finish()
    }
}

impl PgOpenStackFixProposer {
    /// Creates a new proposer backed by `remediation` (PostgreSQL pool, `PgService`, and
    /// `WorkspaceMessaging`).
    pub fn new(remediation: RemediationServices) -> Self {
        Self {
            remediation,
            product_name: None,
        }
    }

    /// Names the installation as `product_name` says each time a fix is proposed.
    #[must_use]
    pub fn with_product_name(mut self, product_name: Option<Arc<dyn ProductNameSource>>) -> Self {
        self.product_name = product_name;
        self
    }
}

#[async_trait]
impl OpenStackFixProposer for PgOpenStackFixProposer {
    async fn propose(
        &self,
        request: OpenStackFixProposalRequest,
    ) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
        let Some(source) = &self.product_name else {
            return propose(&self.remediation, request).await;
        };
        let named = self
            .remediation
            .clone()
            .with_product_name(source.product_name().await);
        propose(&named, request).await
    }
}

fn refuse(message: impl Into<String>) -> OpenStackFixProposalOutcome {
    OpenStackFixProposalOutcome::Refused(message.into())
}

fn tier_name(tier: ResourceCommandTier) -> &'static str {
    if tier == ResourceCommandTier::SafeWrite {
        "Safe"
    } else {
        "Riskier"
    }
}

/// Evaluates, records, links, and announces one workflow-proposed OpenStack fix
/// (`OpenStackWorkflowFix.propose`).
pub async fn propose(
    remediation: &RemediationServices,
    req: OpenStackFixProposalRequest,
) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
    let pool = &remediation.pool;
    let project_id = req.project_id;
    let command = req.command.trim();

    if command.is_empty() {
        return Ok(refuse("The step has no command to propose."));
    }

    if req.alert_id.is_some() == req.incident_id.is_some() {
        return Ok(refuse(
            "Say which alert or which incident this fix is for: one of them, not both.",
        ));
    }

    // 1. Policy first: what can never be proposed needs nothing else read to say so.
    let policy = evaluate_command(ou_resource_policy::AiResourceType::OpenStackCloud, command);
    if policy.tier == ResourceCommandTier::Denied {
        return Ok(refuse(format!(
            "OneUptime can't propose this: {}.",
            policy.reason
        )));
    }
    if policy.tier == ResourceCommandTier::Read {
        return Ok(refuse(format!(
            "\"{}\" only reads, so there is nothing for a person to approve.",
            policy.display_command
        )));
    }
    let tier = tier_name(policy.tier).to_owned();

    // 2. Verify the alert/incident belongs to this project and resolve the target OpenStack cloud.
    let cloud_id = match read_cloud_of(pool, &req).await? {
        Ok(id) => id,
        Err(refusal) => return Ok(refuse(refusal)),
    };

    // 3. Project AI gate (`RemediationExecutionRunner.checkProjectGates`).
    if let Some(gate_refusal) = check_project_gates(pool, project_id).await? {
        return Ok(refuse(gate_refusal));
    }

    // 4. Live OpenStack cloud readiness (`ResourceAiAccessService.getStatusForResource`).
    let status = get_status_for_resource(
        pool,
        project_id,
        AiResourceType::OpenStackCloud,
        cloud_id,
        None,
    )
    .await
    .map_err(|e| WorkflowError::Internal(format!("Could not read OpenStack cloud status: {e}")))?;

    let Some(status) = status else {
        return Ok(refuse("That OpenStack cloud is not in this project."));
    };

    if !status.is_remediation_ready {
        let gap = status.gaps.iter().find(|g| g.blocks_remediation());
        return Ok(refuse(match gap {
            Some(g) => format!("{}. {}", g.title, g.next_step),
            None => "Fixes are not allowed on this OpenStack cloud yet.".to_owned(),
        }));
    }

    let Some(agent) = &status.agent else {
        return Ok(refuse("Fixes are not allowed on this OpenStack cloud yet."));
    };

    // 5. Write scope check against the agent's reported posture.
    if let Some(posture) = &agent.posture {
        if let Some(scope_refusal) = get_write_scope_refusal(
            &policy,
            posture.allow_writes,
            &posture.write_targets,
            &posture.protected_targets,
            ou_resource_policy::AiResourceType::OpenStackCloud,
        ) {
            return Ok(refuse(scope_refusal));
        }
    }

    // 6. Deduplicate against any identical waiting suggestion on this cloud.
    if let Some(waiting_id) = find_waiting_proposal(pool, project_id, cloud_id, command).await? {
        return Ok(OpenStackFixProposalOutcome::Proposed {
            suggestion_id: waiting_id.to_string(),
            tier_name: tier,
            was_already_waiting: true,
        });
    }

    // 7. Hourly per-project workflow proposal brake (20/hr).
    let proposed_last_hour = count_workflow_proposals_last_hour(pool, project_id).await?;
    if proposed_last_hour >= MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR {
        return Ok(refuse(format!(
            "This project's workflows have proposed {proposed_last_hour} fixes in the last hour, and each is a card somebody has to read. Try again later."
        )));
    }

    let workflow_name = if req.workflow_name.trim().is_empty() {
        "a workflow"
    } else {
        req.workflow_name.trim()
    };
    let rule_name = format!("{WORKFLOW_PROPOSAL_NAME_PREFIX}{workflow_name}\"");

    // 8. Record finished AIRun as root (`OpenStackWorkflowFix.recordRun`), failing cleanly on error.
    let run_id = record_run(remediation, &req, &rule_name).await?;

    // 9. Validate, force RequiresApproval, and enrich (including live OpenStack reach read)
    //    through the exact same RemediationCommandToolkit AI rounds use.
    let now = Utc::now();
    let plan = match build_workflow_command_plan(
        remediation,
        &req,
        cloud_id,
        run_id,
        now,
        &rule_name,
        workflow_name,
        command,
        &status,
        agent,
    )
    .await
    {
        Ok(plan) => plan,
        Err(problem) => return Ok(refuse(problem)),
    };

    // 10-12. Persist the suggestion, link the AIRun, and announce with approval buttons.
    let suggestion_id = record_and_announce_workflow_suggestion(
        remediation,
        &req,
        cloud_id,
        run_id,
        now,
        rule_name,
        workflow_name,
        &plan,
    )
    .await?;

    Ok(OpenStackFixProposalOutcome::Proposed {
        suggestion_id: suggestion_id.to_string(),
        tier_name: tier,
        was_already_waiting: false,
    })
}

#[allow(clippy::too_many_arguments)]
async fn build_workflow_command_plan(
    remediation: &RemediationServices,
    req: &OpenStackFixProposalRequest,
    cloud_id: Uuid,
    run_id: Uuid,
    now: chrono::DateTime<Utc>,
    rule_name: &str,
    workflow_name: &str,
    command: &str,
    status: &ResourceAiAccessStatus,
    agent: &ResourceAiAgentSummary,
) -> Result<CommandPlan, String> {
    let placeholder_suggestion = Suggestion {
        id: Uuid::new_v4(),
        project_id: req.project_id,
        incident_id: req.incident_id,
        alert_id: req.alert_id,
        ai_run_id: Some(run_id),
        auto_remediation_rule_id: None,
        rule_name_snapshot: Some(rule_name.to_owned()),
        suggestion_type: SuggestionType::CommandPlan,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: Some(AiResourceType::OpenStackCloud.as_str().to_owned()),
        resource_id: Some(cloud_id),
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(VERIFICATION_WINDOW_MINUTES),
        created_at: Some(now),
        updated_at: Some(now),
        approved_at: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    };

    let resource_target = ResourceTarget {
        resource_type: AiResourceType::OpenStackCloud,
        resource_id: cloud_id,
        resource_name: status.resource_name.clone(),
        agent_id: agent.id,
        agent_name: AiResourceType::OpenStackCloud
            .agent_display_name()
            .to_owned(),
        mode: status.ai_remediation_mode,
        allowlist: status.ai_command_allowlist.clone(),
        posture: agent.posture.clone(),
        linked_cloud_resources: Vec::new(),
    };

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: remediation.pool.clone(),
        clickhouse: remediation.clickhouse.clone(),
        suggestion: placeholder_suggestion,
        run_id,
        created_at: now,
        mode: ToolkitMode::Suggest,
        allow_bash: false,
        allowed_runner_ids: None,
        bash_allowlist: Vec::new(),
        clusters: Vec::new(),
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: vec![resource_target],
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
        require_two_approvals_for_riskier_fixes: false,
        is_cluster_round: false,
    });

    let reason_trimmed = req.reason.trim();
    let cmd_rationale = if reason_trimmed.is_empty() {
        format!("The workflow {workflow_name} asked for it.")
    } else {
        reason_trimmed.to_owned()
    };

    let mut cmd_args = Map::new();
    cmd_args.insert("stepType".to_owned(), json!("ResourceCommand"));
    cmd_args.insert(
        "resourceType".to_owned(),
        json!(AiResourceType::OpenStackCloud.as_str()),
    );
    cmd_args.insert("resourceId".to_owned(), json!(cloud_id.to_string()));
    cmd_args.insert("command".to_owned(), json!(command));
    cmd_args.insert("rationale".to_owned(), json!(cmd_rationale));
    cmd_args.insert(
        "expectedEffect".to_owned(),
        json!("What the command says, once a person approves it."),
    );

    let mut plan = toolkit.propose_one_command(&cmd_args).await?;
    plan.execution_status = Some(PlanExecutionStatus::NotStarted);
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
async fn record_and_announce_workflow_suggestion(
    remediation: &RemediationServices,
    req: &OpenStackFixProposalRequest,
    cloud_id: Uuid,
    run_id: Uuid,
    now: chrono::DateTime<Utc>,
    rule_name: String,
    workflow_name: &str,
    plan: &CommandPlan,
) -> Result<Uuid, WorkflowError> {
    let project_id = req.project_id;
    let reason_trimmed = req.reason.trim();
    let rationale_markdown = if reason_trimmed.is_empty() {
        FeedMarkdown::template(
            &["Proposed by the workflow ", "."],
            &[MarkdownArg::Text(workflow_name)],
        )
        .into_string()
    } else {
        FeedMarkdown::template(
            &["Proposed by the workflow ", ": ", ""],
            &[
                MarkdownArg::Text(workflow_name),
                MarkdownArg::Text(reason_trimmed),
            ],
        )
        .into_string()
    };

    let plan_json = plan.to_json();
    let mut suggestion_data = Map::new();
    suggestion_data.insert("projectId".to_owned(), json!(project_id.to_string()));
    suggestion_data.insert(
        "resourceType".to_owned(),
        json!(AiResourceType::OpenStackCloud.as_str()),
    );
    suggestion_data.insert("resourceId".to_owned(), json!(cloud_id.to_string()));
    suggestion_data.insert("ruleNameSnapshot".to_owned(), json!(rule_name));
    suggestion_data.insert("status".to_owned(), json!("Suggested"));
    suggestion_data.insert("suggestionType".to_owned(), json!("CommandPlan"));
    suggestion_data.insert("executionMode".to_owned(), json!("Suggest"));
    suggestion_data.insert(
        "verificationWindowMinutes".to_owned(),
        json!(VERIFICATION_WINDOW_MINUTES),
    );
    suggestion_data.insert("autoResolveOnRecovery".to_owned(), json!(false));
    suggestion_data.insert("aiRunId".to_owned(), json!(run_id.to_string()));
    suggestion_data.insert("rationaleMarkdown".to_owned(), json!(rationale_markdown));
    suggestion_data.insert("commandPlan".to_owned(), plan_json.clone());
    if let Some(alert_id) = req.alert_id {
        suggestion_data.insert("alertId".to_owned(), json!(alert_id.to_string()));
    }
    if let Some(incident_id) = req.incident_id {
        suggestion_data.insert("incidentId".to_owned(), json!(incident_id.to_string()));
    }

    let suggestion_table = table("AutoRemediationSuggestion")
        .map_err(|e| WorkflowError::Internal(format!("Unknown suggestion table: {e}")))?;
    let created = remediation
        .db
        .create(
            suggestion_table,
            suggestion_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .map_err(|e| {
            WorkflowError::Internal(format!("Failed to create AutoRemediationSuggestion: {e}"))
        })?;
    let suggestion_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| {
            WorkflowError::Internal("Created AutoRemediationSuggestion had no _id".to_owned())
        })?;

    let ai_run_table =
        table("AIRun").map_err(|e| WorkflowError::Internal(format!("Unknown AIRun table: {e}")))?;
    let mut run_update = Map::new();
    run_update.insert(
        "triggeredByAutoRemediationSuggestionId".to_owned(),
        json!(suggestion_id.to_string()),
    );
    remediation
        .db
        .update_by(
            ai_run_table,
            UpdateBy::by_id(run_id, run_update, InteractionProps::root()),
        )
        .await
        .map_err(|e| {
            WorkflowError::Internal(format!(
                "Failed to link AIRun {run_id} to AutoRemediationSuggestion {suggestion_id}: {e}"
            ))
        })?;

    let created_suggestion = Suggestion {
        id: suggestion_id,
        project_id,
        incident_id: req.incident_id,
        alert_id: req.alert_id,
        ai_run_id: Some(run_id),
        auto_remediation_rule_id: None,
        rule_name_snapshot: Some(rule_name),
        suggestion_type: SuggestionType::CommandPlan,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: Some(AiResourceType::OpenStackCloud.as_str().to_owned()),
        resource_id: Some(cloud_id),
        command_plan: Some(plan_json),
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(VERIFICATION_WINDOW_MINUTES),
        created_at: Some(now),
        updated_at: Some(now),
        approved_at: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    };
    announce_proposed_plan(remediation, &created_suggestion, plan, None, true).await;
    Ok(suggestion_id)
}

async fn read_cloud_of(
    pool: &PgPool,
    req: &OpenStackFixProposalRequest,
) -> Result<Result<Uuid, String>, WorkflowError> {
    let subject = if let Some(alert_id) = req.alert_id {
        let exists: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Alert" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(req.project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Could not read Alert: {e}")))?;
        if exists.is_none() {
            return Ok(Err("There is no such alert in this project.".to_owned()));
        }
        Subject::Alert(alert_id)
    } else if let Some(incident_id) = req.incident_id {
        let exists: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Incident" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(req.project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Could not read Incident: {e}")))?;
        if exists.is_none() {
            return Ok(Err("There is no such incident in this project.".to_owned()));
        }
        Subject::Incident(incident_id)
    } else {
        return Ok(Err(
            "Say which alert or which incident this fix is for: one of them, not both.".to_owned(),
        ));
    };

    let linked = get_resources_for_subject(pool, req.project_id, subject)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Could not read linked resources: {e}")))?;
    let clouds: Vec<Uuid> = linked
        .into_iter()
        .filter(|r| r.resource_type == AiResourceType::OpenStackCloud)
        .map(|r| r.resource_id)
        .collect();

    if let Some(explicit_cloud_id) = req.cloud_id {
        if clouds.is_empty() || clouds.contains(&explicit_cloud_id) {
            return Ok(Ok(explicit_cloud_id));
        }
        return Ok(Err(
            "That OpenStack cloud is not one this record is linked to.".to_owned(),
        ));
    }

    match clouds.as_slice() {
        [only] => Ok(Ok(*only)),
        [] => Ok(Err(
            "This record is not linked to an OpenStack cloud. Fill in OpenStack Cloud ID to name one."
                .to_owned(),
        )),
        many => Ok(Err(format!(
            "This record is linked to {} OpenStack clouds. Fill in OpenStack Cloud ID to name one.",
            many.len()
        ))),
    }
}

async fn check_project_gates(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<String>, WorkflowError> {
    let row = sqlx::query(
        r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| WorkflowError::Internal(format!("Could not read Project AI gate: {e}")))?;
    let enabled = row
        .and_then(|r| r.try_get::<bool, _>("enableAi").ok())
        .unwrap_or(false);
    if !enabled {
        return Ok(Some(
            "AI was disabled for this project before the run started (Project Settings → AI → AI Features) — nothing was run or proposed.".to_owned(),
        ));
    }
    Ok(None)
}

async fn find_waiting_proposal(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    command: &str,
) -> Result<Option<Uuid>, WorkflowError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "commandPlan"
           FROM "AutoRemediationSuggestion"
           WHERE "projectId" = $1
             AND "resourceType" = 'OpenStackCloud'
             AND "resourceId" = $2
             AND "suggestionType" = 'CommandPlan'
             AND "status" = 'Suggested'
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(OPEN_PROPOSALS_TO_READ)
    .fetch_all(pool)
    .await
    .map_err(|e| WorkflowError::Internal(format!("Could not read waiting suggestions: {e}")))?;

    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| WorkflowError::Internal(e.to_string()))?;
        let plan_val: Option<Value> = row.try_get("commandPlan").ok().flatten();
        if let Some(plan) = CommandPlan::parse(plan_val.as_ref()) {
            if plan.commands.iter().any(|c| c.command == command) {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
}

async fn count_workflow_proposals_last_hour(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<i64, WorkflowError> {
    let cutoff = Utc::now() - Duration::hours(1);
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "AutoRemediationSuggestion"
           WHERE "projectId" = $1
             AND starts_with("ruleNameSnapshot", $2)
             AND "createdAt" > $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(WORKFLOW_PROPOSAL_NAME_PREFIX)
    .bind(cutoff)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        WorkflowError::Internal(format!(
            "Could not count recent workflow OpenStack proposals: {e}"
        ))
    })?;
    Ok(count)
}

/// Records the finished `AIRun` row as root (`OpenStackWorkflowFix.recordRun`, `#14835`).
async fn record_run(
    remediation: &RemediationServices,
    req: &OpenStackFixProposalRequest,
    rule_name: &str,
) -> Result<Uuid, WorkflowError> {
    let now = iso_time(Utc::now());
    let mut data = Map::new();
    data.insert("projectId".to_owned(), json!(req.project_id.to_string()));
    data.insert("runType".to_owned(), json!("RemediationExecution"));
    data.insert("status".to_owned(), json!("Completed"));
    data.insert("codeFixRecommendation".to_owned(), json!("NotRecommended"));
    data.insert(
        "title".to_owned(),
        json!(format!("{rule_name} proposed a fix")),
    );
    data.insert("startedAt".to_owned(), json!(now));
    data.insert("completedAt".to_owned(), json!(now));
    if let Some(alert_id) = req.alert_id {
        data.insert("triggeredByAlertId".to_owned(), json!(alert_id.to_string()));
    }
    if let Some(incident_id) = req.incident_id {
        data.insert(
            "triggeredByIncidentId".to_owned(),
            json!(incident_id.to_string()),
        );
    }

    let ai_run_table =
        table("AIRun").map_err(|e| WorkflowError::Internal(format!("Unknown AIRun table: {e}")))?;
    let created = remediation
        .db
        .create(ai_run_table, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| WorkflowError::Internal(format!("Failed to record AIRun: {e}")))?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| WorkflowError::Internal("Created AIRun had no _id".to_owned()))
}

#[cfg(test)]
#[path = "openstack_workflow_fix_coverage_tests.rs"]
mod coverage_tests;
