//! Executes a `CommandPlan` `RemediationExecution` run (Node's
//! `Utils/AI/Remediation/RemediationExecutionRunner.ts`):
//!
//! - Cluster-level rounds (`kubernetesClusterId` set): reads live `ClusterAiAccessStatus`,
//!   resolves effective mode against live cluster mode, hourly breaker, and active round holds,
//!   and composes or runs kubectl fixes via `RemediationCommandToolkit` (with `roll_back_change`
//!   for recorded deploys).
//! - Resource-level rounds (`resourceType` + `resourceId` set): reads live
//!   `ResourceAiAccessStatus`, resolves effective mode against live resource mode, hourly breaker,
//!   and active round holds, and composes or runs resource commands via
//!   `RemediationCommandToolkit`. On a cloud account it is told what the signal is linked to
//!   there ([`super::cloud_round_context`]).
//! - Rule-driven Runner rounds (`autoRemediationRuleId` set): reloads the live rule, checks
//!   `isEnabled`, allowlist, and per-rule hourly breaker, loads permitted Runners (plus ready
//!   subject clusters for legacy `CommandsOnRunners` rules), and composes or runs Bash/kubectl
//!   commands.
//!
//! Every round is told of the rounds before it ([`super::previous_rounds`]) and how to work
//! ([`super::round_instructions`]), and one on a cluster or a resource of the fixes made there
//! before for other incidents and alerts ([`super::earlier_fixes`]).
//!
//! Interrupted runs that already started commands settle immediately through `stranded::settle`
//! rather than re-running side effects. Settlement writes `AutoExecuted` (starting verification),
//! `Suggested` (with live re-check of targets, background cloud dry runs, and lasting GitOps
//! trigger), or `NoneApplicable`; the text of the round says which changes it left to a person
//! ([`super::round_text`]).

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_model_hooks::feed::{INDIGO_500, YELLOW_500};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_memory::MemorySubjectKind;
use crate::external_mcp::toolkit::McpRunToolkit;
use crate::governance::AI_REMEDIATION_EXECUTION_FEATURE;
use crate::investigation::{Attempt, ExecutedInvestigationResult, QueuedRunServices};
use crate::investigation_context::{changes_before_fix, RunSubject};
use crate::investigation_engine::RunTool;
use crate::redaction::ToolResultSerializer;
use crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;
use crate::run_readers::RunReaders;

use super::agent_job::place_of;
use super::breakers::{
    find_round_holding_cluster, find_round_holding_resource, get_cluster_breaker_state,
    get_resource_breaker_state, get_rule_breaker_state, RoundReference,
};
use super::chat_message;
use super::cloud_dry_run;
use super::cloud_round_context::describe_linked_cloud_resources;
use super::command_plan::{
    CommandPlan, CommandRunStatus, CommandStepType, PlanCommand, PlanExecutionStatus,
    RollbackStatus, MAX_PLAN_COMMANDS,
};
use super::command_policy::normalize_allowlist;
use super::command_tools::{
    ClusterTarget, CommandToolkitConfig, HeldChange, RemediationCommandToolkit, ResourceTarget,
    ToolkitMode,
};
use super::earlier_fixes::{add_track_records, describe_earlier_fixes, Target};
use super::feed::{say, FixNote};
use super::fix_run::{run_fix, FixRun, FixRunEnd};
use super::lasting_fix::{self, repositories_of_rule};
use super::plan_feed::{describe_fix_that_ran_for_feed, describe_proposed_plan_for_feed, Proposer};
use super::plan_runner::{
    complete_quietly, end_as_error, executed, is_over_by_now, mcp_servers, retry, rule_ai_context,
    signal_brief, PlanningFix,
};
use super::previous_rounds::describe_previous_rounds;
use super::read_audience::fix_readers;
use super::resource_type::AiResourceType;
use super::round_instructions::{self, Instructions};
use super::round_name::cluster_in_round_name;
use super::round_run::ExplainNoFixTool;
use super::round_text::RoundText;
use super::stranded;
use super::suggestion::{
    attempt_status_transition, StatusTransition, Subject, Suggestion, SuggestionStatus,
};
use super::target_access::{
    get_cluster_statuses_for_subject, get_project_gates, get_status_for_cluster,
    get_status_for_resource, ClusterAiAccessStatus, TargetRemediationMode,
};
use super::track_record::ReadFor;
use super::{iso_time, RemediationServices};

/// Why a fix of a project whose AI was turned off is none (`checkProjectGates`).
const AI_TURNED_OFF: &str = "AI was disabled for this project before the run started (Project Settings → AI → AI Features) — nothing was run or proposed.";

/// Executes a claimed `CommandPlan` `RemediationExecution` run (`executeRemediation`).
pub(super) async fn execute_command_plan(
    services: &QueuedRunServices,
    remediation: &RemediationServices,
    run_id: Uuid,
    preferred_provider: Option<Uuid>,
    attempt: Attempt,
    fixing: PlanningFix,
) -> Result<ExecutedInvestigationResult, String> {
    let pool = &services.pool;
    let PlanningFix {
        fix,
        status,
        is_full_auto,
    } = fixing;
    let project_id = fix.project_id;
    let preparing = |error: String| format!("Failed to prepare the command remediation: {error}");

    // An earlier attempt settled it, or a person dismissed it.
    if status.as_deref() != Some(SuggestionStatus::Planning.as_str()) {
        complete_quietly(pool, run_id).await;
        return Ok(executed(run_id, None, 0, 0, 0));
    }

    let Some(subject) = fix.subject() else {
        return Err(end_as_error(
            pool,
            run_id,
            "The command remediation this run was for has no incident or alert.",
        )
        .await);
    };

    // If an earlier attempt already started commands, settle with what happened — never replay.
    let stored = CommandPlan::parse(fix.command_plan.as_ref());
    if stored.is_some_and(|plan| plan.started_commands() > 0) {
        let reason = "an earlier attempt of the run executed commands and was interrupted";
        if let Err(error) = stranded::settle(remediation, &fix, reason, Utc::now()).await {
            return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
        }
        complete_quietly(pool, run_id).await;
        return Ok(executed(run_id, None, 0, 0, 0));
    }
    match is_over_by_now(pool, &fix, subject, run_id).await {
        Ok(false) => {}
        Ok(true) => return Ok(executed(run_id, None, 0, 0, 0)),
        Err(error) => return Err(retry(pool, run_id, attempt, &preparing(error)).await),
    }

    // Deleted cluster round: no cluster id, no rule id, and round name names a cluster.
    if fix.kubernetes_cluster_id.is_none()
        && fix.auto_remediation_rule_id.is_none()
        && fix
            .rule_name_snapshot
            .as_deref()
            .and_then(cluster_in_round_name)
            .is_some()
    {
        let why = "The Kubernetes cluster for this remediation round was deleted before the run started — nothing was run or proposed.";
        if let Err(error) = settle_none_applicable(pool, fix.id, why).await {
            return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
        }
        complete_quietly(pool, run_id).await;
        return Ok(executed(run_id, None, 0, 0, 0));
    }

    // Check project AI gates.
    let gates = match get_project_gates(pool, project_id).await {
        Ok(gates) => gates,
        Err(error) => {
            return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
        }
    };
    if !gates.is_ai_enabled {
        if let Err(error) = settle_none_applicable(pool, fix.id, AI_TURNED_OFF).await {
            return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
        }
        complete_quietly(pool, run_id).await;
        return Ok(executed(run_id, None, 0, 0, 0));
    }

    let created_at = match load_suggestion_created_at(pool, fix.id).await {
        Ok(created_at) => created_at,
        Err(error) => {
            return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
        }
    };
    let round_ref = RoundReference {
        suggestion_id: fix.id,
        created_at,
    };

    let prep_ctx = RoundPrepContext {
        services,
        remediation,
        fix: &fix,
        subject,
        run_id,
        snapshot_full_auto: is_full_auto,
        round_ref,
        gates: &gates,
    };

    // Dispatch to Cluster, Resource, or Rule round setup.
    let prepared = if let Some(cluster_id) = fix.kubernetes_cluster_id {
        prepare_cluster_round(&prep_ctx, cluster_id).await
    } else if let (Some(kind_raw), Some(resource_id)) =
        (fix.resource_type.as_deref(), fix.resource_id)
    {
        match AiResourceType::from_value(kind_raw) {
            Some(kind) => prepare_resource_round(&prep_ctx, kind, resource_id).await,
            None => Ok(PreparedRound::NoneApplicable(format!(
                "Unknown infrastructure resource type \"{kind_raw}\" — nothing was run or proposed."
            ))),
        }
    } else if let Some(rule_id) = fix.auto_remediation_rule_id {
        prepare_rule_round(&prep_ctx, rule_id).await
    } else {
        Ok(PreparedRound::NoneApplicable(
            "This command remediation has no target cluster, resource, or rule.".to_string(),
        ))
    };

    let prepared = match prepared {
        Ok(PreparedRound::Ready(round)) => *round,
        Ok(PreparedRound::NoneApplicable(why)) => {
            if let Err(error) = settle_none_applicable(pool, fix.id, &why).await {
                return Err(retry(pool, run_id, attempt, &preparing(error.to_string())).await);
            }
            complete_quietly(pool, run_id).await;
            return Ok(executed(run_id, None, 0, 0, 0));
        }
        Err(error) => {
            return Err(retry(pool, run_id, attempt, &preparing(error)).await);
        }
    };

    // Optional read-only external MCP servers for additional diagnostic evidence.
    let mcp = mcp_servers(services, project_id, fix.auto_remediation_rule_id).await;
    let ai_context_rules = rule_ai_context(pool, project_id, fix.auto_remediation_rule_id).await;

    let mut run_tools = prepared.toolkit.run_tools();
    run_tools.push(Arc::new(ExplainNoFixTool) as Arc<dyn RunTool>);
    let additional_instructions = mcp.iter().map(McpRunToolkit::addendum).collect();

    let toolkit_for_settle = prepared.toolkit.clone();
    let mode_for_settle = prepared.mode;
    let target_label_for_settle = prepared.target_label;
    let asks_because = prepared.asks_because;
    let fix_for_settle = fix.clone();
    let remediation_for_settle = remediation.clone();

    let fix_run = FixRun {
        run_id,
        project_id,
        subject,
        readers: prepared.readers,
        feature: AI_REMEDIATION_EXECUTION_FEATURE,
        persona: prepared.instructions.persona,
        question: prepared.instructions.question,
        brief: prepared.brief,
        additional_instructions,
        ai_context_rules,
        run_tools,
        reach: prepared.toolkit.reach(),
        run_shared: Arc::clone(prepared.toolkit.run_shared()),
        mcp,
        mcp_call_tool: None,
        preferred_provider,
        code_repositories: repositories_of_rule(pool, project_id, fix.auto_remediation_rule_id)
            .await,
    };

    match run_fix(services, fix_run, attempt, move |analysis| async move {
        settle_after_run(
            &remediation_for_settle,
            &fix_for_settle,
            &toolkit_for_settle,
            mode_for_settle,
            &target_label_for_settle,
            asks_because.as_deref(),
            &analysis,
        )
        .await
        .map_err(|e| format!("failed to settle command remediation: {e}"))
    })
    .await
    {
        FixRunEnd::Completed {
            analysis,
            llm_calls,
            tool_calls,
            total_tokens,
        } => Ok(executed(
            run_id,
            analysis,
            llm_calls,
            tool_calls,
            total_tokens,
        )),
        FixRunEnd::Ended(reason) => Err(reason),
    }
}

enum PreparedRound {
    Ready(Box<ReadyRound>),
    NoneApplicable(String),
}

struct ReadyRound {
    /// Everyone who may see the signal, with what the round acts on named.
    readers: RunReaders,
    mode: ToolkitMode,
    toolkit: RemediationCommandToolkit,
    instructions: Instructions,
    brief: String,
    target_label: String,
    /// Why it asks for approval, when it was made to run on its own.
    asks_because: Option<String>,
}

struct RoundPrepContext<'a> {
    services: &'a QueuedRunServices,
    remediation: &'a RemediationServices,
    fix: &'a Suggestion,
    subject: Subject,
    run_id: Uuid,
    snapshot_full_auto: bool,
    round_ref: RoundReference,
    gates: &'a super::target_access::ProjectAiGates,
}

async fn prepare_cluster_round(
    ctx: &RoundPrepContext<'_>,
    cluster_id: Uuid,
) -> Result<PreparedRound, String> {
    let RoundPrepContext {
        services,
        remediation,
        fix,
        subject,
        run_id,
        snapshot_full_auto,
        round_ref,
        gates,
    } = *ctx;
    let pool = &services.pool;
    let status = get_status_for_cluster(pool, fix.project_id, cluster_id, Some(gates))
        .await
        .map_err(|e| e.to_string())?;
    let Some(status) = status else {
        return Ok(PreparedRound::NoneApplicable(
            "The Kubernetes cluster for this remediation round no longer exists in this project — nothing was run or proposed.".to_string(),
        ));
    };
    let Some(runner) = &status.runner else {
        return Ok(PreparedRound::NoneApplicable(format!(
            "Cluster \"{}\" has no connected Kubernetes AI agent ({}).",
            status.cluster_name,
            status.remediation_gaps_summary()
        )));
    };
    if !status.is_remediation_ready || !runner.is_online {
        return Ok(PreparedRound::NoneApplicable(format!(
            "Cluster \"{}\" is not ready for AI remediation ({}).",
            status.cluster_name,
            status.remediation_gaps_summary()
        )));
    }
    // The round's cluster is what it acts on: named, as what the signal names itself is.
    let acts_on = [("KubernetesCluster", cluster_id)];
    let readers = fix_readers(services, fix.project_id, subject, acts_on).await?;

    // Resolve effective mode (FullAuto vs Suggest) against live settings, breaker, and holds.
    let runs_on_its_own = status
        .remediation_mode
        .lets_round_run_unattended(fix.round());
    let mut mode = if snapshot_full_auto && runs_on_its_own {
        ToolkitMode::FullAuto
    } else {
        ToolkitMode::Suggest
    };
    let mut downgrade_reason: Option<String> = None;

    if snapshot_full_auto && !runs_on_its_own {
        downgrade_reason = Some(asks_now(
            &format!("cluster \"{}\"", status.cluster_name),
            status.remediation_mode,
        ));
    }

    if mode == ToolkitMode::FullAuto {
        let breaker =
            get_cluster_breaker_state(pool, Some(fix.project_id), cluster_id, Some(round_ref))
                .await
                .map_err(|e| e.to_string())?;
        if !breaker.has_headroom {
            mode = ToolkitMode::Suggest;
            downgrade_reason = Some(format!(
                "cluster \"{}\" reached its hourly auto-execution limit ({}/{})",
                status.cluster_name,
                breaker.auto_executed_in_window,
                MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
            ));
        } else if let Some(hold) = find_round_holding_cluster(
            pool,
            fix.project_id,
            cluster_id,
            Some(round_ref),
            Some(subject),
            false,
        )
        .await
        .map_err(|e| e.to_string())?
        {
            mode = ToolkitMode::Suggest;
            downgrade_reason = Some(format!(
                "cluster \"{}\" is currently held by {}",
                status.cluster_name,
                hold.describe()
            ));
        }
    }

    if let Some(reason) = &downgrade_reason {
        ask_instead(pool, remediation, fix, reason).await?;
    }

    let cluster_target = ClusterTarget {
        cluster_id: status.cluster_id,
        cluster_name: status.cluster_name.clone(),
        cluster_identifier: status.cluster_identifier.clone(),
        runner_id: runner.id,
        runner_name: runner.name.clone(),
        is_legacy_runner: runner.is_legacy_runner,
        mode: status.remediation_mode,
        allowlist: status.kubectl_allowlist.clone(),
        posture: runner.posture.clone(),
    };

    let has_change_rollback = services.clickhouse.is_some();
    let instructions = round_instructions::for_cluster(&cluster_target, mode, has_change_rollback);

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: services.clickhouse.clone(),
        suggestion: fix.clone(),
        run_id,
        created_at: round_ref.created_at,
        mode,
        allow_bash: false,
        allowed_runner_ids: HashSet::new(),
        bash_allowlist: Vec::new(),
        clusters: vec![cluster_target],
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: Vec::new(),
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
    });

    let mut lines = Vec::new();
    lines.push(format!(
        "Target Kubernetes cluster: \"{}\" (id={}, identifier={}, mode={})",
        status.cluster_name,
        status.cluster_id,
        status.cluster_identifier,
        status.remediation_mode.as_str()
    ));
    if !status.kubectl_allowlist.is_empty() {
        lines.push(format!(
            "Cluster kubectl allowlist: {}",
            status.kubectl_allowlist.join(", ")
        ));
    }
    if let Some(reason) = &downgrade_reason {
        lines.push(format!(
            "Mode note: this round was to run on its own, and asks for approval instead: {reason}"
        ));
    }
    lines.push(String::new());
    signal_brief(pool, fix.id, subject, &mut lines)
        .await
        .map_err(|e| e.to_string())?;
    lines.extend(previous_rounds(pool, fix, subject).await?);
    lines.extend(earlier_fixes(ctx, &readers, Target::Cluster(cluster_id)).await);
    append_recent_changes(ctx, &readers, &[cluster_id], &mut lines).await;

    let brief = ToolResultSerializer::redact(&lines.join("\n")).text;
    let target_label = format!("cluster \"{}\"", status.cluster_name);

    Ok(PreparedRound::Ready(Box::new(ReadyRound {
        readers,
        mode,
        toolkit,
        instructions,
        brief,
        target_label,
        asks_because: downgrade_reason,
    })))
}

/// Makes the round `fix`, which was to run on its own, ask for approval, and says why on the feed.
async fn ask_instead(
    pool: &PgPool,
    remediation: &RemediationServices,
    fix: &Suggestion,
    reason: &str,
) -> Result<(), String> {
    downgrade_suggestion_to_suggest(pool, fix.id).await?;
    let ai_name = remediation.ai_name();
    let said = format!("ℹ️ **{ai_name} switched this round to Ask for approval:** {reason}.");
    say(remediation, fix, FixNote::told(said).in_color(YELLOW_500)).await;
    Ok(())
}

/// Why a round that was made to run on its own asks: the mode `target` was set to since.
fn asks_now(target: &str, mode: TargetRemediationMode) -> String {
    let asks = if mode == TargetRemediationMode::Automatic {
        ", which asks for approval of every follow-up round"
    } else {
        ""
    };
    format!("{target} is now set to {}{asks}", mode.as_str())
}

async fn prepare_resource_round(
    ctx: &RoundPrepContext<'_>,
    kind: super::resource_type::AiResourceType,
    resource_id: Uuid,
) -> Result<PreparedRound, String> {
    let RoundPrepContext {
        services,
        remediation,
        fix,
        subject,
        run_id,
        snapshot_full_auto,
        round_ref,
        gates,
    } = *ctx;
    let pool = &services.pool;
    let status = get_status_for_resource(pool, fix.project_id, kind, resource_id, Some(gates))
        .await
        .map_err(|e| e.to_string())?;
    let Some(status) = status else {
        return Ok(PreparedRound::NoneApplicable(format!(
            "The {} for this remediation round no longer exists in this project — nothing was run or proposed.",
            kind.noun()
        )));
    };
    let Some(agent) = &status.agent else {
        return Ok(PreparedRound::NoneApplicable(format!(
            "{} \"{}\" has no connected {} ({}).",
            kind.display_name(),
            status.resource_name,
            kind.agent_display_name(),
            status.remediation_gaps_summary()
        )));
    };
    if !status.is_remediation_ready || !agent.is_online {
        return Ok(PreparedRound::NoneApplicable(format!(
            "{} \"{}\" is not ready for AI remediation ({}).",
            kind.display_name(),
            status.resource_name,
            status.remediation_gaps_summary()
        )));
    }
    // The round's resource is what it acts on: named, as what the signal names itself is.
    let acts_on = [(kind.table(), resource_id)];
    let readers = fix_readers(services, fix.project_id, subject, acts_on).await?;

    let runs_on_its_own = status
        .ai_remediation_mode
        .lets_round_run_unattended(fix.round());
    let mut mode = if snapshot_full_auto && runs_on_its_own {
        ToolkitMode::FullAuto
    } else {
        ToolkitMode::Suggest
    };
    let mut downgrade_reason: Option<String> = None;

    if snapshot_full_auto && !runs_on_its_own {
        downgrade_reason = Some(asks_now(
            &format!("{} \"{}\"", kind.noun(), status.resource_name),
            status.ai_remediation_mode,
        ));
    }

    if mode == ToolkitMode::FullAuto {
        let breaker = get_resource_breaker_state(
            pool,
            Some(fix.project_id),
            kind,
            resource_id,
            Some(round_ref),
        )
        .await
        .map_err(|e| e.to_string())?;
        if !breaker.has_headroom {
            mode = ToolkitMode::Suggest;
            downgrade_reason = Some(format!(
                "{} \"{}\" reached its hourly auto-execution limit ({}/{})",
                kind.noun(),
                status.resource_name,
                breaker.auto_executed_in_window,
                MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
            ));
        } else if let Some(hold) = find_round_holding_resource(
            pool,
            fix.project_id,
            kind,
            resource_id,
            Some(round_ref),
            Some(subject),
            false,
        )
        .await
        .map_err(|e| e.to_string())?
        {
            mode = ToolkitMode::Suggest;
            downgrade_reason = Some(format!(
                "{} \"{}\" is currently held by {}",
                kind.noun(),
                status.resource_name,
                hold.describe()
            ));
        }
    }

    if let Some(reason) = &downgrade_reason {
        ask_instead(pool, remediation, fix, reason).await?;
    }

    let resource_target = ResourceTarget {
        resource_type: kind,
        resource_id,
        resource_name: status.resource_name.clone(),
        agent_id: agent.id,
        agent_name: kind.agent_display_name().to_string(),
        mode: status.ai_remediation_mode,
        allowlist: status.ai_command_allowlist.clone(),
        posture: agent.posture.clone(),
    };
    let instructions = round_instructions::for_resource(&resource_target, mode);

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: services.clickhouse.clone(),
        suggestion: fix.clone(),
        run_id,
        created_at: round_ref.created_at,
        mode,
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

    let mut lines = Vec::new();
    lines.push(format!(
        "Target {}: \"{}\" (resourceType={}, resourceId={}, mode={})",
        kind.noun(),
        status.resource_name,
        kind.as_str(),
        resource_id,
        status.ai_remediation_mode.as_str()
    ));
    if !status.ai_command_allowlist.is_empty() {
        lines.push(format!(
            "Resource command allowlist: {}",
            status.ai_command_allowlist.join(", ")
        ));
    }
    if let Some(reason) = &downgrade_reason {
        lines.push(format!(
            "Mode note: this round was to run on its own, and asks for approval instead: {reason}"
        ));
    }
    lines.push(String::new());
    signal_brief(pool, fix.id, subject, &mut lines)
        .await
        .map_err(|e| e.to_string())?;
    if kind.is_cloud() {
        let linked = describe_linked_cloud_resources(pool, fix.project_id, subject, resource_id);
        lines.extend(linked.await.map_err(|error| {
            format!("could not read linked cloud resources for IaC protection check: {error}")
        })?);
    }
    lines.extend(previous_rounds(pool, fix, subject).await?);
    lines.extend(earlier_fixes(ctx, &readers, Target::Resource(kind, resource_id)).await);

    let brief = ToolResultSerializer::redact(&lines.join("\n")).text;
    let target_label = format!("{} \"{}\"", kind.noun(), status.resource_name);

    Ok(PreparedRound::Ready(Box::new(ReadyRound {
        readers,
        mode,
        toolkit,
        instructions,
        brief,
        target_label,
        asks_because: downgrade_reason,
    })))
}

async fn prepare_rule_round(
    ctx: &RoundPrepContext<'_>,
    rule_id: Uuid,
) -> Result<PreparedRound, String> {
    let RoundPrepContext {
        services,
        remediation,
        fix,
        subject,
        run_id,
        snapshot_full_auto,
        round_ref,
        gates,
    } = *ctx;
    let pool = &services.pool;
    let rule_row = sqlx::query(
        r#"SELECT "name", COALESCE("isEnabled", TRUE) AS "isEnabled",
                  COALESCE("fixes", TRUE) AS "fixes",
                  "remediationAction",
                  COALESCE("aiComposesCommands", FALSE) AS "aiComposesCommands",
                  COALESCE("aiSelectsRunbook", FALSE) AS "aiSelectsRunbook",
                  "executionMode", "commandAllowlist", "runnerId"
             FROM "AutoRemediationRule"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(fix.project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    let Some(rule_row) = rule_row else {
        return Ok(PreparedRound::NoneApplicable(
            "The AI remediation rule for this round was deleted before the run started — nothing was run or proposed.".to_string(),
        ));
    };
    let is_enabled: bool = rule_row.try_get("isEnabled").map_err(|e| e.to_string())?;
    let rule_fixes: bool = rule_row.try_get("fixes").map_err(|e| e.to_string())?;
    if !is_enabled || !rule_fixes {
        return Ok(PreparedRound::NoneApplicable(
            "The AI remediation rule for this round was disabled before the run started — nothing was run or proposed.".to_string(),
        ));
    }

    let rule_name: String = rule_row
        .try_get::<Option<String>, _>("name")
        .map_err(|e| e.to_string())?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "AI rule".to_string());
    let remediation_action: Option<String> = rule_row
        .try_get("remediationAction")
        .map_err(|e| e.to_string())?;
    let ai_composes: bool = rule_row
        .try_get("aiComposesCommands")
        .map_err(|e| e.to_string())?;
    let ai_selects: bool = rule_row
        .try_get("aiSelectsRunbook")
        .map_err(|e| e.to_string())?;
    let execution_mode: Option<String> = rule_row
        .try_get("executionMode")
        .map_err(|e| e.to_string())?;
    let ask_first = execution_mode.as_deref() != Some("FullAuto");
    let primary_runner: Option<Uuid> = rule_row.try_get("runnerId").map_err(|e| e.to_string())?;
    let allowlist_val: Option<Value> = rule_row
        .try_get("commandAllowlist")
        .map_err(|e| e.to_string())?;
    let raw_allowlist: Vec<String> = allowlist_val
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let bash_allowlist = normalize_allowlist(&raw_allowlist);

    let is_runbooks_every_time = remediation_action.as_deref() == Some("Runbooks");
    let is_legacy_commands_on_runners = !is_runbooks_every_time && ai_composes;
    let is_oneuptime_ai = !is_runbooks_every_time && !ai_composes && !ai_selects;

    // The Runners the rule names, and no others (`getRuleCommandRunnerIds`): the one it picks
    // and, for a rule saved before rules were simplified, its Command Runners too. On any other
    // rule those are left over from then, and nobody sees them on its form.
    let mut allowed_runner_ids: HashSet<Uuid> = primary_runner.into_iter().collect();
    if is_legacy_commands_on_runners {
        let command_runners: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "runnerId" FROM "AutoRemediationRuleRunner" WHERE "autoRemediationRuleId" = $1"#,
        )
        .bind(rule_id)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
        allowed_runner_ids.extend(command_runners);
    }

    let allows_commands =
        is_legacy_commands_on_runners || (is_oneuptime_ai && !allowed_runner_ids.is_empty());
    if !allows_commands {
        return Ok(PreparedRound::NoneApplicable(format!(
            "AI rule \"{rule_name}\" no longer runs commands on Runners — nothing was run or proposed."
        )));
    }

    // An older rule's round also reaches the clusters its signal is linked to.
    let clusters = if is_legacy_commands_on_runners {
        get_cluster_statuses_for_subject(pool, fix.project_id, subject, Some(gates))
            .await
            .map_err(|error| format!("could not read linked Kubernetes cluster statuses: {error}"))?
            .into_iter()
            .filter(|status| status.is_remediation_ready)
            .collect()
    } else {
        Vec::new()
    };
    // What the rule's round acts on is named: the Runners its commands run on, and those clusters.
    let runners = allowed_runner_ids.iter().map(|id| ("Runner", *id));
    let named_clusters = clusters
        .iter()
        .map(|status| ("KubernetesCluster", status.cluster_id));
    let acts_on = runners.chain(named_clusters);
    let readers = fix_readers(services, fix.project_id, subject, acts_on).await?;

    // Resolve rule mode (FullAuto requires snapshot FullAuto, !ask_first, non-empty allowlist, and breaker headroom).
    let mut mode = if snapshot_full_auto && !ask_first {
        ToolkitMode::FullAuto
    } else {
        ToolkitMode::Suggest
    };
    let mut downgrade_reason: Option<String> = None;

    if snapshot_full_auto && ask_first {
        downgrade_reason = Some(format!(
            "AI rule \"{rule_name}\" is now set to ask for approval first"
        ));
    }
    if mode == ToolkitMode::FullAuto && bash_allowlist.is_empty() {
        mode = ToolkitMode::Suggest;
        downgrade_reason = Some(format!(
            "AI rule \"{rule_name}\" has no command allowlist patterns"
        ));
    }
    if mode == ToolkitMode::FullAuto {
        let breaker = get_rule_breaker_state(pool, rule_id, None, Some(round_ref))
            .await
            .map_err(|e| e.to_string())?;
        if !breaker.has_headroom {
            mode = ToolkitMode::Suggest;
            downgrade_reason = Some(format!(
                "AI rule \"{rule_name}\" reached its hourly auto-execution limit ({}/{})",
                breaker.auto_executed_in_window, MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
            ));
        }
    }

    if let Some(reason) = &downgrade_reason {
        ask_instead(pool, remediation, fix, reason).await?;
    }

    let clusters = rule_clusters(ctx, clusters, mode).await?;
    let cluster_ids: Vec<Uuid> = clusters.ready.iter().map(|c| c.cluster_id).collect();
    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: services.clickhouse.clone(),
        suggestion: fix.clone(),
        run_id,
        created_at: round_ref.created_at,
        mode,
        allow_bash: true,
        allowed_runner_ids,
        bash_allowlist: bash_allowlist.clone(),
        clusters: clusters.ready,
        held_clusters: clusters.held,
        breaker_tripped_clusters: clusters.breaker_tripped,
        resources: Vec::new(),
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
    });

    let mut lines = Vec::new();
    lines.push(format!("Matched AI rule: \"{rule_name}\""));
    if !bash_allowlist.is_empty() {
        lines.push(format!(
            "Rule Bash command allowlist: {}",
            bash_allowlist.join(", ")
        ));
    }
    if let Some(reason) = &downgrade_reason {
        lines.push(format!(
            "Mode note: this round was to run on its own, and asks for approval instead: {reason}"
        ));
    }
    lines.push(String::new());
    signal_brief(pool, fix.id, subject, &mut lines)
        .await
        .map_err(|e| e.to_string())?;
    lines.extend(previous_rounds(pool, fix, subject).await?);
    append_recent_changes(ctx, &readers, &cluster_ids, &mut lines).await;

    let brief = ToolResultSerializer::redact(&lines.join("\n")).text;
    let target_label = format!("AI rule \"{rule_name}\"");

    Ok(PreparedRound::Ready(Box::new(ReadyRound {
        readers,
        mode,
        toolkit,
        instructions: round_instructions::for_rule(mode),
        brief,
        target_label,
        asks_because: downgrade_reason,
    })))
}

/// The clusters an older rule's round reaches beside its Runners.
#[derive(Default)]
struct RuleClusters {
    ready: Vec<ClusterTarget>,
    /// Those another round works on, by name, with how that round is described.
    held: Vec<(String, String)>,
    /// Those that had the most fixes nobody approved that a cluster may have in an hour.
    breaker_tripped: Vec<String>,
}

/// Which of the ready `clusters` a rule's round may change now (`partitionRuleClusterTargetsByHold`,
/// `partitionRuleClusterTargetsByBreaker`).
async fn rule_clusters(
    ctx: &RoundPrepContext<'_>,
    clusters: Vec<ClusterAiAccessStatus>,
    mode: ToolkitMode,
) -> Result<RuleClusters, String> {
    let pool = &ctx.services.pool;
    let project_id = ctx.fix.project_id;
    let mut found = RuleClusters::default();
    for cluster in clusters {
        let Some(runner) = cluster.runner.filter(|runner| runner.is_online) else {
            continue;
        };
        let hold = find_round_holding_cluster(
            pool,
            project_id,
            cluster.cluster_id,
            Some(ctx.round_ref),
            Some(ctx.subject),
            false,
        )
        .await
        .map_err(|error| {
            format!(
                "could not verify whether cluster \"{}\" has an active remediation hold: {error}",
                cluster.cluster_name
            )
        })?;
        if let Some(hold) = hold {
            found.held.push((cluster.cluster_name, hold.describe()));
            continue;
        }
        if mode == ToolkitMode::FullAuto {
            let breaker = get_cluster_breaker_state(
                pool,
                Some(project_id),
                cluster.cluster_id,
                Some(ctx.round_ref),
            )
            .await
            .map_err(|error| {
                format!(
                    "could not verify circuit breaker headroom for cluster \"{}\": {error}",
                    cluster.cluster_name
                )
            })?;
            if !breaker.has_headroom {
                found.breaker_tripped.push(cluster.cluster_name);
                continue;
            }
        }
        found.ready.push(ClusterTarget {
            cluster_id: cluster.cluster_id,
            cluster_name: cluster.cluster_name,
            cluster_identifier: cluster.cluster_identifier,
            runner_id: runner.id,
            runner_name: runner.name,
            is_legacy_runner: runner.is_legacy_runner,
            mode: cluster.remediation_mode,
            allowlist: cluster.kubectl_allowlist,
            posture: runner.posture,
        });
    }
    Ok(found)
}

/// What a round that ran no change asks a person to approve.
enum Proposal {
    /// The plan it wrote for that.
    Plan(Vec<PlanCommand>),
    /// The changes it was about to run on its own, and left to a person.
    LeftToAPerson(Vec<HeldChange>),
}

/// Settles the `Planning` suggestion once the LLM finishes (`settleAfterRun`). `asks_because` is
/// why the round asks for approval, when it was made to run on its own.
async fn settle_after_run(
    services: &RemediationServices,
    fix: &Suggestion,
    toolkit: &RemediationCommandToolkit,
    mode: ToolkitMode,
    target_label: &str,
    asks_because: Option<&str>,
    analysis: &str,
) -> Result<(), sqlx::Error> {
    let text = RoundText::new(analysis).asks_because(&services.ai_name(), asks_because);
    let proposal = match mode {
        ToolkitMode::FullAuto => {
            let executed = toolkit.executed_commands().await;
            let held = toolkit.commands_needing_approval().await;
            if !executed.is_empty() {
                return settle_fix_that_ran(services, fix, executed, &held, target_label, text)
                    .await;
            }
            // Nothing ran: what it left to a person is what it proposes.
            Proposal::LeftToAPerson(held)
        }
        ToolkitMode::Suggest => Proposal::Plan(toolkit.proposed_commands().await),
    };
    settle_proposed_for_approval(services, fix, proposal, target_label, text).await
}

/// Settles a round that ran `executed`, and left the changes `held` to a person: its verification
/// begins.
async fn settle_fix_that_ran(
    services: &RemediationServices,
    fix: &Suggestion,
    executed: Vec<PlanCommand>,
    held: &[HeldChange],
    target_label: &str,
    text: RoundText,
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let any_failed = executed.iter().any(|c| {
        c.execution
            .as_ref()
            .is_some_and(|r| r.status != CommandRunStatus::Succeeded)
    });
    let started_at = executed
        .first()
        .and_then(|c| c.execution.as_ref())
        .and_then(|r| r.started_at.clone())
        .or_else(|| Some(iso_time(now)));
    let plan = CommandPlan {
        commands: executed,
        execution_status: Some(if any_failed {
            PlanExecutionStatus::Failed
        } else {
            PlanExecutionStatus::Completed
        }),
        execution_started_at: started_at,
        execution_completed_at: Some(iso_time(now)),
        rollback_status: Some(RollbackStatus::NotAttempted),
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    let ai_name = services.ai_name();
    let text = text.leaves_out(&ai_name, fix.can_be_followed_up(), held);
    let moved = attempt_status_transition(
        &services.pool,
        fix.id,
        SuggestionStatus::Planning,
        SuggestionStatus::AutoExecuted,
        &StatusTransition {
            rationale_markdown: Some(text.into_markdown()),
            command_plan: Some(plan.to_json()),
            verify_until: Some(fix.verification_deadline(now)),
            ..StatusTransition::default()
        },
    )
    .await?;
    if !moved {
        return Ok(());
    }
    let note = describe_fix_that_ran_for_feed(
        &ai_name,
        target_label,
        &plan.commands,
        any_failed,
        held.len(),
    );
    say(services, fix, note).await;
    let mut refreshed_fix = fix.clone();
    refreshed_fix.command_plan = Some(plan.to_json());
    for cmd in &plan.commands {
        let _ = lasting_fix::for_temporary_mutation(services, &refreshed_fix, cmd).await;
    }
    Ok(())
}

/// Live-verifies every proposed command's cluster/resource target before settling `Suggested`,
/// triggers background cloud dry runs and lasting GitOps proposals, and posts the feed note. A
/// round with nothing to propose settles `NoneApplicable`, with its text.
async fn settle_proposed_for_approval(
    services: &RemediationServices,
    fix: &Suggestion,
    proposal: Proposal,
    target_label: &str,
    text: RoundText,
) -> Result<(), sqlx::Error> {
    let pool = &services.pool;
    let ai_name = services.ai_name();
    let was_to_run = matches!(proposal, Proposal::LeftToAPerson(_));
    let changes = match proposal {
        Proposal::LeftToAPerson(held) => held,
        Proposal::Plan(commands) => {
            let changes = commands.into_iter().map(|command| HeldChange {
                command,
                reason: String::new(),
            });
            changes.collect()
        }
    };
    let mut kept: Vec<HeldChange> = Vec::new();
    let mut withdrawn: Vec<HeldChange> = Vec::new();
    for mut change in changes.into_iter().take(MAX_PLAN_COMMANDS) {
        match why_not_allowed_now(pool, fix.project_id, &change.command).await? {
            None => {
                change.command.sequence = i64::try_from(kept.len() + 1).unwrap_or(1);
                change.command.was_auto_executed = false;
                kept.push(change);
            }
            Some(reason) => withdrawn.push(HeldChange {
                command: change.command,
                reason,
            }),
        }
    }
    let text = if was_to_run {
        text.proposes(&ai_name, &kept)
    } else {
        text
    };
    let text = text.withdraws(&ai_name, &withdrawn);
    if kept.is_empty() {
        return settle_none_applicable(pool, fix.id, &text.into_markdown()).await;
    }

    let mut plan = CommandPlan {
        commands: kept.into_iter().map(|change| change.command).collect(),
        execution_status: Some(PlanExecutionStatus::NotStarted),
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: Some(RollbackStatus::NotAttempted),
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    add_track_records(services, fix, &mut plan).await;

    if was_to_run {
        downgrade_suggestion_to_suggest_sqlx(pool, fix.id).await?;
    }

    let moved = attempt_status_transition(
        pool,
        fix.id,
        SuggestionStatus::Planning,
        SuggestionStatus::Suggested,
        &StatusTransition {
            rationale_markdown: Some(text.into_markdown()),
            command_plan: Some(plan.to_json()),
            ..StatusTransition::default()
        },
    )
    .await?;
    if !moved {
        return Ok(());
    }

    let proposer = if was_to_run {
        Proposer::UnattendedRound(target_label)
    } else {
        Proposer::AskingRound(target_label)
    };
    announce_proposed_plan(services, fix, &plan, proposer).await;
    Ok(())
}

/// Announces a proposed `CommandPlan` on its incident/alert feed and in its Slack/Microsoft Teams
/// channels with approval buttons (`RemediationExecutionRunner.announceProposedPlan`, `#15545`,
/// `#14886`), starts background cloud dry runs, and triggers lasting GitOps fixes if applicable.
pub(super) async fn announce_proposed_plan(
    services: &RemediationServices,
    fix: &Suggestion,
    plan: &CommandPlan,
    proposer: Proposer<'_>,
) {
    // Background dry runs for any CloudResourceCommand steps.
    cloud_dry_run::start_for_proposed_plan(&services.pool, fix.id, Some(plan));

    let text = describe_proposed_plan_for_feed(&services.ai_name(), proposer, plan);
    let blocks = chat_message::get_proposal_blocks(
        &services.pool,
        fix,
        Some(plan),
        None,
        None,
        None,
        services.dashboard_url.as_deref(),
        &services.product_name,
    )
    .await;
    say(
        services,
        fix,
        FixNote::told(text)
            .in_color(INDIGO_500)
            .with_fix_message(fix.id, blocks),
    )
    .await;

    let mut refreshed_fix = fix.clone();
    refreshed_fix.command_plan = Some(plan.to_json());
    for cmd in &plan.commands {
        let _ = lasting_fix::for_temporary_mutation(services, &refreshed_fix, cmd).await;
    }
}

/// What is against the change `cmd` now where it would run, as its AI page says; none when the
/// change can be proposed (`recheckProposalAgainstLiveCluster`,
/// `recheckProposalAgainstLiveResource`).
async fn why_not_allowed_now(
    pool: &PgPool,
    project_id: Uuid,
    cmd: &PlanCommand,
) -> Result<Option<String>, sqlx::Error> {
    let id_of = |id: Option<&str>| id.and_then(|id| Uuid::parse_str(id).ok());
    // The agent that would run it now, and why the AI page allows no change, if it allows none.
    let (agent, gaps) = match cmd.step_type {
        CommandStepType::Bash => return Ok(None),
        CommandStepType::Ssh => {
            return Ok(Some("OneUptime AI runs no command over SSH".to_string()));
        }
        CommandStepType::Kubectl => {
            let id = id_of(cmd.kubernetes_cluster_id.as_deref());
            let live = match id {
                Some(id) => get_status_for_cluster(pool, project_id, id, None).await?,
                None => None,
            };
            let Some(live) = live else {
                return Ok(Some(format!("{} was deleted", place_of(cmd).label())));
            };
            let agent = live.runner.as_ref().filter(|agent| agent.is_online);
            let is_ready = live.is_remediation_ready && agent.is_some();
            (
                agent.map(|agent| agent.id),
                (!is_ready).then(|| live.remediation_gaps_summary()),
            )
        }
        CommandStepType::ResourceCommand => {
            let id = id_of(cmd.resource_id.as_deref());
            let live = match (cmd.resource_type, id) {
                (Some(kind), Some(id)) => {
                    get_status_for_resource(pool, project_id, kind, id, None).await?
                }
                _ => None,
            };
            let Some(live) = live else {
                return Ok(Some(format!("{} was deleted", place_of(cmd).label())));
            };
            let agent = live.agent.as_ref().filter(|agent| agent.is_online);
            let is_ready = live.is_remediation_ready && agent.is_some();
            (
                agent.map(|agent| agent.id),
                (!is_ready).then(|| live.remediation_gaps_summary()),
            )
        }
    };
    let label = place_of(cmd).label();
    if let Some(gaps) = gaps {
        return Ok(Some(format!(
            "{label} stopped allowing AI remediation during this round ({gaps})"
        )));
    }
    let is_same_agent = agent.is_some_and(|agent| agent.to_string() == cmd.runner_id);
    Ok((!is_same_agent).then(|| {
        format!("{label} is reached through another agent now than the one this round composed the change for")
    }))
}

async fn downgrade_suggestion_to_suggest_sqlx(
    pool: &PgPool,
    suggestion_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
              SET "executionMode" = 'Suggest',
                  "autoResolveOnRecovery" = FALSE,
                  "updatedAt" = now(),
                  "version" = "version" + 1
            WHERE "_id" = $1 AND "status" = 'Planning'"#,
    )
    .bind(suggestion_id)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn downgrade_suggestion_to_suggest(pool: &PgPool, suggestion_id: Uuid) -> Result<(), String> {
    downgrade_suggestion_to_suggest_sqlx(pool, suggestion_id)
        .await
        .map_err(|e| format!("could not downgrade suggestion to Suggest: {e}"))
}

async fn settle_none_applicable(
    pool: &PgPool,
    id: Uuid,
    rationale: &str,
) -> Result<(), sqlx::Error> {
    attempt_status_transition(
        pool,
        id,
        SuggestionStatus::Planning,
        SuggestionStatus::NoneApplicable,
        &StatusTransition {
            rationale_markdown: Some(rationale.to_string()),
            ..StatusTransition::default()
        },
    )
    .await
    .map(|_| ())
}

async fn load_suggestion_created_at(
    pool: &PgPool,
    suggestion_id: Uuid,
) -> Result<DateTime<Utc>, sqlx::Error> {
    let created: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "createdAt" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(suggestion_id)
    .fetch_optional(pool)
    .await?;
    Ok(created.unwrap_or_else(Utc::now))
}

/// What the round is told of the rounds before it: one that cannot be told must not begin, since a
/// change of theirs may still be in place.
async fn previous_rounds(
    pool: &PgPool,
    fix: &Suggestion,
    subject: Subject,
) -> Result<Vec<String>, String> {
    let told = describe_previous_rounds(pool, fix, subject).await;
    told.map_err(|error| format!("could not read the earlier remediation rounds: {error}"))
}

/// What the round is told of the fixes made on `target` before for other incidents and alerts,
/// those that everybody may read who reads it.
async fn earlier_fixes(
    ctx: &RoundPrepContext<'_>,
    readers: &RunReaders,
    target: Target,
) -> Vec<String> {
    let read_for = ReadFor {
        project_id: ctx.fix.project_id,
        suggestion_id: ctx.fix.id,
        subject: Some(ctx.subject),
        readers,
    };
    describe_earlier_fixes(&ctx.services.pool, read_for, target).await
}

/// Appends the changes recorded before the incident or alert, and which of them the round can undo
/// on the clusters it may change (`describeRecentChanges`); nothing for a round on none.
async fn append_recent_changes(
    ctx: &RoundPrepContext<'_>,
    readers: &RunReaders,
    clusters: &[Uuid],
    lines: &mut Vec<String>,
) {
    if clusters.is_empty() {
        return;
    }
    let (kind, id) = match ctx.subject {
        Subject::Incident(id) => (MemorySubjectKind::Incident, id),
        Subject::Alert(id) => (MemorySubjectKind::Alert, id),
    };
    let about = RunSubject {
        project_id: ctx.fix.project_id,
        run_id: ctx.run_id,
        kind,
        id,
    };
    lines.extend(changes_before_fix(readers, about, clusters).await);
}

#[cfg(test)]
#[path = "execution_runner_tests.rs"]
mod fail_closed_tests;
