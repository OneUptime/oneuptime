//! OneUptime AI's code fixes (Node's `Utils/AI/CodeFix`): the AI runs an external agent, a
//! Runner, claims over HTTP and works in a code repository, and what follows from them.
//!
//! One module per Node file, named after it:
//! - [`types`]: the code task types of Node's `Types/AI` only code tasks read.
//! - [`auto_retry`]: an attempt that failed for a passing reason, queued again by itself
//!   (`CodeFixAutoRetry`).
//! - [`automatic_pull_requests`]: when OneUptime AI opens a pull request on its own for an
//!   incident or an alert (`Types/AI/AutomaticFixPullRequests`).
//! - [`fix_from_incident`]: the fix pull request of an incident's or alert's investigation,
//!   asked by a person or opened on its own, and what its card says of it
//!   (`FixFromIncidentTaskTrigger`).
//! - [`lessons`]: what OneUptime remembers of a repository - the lessons its pull requests
//!   taught, and the brief a coding agent is told of them (`CodeRepositoryLessonStore`,
//!   `CodeAgentMemoryContextBuilder`).
//! - [`instrumentation_fix`]: the instrumentation fix OneUptime AI opens on its own when an
//!   investigation of an incident or an alert ends inconclusive (`InstrumentationTaskTrigger`).
//! - [`fix_performance`]: a trace's performance fix, and what the trace page offers of it
//!   (`FixPerformanceTaskTrigger`, `TracePerformanceFixSuggestion`), grounded in
//!   [`span_tree`]: the performance patterns of a trace's spans (`SpanTreeAnalyzer`).
//! - [`agent_completion`]: the limits a coding agent's model calls are held to, and told
//!   with each answer (`CodeFixAgentCompletion`); [`agent_telemetry`]: the production telemetry
//!   calls the server reads for the agent's run, counted and held to the same limits
//!   (`CodeAgentTelemetry`), backed by [`agent_telemetry_tools`] (`CodeAgentTelemetryTools`) and
//!   [`telemetry_scope`] (`CodeAgentTelemetryScope`).
//! - [`pull_request_opener`]: a fix's pull request, opened by OneUptime on the repository's
//!   host (`CodeFixPullRequestOpener`).
//! - [`ci_repair`]: the failing CI of one of its pull requests, repaired on its own
//!   (`CiFailureAutoRepair`), and [`ci_log`]: what CI printed, made fit to keep and to show a
//!   model (`CiFailureLogSanitizer`).
//! - [`code_host_run_reply`]: how a run started from a comment on GitLab, Forgejo or Gitea
//!   answers its conversation when it ends.
//! - [`exception_fix`]: OneUptime AI put to work on an exception, from its page
//!   (`TelemetryExceptionService.createCodeFixRunForException`).
//! - [`fix_production`]: whether a merged fix did, in production, what it was opened for
//!   (`FixProductionVerifier` and the modules it reads with).
//! - [`fix_pull_request_read`]: what was read of one of its pull requests on its host,
//!   written to its row with what follows from it (`FixPullRequestRead`).
//! - [`github_deliveries`]: whether GitHub's webhooks reach this server
//!   (`GitHubPullRequestDeliveries`, `GitHubCheckSuiteDeliveries`).
//! - [`github_review`]: an AI review posted on the run's own pull request
//!   (`AIAgentGitHubAPI`'s `post-github-review`).
//! - [`github_run_reply`]: how a run started from GitHub answers its thread when it ends
//!   (`GitHubRunReply`).
//! - [`github_run_outcome_sweep`]: the sweep of `AIAgent:ReportGitHubRunOutcomes` that
//!   delivers those answers (`GitHubRunOutcomeSweep`).
//! - [`live`]: a run's change announced to its open pages as it happens (`CodeTaskLive`).
//! - [`on_its_way`]: one fix at a time of the same problem (`CodeFixOnItsWay`), and
//!   [`fix_budget`]: the day's limits of incidents' and alerts' fixes (`FixRunBudget`).
//! - [`profile_evidence`]: what a continuous profile says about one function of a service, as
//!   evidence (`ProfileEvidence`, `ProfileTypes`, `ProfileHotspot`), and [`profile_fix`]: the
//!   Profiler's "Fix with AI" on a slow function, and what its panel offers of it
//!   (`ProfileFixTaskTrigger`).
//! - [`pull_request_record`]: a pull request a worker opened itself, recorded on its run
//!   once (`CodeFixPullRequestRecord`).
//! - [`pull_request_sync`]: AI pull requests followed on their hosts until they are merged or
//!   closed (`AIAgent:SyncPullRequestStates`, `FixPullRequestRead`).
//! - [`reviewers`]: the code owners of what a fix changes, asked to review its pull request
//!   (`CodeOwnersResolver`).
//! - [`rule_notes`]: the notes of the AI rules that started a fix, read by its coding agent.
//! - [`run_outcome`]: what a worker says a run's turn ended with, read and held to a length
//!   (`CodeTaskOutcomeReader`).
//! - `task_number`: the number a code task is cited by
//!   (`ProjectService.incrementAndGetAIRunCounter`).
//! - [`runner_token`]: what a Runner is handed to work in a repository, and with which
//!   token (`CodeHostRunnerToken`, and `AIAgentDataAPI.getGitHubRunnerTokenScope`).
//! - [`start_gate`]: whether a fix a person asks for outside Code could do its work now, and
//!   in which repository (`CodeFixStartGate`, `CodeFixPersonRepository`).
//! - [`subject_run`]: what the fixes of something other than an exception share, queued
//!   (`SubjectCodeFixRun`, `CodeFixRunRepository`).
//! - [`subject_task_details`]: what a Runner is told of such a fix when it starts
//!   (`AIAgentDataAPI`'s `get-instrumentation-task-details`).
//! - [`suggested_fixes`]: what the fixes OneUptime AI offers outside Code read.
//! - [`suggestion`]: what a page offers of a fix (`CodeFixSuggestion`, `SuggestionOffer`).
//! - [`telemetry_ai_fix`]: what every telemetry lane's "Fix with AI" shares
//!   (`TelemetryAiFix`, `TelemetryAiFixSuggestion`); [`request_insight_fix`]: the planner of the
//!   lanes whose fixes are Code requests, the Traces lane's ([`trace_insight_fix`],
//!   `TraceInsightFix`), the Logs lane's ([`log_insight_fix`], `LogInsightFix`) and the Metrics
//!   lane's ([`metric_insight_fix`], `MetricInsightFix`); and the Exceptions lane's
//!   ([`exception_insight_fix`], `ExceptionInsightFix`).
//! - [`telemetry_improvement`]: a service's logging or tracing improved, and what its page
//!   offers of it (`TelemetryImprovementTaskTrigger`).
//! - [`telemetry_ai_routing`]: the pull requests OneUptime AI opens on its own for what a
//!   telemetry product's AI found, as the product's AI rules say (`TelemetryAiRouting`), and
//!   [`insight_fix_routing`]: those it opens for what AI Insights itself finds
//!   (`InsightFixRouting`).

pub mod agent_completion;
pub mod agent_telemetry;
pub mod agent_telemetry_tools;
pub mod auto_retry;
pub mod automatic_pull_requests;
pub mod ci_log;
pub mod ci_repair;
pub mod code_host_run_reply;
pub(crate) mod data_security_fix;
pub mod exception_fix;
pub mod exception_insight_fix;
pub mod fix_budget;
pub mod fix_from_incident;
pub mod fix_performance;
pub mod fix_production;
pub mod fix_pull_request_read;
pub mod github_deliveries;
pub mod github_review;
pub mod github_run_outcome_sweep;
pub mod github_run_reply;
pub mod insight_fix_routing;
pub mod instrumentation_fix;
pub mod lessons;
pub mod live;
pub mod log_insight_fix;
pub mod metric_insight_fix;
pub mod on_its_way;
pub mod profile_evidence;
pub mod profile_fix;
pub mod pull_request_opener;
pub mod pull_request_record;
pub mod pull_request_sync;
pub mod request_insight_fix;
pub mod reviewers;
pub mod rule_notes;
pub mod run_outcome;
pub mod runner_token;
pub mod span_tree;
pub mod start_gate;
pub mod subject_run;
pub mod subject_task_details;
pub mod suggested_fixes;
pub mod suggestion;
pub(crate) mod task_number;
pub mod telemetry_ai_fix;
pub mod telemetry_ai_routing;
pub mod telemetry_improvement;
pub mod telemetry_scope;
pub mod trace_insight_fix;
pub mod types;
