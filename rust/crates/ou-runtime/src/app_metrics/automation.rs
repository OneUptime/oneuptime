//! Workflows, runbooks, the runner and AI, as AppMetrics.ts defines them: each run and step,
//! each call to an AI model and the tokens it used, and each tool OneUptime AI and its MCP
//! server ran.

use super::{
    counter, histogram, up_down_counter, Metric, GEN_AI_DURATION_BUCKETS_IN_MS,
    HTTP_DURATION_BUCKETS_IN_MS, WORKER_JOB_DURATION_BUCKETS_IN_MS,
};

/// Which workflow ran is only said where an operator asks for it, with
/// `OPENTELEMETRY_WORKFLOW_ATTRIBUTES`.
const RUN: &[&str] = &["outcome", "mode", "workflow.id", "workflow.name"];
const COMPONENT: &[&str] = &["workflow.component.id", "outcome"];
const STEP: &[&str] = &["runbook.step.type", "outcome"];
const RUNNER_JOB: &[&str] = &["job.kind", "job.subtype", "outcome"];
const GEN_AI: &[&str] = &[
    "gen_ai.provider.name",
    "gen_ai.request.model",
    "gen_ai.operation.name",
    "outcome",
];
const AI_TOOL: &[&str] = &["ai.tool.name", "outcome"];
const MCP_TOOL: &[&str] = &["mcp.tool.name", "outcome"];

pub static WORKFLOW_RUN_COUNT: Metric = counter(
    "oneuptime.workflow.run.count",
    "1",
    RUN,
    "Number of workflow executions completed, partitioned by outcome and execution mode.",
);
pub static WORKFLOW_RUN_DURATION: Metric = histogram(
    "oneuptime.workflow.run.duration",
    "ms",
    RUN,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of workflow executions.",
);
pub static WORKFLOW_COMPONENT_COUNT: Metric = counter(
    "oneuptime.workflow.component.count",
    "1",
    COMPONENT,
    "Number of workflow components executed, partitioned by component id and outcome.",
);
pub static WORKFLOW_COMPONENT_DURATION: Metric = histogram(
    "oneuptime.workflow.component.duration",
    "ms",
    COMPONENT,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of individual workflow component executions.",
);
pub static RUNBOOK_EXECUTION_COUNT: Metric = counter(
    "oneuptime.runbook.execution.count",
    "1",
    &["outcome"],
    "Number of runbook executions processed, partitioned by outcome.",
);
pub static RUNBOOK_EXECUTION_DURATION: Metric = histogram(
    "oneuptime.runbook.execution.duration",
    "ms",
    &["outcome"],
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of runbook execution passes.",
);
pub static RUNBOOK_STEP_COUNT: Metric = counter(
    "oneuptime.runbook.step.count",
    "1",
    STEP,
    "Number of runbook steps executed, partitioned by step type and outcome.",
);
pub static RUNBOOK_STEP_DURATION: Metric = histogram(
    "oneuptime.runbook.step.duration",
    "ms",
    STEP,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of individual runbook step executions.",
);
pub static RUNNER_JOB_COUNT: Metric = counter(
    "oneuptime.runner.job.count",
    "1",
    RUNNER_JOB,
    "Number of jobs executed by the OneUptime Runner, partitioned by kind (runbook or code_fix), subtype, and outcome.",
);
pub static RUNNER_JOB_DURATION: Metric = histogram(
    "oneuptime.runner.job.duration",
    "ms",
    RUNNER_JOB,
    WORKER_JOB_DURATION_BUCKETS_IN_MS,
    "Duration of jobs executed by the OneUptime Runner.",
);
pub static RUNNER_JOB_ACTIVE: Metric = up_down_counter(
    "oneuptime.runner.job.active",
    "1",
    &["job.kind"],
    "Number of jobs currently executing on this OneUptime Runner, partitioned by kind.",
);
pub static GEN_AI_OPERATION_COUNT: Metric = counter(
    "gen_ai.client.operation.count",
    "1",
    GEN_AI,
    "Number of LLM / GenAI client calls made by OneUptime, partitioned by provider, model, operation, and outcome.",
);
pub static GEN_AI_OPERATION_DURATION: Metric = histogram(
    "gen_ai.client.operation.duration",
    "ms",
    GEN_AI,
    GEN_AI_DURATION_BUCKETS_IN_MS,
    "Duration of LLM / GenAI client calls made by OneUptime.",
);
pub static GEN_AI_TOKEN_USAGE: Metric = counter(
    "gen_ai.client.token.usage",
    "1",
    &[
        "gen_ai.provider.name",
        "gen_ai.request.model",
        "gen_ai.token.type",
    ],
    "Number of tokens consumed by OneUptime LLM calls, partitioned by provider, model, and token type (input, output, cache_read, cache_creation).",
);
pub static AI_TOOL_CALL_COUNT: Metric = counter(
    "oneuptime.ai.tool.call.count",
    "1",
    AI_TOOL,
    "Number of AI chat agent tool executions, partitioned by tool name and outcome.",
);
pub static AI_TOOL_CALL_DURATION: Metric = histogram(
    "oneuptime.ai.tool.call.duration",
    "ms",
    AI_TOOL,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of AI chat agent tool executions.",
);
pub static MCP_TOOL_CALL_COUNT: Metric = counter(
    "oneuptime.mcp.tool.call.count",
    "1",
    MCP_TOOL,
    "Number of MCP tool calls handled, partitioned by tool name and outcome.",
);
pub static MCP_TOOL_CALL_DURATION: Metric = histogram(
    "oneuptime.mcp.tool.call.duration",
    "ms",
    MCP_TOOL,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of MCP tool call executions.",
);

/// Every metric of the page's workflows, runbooks, runner and AI table, in its order.
#[cfg(test)]
pub static ALL: [&Metric; 18] = [
    &WORKFLOW_RUN_COUNT,
    &WORKFLOW_RUN_DURATION,
    &WORKFLOW_COMPONENT_COUNT,
    &WORKFLOW_COMPONENT_DURATION,
    &RUNBOOK_EXECUTION_COUNT,
    &RUNBOOK_EXECUTION_DURATION,
    &RUNBOOK_STEP_COUNT,
    &RUNBOOK_STEP_DURATION,
    &RUNNER_JOB_COUNT,
    &RUNNER_JOB_DURATION,
    &RUNNER_JOB_ACTIVE,
    &GEN_AI_OPERATION_COUNT,
    &GEN_AI_OPERATION_DURATION,
    &GEN_AI_TOKEN_USAGE,
    &AI_TOOL_CALL_COUNT,
    &AI_TOOL_CALL_DURATION,
    &MCP_TOOL_CALL_COUNT,
    &MCP_TOOL_CALL_DURATION,
];

/// Kind of job executed by the OneUptime Runner (`job.kind` on `oneuptime.runner.job.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerJobKind {
    /// A runbook or AI command step (`runbook`).
    Runbook,
    /// An AI code-fix task (`code_fix`).
    CodeFix,
}

impl RunnerJobKind {
    /// The job kind as Node's Runner records it (`job.kind`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Runbook => "runbook",
            Self::CodeFix => "code_fix",
        }
    }
}

/// RAII guard incrementing `oneuptime.runner.job.active` by `+1` on start and `-1` on drop
/// so active runner job counts stay balanced even on early return or error.
#[derive(Debug)]
pub struct RunnerJobActiveGuard {
    kind: RunnerJobKind,
}

impl Drop for RunnerJobActiveGuard {
    fn drop(&mut self) {
        RUNNER_JOB_ACTIVE.add(-1.0, &[("job.kind", self.kind.as_str())]);
    }
}

/// Marks one runner job of `kind` as active in `oneuptime.runner.job.active` until the
/// returned guard is dropped (Node's `AppMetrics.getRunnerJobsActive()`).
pub fn start_runner_job(kind: RunnerJobKind) -> RunnerJobActiveGuard {
    RUNNER_JOB_ACTIVE.add(1.0, &[("job.kind", kind.as_str())]);
    RunnerJobActiveGuard { kind }
}

/// Records one finished runner job in `oneuptime.runner.job.count` and
/// `oneuptime.runner.job.duration` (`RunbookExecutor.ts` / `PollCodeFixWork.ts`).
pub fn record_runner_job(kind: RunnerJobKind, subtype: &str, outcome: &str, duration_ms: f64) {
    let subtype = bounded_name(subtype);
    let outcome = bounded_name(outcome);
    record(
        &RUNNER_JOB_COUNT,
        &RUNNER_JOB_DURATION,
        duration_ms,
        &[
            ("job.kind", kind.as_str()),
            ("job.subtype", &subtype),
            ("outcome", &outcome),
        ],
    );
}

/// The name a value is counted under, as Node cut it: at most 64 characters, `unknown` for
/// none.
pub fn bounded_name(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "unknown".to_string();
    }
    name.chars().take(64).collect()
}

/// Counts and times a run or a call: `count` once and `duration` by `duration_ms`, under
/// `attributes`.
pub fn record(
    count: &'static Metric,
    duration: &'static Metric,
    duration_ms: f64,
    attributes: &[(&str, &str)],
) {
    count.add(1.0, attributes);
    duration.record(duration_ms.max(0.0), attributes);
}
