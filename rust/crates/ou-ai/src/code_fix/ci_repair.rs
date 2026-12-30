//! The failing CI of one of OneUptime AI's own pull requests, repaired on its own (Node's
//! `CiFailureAutoRepair`): a failed check or workflow run GitHub says of one - or the sweep
//! that follows them finds, on any host - queues a revision of the pull request, on its own
//! branch, told what failed.
//!
//! What lets one start, each decided before anything is read from the host ([`decide`]): the
//! project has AI on and asked for automatic fixes, or the pull request was asked for on
//! GitHub; the repository takes fixes and, on GitHub, its commands; the pull request is open,
//! with a branch of its own; it is no regression test, whose CI is meant to fail; people do not
//! hold its kind of fix below Level 2, where the CI is theirs; it had fewer than
//! [`MAX_CI_REPAIR_ATTEMPTS`] repairs, none for this commit, and nothing works on it now; and the
//! day's limits leave room.
//!
//! One failing build sends many webhooks - one for each job, one for the workflow: a lock every
//! replica shares lets the first read the host, and the run is written under the conversation's
//! own lock, where what decides it is read again.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_cache::AtomicCacheBackend;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::failing_checks::{FailingChecks, FailingChecksAsk};
use ou_code_host::github::app::{slugify_app_name, GitHubApp};
use ou_code_host::hosts::failing_ci::HostFailingCi;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::pull_request_state::PullRequestState;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::ci_log::{
    failure_summary, redact_ci_text, redacted_log_tail, CiFailureSection,
    CI_FAILURE_SUMMARY_MAX_CHARS, CI_LOG_TAIL_MAX_CHARS, CI_LOG_TAIL_MAX_LINES,
};
use super::fix_budget::{budget_refusal, FixLane};
use super::pull_request_opener::CodeHosts;
use super::rule_notes;
use super::task_number::next_task_number;
use crate::closed_loop::held_levels::leaves_ci_to_people;
use crate::code_task::present::{js_trim, utf16_prefix};
use crate::pipelines::{ClosedLoopEventNotification, ClosedLoopEventPublisher};
use crate::service::AiService;
use crate::store::{AiPipelineStore, AppendRunEventInput, PgAiPipelinesStore};
use crate::AiError;

/// The most repairs one pull request gets (`MAX_CI_REPAIR_ATTEMPTS`).
pub const MAX_CI_REPAIR_ATTEMPTS: i64 = 2;

/// How long one failing commit's webhooks are held to one read of the host
/// (`CI_REPAIR_LOCK_TTL_SECONDS`).
const LOCK_LIFETIME: Duration = Duration::from_secs(120);

/// The most pull requests one webhook is looked for in: more than any names.
const MAX_CANDIDATES: i64 = 100;

/// How many pull requests a webhook's check lists are read (`MAX_PULL_REQUESTS_ON_CHECK`).
const MAX_PULL_REQUESTS_ON_CHECK: usize = 10;

/// What became of a failing CI (`CiFailureAutoRepairOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiRepairOutcome {
    /// A repair is queued.
    Enqueued,
    /// The check did not fail.
    NotFailing,
    /// OneUptime's own check.
    SelfCheckIgnored,
    /// No open pull request of OneUptime AI's.
    NoMatchingPullRequest,
    /// The project has AI switched off.
    ProjectAiDisabled,
    /// The repository takes no fixes, or no commands.
    RepositoryDisabled,
    /// The project asked for no automatic fixes.
    NotOptedIn,
    /// It is merged or closed.
    PullRequestNotOpen,
    /// The pull request was not authored by OneUptime AI.
    NotOneUptimeAuthored,
    /// It has no branch a repair can be pushed to.
    MissingHeadBranch,
    /// A regression test, whose CI is meant to fail.
    ExpectedFailureTaskType,
    /// People hold its kind of fix at a level whose CI they repair themselves.
    LeftToPeople,
    /// It had every repair it gets.
    MaxAttemptsReached,
    /// Something works on it now.
    ActiveRepairExists,
    /// This commit had its repair.
    AlreadyAttemptedCommit,
    /// The day's limit is reached.
    DailyBudgetExceeded,
}

impl CiRepairOutcome {
    /// The outcome, as the webhook's answer and the logs name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enqueued => "ci-repair-enqueued",
            Self::NotFailing => "ci-repair-not-failing",
            Self::SelfCheckIgnored => "ci-repair-self-check-ignored",
            Self::NoMatchingPullRequest => "ci-repair-no-matching-pr",
            Self::ProjectAiDisabled => "ci-repair-project-ai-disabled",
            Self::RepositoryDisabled => "ci-repair-repository-disabled",
            Self::NotOptedIn => "ci-repair-not-opted-in",
            Self::PullRequestNotOpen => "ci-repair-pr-not-open",
            Self::NotOneUptimeAuthored => "ci-repair-not-oneuptime-authored",
            Self::MissingHeadBranch => "ci-repair-missing-head-branch",
            Self::ExpectedFailureTaskType => "ci-repair-expected-failure-task-type",
            Self::LeftToPeople => "ci-repair-left-to-people",
            Self::MaxAttemptsReached => "ci-repair-max-attempts-reached",
            Self::ActiveRepairExists => "ci-repair-active-run-exists",
            Self::AlreadyAttemptedCommit => "ci-repair-already-attempted-commit",
            Self::DailyBudgetExceeded => "ci-repair-daily-budget-exceeded",
        }
    }
}

/// What became of one pull request: a run, when a repair was queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CiRepairResult {
    /// What became of it.
    pub outcome: CiRepairOutcome,
    /// The repair's run.
    pub ai_run_id: Option<Uuid>,
}

impl CiRepairResult {
    fn not(outcome: CiRepairOutcome) -> Self {
        Self {
            outcome,
            ai_run_id: None,
        }
    }
}

/// How a failing CI was found (`CiFailureRepairTriggerSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckEvent {
    /// GitHub's `check_run`.
    CheckRun,
    /// GitHub's `workflow_run`.
    WorkflowRun,
}

/// A completed, failing check GitHub's webhook says of (`GitHubWebhookCheckFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFailure {
    event: CheckEvent,
    name: String,
    head_sha: String,
    head_branch: Option<String>,
    run_id: Option<i64>,
    app_slug: Option<String>,
    output_title: Option<String>,
    output_summary: Option<String>,
    output_text: Option<String>,
    pull_request_numbers: Vec<i64>,
}

fn said(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn is_commit_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The pull requests a check lists whose head is its commit (`readPullRequestNumbers`).
fn listed_pull_requests(listed: Option<&Value>, head_sha: &str) -> Vec<i64> {
    let mut numbers: Vec<i64> = Vec::new();
    for pull_request in listed.and_then(Value::as_array).into_iter().flatten() {
        let is_of_this_commit = pull_request
            .pointer("/head/sha")
            .and_then(Value::as_str)
            .is_none_or(|sha| sha.eq_ignore_ascii_case(head_sha));
        let number = pull_request
            .get("number")
            .and_then(Value::as_i64)
            .filter(|number| *number > 0 && is_of_this_commit);
        if let Some(number) = number.filter(|number| !numbers.contains(number)) {
            numbers.push(number);
        }
        if numbers.len() >= MAX_PULL_REQUESTS_ON_CHECK {
            break;
        }
    }
    numbers
}

impl CheckFailure {
    /// The failure a `check_run` or `workflow_run` webhook says of, or none
    /// (`getCheckRunFailure`, `getWorkflowRunFailure`): only one that completed as a
    /// `failure`. A cancelled run is one a newer commit replaced; a skipped or neutral one is
    /// no failure of the code.
    pub fn read(event: CheckEvent, payload: &Value) -> Option<Self> {
        if payload.get("action").and_then(Value::as_str) != Some("completed") {
            return None;
        }
        let check = payload.get(match event {
            CheckEvent::CheckRun => "check_run",
            CheckEvent::WorkflowRun => "workflow_run",
        })?;
        let is_completed = check
            .get("status")
            .and_then(Value::as_str)
            .is_none_or(|status| status.is_empty() || status.eq_ignore_ascii_case("completed"));
        let is_failure = check
            .get("conclusion")
            .and_then(Value::as_str)
            .is_some_and(|conclusion| conclusion.eq_ignore_ascii_case("failure"));
        let head_sha = check
            .get("head_sha")
            .and_then(Value::as_str)
            .filter(|sha| is_commit_sha(sha))?
            .to_string();
        if !is_completed || !is_failure {
            return None;
        }
        let suite = check.get("check_suite").unwrap_or(&Value::Null);
        let output = check.get("output").unwrap_or(&Value::Null);
        let mut pull_request_numbers = listed_pull_requests(check.get("pull_requests"), &head_sha);
        let (name, head_branch) = match event {
            CheckEvent::CheckRun => {
                if pull_request_numbers.is_empty() {
                    pull_request_numbers =
                        listed_pull_requests(suite.get("pull_requests"), &head_sha);
                }
                (
                    said(check, "name").unwrap_or_else(|| "CI check".to_string()),
                    said(suite, "head_branch"),
                )
            }
            CheckEvent::WorkflowRun => (
                said(check, "name")
                    .or_else(|| said(check, "display_title"))
                    .unwrap_or_else(|| "GitHub Actions workflow".to_string()),
                said(check, "head_branch"),
            ),
        };
        Some(Self {
            event,
            name,
            head_branch,
            run_id: check.get("id").and_then(Value::as_i64).filter(|id| *id > 0),
            app_slug: check.get("app").and_then(|app| said(app, "slug")),
            output_title: said(output, "title"),
            output_summary: said(output, "summary"),
            output_text: said(output, "text"),
            pull_request_numbers,
            head_sha,
        })
    }

    fn trigger_source(&self) -> &'static str {
        match self.event {
            CheckEvent::CheckRun => "github_check_run",
            CheckEvent::WorkflowRun => "github_workflow_run",
        }
    }

    /// What the webhook itself says of the failure: what a repair is told when GitHub answers
    /// nothing more of it (`buildWebhookFallbackSummary`).
    fn summary(&self) -> String {
        let mut lines = vec!["Conclusion: failure".to_string()];
        for (label, text) in [
            ("Title: ", &self.output_title),
            ("Summary:\n", &self.output_summary),
            ("Output:\n", &self.output_text),
        ] {
            lines.extend(text.as_ref().map(|text| format!("{label}{text}")));
        }
        failure_summary(
            &[CiFailureSection {
                title: format!("Check: {}", self.name),
                body: lines.join("\n"),
            }],
            CI_FAILURE_SUMMARY_MAX_CHARS,
        )
    }
}

/// What a repair is decided by (`CiFailureAutoRepairGateInput`).
#[derive(Debug, Clone)]
pub struct CiRepairGateFacts {
    pub ai_enabled: bool,
    pub asked_for_automatic_fixes: bool,
    pub is_on_github: bool,
    pub commands_enabled: bool,
    pub max_open_fix_pull_requests: Option<i32>,
    pub is_open: bool,
    pub is_oneuptime_authored: bool,
    pub head_ref_name: String,
    pub base_ref_name: String,
    /// The recipe of the run that opened it; none for one no run did.
    pub task_type: Option<CodeFixTaskType>,
    /// People hold that kind of fix at Level 0 or Level 1.
    pub is_left_to_people: bool,
    pub attempts: i64,
    pub is_worked_on: bool,
    pub is_commit_attempted: bool,
    /// Why a limit of the day's lets nothing start, when one does.
    pub is_limit_reached: bool,
}

impl Default for CiRepairGateFacts {
    fn default() -> Self {
        Self {
            ai_enabled: false,
            asked_for_automatic_fixes: false,
            is_on_github: false,
            commands_enabled: false,
            max_open_fix_pull_requests: None,
            is_open: false,
            is_oneuptime_authored: true,
            head_ref_name: String::new(),
            base_ref_name: String::new(),
            task_type: None,
            is_left_to_people: false,
            attempts: 0,
            is_worked_on: false,
            is_commit_attempted: false,
            is_limit_reached: false,
        }
    }
}

type Facts = CiRepairGateFacts;

/// Why the facts let no repair start, or which attempt it is (`evaluateGate`). Nothing is read
/// here.
pub fn evaluate_ci_repair_gate(facts: &CiRepairGateFacts) -> Result<i64, CiRepairOutcome> {
    if !facts.ai_enabled {
        return Err(CiRepairOutcome::ProjectAiDisabled);
    }
    let takes_no_fixes = facts
        .max_open_fix_pull_requests
        .is_some_and(|most| most <= 0);
    if takes_no_fixes || (facts.is_on_github && !facts.commands_enabled) {
        return Err(CiRepairOutcome::RepositoryDisabled);
    }
    let was_asked_on_github = facts.is_on_github
        && matches!(
            facts.task_type,
            Some(CodeFixTaskType::GitHubIssueFix | CodeFixTaskType::GitHubPullRequestRevision)
        );
    if !facts.asked_for_automatic_fixes && !was_asked_on_github {
        return Err(CiRepairOutcome::NotOptedIn);
    }
    if !facts.is_open {
        return Err(CiRepairOutcome::PullRequestNotOpen);
    }
    if !facts.is_oneuptime_authored {
        return Err(CiRepairOutcome::NotOneUptimeAuthored);
    }
    if facts.head_ref_name.is_empty() || facts.head_ref_name == facts.base_ref_name {
        return Err(CiRepairOutcome::MissingHeadBranch);
    }
    if facts.task_type == Some(CodeFixTaskType::WriteRegressionTest) {
        return Err(CiRepairOutcome::ExpectedFailureTaskType);
    }
    if facts.is_left_to_people {
        return Err(CiRepairOutcome::LeftToPeople);
    }
    if facts.attempts >= MAX_CI_REPAIR_ATTEMPTS {
        return Err(CiRepairOutcome::MaxAttemptsReached);
    }
    if facts.is_worked_on {
        return Err(CiRepairOutcome::ActiveRepairExists);
    }
    if facts.is_commit_attempted {
        return Err(CiRepairOutcome::AlreadyAttemptedCommit);
    }
    if facts.is_limit_reached {
        return Err(CiRepairOutcome::DailyBudgetExceeded);
    }
    Ok(facts.attempts + 1)
}

fn decide(facts: &Facts) -> Result<i64, CiRepairOutcome> {
    evaluate_ci_repair_gate(facts)
}

/// What is known of the failure before its host is asked: the webhook's, or nothing.
#[derive(Debug, Clone, Copy, Default)]
struct Found<'a> {
    failure: Option<&'a CheckFailure>,
    delivery_id: Option<&'a str>,
}

impl Found<'_> {
    fn trigger_source(&self) -> &'static str {
        self.failure.map_or("polling", CheckFailure::trigger_source)
    }

    fn head_sha(&self) -> Option<&str> {
        self.failure.map(|failure| failure.head_sha.as_str())
    }
}

/// What failed, as a repair is told it (`FailureEvidence`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Evidence {
    head_sha: Option<String>,
    names: Vec<String>,
    summary: String,
}

impl Evidence {
    fn add_name(&mut self, name: &str) {
        let name = redact_ci_text(name);
        let name = js_trim(&name);
        if !name.is_empty() && !self.names.iter().any(|known| known == name) {
            self.names.push(name.to_string());
        }
    }
}

/// The tail of a job's log, as a summary shows it.
fn log_lines(log: Option<&str>) -> Option<String> {
    let tail = redacted_log_tail(log?, CI_LOG_TAIL_MAX_CHARS, CI_LOG_TAIL_MAX_LINES);
    (!tail.is_empty()).then(|| format!("Log tail:\n```text\n{tail}\n```"))
}

/// What GitHub answered of the failing checks, as a repair is told it
/// (`formatFailingChecksReport`).
fn github_evidence(failing: &FailingChecks) -> Evidence {
    let mut evidence = Evidence {
        head_sha: failing.head_sha().map(str::to_string),
        ..Evidence::default()
    };
    let mut sections = Vec::new();
    for job in &failing.jobs {
        evidence.add_name(&job.name);
        let mut lines = vec![format!("Conclusion: {}", job.conclusion)];
        if !job.failed_steps.is_empty() {
            lines.push(format!("Failed step(s): {}", job.failed_steps.join(", ")));
        }
        lines.extend(log_lines(job.log.as_deref()));
        sections.push(CiFailureSection {
            title: format!("Job: {}", job.name),
            body: lines.join("\n"),
        });
    }
    for check in &failing.checks {
        evidence.add_name(&check.name);
        let mut lines = vec![format!("Conclusion: {}", check.conclusion)];
        lines.extend(
            check
                .output_title
                .as_ref()
                .map(|title| format!("Title: {title}")),
        );
        for (label, text, max_chars, max_lines) in [
            ("Summary", &check.output_summary, 2_000, 40),
            ("Output", &check.output_text, 3_000, 60),
        ] {
            let tail = text
                .as_deref()
                .map(|text| redacted_log_tail(text, max_chars, max_lines))
                .filter(|tail| !tail.is_empty());
            lines.extend(tail.map(|tail| format!("{label}:\n{tail}")));
        }
        if !check.annotations.is_empty() {
            lines.push("Annotations:".to_string());
        }
        for annotation in &check.annotations {
            let place = if annotation.path.is_empty() {
                "(no file)".to_string()
            } else {
                format!("{}:{}", annotation.path, annotation.start_line)
            };
            let title = annotation.title.as_deref().map(redact_ci_text);
            let title = title
                .as_deref()
                .map(|title| format!(" ({})", utf16_prefix(js_trim(title), 200)))
                .unwrap_or_default();
            let message = redact_ci_text(&annotation.message);
            let message = utf16_prefix(js_trim(&message), 600);
            lines.push(format!(
                "- [{}] {place}{title}: {message}",
                annotation.level
            ));
        }
        lines.extend(log_lines(check.log.as_deref()));
        sections.push(CiFailureSection {
            title: format!("Check: {}", check.name),
            body: lines.join("\n"),
        });
    }
    evidence.summary = failure_summary(&sections, CI_FAILURE_SUMMARY_MAX_CHARS);
    evidence
}

/// What GitLab, Forgejo or Gitea answered, as a repair is told it.
fn host_evidence(kind: CodeRepositoryType, failing: &HostFailingCi) -> Evidence {
    let mut evidence = Evidence {
        head_sha: failing.head_sha.clone(),
        ..Evidence::default()
    };
    let heading = if kind == CodeRepositoryType::GitLab {
        "GitLab Job"
    } else {
        "Status"
    };
    let mut sections = Vec::new();
    for check in &failing.checks {
        evidence.add_name(&check.name);
        let mut lines: Vec<String> = check
            .facts
            .iter()
            .map(|(label, value)| format!("{label}: {value}"))
            .collect();
        lines.extend(log_lines(check.log.as_deref()));
        sections.push(CiFailureSection {
            title: format!("{heading}: {}", check.name),
            body: lines.join("\n"),
        });
    }
    evidence.summary = failure_summary(&sections, CI_FAILURE_SUMMARY_MAX_CHARS);
    evidence
}

/// What a GitHub repair's run says it was asked (`buildRepairInstruction`).
pub fn build_ci_repair_instruction(attempt: i64, failing: &[String]) -> String {
    let checks = if failing.is_empty() {
        "CI checks".to_string()
    } else {
        failing
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let said = redact_ci_text(&format!(
        "Automated CI repair (attempt {attempt} of {MAX_CI_REPAIR_ATTEMPTS}): fix the failing CI check(s): {checks}."
    ));
    js_trim(&said).to_string()
}

fn repair_instruction(attempt: i64, failing: &[String]) -> String {
    build_ci_repair_instruction(attempt, failing)
}

/// One of OneUptime AI's pull requests, with its repository, its project and the run that
/// opened it.
struct Candidate {
    id: Uuid,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    number: i64,
    url: Option<String>,
    repository_id: Uuid,
    kind: CodeRepositoryType,
    organization_name: String,
    repository_name: String,
    installation_id: Option<String>,
    is_installation_bound: bool,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    llm_provider_id: Option<Uuid>,
    /// The AI rules that started its fix.
    ai_rule_ids: Vec<Uuid>,
    carried_incident_ids: Value,
    carried_alert_ids: Value,
    facts: Facts,
}

/// A pull request with what decides its repair, its run's and task's records included. What it
/// carries is what the repair is read by: no one the pull request is hidden from reads it.
const CANDIDATE_SQL: &str = r#"SELECT pr."_id", pr."projectId", pr."aiRunId",
       pr."pullRequestNumber", pr."pullRequestUrl", pr."pullRequestState",
       pr."headRefName", COALESCE(NULLIF(pr."baseRefName", ''), cr."mainBranchName", '') AS "baseRefName",
       COALESCE(NULLIF(pr."repoOrganizationName", ''), cr."organizationName", '') AS "organizationName",
       COALESCE(NULLIF(pr."repoName", ''), cr."repositoryName", '') AS "repositoryName",
       cr."_id" AS "repositoryId", cr."repositoryHostedAt", cr."gitHubAppInstallationId",
       COALESCE(cr."gitHubAppInstallationId" = p."gitHubAppInstallationId", false) AS "isInstallationBound",
       COALESCE(cr."isGitHubCommandsEnabled", true) AS "commandsEnabled", cr."maxOpenFixPullRequests",
       COALESCE(p."enableAi", true) AS "aiEnabled",
       (p."enableInsightFixTasks" OR p."enableAutomaticExceptionRemediation"
        OR p."enableAutomaticTraceRemediation" OR p."enableAutomaticLogRemediation"
        OR p."enableAutomaticMetricRemediation" OR p."enableAutomaticProfileRemediation"
        OR p."enableAutomaticIncidentRemediation" OR p."enableAutomaticAlertRemediation"
        OR p."enableAutomaticDataSecurityAi") AS "askedForFixes",
       run."_id" AS "runId", run."codeFixTaskType", run."triggeredByIncidentId", run."triggeredByAlertId",
       COALESCE(run."llmProviderId", task."llmProviderId") AS "llmProviderId",
       COALESCE(run."taskContext"->'aiRuleIds', task."taskContext"->'aiRuleIds') AS "aiRuleIds",
       (SELECT COALESCE(jsonb_agg(DISTINCT id), '[]'::jsonb) FROM (
           SELECT jsonb_array_elements_text(list) AS id FROM (VALUES
               (pr."carriedIncidentIds"), (run."carriedIncidentIds"), (task."carriedIncidentIds")) AS lists(list)
           WHERE jsonb_typeof(list) = 'array'
           UNION SELECT task."triggeredByIncidentId"::text WHERE task."triggeredByIncidentId" IS NOT NULL) AS ids) AS "carriedIncidents",
       (SELECT COALESCE(jsonb_agg(DISTINCT id), '[]'::jsonb) FROM (
           SELECT jsonb_array_elements_text(list) AS id FROM (VALUES
               (pr."carriedAlertIds"), (run."carriedAlertIds"), (task."carriedAlertIds")) AS lists(list)
           WHERE jsonb_typeof(list) = 'array'
           UNION SELECT task."triggeredByAlertId"::text WHERE task."triggeredByAlertId" IS NOT NULL) AS ids) AS "carriedAlerts"
FROM "AIAgentTaskPullRequest" pr
INNER JOIN "CodeRepository" cr
  ON cr."_id" = pr."codeRepositoryId" AND cr."projectId" = pr."projectId" AND cr."deletedAt" IS NULL
INNER JOIN "Project" p ON p."_id" = pr."projectId" AND p."deletedAt" IS NULL
LEFT JOIN "AIRun" run ON run."_id" = pr."aiRunId" AND run."projectId" = pr."projectId" AND run."deletedAt" IS NULL
LEFT JOIN "AIRun" task ON task."_id" = run."codeTaskId" AND task."projectId" = pr."projectId" AND task."deletedAt" IS NULL
WHERE pr."_id" = $1 AND pr."deletedAt" IS NULL"#;

/// The revisions a pull request had: how many were repairs of its CI, whether one of any kind
/// is at work, and whether a repair was for the commit `$5`
/// (`summarizeExistingRunsForPullRequest`).
const REVISIONS_SQL: &str = r#"SELECT
       COUNT(*) FILTER (WHERE is_repair) AS attempts,
       COALESCE(BOOL_OR("status" IS NOT NULL AND "status" NOT IN
           ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')), false) AS is_worked_on,
       COALESCE(BOOL_OR(is_repair AND $5 <> ''
           AND LOWER("taskContext" #>> '{ciFailureAutoRepair,headSha}') = $5), false) AS is_commit_attempted
FROM (
  SELECT run.*, ("taskContext" #>> '{ciFailureAutoRepair,pullRequestRecordId}' = $4
                 OR ("taskContext" #>> '{ciFailureAutoRepair,codeRepositoryId}' = $2::uuid::text
                     AND "taskContext" #>> '{ciFailureAutoRepair,pullRequestNumber}' = $3)) IS TRUE AS is_repair
  FROM "AIRun" run
  WHERE "projectId" = $1 AND "codeRepositoryId" = $2 AND "runType" = 'CodeFix'
    AND "codeFixTaskType" = 'GitHubPullRequestRevision' AND "deletedAt" IS NULL
) AS revision
WHERE is_repair
   OR ("taskContext" #>> '{github,codeRepositoryId}' = $2::text
       AND "taskContext" #>> '{github,pullRequestNumber}' = $3)
   OR ("taskContext" #>> '{codeHostPullRequest,codeRepositoryId}' = $2::text
       AND "taskContext" #>> '{codeHostPullRequest,pullRequestNumber}' = $3)"#;

fn database_error(error: sqlx::Error) -> AiError {
    AiError::Internal(format!("A CI repair could not be decided: {error}"))
}

impl Candidate {
    async fn read(pool: &PgPool, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let Some(row) = sqlx::query(CANDIDATE_SQL)
            .bind(id)
            .fetch_optional(pool)
            .await?
        else {
            return Ok(None);
        };
        let text = |column: &str| -> Result<String, sqlx::Error> {
            let value: Option<String> = row.try_get(column)?;
            Ok(value
                .map(|value| value.trim().to_string())
                .unwrap_or_default())
        };
        let number: Option<i32> = row.try_get("pullRequestNumber")?;
        let Some(number) = number.map(i64::from).filter(|number| *number > 0) else {
            return Ok(None);
        };
        let kind = CodeRepositoryType::read(Some(&text("repositoryHostedAt")?));
        let has_run = row.try_get::<Option<Uuid>, _>("runId")?.is_some();
        let task_type: Option<String> = row.try_get("codeFixTaskType")?;
        let incident_id: Option<Uuid> = row.try_get("triggeredByIncidentId")?;
        let alert_id: Option<Uuid> = row.try_get("triggeredByAlertId")?;
        let ai_rule_ids: Option<Value> = row.try_get("aiRuleIds")?;
        let state = text("pullRequestState")?;
        Ok(Some(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            ai_run_id: row.try_get("aiRunId")?,
            number,
            url: Some(text("pullRequestUrl")?).filter(|url| !url.is_empty()),
            repository_id: row.try_get("repositoryId")?,
            kind,
            organization_name: text("organizationName")?,
            repository_name: text("repositoryName")?,
            installation_id: Some(text("gitHubAppInstallationId")?).filter(|id| !id.is_empty()),
            is_installation_bound: row.try_get("isInstallationBound")?,
            incident_id,
            alert_id: alert_id.filter(|_| incident_id.is_none()),
            llm_provider_id: row.try_get("llmProviderId")?,
            ai_rule_ids: rule_notes::ids_in(ai_rule_ids.as_ref()),
            carried_incident_ids: row.try_get("carriedIncidents")?,
            carried_alert_ids: row.try_get("carriedAlerts")?,
            facts: Facts {
                ai_enabled: row.try_get("aiEnabled")?,
                asked_for_automatic_fixes: row
                    .try_get::<Option<bool>, _>("askedForFixes")?
                    .unwrap_or(false),
                is_on_github: kind == CodeRepositoryType::GitHub,
                commands_enabled: row.try_get("commandsEnabled")?,
                max_open_fix_pull_requests: row.try_get("maxOpenFixPullRequests")?,
                is_open: state.is_empty() || state == PullRequestState::Open.as_str(),
                head_ref_name: text("headRefName")?,
                base_ref_name: text("baseRefName")?,
                task_type: has_run
                    .then(|| CodeFixTaskType::from_database_value(task_type.as_deref())),
                ..Facts::default()
            },
        }))
    }

    /// Reads what the pull request's earlier revisions and the day's fixes say of it now.
    async fn read_history(
        &mut self,
        connection: &mut PgConnection,
        head_sha: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let (attempts, is_worked_on, is_commit_attempted): (i64, bool, bool) =
            sqlx::query_as(REVISIONS_SQL)
                .bind(self.project_id)
                .bind(self.repository_id)
                .bind(self.number.to_string())
                .bind(self.id.to_string())
                .bind(head_sha.unwrap_or_default().to_lowercase())
                .fetch_one(&mut *connection)
                .await?;
        self.facts.attempts = attempts;
        self.facts.is_worked_on = is_worked_on;
        self.facts.is_commit_attempted = is_commit_attempted;
        self.facts.is_limit_reached = budget_refusal(
            connection,
            self.project_id,
            FixLane::of(self.incident_id, self.alert_id),
        )
        .await?
        .is_some();
        Ok(())
    }

    fn full_name(&self) -> Option<String> {
        (!self.organization_name.is_empty() && !self.repository_name.is_empty())
            .then(|| format!("{}/{}", self.organization_name, self.repository_name))
    }

    /// The run's context: what it repairs, and the conversation it belongs to.
    fn task_context(&self, attempt: i64, evidence: &Evidence, found: &Found<'_>) -> Value {
        let mut repair = Map::from_iter([
            ("pullRequestRecordId".to_string(), json!(self.id)),
            ("codeRepositoryId".to_string(), json!(self.repository_id)),
            ("pullRequestNumber".to_string(), json!(self.number)),
            ("headRefName".to_string(), json!(self.facts.head_ref_name)),
            ("attemptNumber".to_string(), json!(attempt)),
            ("maxAttempts".to_string(), json!(MAX_CI_REPAIR_ATTEMPTS)),
            ("triggerSource".to_string(), json!(found.trigger_source())),
            ("failingCheckNames".to_string(), json!(evidence.names)),
            ("failureSummary".to_string(), json!(evidence.summary)),
        ]);
        if let Some(ai_run_id) = self.ai_run_id {
            repair.insert("originatingAiRunId".to_string(), json!(ai_run_id));
        }
        if let Some(head_sha) = evidence.head_sha.as_deref() {
            repair.insert("headSha".to_string(), json!(head_sha));
        }
        let mut conversation = Map::from_iter([
            ("codeRepositoryId".to_string(), json!(self.repository_id)),
            ("pullRequestNumber".to_string(), json!(self.number)),
            ("isPullRequestFromFork".to_string(), json!(false)),
        ]);
        let key = if self.kind == CodeRepositoryType::GitHub {
            conversation.extend([
                ("installationId".to_string(), json!(self.installation_id)),
                (
                    "organizationName".to_string(),
                    json!(self.organization_name),
                ),
                ("repositoryName".to_string(), json!(self.repository_name)),
                ("commandType".to_string(), json!("Revise")),
                (
                    "instruction".to_string(),
                    json!(repair_instruction(attempt, &evidence.names)),
                ),
                (
                    "pullRequestHeadRefName".to_string(),
                    json!(self.facts.head_ref_name),
                ),
            ]);
            if let Some(delivery_id) = found.delivery_id {
                conversation.insert("webhookDeliveryId".to_string(), json!(delivery_id));
            }
            "github"
        } else {
            conversation.insert("provider".to_string(), json!(self.kind.as_str()));
            if let Some(url) = self.url.as_deref() {
                conversation.insert("pullRequestUrl".to_string(), json!(url));
            }
            "codeHostPullRequest"
        };
        let mut context = Map::from_iter([
            ("ciFailureAutoRepair".to_string(), Value::Object(repair)),
            (key.to_string(), Value::Object(conversation)),
        ]);
        rule_notes::name_rules(&mut context, &self.ai_rule_ids);
        Value::Object(context)
    }
}

/// What repairs a failing CI: the database, the hosts it is read from, the lock every replica
/// shares, and who is told.
#[derive(Clone)]
pub struct CiRepairs {
    pool: PgPool,
    store: PgAiPipelinesStore,
    github_app: Option<Arc<GitHubApp>>,
    /// The App's display name, its slug's fallback.
    github_app_name: Option<String>,
    code_hosts: Option<CodeHosts>,
    locks: Option<Arc<dyn AtomicCacheBackend>>,
    ai: Option<Arc<AiService>>,
    events: Option<Arc<dyn ClosedLoopEventPublisher>>,
    server_products: Option<ServerProducts>,
}

impl std::fmt::Debug for CiRepairs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CiRepairs")
            .field("github_app", &self.github_app)
            .field("code_hosts", &self.code_hosts)
            .finish_non_exhaustive()
    }
}

/// GitHub repository identity from a failing `check_run` or `workflow_run` webhook.
#[derive(Debug, Clone, Copy)]
pub struct GitHubFailureRepository<'a> {
    /// GitHub App installation ID that delivered the event.
    pub installation_id: &'a str,
    /// Stable GitHub numeric repository ID (`repository.id`), if present on the payload.
    pub external_id: Option<&'a str>,
    /// Repository owner login from the delivery.
    pub organization_name: &'a str,
    /// Repository name from the delivery.
    pub repository_name: &'a str,
}

impl CiRepairs {
    /// Repairs queued over `pool`, whose runs' activity `store` writes.
    pub fn new(pool: PgPool, store: PgAiPipelinesStore) -> Self {
        Self {
            pool,
            store,
            github_app: None,
            github_app_name: None,
            code_hosts: None,
            locks: None,
            ai: None,
            events: None,
            server_products: None,
        }
    }

    /// Reads what failed on GitHub as `github_app`, whose display name is `name`; without it a
    /// repair is told what the webhook said.
    #[must_use]
    pub fn with_github_app(mut self, github_app: Arc<GitHubApp>, name: Option<String>) -> Self {
        self.github_app = Some(github_app);
        self.github_app_name = name;
        self
    }

    /// Reads what failed on GitLab, Forgejo and Gitea through `code_hosts`.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Holds one failing commit's webhooks to one read of the host with `locks`.
    #[must_use]
    pub fn with_locks(mut self, locks: Arc<dyn AtomicCacheBackend>) -> Self {
        self.locks = Some(locks);
        self
    }

    /// Starts none once the project's daily AI limit is reached, as `ai` counts it.
    #[must_use]
    pub fn with_ai_service(mut self, ai: Arc<AiService>) -> Self {
        self.ai = Some(ai);
        self
    }

    /// Tells the coding agents that listen of each failing CI (`pr.ci_failed`).
    #[must_use]
    pub fn with_events(mut self, events: Arc<dyn ClosedLoopEventPublisher>) -> Self {
        self.events = Some(events);
        self
    }

    /// Starts none while Code is switched off on this server.
    #[must_use]
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// What a `check_run` or `workflow_run` webhook of GitHub's comes to
    /// (`onGitHubCheckRunEvent`, `onGitHubWorkflowRunEvent`), from the installation and the
    /// repository it names. `own_app_slug` is OneUptime's own App's: its checks - a production
    /// review's - are not repaired.
    pub async fn on_github_failure(
        &self,
        failure: &CheckFailure,
        repo: GitHubFailureRepository<'_>,
        delivery_id: Option<&str>,
        own_app_slug: Option<&str>,
    ) -> Result<CiRepairResult, AiError> {
        let is_own = matches!(
            (failure.app_slug.as_deref(), own_app_slug),
            (Some(theirs), Some(ours)) if theirs.eq_ignore_ascii_case(ours)
        );
        if is_own {
            return Ok(CiRepairResult::not(CiRepairOutcome::SelfCheckIgnored));
        }
        let mut result = CiRepairResult::not(CiRepairOutcome::NoMatchingPullRequest);
        // By the numbers GitHub lists, else by the branch: it often lists none for a workflow
        // a push started.
        let candidates: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT pr."_id" FROM "AIAgentTaskPullRequest" pr
               INNER JOIN "CodeRepository" cr
                 ON cr."_id" = pr."codeRepositoryId" AND cr."projectId" = pr."projectId" AND cr."deletedAt" IS NULL
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."gitHubAppInstallationId" = $1 AND p."gitHubAppInstallationId" = $1
                 AND cr."repositoryHostedAt" = 'GitHub'
                 AND (
                   ($7::text IS NOT NULL AND cr."codeHostRepositoryId" = $7)
                   OR (
                     ($7::text IS NULL OR cr."codeHostRepositoryId" IS NULL)
                     AND LOWER(cr."organizationName") = LOWER($2)
                     AND LOWER(cr."repositoryName") = LOWER($3)
                   )
                 )
                 AND pr."pullRequestState" = 'open' AND pr."deletedAt" IS NULL
                 AND CASE WHEN cardinality($4::bigint[]) > 0 THEN pr."pullRequestNumber" = ANY($4)
                          ELSE $5 <> '' AND pr."headRefName" = $5 END
               ORDER BY pr."createdAt" ASC, pr."_id" ASC LIMIT $6"#,
        )
        .bind(repo.installation_id)
        .bind(repo.organization_name)
        .bind(repo.repository_name)
        .bind(&failure.pull_request_numbers)
        .bind(failure.head_branch.as_deref().unwrap_or_default())
        .bind(MAX_CANDIDATES)
        .bind(repo.external_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let found = Found {
            failure: Some(failure),
            delivery_id,
        };
        for candidate in candidates {
            result = self.repair(candidate, found).await?;
            if result.outcome == CiRepairOutcome::Enqueued {
                break;
            }
        }
        Ok(result)
    }

    /// One of OneUptime AI's open pull requests whose CI the sweep read as failing
    /// (`tryEnqueueFromPolling`): how a failure on GitLab, Forgejo and Gitea is found, and one
    /// on GitHub whose webhook was missed. Never fails the sweep.
    pub async fn on_read_red(&self, pull_request_id: Uuid) {
        match self.repair(pull_request_id, Found::default()).await {
            Ok(result) => tracing::debug!(
                %pull_request_id,
                "A failing CI found by the sweep: {}",
                result.outcome.as_str()
            ),
            Err(error) => tracing::warn!(
                %pull_request_id,
                "CI failure auto-repair backstop failed for pull request {pull_request_id}: {error}"
            ),
        }
    }

    /// Queues a repair of the pull request, when the facts let one start
    /// (`evaluateAndEnqueueForPullRequest`).
    async fn repair(
        &self,
        pull_request_id: Uuid,
        found: Found<'_>,
    ) -> Result<CiRepairResult, AiError> {
        let Some(mut candidate) = Candidate::read(&self.pool, pull_request_id)
            .await
            .map_err(database_error)?
        else {
            return Ok(CiRepairResult::not(CiRepairOutcome::NoMatchingPullRequest));
        };
        let is_reached = match candidate.kind {
            CodeRepositoryType::GitHub => {
                candidate.is_installation_bound && candidate.full_name().is_some()
            }
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => true,
            _ => false,
        };
        if !is_reached {
            return Ok(CiRepairResult::not(CiRepairOutcome::NoMatchingPullRequest));
        }
        if candidate.facts.head_ref_name.is_empty() {
            candidate.facts.head_ref_name = found
                .failure
                .and_then(|failure| failure.head_branch.clone())
                .unwrap_or_default();
        }
        {
            let mut connection = self.pool.acquire().await.map_err(database_error)?;
            candidate
                .read_history(&mut connection, found.head_sha())
                .await
                .map_err(database_error)?;
        }
        if let (Some(kind), Ok(_)) = (candidate.facts.task_type, decide(&candidate.facts)) {
            let (project_id, repository_id) = (candidate.project_id, candidate.repository_id);
            candidate.facts.is_left_to_people =
                leaves_ci_to_people(&self.pool, project_id, kind, repository_id).await?;
        }
        if let Some(ai) = self
            .ai
            .as_ref()
            .filter(|_| decide(&candidate.facts).is_ok())
        {
            candidate.facts.is_limit_reached = ai
                .reached_project_daily_limit(candidate.project_id, Utc::now())
                .await
                .is_some();
        }
        if let Err(outcome) = decide(&candidate.facts) {
            tracing::debug!(
                "Skipping CI failure auto-repair for PR #{} ({})",
                candidate.number,
                outcome.as_str()
            );
            if outcome == CiRepairOutcome::MaxAttemptsReached {
                let evidence = Evidence {
                    head_sha: found.head_sha().map(str::to_string),
                    names: found
                        .failure
                        .map(|failure| failure.name.clone())
                        .into_iter()
                        .collect(),
                    summary: String::new(),
                };
                let attempts = candidate.facts.attempts;
                self.tell(&candidate, None, attempts, &evidence).await;
            }
            return Ok(CiRepairResult::not(outcome));
        }
        if let Some(products) = self.server_products.as_ref() {
            if products
                .first_off_of_server_work(&[ProductKey::Code])
                .await
                .is_some()
            {
                return Ok(CiRepairResult::not(CiRepairOutcome::RepositoryDisabled));
            }
        }

        let lock = format!(
            "ci-failure-auto-repair-{}:{}:{}",
            candidate.repository_id,
            candidate.number,
            found
                .head_sha()
                .unwrap_or(&candidate.facts.head_ref_name)
                .to_lowercase()
        );
        if !self.claim(&lock).await {
            return Ok(CiRepairResult::not(CiRepairOutcome::ActiveRepairExists));
        }
        let repaired = self.read_and_queue(&mut candidate, found).await;
        // The lock of a queued repair stays until it ends by itself: the failing commit's other
        // webhooks are still on their way.
        if !matches!(&repaired, Ok(result) if result.outcome == CiRepairOutcome::Enqueued) {
            self.release(&lock).await;
        }
        repaired
    }

    async fn read_and_queue(
        &self,
        candidate: &mut Candidate,
        found: Found<'_>,
    ) -> Result<CiRepairResult, AiError> {
        let mut evidence = self.read_failure(candidate, found).await;
        if let Some(failure) = found.failure {
            evidence.add_name(&failure.name);
            evidence.head_sha = Some(failure.head_sha.clone());
            if evidence.summary.is_empty() {
                evidence.summary = failure.summary();
            }
        }
        if evidence.names.is_empty() {
            evidence.names.push("CI check".to_string());
        }
        if evidence.summary.is_empty() {
            evidence.summary = format!("Failing CI check(s): {}.", evidence.names.join(", "));
        }

        let mut transaction = self.pool.begin().await.map_err(database_error)?;
        // The lock a command on the same pull request takes, so the two start one run.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "github-command:{}:{}",
                candidate.repository_id, candidate.number
            ))
            .execute(&mut *transaction)
            .await
            .map_err(database_error)?;
        candidate
            .read_history(&mut transaction, evidence.head_sha.as_deref())
            .await
            .map_err(database_error)?;
        let attempt = match decide(&candidate.facts) {
            Ok(attempt) => attempt,
            Err(outcome) => return Ok(CiRepairResult::not(outcome)),
        };
        let task_number = next_task_number(&self.pool, candidate.project_id).await;
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
                 "status", "codeRepositoryId", "triggeredByIncidentId", "triggeredByAlertId",
                 "llmProviderId", "taskContext", "taskNumber", "carriedIncidentIds",
                 "carriedAlertIds", "createdAt", "updatedAt", "createdByActorType")
               VALUES ($1, 1, $2, 'CodeFix', 'GitHubPullRequestRevision', 'Queued', $3, $4, $5,
                       $6, $7, $8, NULLIF($9::jsonb, '[]'::jsonb), NULLIF($10::jsonb, '[]'::jsonb),
                       now(), now(), 'System')"#,
        )
        .bind(run_id)
        .bind(candidate.project_id)
        .bind(candidate.repository_id)
        .bind(candidate.incident_id)
        .bind(candidate.alert_id)
        .bind(candidate.llm_provider_id)
        .bind(candidate.task_context(attempt, &evidence, &found))
        .bind(task_number)
        .bind(&candidate.carried_incident_ids)
        .bind(&candidate.carried_alert_ids)
        .execute(&mut *transaction)
        .await
        .map_err(database_error)?;
        transaction.commit().await.map_err(database_error)?;
        tracing::info!(
            "Queued CI failure auto-repair run {run_id} (attempt {attempt}/{MAX_CI_REPAIR_ATTEMPTS}) for PR #{} on {}.",
            candidate.number,
            candidate.full_name().unwrap_or_default()
        );
        self.note_on_its_run(candidate, attempt, &evidence).await;
        self.tell(candidate, Some(run_id), attempt, &evidence).await;
        Ok(CiRepairResult {
            outcome: CiRepairOutcome::Enqueued,
            ai_run_id: Some(run_id),
        })
    }

    /// What the host says of the failure (`collectFailureEvidence`): nothing when it cannot be
    /// asked, and the repair is told what is known.
    async fn read_failure(&self, candidate: &Candidate, found: Found<'_>) -> Evidence {
        let label = format!(
            "{}#{}",
            candidate.full_name().unwrap_or_default(),
            candidate.number
        );
        if candidate.kind == CodeRepositoryType::GitHub {
            let (Some(app), Some(installation_id)) =
                (self.github_app.as_deref(), &candidate.installation_id)
            else {
                return Evidence::default();
            };
            let own_app_slug = match app.read_slug().await {
                Ok(Some(slug)) => Some(slug),
                _ => self.github_app_name.as_deref().and_then(slugify_app_name),
            };
            let failing = app
                .failing_checks(FailingChecksAsk {
                    repository: ConversationRepository {
                        installation_id,
                        organization_name: &candidate.organization_name,
                        repository_name: &candidate.repository_name,
                    },
                    git_ref: found.head_sha().unwrap_or(&candidate.facts.head_ref_name),
                    workflow_run_id: found
                        .failure
                        .filter(|failure| failure.event == CheckEvent::WorkflowRun)
                        .and_then(|failure| failure.run_id),
                    except_app_slug: own_app_slug.as_deref(),
                })
                .await;
            return match failing {
                Ok(failing) => github_evidence(&failing),
                Err(error) => {
                    tracing::warn!(
                        "Could not fetch detailed GitHub CI failure logs for {label}: {error}"
                    );
                    Evidence::default()
                }
            };
        }
        let Some(code_hosts) = self.code_hosts.as_ref() else {
            return Evidence::default();
        };
        let api = code_hosts
            .connection_api(&candidate.repository_id.to_string())
            .await;
        let read = match api {
            Ok(Some(mut api)) => api
                .failing_ci(candidate.number, &candidate.facts.head_ref_name)
                .await
                .map_err(|error| error.message),
            Ok(None) => return Evidence::default(),
            Err(error) => Err(error.to_string()),
        };
        match read {
            Ok(failing) => host_evidence(candidate.kind, &failing),
            Err(error) => {
                tracing::warn!("Could not read the failing CI of {label}: {error}");
                Evidence::default()
            }
        }
    }

    async fn claim(&self, lock: &str) -> bool {
        let Some(locks) = self.locks.as_ref() else {
            return true;
        };
        match locks
            .set_if_absent(lock, "1".to_string(), LOCK_LIFETIME)
            .await
        {
            Ok(is_claimed) => is_claimed,
            Err(error) => {
                tracing::debug!(
                    "Could not check CI failure auto-repair lock ({lock}), continuing: {error}"
                );
                true
            }
        }
    }

    async fn release(&self, lock: &str) {
        if let Some(locks) = self.locks.as_ref() {
            if let Err(error) = locks.delete_if_value(lock, "1").await {
                tracing::debug!("Could not release CI failure auto-repair lock ({lock}): {error}");
            }
        }
    }

    /// A line on the activity of the run that opened the pull request, best effort.
    async fn note_on_its_run(&self, candidate: &Candidate, attempt: i64, evidence: &Evidence) {
        let Some(ai_run_id) = candidate.ai_run_id else {
            return;
        };
        let message = format!(
            "CI check(s) failed ({}). Queued automatic CI repair attempt {attempt} of {MAX_CI_REPAIR_ATTEMPTS}.",
            evidence.names.join(", ")
        );
        let appended = self
            .store
            .append_run_event(AppendRunEventInput {
                project_id: candidate.project_id.to_string(),
                ai_run_id: ai_run_id.to_string(),
                event_type: "ProgressLog".to_string(),
                result_summary: Some(json!({ "message": message, "severity": "Warning" })),
                ..AppendRunEventInput::default()
            })
            .await;
        if let Err(error) = appended {
            tracing::debug!("Could not note a CI repair on run {ai_run_id}: {error}");
        }
    }

    /// Tells the coding agents that listen (`publishCiFailure`).
    async fn tell(
        &self,
        candidate: &Candidate,
        ai_run_id: Option<Uuid>,
        attempt: i64,
        evidence: &Evidence,
    ) {
        let Some(events) = self.events.as_ref() else {
            return;
        };
        let mut details = Map::from_iter([
            ("pullRequestRecordId".to_string(), json!(candidate.id)),
            ("failingCheckNames".to_string(), json!(evidence.names)),
            ("attemptNumber".to_string(), json!(attempt)),
            ("maxAttempts".to_string(), json!(MAX_CI_REPAIR_ATTEMPTS)),
        ]);
        if let Some(ai_run_id) = ai_run_id {
            details.insert("aiRunId".to_string(), json!(ai_run_id));
        }
        if let Some(head_sha) = evidence.head_sha.as_deref() {
            details.insert("headSha".to_string(), json!(head_sha));
        }
        events
            .publish(ClosedLoopEventNotification {
                event_type: "pr.ci_failed".to_string(),
                project_id: candidate.project_id.to_string(),
                service_id: None,
                service_name: None,
                code_repository_id: Some(candidate.repository_id.to_string()),
                repository_full_name: candidate.full_name(),
                pull_request_number: u64::try_from(candidate.number).ok(),
                pull_request_url: candidate.url.clone(),
                severity: None,
                summary: evidence.summary.clone(),
                details,
                is_private_record: false,
            })
            .await;
    }
}

/// Whether the CI a sweep read asks for a repair: failing, on a pull request still open.
pub(crate) fn is_red_and_open(
    state: PullRequestState,
    ci: Option<&ou_code_host::ci_status::CodeHostCiSummary>,
) -> bool {
    state == PullRequestState::Open
        && ci.is_some_and(|ci| ci.conclusion == FixPullRequestCiStatus::Red)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_code_host::github::app::failing_checks::{CheckAnnotation, FailingCheck, FailingJob};
    use ou_code_host::hosts::failing_ci::HostFailingCheck;

    /// A pull request a repair may start on.
    fn facts() -> Facts {
        Facts {
            ai_enabled: true,
            asked_for_automatic_fixes: true,
            is_on_github: true,
            commands_enabled: true,
            is_open: true,
            head_ref_name: "oneuptime/fix-1".to_string(),
            base_ref_name: "main".to_string(),
            task_type: Some(CodeFixTaskType::FixException),
            ..Facts::default()
        }
    }

    #[test]
    fn each_fact_that_stops_a_repair_is_named() {
        assert_eq!(decide(&facts()), Ok(1));
        assert_eq!(
            decide(&Facts {
                attempts: 1,
                ..facts()
            }),
            Ok(2)
        );
        let stopped = |change: fn(&mut Facts)| {
            let mut facts = facts();
            change(&mut facts);
            decide(&facts)
        };
        for (change, outcome) in [
            (
                (|facts| facts.ai_enabled = false) as fn(&mut Facts),
                CiRepairOutcome::ProjectAiDisabled,
            ),
            (
                |facts| facts.max_open_fix_pull_requests = Some(0),
                CiRepairOutcome::RepositoryDisabled,
            ),
            (
                |facts| facts.commands_enabled = false,
                CiRepairOutcome::RepositoryDisabled,
            ),
            (
                |facts| facts.asked_for_automatic_fixes = false,
                CiRepairOutcome::NotOptedIn,
            ),
            (
                |facts| facts.is_open = false,
                CiRepairOutcome::PullRequestNotOpen,
            ),
            (
                |facts| facts.head_ref_name = "main".to_string(),
                CiRepairOutcome::MissingHeadBranch,
            ),
            (
                |facts| facts.task_type = Some(CodeFixTaskType::WriteRegressionTest),
                CiRepairOutcome::ExpectedFailureTaskType,
            ),
            (
                |facts| facts.is_left_to_people = true,
                CiRepairOutcome::LeftToPeople,
            ),
            (
                |facts| facts.attempts = MAX_CI_REPAIR_ATTEMPTS,
                CiRepairOutcome::MaxAttemptsReached,
            ),
            (
                |facts| facts.is_worked_on = true,
                CiRepairOutcome::ActiveRepairExists,
            ),
            (
                |facts| facts.is_commit_attempted = true,
                CiRepairOutcome::AlreadyAttemptedCommit,
            ),
            (
                |facts| facts.is_limit_reached = true,
                CiRepairOutcome::DailyBudgetExceeded,
            ),
        ] {
            assert_eq!(stopped(change), Err(outcome), "{}", outcome.as_str());
        }
        // GitHub's commands are GitHub's alone; and what was asked for there needs no opt-in.
        let elsewhere = |change: fn(&mut Facts)| {
            let mut facts = facts();
            facts.is_on_github = false;
            change(&mut facts);
            decide(&facts)
        };
        assert_eq!(elsewhere(|facts| facts.commands_enabled = false), Ok(1));
        let asked_there = |facts: &mut Facts| {
            facts.asked_for_automatic_fixes = false;
            facts.task_type = Some(CodeFixTaskType::GitHubIssueFix);
        };
        assert_eq!(stopped(asked_there), Ok(1));
        assert_eq!(elsewhere(asked_there), Err(CiRepairOutcome::NotOptedIn));
    }

    #[test]
    fn a_webhooks_failure_is_read_with_the_pull_requests_at_its_commit() {
        let sha = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567";
        let check = json!({
            "action": "completed",
            "check_run": {
                "id": 7, "name": " unit ", "status": "completed", "conclusion": "Failure",
                "head_sha": sha,
                "pull_requests": [],
                "check_suite": {
                    "head_branch": "fix",
                    "pull_requests": [
                        { "number": 41, "head": { "sha": sha.to_uppercase() } },
                        { "number": 41 },
                        { "number": 42, "head": { "sha": "9".repeat(40) } },
                        { "number": 0 },
                    ],
                },
            },
        });
        let read = CheckFailure::read(CheckEvent::CheckRun, &check);
        assert!(read.is_some_and(|failure| failure.name == "unit"
            && failure.pull_request_numbers == [41]
            && failure.head_branch.as_deref() == Some("fix")
            && failure.run_id == Some(7)));
        for (pointer, value) in [
            ("/action", json!("created")),
            ("/check_run/status", json!("in_progress")),
            ("/check_run/conclusion", json!("cancelled")),
            ("/check_run/head_sha", json!("abc")),
        ] {
            let mut other = check.clone();
            if let Some(field) = other.pointer_mut(pointer) {
                *field = value;
            }
            assert_eq!(
                CheckFailure::read(CheckEvent::CheckRun, &other),
                None,
                "{pointer}"
            );
        }
        assert_eq!(CheckFailure::read(CheckEvent::WorkflowRun, &check), None);
    }

    #[test]
    fn what_failed_is_told_once_each_and_without_its_secrets() {
        let secret = ["glpat", "abcdefghijklmnopqrst"].join("-");
        let failing = FailingChecks {
            jobs: vec![FailingJob {
                id: 1,
                name: "unit".to_string(),
                conclusion: "failure".to_string(),
                failed_steps: vec!["test".to_string(), "upload".to_string()],
                log: Some(format!("token ({secret})\nboom\n")),
            }],
            checks: vec![FailingCheck {
                id: 1,
                name: "unit".to_string(),
                conclusion: "failure".to_string(),
                head_sha: Some("abc".to_string()),
                output_title: None,
                output_summary: Some("\u{1b}[31m2 failed\u{1b}[0m".to_string()),
                output_text: None,
                annotations: vec![CheckAnnotation {
                    path: String::new(),
                    start_line: 0,
                    level: "warning".to_string(),
                    message: format!("{}{secret}", "slow ".repeat(200)),
                    title: None,
                }],
                log: None,
            }],
        };
        let evidence = github_evidence(&failing);
        assert_eq!(evidence.names, ["unit"]);
        assert_eq!(evidence.head_sha.as_deref(), Some("abc"));
        assert!(!evidence.summary.contains(&secret), "{}", evidence.summary);
        assert!(evidence.summary.starts_with(
            "### Job: unit\nConclusion: failure\nFailed step(s): test, upload\nLog tail:\n```text\ntoken ("
        ), "{}", evidence.summary);
        assert!(
            evidence
                .summary
                .contains("\nSummary:\n2 failed\nAnnotations:\n- [warning] (no file): slow slow"),
            "{}",
            evidence.summary
        );
        let on_gitlab = host_evidence(
            CodeRepositoryType::GitLab,
            &HostFailingCi {
                head_sha: None,
                checks: vec![HostFailingCheck {
                    name: "build".to_string(),
                    facts: vec![
                        ("Stage", "build".to_string()),
                        ("Status", "failed".to_string()),
                    ],
                    log: Some("  \n".to_string()),
                }],
            },
        );
        assert_eq!(
            on_gitlab.summary,
            "### GitLab Job: build\nStage: build\nStatus: failed"
        );
    }
}

#[cfg(test)]
#[path = "ci_repair_tests.rs"]
mod coverage_tests;
