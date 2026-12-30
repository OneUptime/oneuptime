//! Fixes verified in production - the last step of an AI fix (Node's `FixProductionVerifier`,
//! run by `AIAgent:VerifyFixesInProduction` every 15 minutes).
//!
//! A merged fix pull request has fixed nothing until it runs. Every merged fix whose effect
//! production shows is followed here until it is decided, with the check its recipe calls for:
//!
//! 1. Awaiting deploy: the deploys recorded since the merge for the fix's service, or for the
//!    whole project (change events: telemetry, Kubernetes, `oneuptime deploy`), are searched
//!    for one that contains the fix's merge commit - the same commit, or a later one by the
//!    code host's compare (GitHub's, or GitLab's, Forgejo's and Gitea's through the
//!    repository's connection). None within 14 days is unverifiable.
//! 2. Watching: what the fix was for is measured in the deployed fix against the time before
//!    the merge - an exception's occurrences, those of the exceptions merged into it included,
//!    in the deploy's version when the service's telemetry names it, else after the rollout
//!    grace; a failing operation's failure rate; the share of a service's exceptions that carry
//!    a stack trace; a slow operation's p99 ([`performance`]); the incidents or alerts the
//!    monitors of an investigated incident or alert raise ([`recurrence`]); a slow function's
//!    own-code share of its service's profiles ([`profile`]); whether what a telemetry
//!    improvement adds arrives ([`telemetry_fix`]); a log problem's lines ([`log_fix`]); a
//!    metric problem's data points ([`metric_fix`]); a right-sizing's cost, against its
//!    workload's OOMKills, CPU throttling and p99 ([`cost_fix`]); a frontend UX problem's
//!    frustration per session, Web Vital p75 or funnel step conversion ([`rum_ux_fix`]); an AI
//!    app's LLM bad-answer rate, tool loops or cost/tokens against its p99 latency guardrail
//!    ([`llm_quality_fix`]); and Data Security telemetry-leak and store-configuration fixes (both
//!    OneUptime AI's fixes and pull requests people link to Data Security issues) through
//!    [`DataSecurityFixVerifier`]. A fix whose target passed while the service got worse is
//!    regressed ([`super::side_effect_guard`]).
//! 3. Verified, regressed or unverifiable is final. A verified exception fix resolves the
//!    exception and a regressed one reopens it, and the insight that asked for the fix is
//!    resolved or put back in front of people. The merged pull request is told the verdict - as
//!    much of it as the repository may show ([`after_verdict`]). A regressed fix teaches its
//!    repository not to repeat it ([`crate::code_fix::lessons::capture`]), so the next fix there
//!    is told, costs its lane the autonomy it earned in its repository, and - where the project
//!    opted in for its lane - gets its second round on its own
//!    ([`crate::code_task::CodeTaskApiState::start_automatic_round_two`]).
//!
//! Each fix is checked on its own: one failing call or read never stops the others, and a fix
//! that could not be checked, or that a run had no time left for, is checked again next time.

mod checks;
#[cfg(test)]
mod checks_tests;
mod deploy_and_settle;
#[cfg(test)]
mod extra_verifiers_tests;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_code_host::github::app::commit_compare::CommitReadToken;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::check::FixProductionCheck;
use super::side_effect_guard::{FixProductionSideEffectGuard, SideEffectDeploy};
use super::telemetry::FixProductionTelemetry;
use super::verdict::{describe_deploy, CHECK_EVERY_MINUTES, FIX_PRODUCTION_THRESHOLDS};
use crate::code_fix::lessons::capture::LessonCapture;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::telemetry::TelemetryReads;
use crate::pipelines::ClosedLoopEventPublisher;
use crate::AiError;

mod after_verdict;
mod cost_fix;
mod llm_quality_fix;
mod log_fix;
mod metric_fix;
mod performance;
mod profile;
mod recurrence;
mod rum_ux_fix;
mod telemetry_fix;

pub use after_verdict::{demotion_record, VerdictCommentResult, VERDICT_COMMENT_DEDUPE_NAMESPACE};
pub use cost_fix::{read_cost_fix_context, CostFixContext, CostOptimizationFixBaseline};
pub use llm_quality_fix::{
    build_bad_answer_window_statement, build_cost_regression_window_statement,
    build_tool_loop_conversations_statement, build_tool_loop_turns_statement,
    LlmQualityFixBaseline, LlmQualityWatchTarget,
};
pub use log_fix::LogPatternFixBaseline;
pub use metric_fix::MetricHealthFixBaseline;
pub use performance::PerformanceFixBaseline;
pub use profile::ProfileFixBaseline;
pub use recurrence::RecurrenceFixBaseline;
pub use rum_ux_fix::RumUxFixBaseline;
pub use telemetry_fix::TelemetryFixBaseline;

/// The job's name, as Node's `RunCron` knows it.
pub const VERIFY_FIXES_IN_PRODUCTION_JOB_NAME: &str = "AIAgent:VerifyFixesInProduction";

/// How long one run starts new checks for (`RUN_TIME_BUDGET_MS`): inside the five-minute job
/// timeout. The fixes a run has no time left for are checked next run.
pub const RUN_TIME_BUDGET: std::time::Duration = std::time::Duration::from_secs(4 * 60);

/// The most compares one check of one fix asks its code host (`MAX_GITHUB_COMPARES_PER_FIX`).
/// Answers are remembered, so the next check carries on past the deploys compared before.
pub const MAX_COMPARES_PER_FIX: usize = 10;

/// The most compare answers remembered; past it, the oldest are forgotten
/// (`MAX_KNOWN_COMPARES`).
pub const MAX_KNOWN_COMPARES: usize = 10_000;

/// The most change events read for one fix, from each scope it reads (`MAX_CHANGES_READ`).
pub(super) const MAX_CHANGES_READ: u64 = 200;

/// What `AIAgentTaskPullRequest.deployedVersion` holds (`MAX_DEPLOYED_VERSION_LENGTH`).
pub(super) const MAX_DEPLOYED_VERSION_LENGTH: usize = 100;

/// The most fixes one run reads (Node's `LIMIT_MAX`).
pub(super) const MAX_FIXES_READ: i64 = 10_000;

/// Changes OneUptime made itself are no deploys of the fix (`OWN_CHANGE_SOURCES`).
pub(super) const OWN_CHANGE_SOURCES: [&str; 2] = ["oneuptime-ai", "runbook"];

/// How a code host's compare relates two commits (`COMPARE_STATUSES`).
pub(super) const COMPARE_STATUSES: [&str; 4] = ["ahead", "behind", "identical", "diverged"];

/// The insight statuses a decided fix moves its insight to, and the one it never moves.
pub(super) const INSIGHT_RESOLVED: &str = "Resolved";
pub(super) const INSIGHT_ACTION_REQUIRED: &str = "ActionRequired";
pub(super) const INSIGHT_NOTED: &str = "Detected";
pub(super) const INSIGHT_DISMISSED: &str = "Dismissed";

/// The checks run every [`CHECK_EVERY_MINUTES`]: the first of each hour
/// (`isFirstCheckOfTheHour`).
pub fn is_first_check_of_the_hour(now: DateTime<Utc>) -> bool {
    i64::from(now.minute()) < CHECK_EVERY_MINUTES
}

/// The owner and name of a GitHub repository, from its address or "owner/name"
/// (`GitHubCommits.parseRepositoryName`).
pub fn parse_github_repository_name(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    let rest = [
        "https://github.com/",
        "http://github.com/",
        "https://www.github.com/",
        "http://www.github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| value.strip_prefix(prefix))
    .unwrap_or(value);
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    let name = match name.strip_suffix(".git") {
        Some(stripped) if !stripped.is_empty() => stripped,
        _ => name,
    };
    let is_part = |part: &str| {
        (1..=100).contains(&part.len())
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
    };
    (is_part(owner) && is_part(name)).then(|| (owner.to_string(), name.to_string()))
}

/// A deploy that names another repository is not a deploy of this fix (`isSameRepository`).
pub(super) fn is_same_repository(
    repository: Option<&(String, String)>,
    repository_url: Option<&str>,
) -> bool {
    let (Some((owner, name)), Some(url)) = (repository, repository_url) else {
        return true;
    };
    match parse_github_repository_name(url) {
        Some((named_owner, named_name)) => {
            named_owner.eq_ignore_ascii_case(owner) && named_name.eq_ignore_ascii_case(name)
        }
        None => true,
    }
}

/// The code host's answers about a fix's commit and a deploy's, by project, repository and
/// commits, oldest first forgotten past [`MAX_KNOWN_COMPARES`] (`knownCompares`). Two commits'
/// ancestry never changes, so an answer holds for good: a deploy is compared with a fix once,
/// not every run for two weeks. "" is the host knowing no such commit, or no history the two
/// share.
#[derive(Debug, Default)]
pub struct KnownCompares {
    pub(super) answers: HashMap<String, String>,
    pub(super) order: VecDeque<String>,
}

impl KnownCompares {
    /// The answer remembered for `key`, if any.
    pub fn get(&self, key: &str) -> Option<String> {
        self.answers.get(key).cloned()
    }

    /// Remembers `status` for `key` for good, forgetting the oldest past the cap.
    pub fn remember(&mut self, key: &str, status: &str) {
        if self
            .answers
            .insert(key.to_string(), status.to_string())
            .is_none()
        {
            self.order.push_back(key.to_string());
        }
        while self.answers.len() > MAX_KNOWN_COMPARES {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.answers.remove(&oldest);
                }
                None => break,
            }
        }
    }

    /// How many answers are remembered.
    pub fn len(&self) -> usize {
        self.answers.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.answers.is_empty()
    }
}

/// The repository a fix was opened in, as the checks read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixRepository {
    pub id: Uuid,
    pub project_id: Option<Uuid>,
    pub hosted_at: Option<String>,
    pub organization_name: Option<String>,
    pub repository_name: Option<String>,
    pub github_app_installation_id: Option<String>,
}

/// A merged fix the production checks follow: one OneUptime AI opened
/// (`AIAgentTaskPullRequest`) or a pull request a person linked to a Data Security issue
/// (`DataSecurityIssuePullRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct FollowedFix {
    pub id: Uuid,
    pub project_id: Uuid,
    pub ai_run_id: Option<Uuid>,
    /// Set for a pull request linked to a Data Security issue (`DataSecurityIssuePullRequest`).
    pub data_security_issue_id: Option<Uuid>,
    /// The person who linked a `DataSecurityIssuePullRequest` (stands where an AI fix's asker does).
    pub created_by_user_id: Option<Uuid>,
    pub code_repository_id: Option<Uuid>,
    pub created_at: Option<DateTime<Utc>>,
    pub merge_commit_sha: Option<String>,
    pub merged_at: Option<DateTime<Utc>>,
    pub production_status: Option<String>,
    pub production_status_at: Option<DateTime<Utc>>,
    pub production_summary: Option<String>,
    pub production_check: Option<String>,
    pub production_baseline: Map<String, Value>,
    pub pull_request_number: Option<i64>,
    pub pull_request_url: Option<String>,
    pub deployed_at: Option<DateTime<Utc>>,
    pub deployed_version: Option<String>,
    pub deployed_commit_sha: Option<String>,
    pub repo_organization_name: Option<String>,
    pub repo_name: Option<String>,
    pub repository: Option<FixRepository>,
    /// Whether this check wrote a column shown on a Data Security issue's page (so the page is
    /// announced once the check finishes).
    pub linked_fix_shown_written: bool,
}

impl FollowedFix {
    /// Whether this fix is a pull request linked to a Data Security issue
    /// (`DataSecurityIssuePullRequest`, Node's `isLinkedFix`).
    pub fn is_linked_data_security_fix(&self) -> bool {
        self.data_security_issue_id.is_some()
    }

    /// When the fix merged: the host's time, else when its watch started (`mergedAtOf`).
    pub fn merged_at_of(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.merged_at
            .or(self.production_status_at)
            .or(self.created_at)
            .unwrap_or(now)
    }

    /// The fix's repository's owner and name (`repositoryOf`).
    pub fn repository_name(&self) -> Option<(String, String)> {
        let owner = self
            .repo_organization_name
            .clone()
            .filter(|owner| !owner.is_empty())
            .or_else(|| {
                self.repository
                    .as_ref()
                    .and_then(|repository| repository.organization_name.clone())
            })
            .filter(|owner| !owner.is_empty())?;
        let name = self
            .repo_name
            .clone()
            .filter(|name| !name.is_empty())
            .or_else(|| {
                self.repository
                    .as_ref()
                    .and_then(|repository| repository.repository_name.clone())
            })
            .filter(|name| !name.is_empty())?;
        Some((owner, name))
    }

    /// The section `key` of what its check measured before the merge, when it reads as `T`.
    pub fn baseline<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Option<T> {
        self.production_baseline
            .get(key)
            .filter(|section| section.is_object())
            .and_then(|section| serde_json::from_value(section.clone()).ok())
    }
}

/// Data Security production verification hooks (`TelemetryLeakFixWatch`,
/// `StoreConfigurationFixWatch`, `DataSecurityLinkedFixes`, `DataSecurityLinkedFixLive`)
/// supplied by `ou-domain-platform` so `ou-ai` has no crate cycle on Data Security.
#[async_trait]
pub trait DataSecurityFixVerifier: Send + Sync + std::fmt::Debug {
    /// Reads merged `DataSecurityIssuePullRequest` rows not decided yet
    /// (`DataSecurityLinkedFixes.readToVerify`).
    async fn read_linked_fixes_to_verify(&self) -> Result<Vec<FollowedFix>, AiError>;

    /// Verifies a `TelemetryLeak` fix (`TelemetryLeakFixWatch.verify`).
    async fn verify_telemetry_leak(
        &self,
        verifier: &FixProductionVerifier,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError>;

    /// Verifies a `StoreConfiguration` fix (`StoreConfigurationFixWatch.verify`).
    async fn verify_store_configuration(
        &self,
        verifier: &FixProductionVerifier,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError>;

    /// Hourly regression watch over verified telemetry-leak fixes
    /// (`TelemetryLeakFixWatch.watchVerifiedFixes`).
    async fn watch_verified_telemetry_leaks(
        &self,
        verifier: &FixProductionVerifier,
        run: &mut VerifierRun,
        started: std::time::Instant,
        out_of_time: &(dyn Fn() -> bool + Sync),
    );

    /// Announces a linked Data Security fix change on realtime (`DataSecurityLinkedFixLive.announce`).
    async fn announce_linked_fix(&self, fix: &FollowedFix);
}

/// A failing operation's spans before the merge (`OperationFailureFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationFailureFixBaseline {
    pub service_id: String,
    pub span_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    pub span_count: u64,
    pub failed_span_count: u64,
    pub from: String,
    pub to: String,
}

/// A service's exceptions with and without stack traces before the merge
/// (`MissingStackTraceFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingStackTraceFixBaseline {
    pub service_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    pub total_count: u64,
    pub with_stack_trace_count: u64,
    pub from: String,
    pub to: String,
}

/// What a person or an agent registered an outside pull request to be watched for, as far as
/// these checks read it (`ExternalPullRequestWatchMetadata`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalWatch {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub target_exception_id: Option<String>,
    #[serde(default)]
    pub target_exception_fingerprint: Option<String>,
    #[serde(default)]
    pub target_service_id: Option<String>,
    #[serde(default)]
    pub target_insight_id: Option<String>,
    #[serde(default)]
    pub target_span_name: Option<String>,
    #[serde(default)]
    pub target_monitor_ids: Option<Vec<Value>>,
    #[serde(default)]
    pub target_incident_id: Option<String>,
    #[serde(default)]
    pub target_alert_id: Option<String>,
    /// `incident` or `alert`: what the monitors it names raise.
    #[serde(default)]
    pub target_subject_kind: Option<String>,
    #[serde(default)]
    pub target_function_name: Option<String>,
    #[serde(default)]
    pub target_file_name: Option<String>,
    #[serde(default)]
    pub target_profile_type: Option<String>,
    /// The log problem a log fix it watches is for (`LogPatternFixKind`).
    #[serde(default)]
    pub target_log_kind: Option<String>,
    #[serde(default)]
    pub target_log_pattern: Option<String>,
    #[serde(default)]
    pub target_log_search_text: Option<String>,
    /// The metric problem a metric fix it watches is for (`MetricHealthFixKind`).
    #[serde(default)]
    pub target_metric_kind: Option<String>,
    #[serde(default)]
    pub target_metric_name: Option<String>,
    #[serde(default)]
    pub target_metric_attribute_key: Option<String>,
    #[serde(default)]
    pub target_metric_name_pattern: Option<String>,
    #[serde(default)]
    pub target_metric_bucket_problem: Option<String>,
    /// A drifted metric's healthy mean.
    #[serde(default)]
    pub target_metric_target_value: Option<f64>,
    /// `Spans`, `Logs`: what a telemetry improvement it watches adds to.
    #[serde(default)]
    pub target_telemetry_signals: Option<Vec<Value>>,
    /// The texts a telemetry improvement it watches adds.
    #[serde(default)]
    pub target_telemetry_candidates: Option<Vec<String>>,
    #[serde(default)]
    pub guardrail_watch_hours: Option<f64>,
}

/// The id a text names, when it is one.
pub(super) fn uuid_of(text: Option<&str>) -> Option<Uuid> {
    text.and_then(|text| Uuid::parse_str(text.trim()).ok())
}

/// A recorded deploy that contains the fix (`FixDeploy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixDeploy {
    pub change_id: String,
    pub time: DateTime<Utc>,
    pub version: Option<String>,
    pub commit_sha: String,
}

/// The deploy that shipped a fix, as its row records it (`ShippedFix`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippedFix {
    pub deployed_at: DateTime<Utc>,
    pub deployed_version: Option<String>,
    pub deployed_commit_sha: Option<String>,
    /// Found by this check: recorded with its verdict.
    pub is_new: bool,
}

impl ShippedFix {
    pub(super) fn deploy(&self) -> SideEffectDeploy {
        SideEffectDeploy {
            deployed_at: self.deployed_at,
            deployed_version: self.deployed_version.clone(),
            deployed_commit_sha: self.deployed_commit_sha.clone(),
        }
    }

    /// "version 2.3.2", "commit 1a2b3c4": the same words on every check (`deployLabelOf`).
    pub fn label(&self) -> String {
        describe_deploy(
            self.deployed_version.as_deref(),
            self.deployed_commit_sha.as_deref(),
        )
    }
}

/// One change event, as a deploy of a fix is looked for in it.
#[derive(Debug, Clone)]
pub(super) struct RecordedDeployChange {
    pub(super) id: String,
    pub(super) time: DateTime<Utc>,
    pub(super) attributes: Map<String, Value>,
}

/// The exception an exception fix watches.
#[derive(Debug, Clone)]
pub(super) struct WatchedException {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) fingerprint: Option<String>,
    pub(super) primary_entity_id: Option<Uuid>,
    pub(super) is_resolved: bool,
}

/// The insight a fix was opened for, as the checks read it.
#[derive(Debug, Clone, Default)]
pub(super) struct FixInsight {
    pub(super) id: Option<Uuid>,
    pub(super) insight_type: Option<String>,
    pub(super) telemetry_service_id: Option<Uuid>,
    pub(super) telemetry_exception_id: Option<Uuid>,
    pub(super) service_name: Option<String>,
    /// The metric a Metrics lane insight is about.
    pub(super) metric_name: Option<String>,
    pub(super) evidence: Option<Value>,
}

/// The run that opened a fix, as the checks read it (`readRun`).
#[derive(Debug, Clone, Default)]
pub(super) struct FixRun {
    /// Its recipe (`codeFixTaskType`).
    pub(super) task_type: Option<String>,
    pub(super) insight_id: Option<Uuid>,
    pub(super) exception_id: Option<Uuid>,
    /// The incident or the alert an investigation's fix was opened for.
    pub(super) incident_id: Option<Uuid>,
    pub(super) alert_id: Option<Uuid>,
    /// What the run was asked with (`taskContext`).
    pub(super) task_context: Option<Value>,
}

/// One run of the checks (`VerifierRun`): its time, and what it read once.
pub struct VerifierRun {
    pub now: DateTime<Utc>,
    /// An installation's token, or none where it cannot be used.
    pub(super) tokens: HashMap<String, Option<CommitReadToken>>,
    /// Compares the host could not answer this run: asked again next run.
    pub(super) failed_compares: HashSet<String>,
    /// A GitLab, Forgejo or Gitea repository's server, by repository - or none where it
    /// cannot be read.
    pub(super) readers: HashMap<Uuid, Option<CodeHostConnectionApi>>,
}

impl VerifierRun {
    /// A run at `now`.
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now,
            tokens: HashMap::new(),
            failed_compares: HashSet::new(),
            readers: HashMap::new(),
        }
    }
}

impl std::fmt::Debug for VerifierRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifierRun")
            .field("now", &self.now)
            .field("failed_compares", &self.failed_compares.len())
            .finish_non_exhaustive()
    }
}

/// How a run went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// The merged fixes not decided yet.
    pub due: usize,
    /// Those checked.
    pub checked: usize,
    /// Those whose check failed: they are checked again next time.
    pub failed: usize,
    /// Those watched with a check this server does not run, left as they are.
    pub not_checked_here: usize,
    /// Whether the run ran out of time before its last.
    pub stopped_at_deadline: bool,
}

impl VerifyReport {
    /// The run's summary, as the job's history shows it.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{VERIFY_FIXES_IN_PRODUCTION_JOB_NAME}: checked {} of {} merged fix pull request(s) not decided yet",
            self.checked, self.due
        );
        if self.failed > 0 {
            summary.push_str(&format!(
                "; {} could not be checked and are checked again next time",
                self.failed
            ));
        }
        if self.not_checked_here > 0 {
            summary.push_str(&format!(
                "; {} are watched with a check this server does not run yet, and are left as they are",
                self.not_checked_here
            ));
        }
        if self.stopped_at_deadline {
            summary.push_str("; out of time, the rest are checked next time");
        }
        summary.push('.');
        summary
    }
}

/// What a check of one fix came to.
pub(super) enum Checked {
    Checked,
    NotCheckedHere,
}

/// The production checks: their stores, the code hosts they compare commits on, and where a
/// decided fix is announced.
pub struct FixProductionVerifier {
    pub(super) pool: PgPool,
    pub(super) db: Arc<PgService>,
    pub(super) clickhouse: ClickHouseClient,
    pub(super) telemetry: FixProductionTelemetry,
    pub(super) guard: FixProductionSideEffectGuard,
    pub(super) github_app: Option<Arc<GitHubApp>>,
    pub(super) code_hosts: Option<CodeHosts>,
    publisher: Option<Arc<dyn ClosedLoopEventPublisher>>,
    /// What keeps the lesson a regressed fix teaches its repository; none keeps none.
    pub(super) lessons: Option<LessonCapture>,
    pub(super) known_compares: Arc<Mutex<KnownCompares>>,
    /// What a profile fix's function is measured with: the Profiler's reads, as OneUptime.
    pub(super) profiles: Option<Arc<dyn TelemetryReads>>,
    /// Where a regressed fix's demotion is kept, and a verdict comment's fence let go.
    pub(super) cache: Option<Arc<dyn ou_cache::CacheBackend>>,
    /// Where a verdict comment's fence is taken, once for every replica.
    pub(super) atomic_cache: Option<Arc<dyn ou_cache::AtomicCacheBackend>>,
    /// The Dashboard's address, a verdict comment's links start with.
    pub(super) dashboard_url: Option<String>,
    /// Code's tasks, and the project's AI limits, a regressed fix's second round is started
    /// with when the project opted in.
    pub(super) round_two: Option<(
        Arc<crate::code_task::CodeTaskApiState>,
        Arc<dyn crate::ProjectLlm>,
    )>,
    /// Data Security telemetry-leak and store-configuration verification (`ou-domain-platform`).
    pub(super) data_security: Option<Arc<dyn DataSecurityFixVerifier>>,
}

impl std::fmt::Debug for FixProductionVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixProductionVerifier")
            .field("compares_on_github", &self.github_app.is_some())
            .field("compares_on_code_hosts", &self.code_hosts.is_some())
            .finish_non_exhaustive()
    }
}

/// The fixes to check: merged, not decided, the longest waiting first, with their repositories.
pub(super) const FIXES_TO_VERIFY_SQL: &str = r#"SELECT pr."_id", pr."projectId", pr."aiRunId", pr."codeRepositoryId",
       pr."createdAt", pr."mergeCommitSha", pr."mergedAt", pr."productionStatus",
       pr."productionStatusAt", pr."productionSummary", pr."productionCheck",
       pr."productionBaseline", pr."pullRequestNumber"::bigint AS "pullRequestNumber",
       pr."pullRequestUrl", pr."deployedAt", pr."deployedVersion", pr."deployedCommitSha",
       pr."repoOrganizationName", pr."repoName",
       cr."_id" AS "repositoryId", cr."projectId" AS "repositoryProjectId",
       cr."repositoryHostedAt", cr."organizationName", cr."repositoryName",
       cr."gitHubAppInstallationId"
FROM "AIAgentTaskPullRequest" pr
LEFT JOIN "CodeRepository" cr ON cr."_id" = pr."codeRepositoryId" AND cr."deletedAt" IS NULL
WHERE pr."deletedAt" IS NULL
  AND pr."pullRequestState" = 'merged'
  AND pr."productionStatus" IN ('AwaitingDeploy', 'Watching')
ORDER BY pr."productionStatusAt" ASC, pr."_id" ASC
LIMIT $1"#;

/// A verdict written on an AI pull request (`AIAgentTaskPullRequest`).
pub(super) const SETTLE_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "productionStatus" = $2,
    "productionSummary" = $3,
    "productionStatusAt" = COALESCE($4, "productionStatusAt"),
    "deployedAt" = COALESCE($5, "deployedAt"),
    "deployedVersion" = COALESCE($6, "deployedVersion"),
    "deployedCommitSha" = COALESCE($7, "deployedCommitSha"),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// A verdict written on a linked Data Security pull request (`DataSecurityIssuePullRequest`).
pub(super) const SETTLE_LINKED_FIX_SQL: &str = r#"UPDATE "DataSecurityIssuePullRequest"
SET "productionStatus" = $2,
    "productionSummary" = $3,
    "productionStatusAt" = COALESCE($4, "productionStatusAt"),
    "deployedAt" = COALESCE($5, "deployedAt"),
    "deployedVersion" = COALESCE($6, "deployedVersion"),
    "deployedCommitSha" = COALESCE($7, "deployedCommitSha"),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// What a check measured before the merge, kept for every later check.
pub(super) const SAVE_BASELINE_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "productionBaseline" = $2, "version" = "version" + 1, "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Baseline written on a linked Data Security pull request (`DataSecurityIssuePullRequest`).
pub(super) const SAVE_LINKED_FIX_BASELINE_SQL: &str = r#"UPDATE "DataSecurityIssuePullRequest"
SET "productionBaseline" = $2, "version" = "version" + 1, "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// The sections of a fix's baseline a check's own never replaces (`saveBaseline`).
pub(super) const PRESERVED_BASELINE_SECTIONS: [&str; 5] = [
    "reproduction",
    "externalWatch",
    "verdictComment",
    "revert",
    "round2FollowUp",
];

pub(super) fn text_column(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
}

pub(super) fn followed_fix_of(row: &sqlx::postgres::PgRow) -> Result<FollowedFix, sqlx::Error> {
    let repository = row
        .try_get::<Option<Uuid>, _>("repositoryId")?
        .map(|id| FixRepository {
            id,
            project_id: row.try_get("repositoryProjectId").ok().flatten(),
            hosted_at: text_column(row, "repositoryHostedAt"),
            organization_name: text_column(row, "organizationName"),
            repository_name: text_column(row, "repositoryName"),
            github_app_installation_id: text_column(row, "gitHubAppInstallationId"),
        });
    let baseline: Option<Value> = row.try_get("productionBaseline")?;
    Ok(FollowedFix {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        ai_run_id: row.try_get("aiRunId")?,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: row.try_get("codeRepositoryId")?,
        created_at: row.try_get("createdAt")?,
        merge_commit_sha: text_column(row, "mergeCommitSha"),
        merged_at: row.try_get("mergedAt")?,
        production_status: text_column(row, "productionStatus"),
        production_status_at: row.try_get("productionStatusAt")?,
        production_summary: row.try_get("productionSummary")?,
        production_check: row.try_get("productionCheck")?,
        production_baseline: match baseline {
            Some(Value::Object(baseline)) => baseline,
            _ => Map::new(),
        },
        pull_request_number: row.try_get("pullRequestNumber")?,
        pull_request_url: text_column(row, "pullRequestUrl"),
        deployed_at: row.try_get("deployedAt")?,
        deployed_version: text_column(row, "deployedVersion"),
        deployed_commit_sha: text_column(row, "deployedCommitSha"),
        repo_organization_name: text_column(row, "repoOrganizationName"),
        repo_name: text_column(row, "repoName"),
        repository,
        linked_fix_shown_written: false,
    })
}

/// A database failure, as a check reports it.
pub(super) fn database_error(error: impl std::fmt::Display) -> AiError {
    AiError::Internal(format!("Fix verification could not read or write: {error}"))
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice` takes them.
pub(super) fn js_prefix(text: &str, units: usize) -> String {
    let taken: Vec<u16> = text.encode_utf16().take(units).collect();
    String::from_utf16_lossy(&taken)
}

impl FixProductionVerifier {
    /// Checks over `pool` (whose records' service is `db`) and `clickhouse`.
    pub fn new(pool: PgPool, db: Arc<PgService>, clickhouse: ClickHouseClient) -> Self {
        Self {
            telemetry: FixProductionTelemetry::new(clickhouse.clone()),
            guard: FixProductionSideEffectGuard::new(clickhouse.clone(), pool.clone()),
            pool,
            db,
            clickhouse,
            github_app: None,
            code_hosts: None,
            publisher: None,
            lessons: None,
            known_compares: Arc::new(Mutex::new(KnownCompares::default())),
            profiles: None,
            cache: None,
            atomic_cache: None,
            dashboard_url: None,
            round_two: None,
            data_security: None,
        }
    }

    /// Attaches Data Security telemetry-leak and store-configuration verification
    /// (`TelemetryLeakFixWatch`, `StoreConfigurationFixWatch`, `DataSecurityLinkedFixes`).
    pub fn with_data_security(mut self, data_security: Arc<dyn DataSecurityFixVerifier>) -> Self {
        self.data_security = Some(data_security);
        self
    }

    /// Primary PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// PostgreSQL service (with model hooks).
    pub fn db(&self) -> &Arc<PgService> {
        &self.db
    }

    /// ClickHouse client.
    pub fn clickhouse(&self) -> &ClickHouseClient {
        &self.clickhouse
    }

    /// The server's cache, when the verifier was given it.
    pub fn cache(&self) -> Option<&dyn ou_cache::CacheBackend> {
        self.cache.as_deref()
    }

    /// A regressed fix gets its second round on its own - in a project that opted in for its
    /// lane - started with Code's tasks `code_tasks` within the project's AI limits
    /// `project_llm` reads.
    pub fn with_round_two(
        mut self,
        code_tasks: Arc<crate::code_task::CodeTaskApiState>,
        project_llm: Arc<dyn crate::ProjectLlm>,
    ) -> Self {
        self.round_two = Some((code_tasks, project_llm));
        self
    }

    /// A regressed fix's demotion is kept in `cache`, where the Closed Loop page reads it, and
    /// a verdict comment's fence let go there.
    pub fn with_cache(mut self, cache: Arc<dyn ou_cache::CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// A verdict comment's fence is taken in `atomic_cache`, once for every replica.
    pub fn with_atomic_cache(
        mut self,
        atomic_cache: Arc<dyn ou_cache::AtomicCacheBackend>,
    ) -> Self {
        self.atomic_cache = Some(atomic_cache);
        self
    }

    /// A verdict comment links to the fix's task under the Dashboard at `dashboard_url`.
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
        self
    }

    /// A profile fix's function is measured with `profiles` - the Profiler's reads, as
    /// OneUptime; without them, its profiles cannot be read, which the check says once it is
    /// over.
    pub fn with_profiles(mut self, profiles: Arc<dyn TelemetryReads>) -> Self {
        self.profiles = Some(profiles);
        self
    }

    /// GitHub's compares are asked as the OneUptime GitHub App.
    pub fn with_github_app(mut self, github_app: Arc<GitHubApp>) -> Self {
        self.github_app = Some(github_app);
        self
    }

    /// GitLab's, Forgejo's and Gitea's compares are asked through each repository's connection.
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// A decided fix is announced to the agents and MCP clients that follow the project
    /// (`McpEventBroadcaster.publishFixVerdict`).
    pub fn with_publisher(mut self, publisher: Option<Arc<dyn ClosedLoopEventPublisher>>) -> Self {
        self.publisher = publisher;
        self
    }

    /// A regressed fix's lesson is kept for its repository with `lessons`
    /// (`CodeRepositoryLessonStore.captureFromProductionRegression`).
    pub fn with_lessons(mut self, lessons: LessonCapture) -> Self {
        self.lessons = Some(lessons);
        self
    }

    /// The compare answers remembered across runs.
    #[cfg(any(test, feature = "testkit"))]
    pub fn known_compares(&self) -> Arc<Mutex<KnownCompares>> {
        Arc::clone(&self.known_compares)
    }

    /// The merged fixes not decided yet, the longest waiting first.
    pub async fn read_fixes_to_verify(&self) -> Result<Vec<FollowedFix>, AiError> {
        let rows = sqlx::query(FIXES_TO_VERIFY_SQL)
            .bind(MAX_FIXES_READ)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        rows.iter()
            .map(followed_fix_of)
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)
    }

    /// Checks every merged fix that is not decided yet (`verifyAll`), within
    /// [`RUN_TIME_BUDGET`] and while `out_of_time` says there is time. Fails only when the
    /// AI fixes cannot be read.
    pub async fn verify_all(
        &self,
        out_of_time: &(dyn Fn() -> bool + Sync),
    ) -> Result<VerifyReport, AiError> {
        let started = std::time::Instant::now();
        let mut run = VerifierRun::new(Utc::now());
        let mut fixes = self.read_fixes_to_verify().await.map_err(|error| {
            tracing::error!("Fix verification: could not read the merged fixes to check: {error}");
            error
        })?;
        if let Some(ds) = &self.data_security {
            match ds.read_linked_fixes_to_verify().await {
                Ok(linked) => {
                    fixes.extend(linked);
                    fixes.sort_by_key(|fix| {
                        fix.production_status_at
                            .map(|at| at.timestamp_millis())
                            .unwrap_or(0)
                    });
                }
                Err(error) => {
                    tracing::error!(
                        "Fix verification: could not read linked Data Security fixes to check: {error}"
                    );
                }
            }
        }
        let mut report = VerifyReport {
            due: fixes.len(),
            ..VerifyReport::default()
        };
        for (index, mut fix) in fixes.into_iter().enumerate() {
            if started.elapsed() >= RUN_TIME_BUDGET || out_of_time() {
                tracing::warn!(
                    "Fix verification: out of time with {} fix pull request(s) not checked; they are checked next time.",
                    report.due - index
                );
                report.stopped_at_deadline = true;
                break;
            }
            match self.verify_fix_and_announce(&mut fix, &mut run).await {
                Ok(Checked::Checked) => report.checked += 1,
                Ok(Checked::NotCheckedHere) => report.not_checked_here += 1,
                Err(error) => {
                    report.failed += 1;
                    tracing::error!(
                        "Fix verification: could not check fix pull request {}; it is checked again next time: {error}",
                        fix.id
                    );
                }
            }
        }
        if !report.stopped_at_deadline
            && started.elapsed() < RUN_TIME_BUDGET
            && !out_of_time()
            && is_first_check_of_the_hour(run.now)
        {
            if let Some(ds) = &self.data_security {
                ds.watch_verified_telemetry_leaks(self, &mut run, started, out_of_time)
                    .await;
            }
        }
        Ok(report)
    }

    /// Runs a single fix's check and announces any linked Data Security fix change once done
    /// (`FixProductionVerifier.verifyFix`, used by both `verify_all` and `DataSecurityLinkedFixes`).
    pub async fn verify_one(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let _ = self.verify_fix_and_announce(fix, run).await?;
        Ok(())
    }

    pub(super) async fn verify_fix_and_announce(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<Checked, AiError> {
        fix.linked_fix_shown_written = false;
        let result = self.verify_fix(fix, run).await;
        if fix.is_linked_data_security_fix() && fix.linked_fix_shown_written {
            if let Some(ds) = &self.data_security {
                ds.announce_linked_fix(fix).await;
            }
        }
        result
    }

    /// One fix's check, by what its recipe is watched for (`verifyFix`).
    pub(super) async fn verify_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<Checked, AiError> {
        let external: Option<ExternalWatch> = fix.baseline("externalWatch");
        if external.as_ref().and_then(|watch| watch.mode.as_deref()) == Some("DeployGuardrail") {
            self.verify_external_deploy_guardrail(fix, run, external.unwrap_or_default())
                .await?;
            return Ok(Checked::Checked);
        }
        match FixProductionCheck::from_database_value(fix.production_check.as_deref()) {
            Some(FixProductionCheck::Exception) => {
                self.verify_exception_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::Performance) => {
                self.verify_performance_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::Recurrence) => {
                self.verify_recurrence_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::Profile) => {
                self.verify_profile_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::Telemetry) => {
                self.verify_telemetry_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::LogPattern) => {
                self.verify_log_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::MetricHealth) => {
                self.verify_metric_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::CostOptimization) => {
                self.verify_cost_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::RumUx) => {
                self.verify_rum_ux_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::LlmQuality) => {
                self.verify_llm_quality_fix(fix, run).await?;
                Ok(Checked::Checked)
            }
            Some(FixProductionCheck::TelemetryLeak) => match &self.data_security {
                Some(ds) => {
                    ds.verify_telemetry_leak(self, fix, run).await?;
                    Ok(Checked::Checked)
                }
                None => Ok(Checked::NotCheckedHere),
            },
            Some(FixProductionCheck::StoreConfiguration) => match &self.data_security {
                Some(ds) => {
                    ds.verify_store_configuration(self, fix, run).await?;
                    Ok(Checked::Checked)
                }
                None => Ok(Checked::NotCheckedHere),
            },
            None => {
                // A check a newer server wrote: left for that server.
                tracing::debug!(
                    "Fix verification: fix pull request {} is watched with a check this server does not know ({}).",
                    fix.id,
                    fix.production_check.as_deref().unwrap_or_default()
                );
                Ok(Checked::NotCheckedHere)
            }
        }
    }
}

/// Where the deployed fix's telemetry starts (`sinceDeployWindowStart`): the deploy, when it is
/// read by its version; else the end of the rollout grace, so old pods still draining do not
/// count.
pub fn since_deploy_window_start(shipped: &ShippedFix, version: Option<&str>) -> DateTime<Utc> {
    if version.is_some() {
        shipped.deployed_at
    } else {
        shipped.deployed_at + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes)
    }
}

/// The fix's own project, repository and commits: never shared between projects
/// (`compareKey`).
fn compare_key(
    project_id: Uuid,
    repository: &(String, String),
    fix_commit_sha: &str,
    deploy_commit_sha: &str,
) -> String {
    format!(
        "{project_id}:{}/{}:{fix_commit_sha}...{deploy_commit_sha}",
        repository.0, repository.1
    )
    .to_lowercase()
}

/// A time as JavaScript's `toISOString` writes it.
fn to_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
#[path = "verifier_tests.rs"]
mod coverage_tests;
