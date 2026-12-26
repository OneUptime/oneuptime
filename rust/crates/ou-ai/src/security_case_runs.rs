//! The runs that are about a security case (Node's `SecurityCaseTriageRunner` and
//! `SecurityCaseResponseRunner`, on `AIInvestigationEngine`): the triage of a new case, and each
//! look OneUptime AI takes while it works one.
//!
//! What such a run reads of its case, what it decides and what it writes on it are
//! `ou-domain-platform`'s, which builds on this crate and which the queue's worker hands the run
//! to. What every run shares is here: which attempt of the run it is, the model with its tools,
//! and its end.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_db_pg::{PgService, ReadAudience};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunResult, AgenticStepRunner, ObservabilityToolExecutor,
    RunEnd,
};
use crate::ai_context::AiContextActivity;
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::command_reach::CommandReach;
use crate::external_mcp::toolkit::{
    McpPurpose, McpRunToolkit, McpServerAllowance, CALL_MCP_TOOL, LIST_MCP_TOOLS,
};
use crate::investigation::{
    investigation_llm_backend, Attempt, QueuedRunServices, RunTaken, ATTEMPT_SUPERSEDED,
};
use crate::investigation_engine::{
    investigation_question, investigation_system_instructions, offered_tools, ActivityEvent,
    EngineLlm, EngineTools, RunActivity, ToolResultReader,
};
use crate::investigation_impact::take_impact_numbers;
use crate::investigation_report::{build_report, InfrastructureCalls, ReportCitation};
use crate::llm::LLMMessage;
use crate::project_llm_backend::ProjectLlmBackend;
use crate::prompt_text::PromptOmissions;
use crate::report_text::with_ai_context;
use crate::run_queue::{Heartbeat, QueuedAiRun};
use crate::run_readers::RunReaders;
use crate::run_shared::offer_reader;

/// What a security case's run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityCaseRunKind {
    /// The first look at a new case, which says what it most likely is.
    Triage,
    /// One look at a case OneUptime AI works.
    Look,
}

/// A claimed run, and the case it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityCaseRun {
    /// `AIRun._id`, whose status is `Running`.
    pub run_id: Uuid,
    /// The project.
    pub project_id: Uuid,
    /// The case.
    pub security_case_id: Uuid,
    /// What the run is.
    pub kind: SecurityCaseRunKind,
}

impl SecurityCaseRun {
    /// `queued`, when it is a security case's.
    pub fn of(queued: &QueuedAiRun) -> Option<Self> {
        let kind = match queued.run_type.as_str() {
            "Investigation" => SecurityCaseRunKind::Triage,
            "SecurityCaseResponse" => SecurityCaseRunKind::Look,
            _ => return None,
        };
        Some(Self {
            run_id: queued.id,
            project_id: queued.project_id,
            security_case_id: queued.security_case_id?,
            kind,
        })
    }
}

/// What a run asks the model about its case.
#[derive(Debug, Clone)]
pub struct CaseQuestion {
    /// The AI Log's label of the run's model calls.
    pub feature: &'static str,
    /// Who the model is, after the instructions every run starts with.
    pub persona: &'static str,
    /// What it is asked.
    pub question: &'static str,
    /// What it starts from: the case, and what is around it.
    pub context: String,
    /// What was left out of the context.
    pub omissions: PromptOmissions,
    /// Who reads what the run writes. Its tools read what all of them may read.
    pub read_for: ReadAudience,
    /// Told each text a tool gives the model.
    pub tool_results: Arc<dyn ToolResultReader>,
}

/// What the model answered, before anything of it is kept.
#[derive(Debug, Clone)]
pub struct CaseAnswer {
    /// Its report, as it wrote it.
    pub analysis: String,
    citations: Vec<ReportCitation>,
    on_infrastructure: InfrastructureCalls,
    result: AgenticStepRunResult,
}

impl CaseAnswer {
    /// The report as people read it (`buildBrandedMarkdown`): `analysis` under `heading`, after
    /// `lead` when there is one, with the evidence it checked and how it was made.
    pub fn report(&self, heading: &str, lead: Option<&str>, analysis: &str) -> String {
        build_report(
            heading,
            lead,
            analysis,
            self.result.stop_note.as_deref(),
            &self.citations,
            self.result.tool_call_count,
            self.on_infrastructure,
            Some(self.result.model_name.as_str()),
        )
    }

    /// What the run's activity says of it at its end.
    pub fn summary(&self) -> Value {
        json!({
            "evidenceCount": self.citations.len(),
            "analysis": self.analysis,
        })
    }
}

/// One attempt at a security case's run.
#[derive(Debug)]
pub struct SecurityCaseAttempt {
    services: QueuedRunServices,
    run: SecurityCaseRun,
    attempt: Attempt,
    activity: Arc<RunActivity>,
    _heartbeat: Heartbeat,
}

/// What a run took, as its record keeps it.
#[derive(Debug, Default)]
struct Spent {
    model_calls: i32,
    /// The tools a model called, or the steps of a case a look went through.
    steps: i32,
    tokens: i32,
    model_name: String,
}

impl SecurityCaseAttempt {
    /// Takes up the claimed `run`, and says in its activity that it started.
    pub async fn begin(services: &QueuedRunServices, run: SecurityCaseRun) -> Result<Self, String> {
        let SecurityCaseRun {
            run_id, project_id, ..
        } = run;
        let pool = &services.pool;
        let attempt = Attempt::load(pool, run_id).await.map_err(|error| {
            tracing::error!(%run_id, "AI: could not read which attempt of a run this is: {error}");
            format!("could not read which attempt of run {run_id} this is: {error}")
        })?;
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
        Ok(Self {
            services: services.clone(),
            run,
            attempt,
            activity,
            _heartbeat: attempt.keep_alive(pool.clone()),
        })
    }

    /// Ends the attempt as failed: the run is queued again when a repeat could fix it, else it is
    /// over (`failOrRequeue`). What no repeat can fix `may_not_be_repeated`. Gives back `error`.
    pub async fn fail(&self, error: String, may_not_be_repeated: bool) -> String {
        self.attempt
            .fail(
                &self.services.pool,
                &self.activity,
                &error,
                may_not_be_repeated,
            )
            .await;
        error
    }

    /// Writes a line of the run's activity.
    async fn say(&self, line: Value) {
        self.activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(line),
                ..ActivityEvent::default()
            })
            .await;
    }

    /// Asks the model `question`, which reads the project with every tool that only reads, held
    /// to the question's readers, `service` reading its records. An attempt that gets no answer
    /// ends here as failed, one whose run is another's by now without a word.
    pub async fn ask(
        &self,
        service: &Arc<PgService>,
        question: CaseQuestion,
    ) -> Result<CaseAnswer, String> {
        let SecurityCaseRun {
            run_id,
            project_id,
            security_case_id,
            ..
        } = self.run;
        let pool = &self.services.pool;
        let ai_context = AiContextActivity::read(pool, project_id, &[]).await;
        if let Some(ai_context) = &ai_context {
            self.say(ai_context.event_summary()).await;
        }
        if question.omissions.has_omissions() {
            self.say(json!({
                "message": question.omissions.describe(),
                "severity": "Info",
                "promptOmissions": question.omissions,
            }))
            .await;
        }

        let mcp = self.mcp_servers().await;
        let mut offered = offered_tools(self.services.clickhouse.is_some());
        if mcp.is_some() {
            offered.extend([LIST_MCP_TOOLS.to_string(), CALL_MCP_TOOL.to_string()]);
        }
        offer_reader(&mut offered);
        let addendum = mcp.as_ref().map(McpRunToolkit::addendum);
        let system = investigation_system_instructions(
            Utc::now(),
            &offered,
            question.persona,
            addendum.as_deref(),
        );
        let system = with_ai_context(ai_context.as_ref(), system);
        let clickhouse = self.services.clickhouse.as_ref();
        let readers = RunReaders::known(pool, Some(service), clickhouse, question.read_for);
        // Nobody asked for the run: it runs no command on a cluster or a host.
        let reach = CommandReach::on(Vec::new(), Vec::new());
        let activity = Arc::clone(&self.activity);
        let tools = Arc::new(
            EngineTools::new(activity, &readers, reach, Arc::default(), mcp)
                .with_result_reader(question.tool_results),
        );
        let mut step = AgenticStepRunRequest::new(
            project_id.to_string(),
            question.feature,
            vec![
                LLMMessage::system(system),
                LLMMessage::user(investigation_question(
                    Some(question.question),
                    &question.context,
                )),
            ],
            ProjectLlmBackend::request_provider_config(),
        );
        step.temperature = Some(0.2);
        step.max_tokens = 4_096;
        step.enable_observability_toolbox = true;
        step.allowed_toolbox_tool_names = Some(offered);
        step.inject_observability_instructions = false;
        step.run_end = RunEnd::WithAnswer;
        // A security case has no lane of its own: its runs keep to the project's limits.
        step.run_limits = Some(
            self.services
                .run_limits
                .read(&project_id.to_string(), None)
                .await,
        );
        step.is_cancelled = Some(Arc::new(RunTaken {
            pool: pool.clone(),
            attempt: self.attempt,
        }));
        let llm = investigation_llm_backend(
            Arc::clone(&self.services.project_llm),
            project_id,
            "security_case",
            security_case_id,
            run_id,
            None,
            None,
        );
        let answered = AgenticStepRunner::new(
            Arc::new(EngineLlm {
                activity: Arc::clone(&self.activity),
                inner: llm,
            }),
            Arc::clone(&tools) as Arc<dyn ObservabilityToolExecutor>,
        )
        .with_run_limits_source(Arc::clone(&self.services.run_limits))
        .run(&step)
        .await;
        let result = match answered {
            Ok(result) if result.cancelled => return Err(ATTEMPT_SUPERSEDED.to_string()),
            // One that wrote nothing is tried again, unless a limit stopped it: its note stands
            // then.
            Ok(result)
                if result.stop_reason.is_some()
                    || (result.success && !result.content.trim().is_empty()) =>
            {
                result
            }
            Ok(result) => {
                let error = result
                    .error_message
                    .unwrap_or_else(|| "Investigation produced no analysis text.".to_string());
                return Err(self.fail(error, false).await);
            }
            Err(error) => {
                return Err(self
                    .fail(format!("Investigation failed: {error}"), false)
                    .await);
            }
        };
        // Numbers for an incident's card, and a citation the run never minted, are no part of it.
        let citations = tools.citations();
        let minted: HashSet<String> = citations
            .iter()
            .map(|citation| citation.id.clone())
            .collect();
        let (analysis, _) = take_impact_numbers(result.content.trim());
        Ok(CaseAnswer {
            analysis: strip_fabricated_citation_markers(&analysis, &minted),
            citations,
            on_infrastructure: tools.on_infrastructure(),
            result,
        })
    }

    /// The project's MCP servers, every one that is on, their tools that only read
    /// (`McpInvestigationTools.forSecurityCase`). A failure leaves the run every other tool.
    async fn mcp_servers(&self) -> Option<McpRunToolkit> {
        let access = self.services.external_mcp.clone()?;
        McpRunToolkit::for_run(
            access,
            self.run.project_id,
            &McpServerAllowance::Every,
            McpPurpose::Investigation,
        )
        .await
        .unwrap_or_else(|error| {
            tracing::error!(run_id = %self.run.run_id, "AI: could not offer the project's external MCP servers; the run goes on without them: {error}");
            None
        })
    }

    /// Completes the run with `answer` at `at`, in the transaction that writes what came of it:
    /// `false` when the run is another attempt's by now, which writes nothing.
    pub async fn complete(
        &self,
        transaction: &mut PgConnection,
        answer: &CaseAnswer,
        at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let count = |count: u64| i32::try_from(count).unwrap_or(i32::MAX);
        let result = &answer.result;
        let spent = Spent {
            model_calls: count(result.llm_call_count),
            steps: count(result.tool_call_count),
            tokens: count(result.total_tokens),
            model_name: result.model_name.trim().chars().take(100).collect(),
        };
        self.complete_having(transaction, &spent, at).await
    }

    /// Completes a look, which asked no model, at `at`, having gone through `steps` steps of the
    /// case: `false` as in [`Self::complete`].
    pub async fn complete_look(
        &self,
        connection: &mut PgConnection,
        steps: i32,
        at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let spent = Spent {
            steps,
            ..Spent::default()
        };
        self.complete_having(connection, &spent, at).await
    }

    async fn complete_having(
        &self,
        connection: &mut PgConnection,
        spent: &Spent,
        at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let completed = sqlx::query(
            r#"UPDATE "AIRun"
                  SET "status" = 'Completed',
                      "llmCallCount" = $2,
                      "toolCallCount" = $3,
                      "totalTokens" = $4,
                      "modelName" = NULLIF($5, ''),
                      "completedAt" = $6,
                      "lastHeartbeatAt" = $6,
                      "updatedAt" = $6,
                      "version" = "version" + 1
                WHERE "_id" = $1 AND "status" = 'Running' AND COALESCE("attemptCount", 0) = $7
                  AND "deletedAt" IS NULL"#,
        )
        .bind(self.run.run_id)
        .bind(spent.model_calls)
        .bind(spent.steps)
        .bind(spent.tokens)
        .bind(&spent.model_name)
        .bind(at)
        .bind(self.attempt.number)
        .execute(connection)
        .await?;
        Ok(completed.rows_affected() == 1)
    }

    /// What a run says that is another attempt's by now.
    pub fn superseded() -> String {
        ATTEMPT_SUPERSEDED.to_string()
    }

    /// Says in the activity of a run that has completed that a limit stopped it, when one did:
    /// which, and where to change it.
    pub async fn say_what_stopped(&self, answer: &CaseAnswer) {
        if let Some(note) = answer.result.stop_note_text.as_deref() {
            self.say(json!({ "message": note, "severity": "Warning" }))
                .await;
        }
    }

    /// Closes the activity of a run that has completed, once what follows from it is done:
    /// `summary` says what it came to.
    pub async fn finish(self, summary: Value) {
        self.activity
            .emit(ActivityEvent {
                event_type: "RunCompleted",
                result_summary: Some(summary),
                ..ActivityEvent::default()
            })
            .await;
    }
}
