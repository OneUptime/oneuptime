//! A run that works out a fix, on the investigation engine (Node's
//! `AIInvestigationEngine.executeRun`, as `RemediationPlanRunner`, `RemediationExecutionRunner`
//! and `McpRemediationRunner` use it): OneUptime AI reads the incident or alert with the tools an
//! investigation reads with, from a brief its runner wrote, as its runner's persona says, each
//! step written to the run as it happens. A fix through MCP servers also changes through them, as
//! its toolkit's change handler decides. Its answer is handed to the runner, which settles the
//! fix with it; nothing is posted of the answer itself.
//!
//! What is read is read for everyone who may see the incident or alert, as an investigation's
//! report is ([`FixRun::readers`]): what a label or an owner keeps from one of them is left out,
//! what the fix acts on excepted. The run keeps to the project's limits per run, and only the
//! attempt that still holds the run completes it.
//!
//! Unlike an investigation's, its answer gets no TL;DR, no impact numbers on the card and no
//! classification of how sure it is: a fix's runner reads none of them.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_code_host::allowance::CodeRepositoryAllowance;
use serde_json::json;
use uuid::Uuid;

use crate::agentic::{
    ActionGate, ActionVerdict, AgenticStepRunRequest, AgenticStepRunResult, AgenticStepRunner,
    ExternalMcpToolExecutor, ObservabilityToolExecutor, RunEnd,
};
use crate::ai_context::{AiContextActivity, AiContextRule};
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::ask_ai::prompt::{build_run_system_prompt, RunActs};
use crate::command_reach::CommandReach;
use crate::external_mcp::toolkit::{McpRunToolkit, CALL_MCP_TOOL};
use crate::investigation::{Attempt, QueuedRunServices, RunTaken, ATTEMPT_SUPERSEDED};
use crate::investigation_engine::{
    offered_tools, ActivityEvent, EngineLlm, EngineTools, RunActivity, RunTool,
};
use crate::investigation_impact::take_impact_numbers;
use crate::investigation_report::build_branded_report;
use crate::llm::{LLMMessage, LLMToolCall, LLMToolDefinition};
use crate::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use crate::prompt_text::omit_embedded_data;
use crate::report_text::with_ai_context;
use crate::run_readers::RunReaders;
use crate::run_shared::{offer_reader, RunShared};

use super::suggestion::Subject;

/// What a fix's run is asked to do.
#[derive(Debug)]
pub(crate) struct FixRun {
    /// `AIRun._id`, whose status is `Running`.
    pub(crate) run_id: Uuid,
    /// The project.
    pub(crate) project_id: Uuid,
    /// The incident or alert the fix is for.
    pub(crate) subject: Subject,
    /// Everyone who may see it, with what the fix acts on named ([`fix_readers`]): they read
    /// what the run answers, so its tools read what all of them may.
    pub(crate) readers: RunReaders,
    /// What its model calls are logged as (`AI_REMEDIATION_PLANNING_FEATURE`).
    pub(crate) feature: &'static str,
    /// Who OneUptime AI is in it, and how it works (`personaOverride`; an investigation's
    /// `INVESTIGATION_PERSONA` by default).
    pub(crate) persona: String,
    /// What it is asked, before the brief (`questionOverride`).
    pub(crate) question: String,
    /// The brief its runner wrote (`contextSummary`).
    pub(crate) brief: String,
    /// What is added to the persona: what the run may do with the project's MCP servers.
    pub(crate) additional_instructions: Vec<String>,
    /// The AI rules whose AI context it reads after the project's.
    pub(crate) ai_context_rules: Vec<AiContextRule>,
    /// Its own tools.
    pub(crate) run_tools: Vec<Arc<dyn RunTool>>,
    /// The infrastructure it fixes, for its commands to look at.
    pub(crate) reach: CommandReach,
    /// What its tools share.
    pub(crate) run_shared: Arc<RunShared>,
    /// The project's MCP servers it may read - and, for a fix through them, change through.
    pub(crate) mcp: Option<McpRunToolkit>,
    /// For a fix through MCP servers: `call_mcp_tool` as it is offered there, any tool of the
    /// servers, each change decided by the toolkit's change handler. Without it, the run calls
    /// only their tools that read.
    pub(crate) mcp_call_tool: Option<LLMToolDefinition>,
    /// The LLM provider its rule picked (`AIRun.llmProviderId`).
    pub(crate) preferred_provider: Option<Uuid>,
    /// The code repositories its tools read: those its rule names.
    pub(crate) code_repositories: CodeRepositoryAllowance,
}

/// How a fix's run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixRunEnd {
    /// This attempt completed the run, and its runner settled the fix with what it answered.
    Completed {
        /// What the run answered, as it is kept: the heading, the analysis, the evidence it
        /// checked. `None` when it answered nothing.
        analysis: Option<String>,
        /// Its model calls, tool calls and tokens.
        llm_calls: u32,
        tool_calls: u32,
        total_tokens: u64,
    },
    /// The attempt ended without completing the run: it failed, and the run was queued again
    /// or ended, or another attempt holds the run. Why.
    Ended(String),
}

struct PreparedFixRun {
    step: AgenticStepRunRequest,
    tools: Arc<EngineTools>,
    llm: Arc<ProjectLlmBackend>,
}

async fn prepare_fix_step_request(
    services: &QueuedRunServices,
    run: FixRun,
    attempt: Attempt,
    activity: &Arc<RunActivity>,
) -> PreparedFixRun {
    let pool = &services.pool;
    let FixRun {
        run_id,
        project_id,
        subject,
        readers,
        feature,
        persona,
        question,
        brief,
        additional_instructions,
        ai_context_rules,
        run_tools,
        reach,
        run_shared,
        mcp,
        mcp_call_tool,
        preferred_provider,
        code_repositories,
    } = run;

    // The provider its rule picked, or what it falls back to: which, first in its activity.
    let provider = services
        .project_llm
        .decide_llm_provider(project_id, preferred_provider)
        .await;
    if let Some(event) = provider.event_summary() {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(event),
                ..ActivityEvent::default()
            })
            .await;
    }

    // What the project's team wrote for OneUptime AI, and the AI context of the fix's rule.
    let ai_context = AiContextActivity::read(pool, project_id, &ai_context_rules).await;
    if let Some(ai_context) = &ai_context {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(ai_context.event_summary()),
                ..ActivityEvent::default()
            })
            .await;
    }

    // An image or other encoded data embedded in the brief would only be billed, on every call.
    let seed = omit_embedded_data(&brief);
    if seed.omissions.has_omissions() {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(json!({
                    "message": seed.omissions.describe(),
                    "severity": "Info",
                    "promptOmissions": seed.omissions,
                })),
                ..ActivityEvent::default()
            })
            .await;
    }

    let run_tool_names: HashSet<String> = run_tools
        .iter()
        .map(|tool| tool.definition().name)
        .collect();
    let mut prompt_offered = offered_tools(services.clickhouse.is_some());
    prompt_offered.extend(reach.tools().into_iter().map(str::to_string));
    let mut definitions = reach.definitions();
    if let Some(mcp) = &mcp {
        let mut server_tools = mcp.tools();
        server_tools.retain(|tool| mcp_call_tool.is_none() || tool.name != CALL_MCP_TOOL);
        prompt_offered.extend(server_tools.iter().map(|tool| tool.name.clone()));
        definitions.extend(server_tools);
    }
    for name in &run_tool_names {
        if !prompt_offered.contains(name) {
            prompt_offered.push(name.clone());
        }
    }
    offer_reader(&mut prompt_offered);
    // Its own tools are not the toolbox's.
    let mut offered = prompt_offered.clone();
    offered.retain(|name| !run_tool_names.contains(name));
    let mut system = format!(
        "{}\n\n{}",
        build_run_system_prompt(Utc::now(), &prompt_offered, RunActs::WithItsOwnTools),
        persona
    );
    for instructions in &additional_instructions {
        system.push_str("\n\n");
        system.push_str(instructions);
    }
    let system = with_ai_context(ai_context.as_ref(), system);
    let readers = readers.with_code_repositories(code_repositories);
    let tools = Arc::new(
        EngineTools::new(Arc::clone(activity), &readers, reach, run_shared, mcp)
            .with_run_tools(run_tools),
    );

    let mut context = ProjectLlmCallContext::new(project_id, feature);
    match subject {
        Subject::Incident(id) => context.incident_id = Some(id),
        Subject::Alert(id) => context.alert_id = Some(id),
    }
    context.ai_run_id = Some(run_id);
    context.llm_provider_id = provider.llm_provider_id;
    let llm = Arc::new(ProjectLlmBackend::new(
        Arc::clone(&services.project_llm),
        context,
    ));

    let mut step = AgenticStepRunRequest::new(
        project_id.to_string(),
        feature,
        vec![
            LLMMessage::system(system),
            LLMMessage::user(format!("{question}\n\n{}", seed.text)),
        ],
        ProjectLlmBackend::request_provider_config(),
    );
    step.temperature = Some(0.2);
    step.max_tokens = 4_096;
    step.enable_observability_toolbox = true;
    step.allowed_toolbox_tool_names = Some(offered);
    step.toolbox_definitions = definitions;
    step.inject_observability_instructions = false;
    step.extra_tools = tools.run_tool_definitions();
    // A fix through MCP servers calls any of their tools; what becomes of a change, its toolkit
    // decides.
    if let Some(definition) = mcp_call_tool {
        step.action_tools = vec![definition];
        step.action_gate = Some(Arc::new(ChangesDecidedByTheToolkit));
    }
    step.redact_tool_outputs = true;
    step.redact_output_secrets = true;
    step.run_end = RunEnd::WithAnswer;
    step.is_cancelled = Some(Arc::new(RunTaken {
        pool: pool.clone(),
        attempt,
    }));

    PreparedFixRun { step, tools, llm }
}

async fn complete_and_settle_fix_run<F, Fut>(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    attempt: Attempt,
    activity: &Arc<RunActivity>,
    tools: &EngineTools,
    result: AgenticStepRunResult,
    settle: F,
) -> FixRunEnd
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    // Only the attempt that still holds the run completes it, and only that one settles the fix.
    let completed = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Completed',
               "llmCallCount" = $2,
               "toolCallCount" = $3,
               "totalTokens" = $4,
               "modelName" = NULLIF($5, ''),
               "llmProviderType" = COALESCE(
                   (SELECT call."llmType" FROM "LlmLog" call
                     WHERE call."aiRunId" = $1 AND call."status" = 'Success'
                     ORDER BY call."createdAt" DESC LIMIT 1),
                   "llmProviderType"),
               "completedAt" = now(),
               "lastHeartbeatAt" = now(),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Running' AND COALESCE("attemptCount", 0) = $6
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(i32::try_from(result.llm_call_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(result.tool_call_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(result.total_tokens).unwrap_or(i32::MAX))
    .bind(
        result
            .model_name
            .trim()
            .chars()
            .take(100)
            .collect::<String>(),
    )
    .bind(attempt.number)
    .execute(pool)
    .await;
    match completed {
        Ok(done) if done.rows_affected() > 0 => {}
        Ok(_) => return FixRunEnd::Ended(ATTEMPT_SUPERSEDED.to_string()),
        Err(error) => {
            let error = format!("could not complete the run: {error}");
            attempt.fail(pool, activity, &error, false).await;
            return FixRunEnd::Ended(error);
        }
    }

    // A run a limit stopped says so in its activity, as a warning.
    if let Some(stop_note_text) = result.stop_note_text.as_deref() {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(json!({ "message": stop_note_text, "severity": "Warning" })),
                ..ActivityEvent::default()
            })
            .await;
    }

    // The impact's numbers the persona asks for, and a citation the run never minted, are off
    // the answer before its runner reads it.
    let citations = tools.citations();
    let minted: HashSet<String> = citations
        .iter()
        .map(|citation| citation.id.clone())
        .collect();
    let (answer, _) = take_impact_numbers(result.content.trim());
    let answer = strip_fabricated_citation_markers(answer.trim(), &minted);
    let analysis = (!answer.trim().is_empty() || result.stop_note.is_some()).then(|| {
        build_branded_report(
            answer.trim(),
            result.stop_note.as_deref(),
            &citations,
            result.tool_call_count,
            tools.on_infrastructure(),
            Some(result.model_name.as_str()),
        )
    });
    let ended = FixRunEnd::Completed {
        analysis: analysis.clone(),
        llm_calls: u32::try_from(result.llm_call_count).unwrap_or(u32::MAX),
        tool_calls: u32::try_from(result.tool_call_count).unwrap_or(u32::MAX),
        total_tokens: result.total_tokens,
    };
    let Some(analysis) = analysis else {
        tracing::debug!(%run_id, "AI: a fix's run answered nothing; the sweep over stranded fixes settles its fix.");
        activity
            .emit(ActivityEvent {
                event_type: "RunCompleted",
                ..ActivityEvent::default()
            })
            .await;
        return ended;
    };
    match settle(analysis).await {
        Ok(()) => {
            activity
                .emit(ActivityEvent {
                    event_type: "RunCompleted",
                    ..ActivityEvent::default()
                })
                .await;
        }
        Err(error) => {
            // The run is complete; what failed afterwards says so.
            tracing::error!(%run_id, "AI: a fix's run completed and its fix could not be settled: {error}");
            activity
                .emit(ActivityEvent {
                    event_type: "RunFailed",
                    ..ActivityEvent::default()
                })
                .await;
        }
    }
    ended
}

/// Runs `run`, claimed as `attempt`, and hands what it answered to `settle` once this attempt
/// completed it (`postAnalysis`). One a limit stopped before it could write anything answers
/// with the note of its limit; any other that answered nothing settles nothing: the sweep over
/// stranded fixes does, a few minutes later. A settle that fails leaves the run completed, and
/// its activity says the run failed.
pub(crate) async fn run_fix<F, Fut>(
    services: &QueuedRunServices,
    run: FixRun,
    attempt: Attempt,
    settle: F,
) -> FixRunEnd
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let pool = &services.pool;
    let run_id = run.run_id;
    let project_id = run.project_id;
    let activity = Arc::new(RunActivity::new(
        pool.clone(),
        project_id,
        run_id,
        attempt.first_event,
    ));
    activity
        .emit(ActivityEvent {
            event_type: "RunStarted",
            ..ActivityEvent::default()
        })
        .await;

    let prepared = prepare_fix_step_request(services, run, attempt, &activity).await;

    let heartbeat = attempt.keep_alive(pool.clone());
    let answered = AgenticStepRunner::new(
        Arc::new(EngineLlm {
            activity: Arc::clone(&activity),
            inner: prepared.llm,
        }),
        Arc::clone(&prepared.tools) as Arc<dyn ObservabilityToolExecutor>,
    )
    .with_run_limits_source(Arc::clone(&services.run_limits))
    .with_external_mcp(Arc::clone(&prepared.tools) as Arc<dyn ExternalMcpToolExecutor>)
    .run(&prepared.step)
    .await;
    drop(heartbeat);

    let result = match answered {
        Ok(result) if result.cancelled => return FixRunEnd::Ended(ATTEMPT_SUPERSEDED.to_string()),
        Ok(result) if result.has_ended() => result,
        Ok(result) => {
            let error = result
                .error_message
                .unwrap_or_else(|| "The fix's run produced no answer.".to_string());
            attempt.fail(pool, &activity, &error, false).await;
            return FixRunEnd::Ended(error);
        }
        Err(error) => {
            let error = format!("The fix's run failed: {error}");
            attempt.fail(pool, &activity, &error, false).await;
            return FixRunEnd::Ended(error);
        }
    };

    complete_and_settle_fix_run(
        pool,
        run_id,
        attempt,
        &activity,
        &prepared.tools,
        result,
        settle,
    )
    .await
}

/// Offers a fix's `call_mcp_tool` as a tool that may change something. Every call of it goes on
/// to the run's toolkit, whose change handler decides each change once it knows whether the tool
/// reads only: recorded for a person's approval, or recorded and then made.
#[derive(Debug)]
struct ChangesDecidedByTheToolkit;

#[async_trait]
impl ActionGate for ChangesDecidedByTheToolkit {
    fn is_action(&self, name: &str) -> bool {
        name == CALL_MCP_TOOL
    }

    async fn gate(&self, _call: &mut LLMToolCall, _round: &[LLMToolCall]) -> ActionVerdict {
        ActionVerdict::Run
    }
}

#[cfg(test)]
#[path = "fix_run_tests.rs"]
mod coverage_tests;
