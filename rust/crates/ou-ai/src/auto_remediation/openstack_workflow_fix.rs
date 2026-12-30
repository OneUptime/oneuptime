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
//! with approval buttons (`announce_proposed_plan`).
//!
//! Nothing here executes a write command or auto-approves the suggestion, whatever the cloud's
//! `aiRemediationMode` is.
//!
//! What is written is OneUptime's own, so what the workflow runs as ([`RunPrincipal`]) is asked
//! before anything is read: whether it has a say in fixes, as approving one has it asked, and
//! whether it finds the alert or incident, and the cloud, that the fix is for. No workflow finds
//! a private alert or incident: it is answered as one that is not there.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_resource_policy::{evaluate_command, get_write_scope_refusal, ResourceCommandTier};
use ou_workflow::model_store::finds_record;
use ou_workflow::{
    OpenStackFixProposalOutcome, OpenStackFixProposalRequest, OpenStackFixProposer, RunPrincipal,
    WorkflowError,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_webhooks::ProductNameSource;
use crate::hooks::table;
use crate::pipelines::holds_any_permission;

use super::approval::RUNBOOK_RUN_PERMISSIONS;
use super::command_plan::{CommandPlan, PlanExecutionStatus};
use super::command_tools::{
    CommandToolkitConfig, RemediationCommandToolkit, ResourceTarget, ToolkitMode,
};
use super::earlier_fixes::add_track_records;
use super::execution_runner::announce_proposed_plan;
use super::plan_feed::Proposer;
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
/// What a workflow is told that runs as a role with no say in fixes.
const MAY_NOT_PROPOSE: &str = "You do not have permission to propose this fix. Proposing a fix needs the same permission as approving one: starting runbook executions in this project.";
const NO_SUCH_CLOUD: &str = "That OpenStack cloud is not in this project.";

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
        principal: &RunPrincipal,
    ) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
        let caller = principal.caller_in(request.project_id)?;
        let Some(source) = &self.product_name else {
            return propose(&self.remediation, request, &caller).await;
        };
        let named = self
            .remediation
            .clone()
            .with_product_name(source.product_name().await);
        propose(&named, request, &caller).await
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

/// The alert or the incident a fix is for: one of them, not both.
fn subject_of(alert: Option<Uuid>, incident: Option<Uuid>) -> Option<Subject> {
    match (alert, incident) {
        (Some(id), None) => Some(Subject::Alert(id)),
        (None, Some(id)) => Some(Subject::Incident(id)),
        _ => None,
    }
}

/// Whether the run that acts as `caller` finds the alert or the incident a fix is for.
async fn finds_subject(
    remediation: &RemediationServices,
    caller: &InteractionProps,
    subject: Subject,
) -> Result<bool, WorkflowError> {
    let (records, id) = match subject {
        Subject::Alert(id) => ("Alert", id),
        Subject::Incident(id) => ("Incident", id),
    };
    finds_record(&remediation.db, caller, records, id).await
}

/// Evaluates, records, links, and announces one OpenStack fix, proposed by a workflow whose run
/// acts as `caller` (`OpenStackWorkflowFix.propose`).
async fn propose(
    remediation: &RemediationServices,
    req: OpenStackFixProposalRequest,
    caller: &InteractionProps,
) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
    let pool = &remediation.pool;
    let project_id = req.project_id;
    let command = req.command.trim();

    if command.is_empty() {
        return Ok(refuse("The step has no command to propose."));
    }

    let Some(subject) = subject_of(req.alert_id, req.incident_id) else {
        return Ok(refuse(
            "Say which alert or which incident this fix is for: one of them, not both.",
        ));
    };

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

    // 2. What the workflow runs as has a say in fixes, and finds the alert or incident and the
    //    OpenStack cloud this one is for.
    if !holds_any_permission(caller, &project_id.to_string(), &RUNBOOK_RUN_PERMISSIONS) {
        return Err(WorkflowError::NotAuthorized(MAY_NOT_PROPOSE.to_owned()));
    }
    if !finds_subject(remediation, caller, subject).await? {
        return Ok(refuse(match subject {
            Subject::Alert(_) => "There is no such alert in this project.",
            Subject::Incident(_) => "There is no such incident in this project.",
        }));
    }
    let cloud_id = match read_cloud_of(pool, &req, subject).await? {
        Ok(id) => id,
        Err(refusal) => return Ok(refuse(refusal)),
    };
    if !finds_record(&remediation.db, caller, "OpenStackCloud", cloud_id).await? {
        return Ok(refuse(NO_SUCH_CLOUD));
    }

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
        return Ok(refuse(NO_SUCH_CLOUD));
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

    // 6. Deduplicate against any identical waiting suggestion on this cloud that the run finds.
    if let Some(waiting_id) =
        find_waiting_proposal(remediation, caller, project_id, cloud_id, command).await?
    {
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
    };

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: remediation.pool.clone(),
        clickhouse: remediation.clickhouse.clone(),
        suggestion: placeholder_suggestion.clone(),
        run_id,
        created_at: now,
        mode: ToolkitMode::Suggest,
        allow_bash: false,
        allowed_runner_ids: HashSet::new(),
        bash_allowlist: Vec::new(),
        clusters: Vec::new(),
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: vec![resource_target],
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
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
    add_track_records(remediation, &placeholder_suggestion, &mut plan).await;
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
    let proposer = Proposer::Workflow(created_suggestion.rule_name_snapshot.as_deref());
    announce_proposed_plan(remediation, &created_suggestion, plan, proposer).await;
    Ok(suggestion_id)
}

/// The cloud `subject` is linked to, or the one of them the request names; or why there is no
/// saying.
async fn read_cloud_of(
    pool: &PgPool,
    req: &OpenStackFixProposalRequest,
    subject: Subject,
) -> Result<Result<Uuid, String>, WorkflowError> {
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

/// The fix that waits with the same command for the same cloud. One for an alert or an incident
/// that the run of `caller` does not find - a private one, or one its role may not read - is not
/// spoken of: the change is proposed again, for the record the run does find.
async fn find_waiting_proposal(
    remediation: &RemediationServices,
    caller: &InteractionProps,
    project_id: Uuid,
    cloud_id: Uuid,
    command: &str,
) -> Result<Option<Uuid>, WorkflowError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "alertId", "incidentId", "commandPlan"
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
    .fetch_all(&remediation.pool)
    .await
    .map_err(|e| WorkflowError::Internal(format!("Could not read waiting suggestions: {e}")))?;

    let unread = |e: sqlx::Error| WorkflowError::Internal(e.to_string());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(unread)?;
        let plan_val: Option<Value> = row.try_get("commandPlan").ok().flatten();
        let is_the_same = CommandPlan::parse(plan_val.as_ref())
            .is_some_and(|plan| plan.commands.iter().any(|c| c.command == command));
        if !is_the_same {
            continue;
        }
        let alert = row.try_get("alertId").map_err(unread)?;
        let incident = row.try_get("incidentId").map_err(unread)?;
        let Some(subject) = subject_of(alert, incident) else {
            continue;
        };
        match finds_subject(remediation, caller, subject).await {
            Ok(true) => return Ok(Some(id)),
            // Not there for this run, or not its role's to read.
            Ok(false) | Err(WorkflowError::NotAuthorized(_)) => {}
            Err(error) => return Err(error),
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
