//! Hooks for `RunnerJob` (Node's `RunnerJobService`).
//!
//! - On read and count: holds non-root, non-master-admin callers to the jobs whose runbook run,
//!   fix and AI run they may read (`applyPrivacyFilters`), in the query, so every job of the
//!   project is judged. A call of an external MCP server that names no AI run is read by
//!   OneUptime alone.
//! - On create success: publishes a `runner-job:pending` Valkey hint for the target scope
//!   (`global`, `runner:<id>`, `k8s-agent:<id>`, `resource-agent:<id>`).

use crate::deps::HookCache;
use crate::js;
use crate::runner::notify_runner_job_pending;
use async_trait::async_trait;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::record_privacy::{seen_conditions, should_bypass_record_privacy};
use ou_db_pg::{
    CountBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind, PgRow,
    ScopePredicate,
};
use serde_json::Value;
use std::sync::Arc;

/// Model hooks for `RunnerJob`.
#[derive(Clone, Default)]
pub struct RunnerJobHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for RunnerJobHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerJobHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl RunnerJobHooks {
    /// Creates `RunnerJobHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }
}

fn opt_id(row: &PgRow, col: &str) -> Option<String> {
    row.get(col)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

/// The records a job is a part of besides its AI run (Node's `RUNNER_JOB_READ_THROUGH`): a step
/// of a runbook run, or of a fix, each itself a part of the incident or alert it is about.
const RUNNER_JOB_READ_THROUGH: [(&str, &str); 2] = [
    ("runbookExecutionId", "RunbookExecution"),
    ("autoRemediationSuggestionId", "AutoRemediationSuggestion"),
];

/// The AI run a job ran a command for (Node's `RUNNER_JOB_AI_RUN_KEY`).
const RUNNER_JOB_AI_RUN_KEY: &str = "aiRunId";

/// The step type of a job that sends a call to an external MCP server (`RunbookStepType`).
const MCP_PROXY_STEP_TYPE: &str = "McpProxy";

/// What a read or count of jobs by `props` is held to (Node's
/// `RunnerJobService.applyPrivacyFilters`), in the query itself, so every job of the project
/// is judged however many there are:
/// - a job of a runbook run or of a fix only for whoever sees that run or fix: it names none,
///   or one that is still there and about no private incident or alert they do not see
///   (`PrivateRecordReadFilter.applyToPartKeys`);
/// - a job of an AI run only for whoever may read the run (`AIRunOutputReadFilter
///   .applyToRunKey`): another person's chat's is theirs alone;
/// - a call of an external MCP server only when it names the AI run it was made for, a server
///   admin's reads included: it holds what was asked and answered, and one that names no run (a
///   test of the connection, an answer in a chat app, one stored before jobs named it) does not
///   say who may read that.
///
/// Nothing else for a server admin, and nothing for OneUptime itself, whose reads - the Runners'
/// claims, the AI pages' summaries - are not narrowed.
fn runner_job_privacy(props: &InteractionProps) -> Vec<ScopePredicate> {
    if props.is_root {
        return Vec::new();
    }
    let mut narrowed = vec![ScopePredicate::AiRun(AiRunCondition::NamesRunOfKind {
        column: RUNNER_JOB_AI_RUN_KEY.to_string(),
        kind_column: "stepType".to_string(),
        kind: MCP_PROXY_STEP_TYPE.to_string(),
    })];
    if props.is_master_admin {
        return narrowed;
    }
    if !should_bypass_record_privacy(props) {
        for (column, part) in RUNNER_JOB_READ_THROUGH {
            narrowed.push(ScopePredicate::Or(vec![
                ScopePredicate::AllColumnsNull(vec![column.to_string()]),
                ScopePredicate::ParentReadable {
                    child_fk_column: column.to_string(),
                    parent_table: part.to_string(),
                    parent_predicates: seen_conditions(part, props),
                },
            ]));
        }
    }
    narrowed.push(ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
        column: RUNNER_JOB_AI_RUN_KEY.to_string(),
        reader: AiRunReader::of(props),
    }));
    narrowed
}

#[async_trait]
impl ModelHooks for RunnerJobHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let narrowed = runner_job_privacy(&find_by.props);
        find_by.narrowed_by.extend(narrowed);
        Ok(OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        _ctx: HookContext<'_>,
        mut count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let narrowed = runner_job_privacy(&count_by.props);
        count_by.narrowed_by.extend(narrowed);
        Ok(count_by)
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(cache) = self.cache.as_deref() {
            if created
                .get("runsOnGlobalRunner")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                notify_runner_job_pending(cache, "global").await;
            }
            if let Some(id) = opt_id(&created, "targetAgentId") {
                notify_runner_job_pending(cache, &format!("runner:{id}")).await;
            }
            if let Some(id) = opt_id(&created, "targetKubernetesAiAgentId") {
                notify_runner_job_pending(cache, &format!("k8s-agent:{id}")).await;
            }
            if let Some(id) = opt_id(&created, "targetResourceAiAgentId") {
                notify_runner_job_pending(cache, &format!("resource-agent:{id}")).await;
            }
        }
        Ok(created)
    }
}
