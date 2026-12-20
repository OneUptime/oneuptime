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

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_code_host::github::app::commit_compare::{CommitComparison, CommitReadToken};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::binding::is_repository_installation_bound;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::CodeHostHttpErrorKind;
use ou_code_host::hosts::types::is_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_ch::statement::{ChParamType, ParamOptions, Statement};
use ou_db_ch::{ClickHouseClient, QuerySettings};
use ou_db_pg::{InteractionProps, PgService};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::check::{FixProductionCheck, FixProductionStatus};
use super::side_effect_guard::{
    FixProductionSideEffectGuard, SideEffectDeploy, SideEffectGuardInput,
};
use super::telemetry::{clickhouse_time, count, FixProductionTelemetry, FixTelemetryWindow};
use super::verdict::{
    capitalize, decide_deploy_wait, decide_missing_stack_trace_baseline,
    decide_missing_stack_trace_verdict, decide_operation_failure_baseline,
    decide_operation_failure_verdict, decide_watch_verdict, deploy_contains_fix, describe_deploy,
    describe_duration, fit_verdict, is_measure_due, quote_name, watched_milliseconds,
    FixProductionVerdict, MissingStackTraceMeasure, OperationFailureMeasure, CHECK_EVERY_MINUTES,
    FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS, MISSING_STACK_TRACE_FIX_THRESHOLDS,
    OPERATION_FAILURE_FIX_THRESHOLDS,
};
use crate::change_impact::MIN_AFTER_WINDOW_MINUTES;
use crate::code_fix::lessons::capture::{CaptureOutcome, LessonCapture};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::telemetry::TelemetryReads;
use crate::insight_scan::exceptions::group_fingerprints;
use crate::pipelines::{ClosedLoopEventNotification, ClosedLoopEventPublisher};
use crate::recent_changes::{
    first_value, COMMIT_SHA_KEYS, REPOSITORY_URL_KEYS, SOURCE_KEYS, VERSION_KEYS,
};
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
const MAX_CHANGES_READ: u64 = 200;

/// What `AIAgentTaskPullRequest.deployedVersion` holds (`MAX_DEPLOYED_VERSION_LENGTH`).
const MAX_DEPLOYED_VERSION_LENGTH: usize = 100;

/// The most fixes one run reads (Node's `LIMIT_MAX`).
const MAX_FIXES_READ: i64 = 10_000;

/// Changes OneUptime made itself are no deploys of the fix (`OWN_CHANGE_SOURCES`).
const OWN_CHANGE_SOURCES: [&str; 2] = ["oneuptime-ai", "runbook"];

/// How a code host's compare relates two commits (`COMPARE_STATUSES`).
const COMPARE_STATUSES: [&str; 4] = ["ahead", "behind", "identical", "diverged"];

/// The insight statuses a decided fix moves its insight to, and the one it never moves.
const INSIGHT_RESOLVED: &str = "Resolved";
const INSIGHT_ACTION_REQUIRED: &str = "ActionRequired";
const INSIGHT_DISMISSED: &str = "Dismissed";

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
fn is_same_repository(repository: Option<&(String, String)>, repository_url: Option<&str>) -> bool {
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
    answers: HashMap<String, String>,
    order: VecDeque<String>,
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
fn uuid_of(text: Option<&str>) -> Option<Uuid> {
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
    fn deploy(&self) -> SideEffectDeploy {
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
struct RecordedDeployChange {
    id: String,
    time: DateTime<Utc>,
    attributes: Map<String, Value>,
}

/// The exception an exception fix watches.
#[derive(Debug, Clone)]
struct WatchedException {
    id: Uuid,
    project_id: Uuid,
    fingerprint: Option<String>,
    primary_entity_id: Option<Uuid>,
    is_resolved: bool,
}

/// The insight a fix was opened for, as the checks read it.
#[derive(Debug, Clone, Default)]
struct FixInsight {
    id: Option<Uuid>,
    insight_type: Option<String>,
    telemetry_service_id: Option<Uuid>,
    telemetry_exception_id: Option<Uuid>,
    service_name: Option<String>,
    /// The metric a Metrics lane insight is about.
    metric_name: Option<String>,
    evidence: Option<Value>,
}

/// The run that opened a fix, as the checks read it (`readRun`).
#[derive(Debug, Clone, Default)]
struct FixRun {
    /// Its recipe (`codeFixTaskType`).
    task_type: Option<String>,
    insight_id: Option<Uuid>,
    exception_id: Option<Uuid>,
    /// The incident or the alert an investigation's fix was opened for.
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    /// What the run was asked with (`taskContext`).
    task_context: Option<Value>,
}

/// One run of the checks (`VerifierRun`): its time, and what it read once.
pub struct VerifierRun {
    pub now: DateTime<Utc>,
    /// An installation's token, or none where it cannot be used.
    tokens: HashMap<String, Option<CommitReadToken>>,
    /// Compares the host could not answer this run: asked again next run.
    failed_compares: HashSet<String>,
    /// A GitLab, Forgejo or Gitea repository's server, by repository - or none where it
    /// cannot be read.
    readers: HashMap<Uuid, Option<CodeHostConnectionApi>>,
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
enum Checked {
    Checked,
    NotCheckedHere,
}

/// The production checks: their stores, the code hosts they compare commits on, and where a
/// decided fix is announced.
pub struct FixProductionVerifier {
    pool: PgPool,
    db: Arc<PgService>,
    clickhouse: ClickHouseClient,
    telemetry: FixProductionTelemetry,
    guard: FixProductionSideEffectGuard,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
    publisher: Option<Arc<dyn ClosedLoopEventPublisher>>,
    /// What keeps the lesson a regressed fix teaches its repository; none keeps none.
    lessons: Option<LessonCapture>,
    known_compares: Arc<Mutex<KnownCompares>>,
    /// What a profile fix's function is measured with: the Profiler's reads, as OneUptime.
    profiles: Option<Arc<dyn TelemetryReads>>,
    /// Where a regressed fix's demotion is kept, and a verdict comment's fence let go.
    cache: Option<Arc<dyn ou_cache::CacheBackend>>,
    /// Where a verdict comment's fence is taken, once for every replica.
    atomic_cache: Option<Arc<dyn ou_cache::AtomicCacheBackend>>,
    /// The Dashboard's address, a verdict comment's links start with.
    dashboard_url: Option<String>,
    /// Code's tasks, and the project's AI limits, a regressed fix's second round is started
    /// with when the project opted in.
    round_two: Option<(
        Arc<crate::code_task::CodeTaskApiState>,
        Arc<dyn crate::ProjectLlm>,
    )>,
    /// Data Security telemetry-leak and store-configuration verification (`ou-domain-platform`).
    data_security: Option<Arc<dyn DataSecurityFixVerifier>>,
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
const FIXES_TO_VERIFY_SQL: &str = r#"SELECT pr."_id", pr."projectId", pr."aiRunId", pr."codeRepositoryId",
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
const SETTLE_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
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
const SETTLE_LINKED_FIX_SQL: &str = r#"UPDATE "DataSecurityIssuePullRequest"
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
const SAVE_BASELINE_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "productionBaseline" = $2, "version" = "version" + 1, "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Baseline written on a linked Data Security pull request (`DataSecurityIssuePullRequest`).
const SAVE_LINKED_FIX_BASELINE_SQL: &str = r#"UPDATE "DataSecurityIssuePullRequest"
SET "productionBaseline" = $2, "version" = "version" + 1, "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// The sections of a fix's baseline a check's own never replaces (`saveBaseline`).
const PRESERVED_BASELINE_SECTIONS: [&str; 5] = [
    "reproduction",
    "externalWatch",
    "verdictComment",
    "revert",
    "round2FollowUp",
];

fn text_column(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
}

fn followed_fix_of(row: &sqlx::postgres::PgRow) -> Result<FollowedFix, sqlx::Error> {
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
fn database_error(error: impl std::fmt::Display) -> AiError {
    AiError::Internal(format!("Fix verification could not read or write: {error}"))
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice` takes them.
fn js_prefix(text: &str, units: usize) -> String {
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

    async fn verify_fix_and_announce(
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
    async fn verify_fix(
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

    /// The run that opened the fix, held to the fix's project (`readRun`): what started it. A
    /// reply turn without an insight takes its task's first turn's.
    async fn read_run(&self, fix: &FollowedFix) -> Result<Option<FixRun>, AiError> {
        let Some(ai_run_id) = fix.ai_run_id else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "codeTaskId", "codeFixTaskType", "triggeredByAiInsightId",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "triggeredByAlertId", "taskContext"
               FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ai_run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(database_error)?;
        if project_id.is_some_and(|project_id| project_id != fix.project_id) {
            return Ok(None);
        }
        let mut run = FixRun {
            task_type: text_column(&row, "codeFixTaskType"),
            insight_id: row
                .try_get("triggeredByAiInsightId")
                .map_err(database_error)?,
            exception_id: row
                .try_get("triggeredByTelemetryExceptionId")
                .map_err(database_error)?,
            incident_id: row
                .try_get("triggeredByIncidentId")
                .map_err(database_error)?,
            alert_id: row.try_get("triggeredByAlertId").map_err(database_error)?,
            task_context: row.try_get("taskContext").map_err(database_error)?,
        };
        let code_task_id: Option<Uuid> = row.try_get("codeTaskId").map_err(database_error)?;
        if run.insight_id.is_none() {
            if let Some(first_turn_id) = code_task_id.filter(|id| *id != ai_run_id) {
                run.insight_id = sqlx::query_scalar::<_, Option<Uuid>>(
                    r#"SELECT "triggeredByAiInsightId" FROM "AIRun"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(first_turn_id)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?
                .flatten();
            }
        }
        Ok(Some(run))
    }

    /// The insight `insight_id` of the fix's project.
    async fn read_insight(
        &self,
        fix: &FollowedFix,
        insight_id: Uuid,
    ) -> Result<Option<FixInsight>, AiError> {
        let row = sqlx::query(
            r#"SELECT "_id", "insightType", "telemetryServiceId", "telemetryExceptionId",
                      "serviceName", "metricName", "evidence"
               FROM "AIInsight" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(insight_id)
        .bind(fix.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.map(|row| FixInsight {
            id: row.try_get("_id").ok(),
            insight_type: text_column(&row, "insightType"),
            telemetry_service_id: row.try_get("telemetryServiceId").ok().flatten(),
            telemetry_exception_id: row.try_get("telemetryExceptionId").ok().flatten(),
            service_name: text_column(&row, "serviceName"),
            metric_name: text_column(&row, "metricName"),
            evidence: row.try_get("evidence").ok().flatten(),
        }))
    }

    /// The exception a fix watches: by its id, or by its fingerprint, in the fix's project.
    async fn read_exception(
        &self,
        fix: &FollowedFix,
        exception_id: Option<Uuid>,
        fingerprint: Option<&str>,
    ) -> Result<Option<WatchedException>, AiError> {
        let row = match (exception_id, fingerprint) {
            (Some(id), _) => {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "fingerprint", "primaryEntityId", "isResolved"
                   FROM "TelemetryException"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
            }
            (None, Some(fingerprint)) => {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "fingerprint", "primaryEntityId", "isResolved"
                   FROM "TelemetryException"
                   WHERE "fingerprint" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
                )
                .bind(fingerprint)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
            }
            (None, None) => return Ok(None),
        }
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(WatchedException {
            id: row.try_get("_id").map_err(database_error)?,
            project_id: row.try_get("projectId").map_err(database_error)?,
            fingerprint: text_column(&row, "fingerprint"),
            primary_entity_id: row.try_get("primaryEntityId").ok().flatten(),
            is_resolved: row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false),
        }))
    }

    /// An exception fix's check: find its deploy, then watch its exception - or the failing
    /// operation or missing stack traces its insight found (`verifyExceptionFix`).
    async fn verify_exception_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        if fix.production_baseline.contains_key("operationFailure") {
            return self.verify_operation_failure_fix(fix, run, None).await;
        }
        if fix.production_baseline.contains_key("missingStackTrace") {
            return self.verify_missing_stack_trace_fix(fix, run, None).await;
        }
        let ai_run = self.read_run(fix).await?;
        let external: ExternalWatch = fix.baseline("externalWatch").unwrap_or_default();
        let outside = ai_run.is_none();
        let insight_id = ai_run.as_ref().and_then(|run| run.insight_id).or_else(|| {
            outside
                .then(|| uuid_of(external.target_insight_id.as_deref()))
                .flatten()
        });
        let mut exception_id = ai_run
            .as_ref()
            .and_then(|run| run.exception_id)
            .or_else(|| {
                outside
                    .then(|| uuid_of(external.target_exception_id.as_deref()))
                    .flatten()
            });
        if exception_id.is_none() {
            if let Some(insight_id) = insight_id {
                if let Some(insight) = self.read_insight(fix, insight_id).await? {
                    let insight_type = insight.insight_type.clone();
                    match insight_type.as_deref() {
                        Some("TraceFailingOperation") => {
                            return self
                                .verify_operation_failure_fix(fix, run, Some(insight))
                                .await;
                        }
                        Some("ExceptionMissingStackTrace") => {
                            return self
                                .verify_missing_stack_trace_fix(fix, run, Some(insight))
                                .await;
                        }
                        _ => {}
                    }
                    if insight.telemetry_exception_id.is_some() {
                        exception_id = insight.telemetry_exception_id;
                    }
                }
            }
        }
        let fingerprint = if exception_id.is_none() && outside {
            external.target_exception_fingerprint.clone()
        } else {
            None
        };
        let exception = self
            .read_exception(fix, exception_id, fingerprint.as_deref())
            .await?;
        let Some((exception, own_fingerprint)) = exception.and_then(|exception| {
            let fingerprint = exception.fingerprint.clone()?;
            Some((exception, fingerprint))
        }) else {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "The exception this fix was opened for no longer exists, so it cannot be watched.",
                ),
                None,
            )
            .await?;
            return Ok(());
        };
        let watch_service_id = exception.primary_entity_id.or_else(|| {
            outside
                .then(|| uuid_of(external.target_service_id.as_deref()))
                .flatten()
        });
        let merged_at = fix.merged_at_of(run.now);
        let Some(shipped) = self
            .await_deploy(fix, run, watch_service_id, merged_at)
            .await?
        else {
            return Ok(());
        };
        // Its occurrences, and those of the exceptions merged into it, which count on it.
        let fingerprints = group_fingerprints(
            &self.pool,
            exception.project_id,
            &[(exception.id, own_fingerprint.clone())],
        )
        .await
        .remove(&exception.id)
        .unwrap_or_else(|| vec![own_fingerprint.clone()]);
        let since_service = if exception.primary_entity_id.is_none() {
            watch_service_id
        } else {
            None
        };
        let (since_deploy, baseline) = tokio::join!(
            self.count_occurrences_since_deploy(
                &exception,
                &fingerprints,
                &shipped,
                run.now,
                since_service
            ),
            self.count_occurrences(
                exception.project_id,
                &fingerprints,
                merged_at - Duration::days(FIX_PRODUCTION_THRESHOLDS.baseline_days),
                merged_at,
                None
            ),
        );
        let (since_deploy, baseline) = (since_deploy?, baseline?);
        let target = decide_watch_verdict(
            shipped.deployed_at,
            run.now,
            since_deploy,
            baseline,
            &shipped.label(),
        );
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: watch_service_id,
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &fingerprints,
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        match status {
            FixProductionStatus::Verified | FixProductionStatus::Regressed => {
                self.mark_exception(&exception, status == FixProductionStatus::Verified, run.now)
                    .await?;
                if let Some(insight_id) = insight_id {
                    self.mark_insight(fix, insight_id, status).await;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A pull request registered from outside, watched for the service's or its monitors'
    /// health after its deploy (`verifyExternalDeployGuardrail`): it waits for a deploy that
    /// contains its merge commit, then watches the service-wide error rate, p99 latency,
    /// exceptions and SLO burn until a regression is caught or the watch passes cleanly.
    async fn verify_external_deploy_guardrail(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        external: ExternalWatch,
    ) -> Result<(), AiError> {
        let service_id = uuid_of(external.target_service_id.as_deref());
        let monitor_ids: Vec<Uuid> = external
            .target_monitor_ids
            .iter()
            .flatten()
            .filter_map(|id| uuid_of(id.as_str()))
            .collect();
        if service_id.is_none() && monitor_ids.is_empty() {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "This watched pull request names no service or monitor scope for deploy guardrail verification.",
                ),
                None,
            )
            .await?;
            return Ok(());
        }
        let merged_at = fix.merged_at_of(run.now);
        let Some(shipped) = self.await_deploy(fix, run, service_id, merged_at).await? else {
            return Ok(());
        };
        let label = shipped.label();
        let watch_hours = match external.guardrail_watch_hours {
            Some(hours) if hours.is_finite() => (hours + 0.5).floor().clamp(1.0, 168.0) as i64,
            _ => FIX_PRODUCTION_THRESHOLDS.min_watch_hours,
        };
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
        );
        let min_watch_ms = watch_hours * HOUR_IN_MS;
        let min_probe_ms = (MIN_AFTER_WINDOW_MINUTES * 60_000.0) as i64;
        let deploy = shipped.deploy();
        let (project_id, now) = (fix.project_id, run.now);
        let guard = |verdict: FixProductionVerdict| SideEffectGuardInput {
            verdict,
            project_id,
            service_id,
            monitor_ids: &monitor_ids,
            shipped: &deploy,
            now,
            exclude_exception_fingerprints: &[],
        };
        let verdict = if watched >= min_watch_ms {
            let candidate = FixProductionVerdict::new(
                FixProductionStatus::Verified,
                format!(
                    "No service-wide error, latency, exception, or SLO regression detected in the {} since {label} shipped this pull request.",
                    describe_duration(watched)
                ),
            );
            self.guard.guard_verdict(guard(candidate)).await.verdict
        } else {
            let mut early_regression = None;
            if watched >= min_probe_ms {
                let probe = self
                    .guard
                    .guard_verdict(guard(FixProductionVerdict::new(
                        FixProductionStatus::Verified,
                        "",
                    )))
                    .await
                    .verdict;
                if probe.status == FixProductionStatus::Regressed {
                    early_regression = Some(probe);
                }
            }
            early_regression.unwrap_or_else(|| {
                FixProductionVerdict::new(
                    FixProductionStatus::Watching,
                    format!(
                        "{} shipped this pull request; watching service-wide error rate, latency, exceptions, and SLO burn for {}.",
                        capitalize(&label),
                        describe_duration(min_watch_ms)
                    ),
                )
            })
        };
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await
    }

    /// A failing operation's fix, watched by its failure rate before the merge against after
    /// the deploy (`verifyOperationFailureFix`).
    async fn verify_operation_failure_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        insight: Option<FixInsight>,
    ) -> Result<(), AiError> {
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<OperationFailureFixBaseline> = fix.baseline("operationFailure");
        if baseline.is_none() {
            let trace = insight
                .as_ref()
                .and_then(|insight| insight.evidence.as_ref())
                .and_then(|evidence| evidence.get("trace"));
            let service_id = insight
                .as_ref()
                .and_then(|insight| insight.telemetry_service_id)
                .or_else(|| {
                    uuid_of(
                        trace
                            .and_then(|trace| trace.get("serviceId"))
                            .and_then(Value::as_str),
                    )
                });
            let span_name = trace
                .and_then(|trace| trace.get("operationName"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string);
            let insight_id = insight.as_ref().and_then(|insight| insight.id);
            let (Some(insight_id), Some(service_id), Some(span_name)) =
                (insight_id, service_id, span_name)
            else {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The failing operation insight names no service or operation to watch in production.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            };
            let from = merged_at - Duration::days(OPERATION_FAILURE_FIX_THRESHOLDS.baseline_days);
            let window = FixTelemetryWindow {
                project_id: fix.project_id,
                service_id: Some(service_id),
                from,
                to: merged_at,
                version: None,
            };
            let measured = self
                .telemetry
                .measure_operation_failure(&window, &span_name)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans in the week before the merge could not be read in the 14 days after the fix merged, so whether failures fell cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = OperationFailureFixBaseline {
                service_id: service_id.to_string(),
                span_name: span_name.clone(),
                insight_id: Some(insight_id.to_string()),
                span_count: measure.span_count,
                failed_span_count: measure.failed_span_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "operationFailure", json!(measured_baseline))
                .await?;
            if let Some(thin) = decide_operation_failure_baseline(measure, &span_name) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(service_id) = uuid_of(Some(&baseline.service_id)) else {
            return Ok(());
        };
        let Some(shipped) = self
            .await_deploy(fix, run, Some(service_id), merged_at)
            .await?
        else {
            return Ok(());
        };
        let thresholds = OPERATION_FAILURE_FIX_THRESHOLDS;
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
        if has_run_a_day
            && !shipped.is_new
            && !is_measure_due(
                watched,
                thresholds.min_watch_hours,
                thresholds.max_watch_days,
            )
        {
            return Ok(());
        }
        let mut since_deploy = None;
        if has_run_a_day {
            let measured: Result<OperationFailureMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, Some(service_id), &shipped, run.now)
                    .await?;
                let window = FixTelemetryWindow {
                    project_id: fix.project_id,
                    service_id: Some(service_id),
                    from: since_deploy_window_start(&shipped, version.as_deref()),
                    to: run.now,
                    version,
                };
                self.telemetry
                    .measure_operation_failure(&window, &baseline.span_name)
                    .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans since the deploy could not be read before the watch ended, so whether failures fell cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let target = decide_operation_failure_verdict(
            shipped.deployed_at,
            run.now,
            OperationFailureMeasure {
                span_count: baseline.span_count,
                failed_span_count: baseline.failed_span_count,
            },
            since_deploy,
            &shipped.label(),
            &baseline.span_name,
        );
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: Some(service_id),
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            if let Some(insight_id) = uuid_of(baseline.insight_id.as_deref()) {
                self.mark_insight(fix, insight_id, status).await;
            }
        }
        Ok(())
    }

    /// A fix of missing stack traces, watched by whether the service's exceptions carry stack
    /// traces after the deploy (`verifyMissingStackTraceFix`).
    async fn verify_missing_stack_trace_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        insight: Option<FixInsight>,
    ) -> Result<(), AiError> {
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<MissingStackTraceFixBaseline> = fix.baseline("missingStackTrace");
        if baseline.is_none() {
            let evidence = insight
                .as_ref()
                .and_then(|insight| insight.evidence.as_ref())
                .and_then(|evidence| evidence.get("exceptionStackTrace"));
            let service_id = insight
                .as_ref()
                .and_then(|insight| insight.telemetry_service_id)
                .or_else(|| {
                    uuid_of(
                        evidence
                            .and_then(|evidence| evidence.get("serviceId"))
                            .and_then(Value::as_str),
                    )
                });
            let insight_id = insight.as_ref().and_then(|insight| insight.id);
            let (Some(insight_id), Some(service_id)) = (insight_id, service_id) else {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The missing stack trace insight names no service to watch in production.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            };
            let from = merged_at - Duration::days(MISSING_STACK_TRACE_FIX_THRESHOLDS.baseline_days);
            let measured = self
                .telemetry
                .measure_service_stack_traces(fix.project_id, service_id, from, merged_at, None)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's exceptions in the week before the merge could not be read in the 14 days after the fix merged, so stack trace coverage cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = MissingStackTraceFixBaseline {
                service_id: service_id.to_string(),
                insight_id: Some(insight_id.to_string()),
                total_count: measure.total_count,
                with_stack_trace_count: measure.with_stack_trace_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "missingStackTrace", json!(measured_baseline))
                .await?;
            let service_label = insight
                .as_ref()
                .and_then(|insight| insight.service_name.as_deref())
                .map_or_else(|| "the service".to_string(), quote_name);
            if let Some(thin) = decide_missing_stack_trace_baseline(measure, &service_label) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(service_id) = uuid_of(Some(&baseline.service_id)) else {
            return Ok(());
        };
        let Some(shipped) = self
            .await_deploy(fix, run, Some(service_id), merged_at)
            .await?
        else {
            return Ok(());
        };
        let thresholds = MISSING_STACK_TRACE_FIX_THRESHOLDS;
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
        if has_run_a_day
            && !shipped.is_new
            && !is_measure_due(
                watched,
                thresholds.min_watch_hours,
                thresholds.max_watch_days,
            )
        {
            return Ok(());
        }
        let mut since_deploy = None;
        if has_run_a_day {
            let measured: Result<MissingStackTraceMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, Some(service_id), &shipped, run.now)
                    .await?;
                self.telemetry
                    .measure_service_stack_traces(
                        fix.project_id,
                        service_id,
                        since_deploy_window_start(&shipped, version.as_deref()),
                        run.now,
                        version.as_deref(),
                    )
                    .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's exceptions since the deploy could not be read before the watch ended, so whether stack traces now arrive cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let service_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(fix.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?
        .flatten();
        let target = decide_missing_stack_trace_verdict(
            shipped.deployed_at,
            run.now,
            MissingStackTraceMeasure {
                total_count: baseline.total_count,
                with_stack_trace_count: baseline.with_stack_trace_count,
            },
            since_deploy,
            &shipped.label(),
            &service_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map_or_else(|| "the service".to_string(), quote_name),
        );
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: Some(service_id),
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            if let Some(insight_id) = uuid_of(baseline.insight_id.as_deref()) {
                self.mark_insight(fix, insight_id, status).await;
            }
        }
        Ok(())
    }

    /// The deploy that shipped the fix (`awaitDeploy`): the one its row records once it is
    /// watched, else the first recorded deploy since the merge that contains it. None while
    /// there is none - and when none did in time, or the host never said which commit the pull
    /// request merged as, the fix is settled unverifiable on the way.
    pub async fn await_deploy(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
    ) -> Result<Option<ShippedFix>, AiError> {
        if fix.production_status.as_deref() == Some(FixProductionStatus::Watching.as_str()) {
            if let Some(deployed_at) = fix.deployed_at {
                return Ok(Some(ShippedFix {
                    deployed_at,
                    deployed_version: fix.deployed_version.clone(),
                    deployed_commit_sha: fix.deployed_commit_sha.clone(),
                    is_new: false,
                }));
            }
        }
        if fix.merge_commit_sha.is_none() {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "GitHub did not say which commit the pull request merged as, so no deploy can be matched to the fix.",
                ),
                None,
            )
            .await?;
            return Ok(None);
        }
        let deploy = self
            .find_deploy_containing_fix(fix, service_id, merged_at, run)
            .await?;
        let Some(deploy) = deploy else {
            if let Some(waited) = decide_deploy_wait(merged_at, run.now) {
                self.settle(fix, run, waited, None).await?;
            }
            return Ok(None);
        };
        Ok(Some(ShippedFix {
            deployed_at: deploy.time,
            deployed_version: deploy.version,
            deployed_commit_sha: Some(deploy.commit_sha),
            is_new: true,
        }))
    }

    /// The version to read a deployed fix's telemetry by: the deploy's, once the service's own
    /// telemetry names it - else none, and the fix is read from the rollout grace on
    /// (`versionToRead`).
    pub async fn version_to_read(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        shipped: &ShippedFix,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let (Some(version), Some(service_id)) = (
            shipped
                .deployed_version
                .as_deref()
                .filter(|version| !version.is_empty()),
            service_id,
        ) else {
            return Ok(None);
        };
        let reports = self
            .telemetry
            .reports_version(project_id, service_id, version, shipped.deployed_at, now)
            .await?;
        Ok(reports.then(|| version.to_string()))
    }

    /// A read a check depends on, that may fail (`readOrSettle`): while there is time left the
    /// failure fails the check, which is tried again next time; once the time to tell is over,
    /// the fix is settled unverifiable instead of being retried for good.
    pub async fn read_or_settle<T>(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        is_over: bool,
        summary: &str,
        read: Result<T, String>,
    ) -> Result<Option<T>, AiError> {
        match read {
            Ok(value) => Ok(Some(value)),
            Err(error) if !is_over => Err(AiError::Internal(error)),
            Err(error) => {
                tracing::debug!(
                    "Fix verification: fix pull request {} could not be read in time, and is not verified: {error}",
                    fix.id
                );
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary),
                    None,
                )
                .await?;
                Ok(None)
            }
        }
    }

    /// The changes recorded since the merge, oldest first: the fix's service's and the whole
    /// project's, read apart so a busy project's other services cannot crowd the fix's deploy
    /// out of the read (`readChangesSinceMerge`). A fix with no service reads every change of
    /// the project. Only changes that name a commit are read.
    async fn read_changes_since_merge(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Vec<RecordedDeployChange>, String> {
        let commit_keys: Vec<String> = COMMIT_SHA_KEYS.iter().map(ToString::to_string).collect();
        let statement = |scope: Option<Option<Uuid>>| {
            let mut statement = Statement::from_sql(
                "SELECT _id, time, primaryEntityId, attributes FROM ChangeEventV1 WHERE projectId = ",
            );
            statement
                .push_param(ChParamType::String, project_id.to_string())
                .push_sql(" AND time >= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(merged_at))
                .push_sql(" AND time <= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(now))
                .push_sql(" AND hasAny(attributeKeys, ");
            statement.push_text_array_param(&commit_keys, ParamOptions::plain());
            statement.push_sql(")");
            match scope {
                Some(Some(service_id)) => {
                    statement
                        .push_sql(" AND primaryEntityId = ")
                        .push_param(ChParamType::String, service_id.to_string());
                }
                Some(None) => {
                    statement.push_sql(" AND primaryEntityId IS NULL");
                }
                None => {}
            }
            statement
                .push_sql(" ORDER BY time ASC LIMIT ")
                .push_param(ChParamType::UInt64, MAX_CHANGES_READ.to_string());
            statement
        };
        let scopes: Vec<Option<Option<Uuid>>> = match service_id {
            Some(service_id) => vec![Some(Some(service_id)), Some(None)],
            None => vec![None],
        };
        let settings = QuerySettings::interactive();
        let reads = futures::future::join_all(scopes.into_iter().map(|scope| {
            let statement = statement(scope);
            let settings = settings.clone();
            async move {
                self.clickhouse
                    .query_statement_rows::<Value>(&statement, &settings)
                    .await
                    .map_err(|error| error.to_string())
            }
        }))
        .await;
        let mut changes = Vec::new();
        for read in reads {
            for row in read? {
                let Some(time) = row
                    .get("time")
                    .and_then(|time| ou_db_ch::parse_datetime_value(time).ok())
                else {
                    continue;
                };
                changes.push(RecordedDeployChange {
                    id: row
                        .get("_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    time,
                    attributes: row
                        .get("attributes")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                });
            }
        }
        changes.sort_by_key(|change| change.time);
        Ok(changes)
    }

    /// The first deploy of the fix's service - or of the whole project - recorded since the
    /// merge that contains the fix's commit (`findDeployContainingFix`).
    pub async fn find_deploy_containing_fix(
        &self,
        fix: &FollowedFix,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
        run: &mut VerifierRun,
    ) -> Result<Option<FixDeploy>, AiError> {
        let Some(fix_commit_sha) = fix.merge_commit_sha.clone() else {
            return Ok(None);
        };
        let repository = fix.repository_name();
        let changes = self
            .read_changes_since_merge(fix.project_id, service_id, merged_at, run.now)
            .await
            .map_err(AiError::Internal)?;
        let mut compares = 0_usize;
        for change in changes {
            let commit_sha = first_value(&change.attributes, COMMIT_SHA_KEYS);
            let source = first_value(&change.attributes, SOURCE_KEYS);
            let repository_url = first_value(&change.attributes, REPOSITORY_URL_KEYS);
            let Some(commit_sha) = commit_sha.filter(|sha| is_commit_sha(sha.trim())) else {
                continue;
            };
            if OWN_CHANGE_SOURCES.contains(&source.as_deref().unwrap_or_default())
                || !is_same_repository(repository.as_ref(), repository_url.as_deref())
            {
                continue;
            }
            let deploy = FixDeploy {
                change_id: change.id,
                time: change.time,
                // Held to its column's length.
                version: first_value(&change.attributes, VERSION_KEYS)
                    .map(|version| js_prefix(&version, MAX_DEPLOYED_VERSION_LENGTH)),
                commit_sha,
            };
            if deploy_contains_fix(&deploy.commit_sha, &fix_commit_sha, None) {
                return Ok(Some(deploy));
            }
            let Some(repository) = repository.as_ref() else {
                continue;
            };
            let key = compare_key(
                fix.project_id,
                repository,
                &fix_commit_sha,
                &deploy.commit_sha,
            );
            let mut status = self.known_compares.lock().get(&key);
            if status.is_none() {
                if compares >= MAX_COMPARES_PER_FIX || run.failed_compares.contains(&key) {
                    continue;
                }
                compares += 1;
                status = self
                    .compare(
                        fix,
                        repository,
                        &fix_commit_sha,
                        &deploy.commit_sha,
                        &key,
                        run,
                    )
                    .await;
            }
            if deploy_contains_fix(&deploy.commit_sha, &fix_commit_sha, status.as_deref()) {
                return Ok(Some(deploy));
            }
        }
        Ok(None)
    }

    /// Occurrences of the exception in the deployed fix (`countOccurrencesSinceDeploy`): in its
    /// version when the deploy reported one the service's telemetry names too - so old pods
    /// still draining do not count - and otherwise from the rollout grace after it on.
    async fn count_occurrences_since_deploy(
        &self,
        exception: &WatchedException,
        fingerprints: &[String],
        shipped: &ShippedFix,
        now: DateTime<Utc>,
        service_id: Option<Uuid>,
    ) -> Result<u64, AiError> {
        let version = self
            .version_to_read(
                exception.project_id,
                service_id.or(exception.primary_entity_id),
                &ShippedFix {
                    is_new: false,
                    ..shipped.clone()
                },
                now,
            )
            .await
            .map_err(AiError::Internal)?;
        match version {
            Some(version) => {
                self.count_occurrences(
                    exception.project_id,
                    fingerprints,
                    shipped.deployed_at,
                    now,
                    Some(&version),
                )
                .await
            }
            None => {
                self.count_occurrences(
                    exception.project_id,
                    fingerprints,
                    shipped.deployed_at
                        + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes),
                    now,
                    None,
                )
                .await
            }
        }
    }

    /// The exception's occurrences - each once - between `start` and `end`, by its group's
    /// fingerprints, in one release when asked (`countOccurrences`).
    async fn count_occurrences(
        &self,
        project_id: Uuid,
        fingerprints: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        release: Option<&str>,
    ) -> Result<u64, AiError> {
        if end <= start || fingerprints.is_empty() {
            return Ok(0);
        }
        let mut statement =
            Statement::from_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        if let [fingerprint] = fingerprints {
            statement
                .push_sql(" AND fingerprint = ")
                .push_param(ChParamType::String, fingerprint.clone());
        } else {
            statement.push_sql(" AND fingerprint IN (");
            for (index, fingerprint) in fingerprints.iter().enumerate() {
                if index > 0 {
                    statement.push_sql(", ");
                }
                statement.push_param(ChParamType::String, fingerprint.clone());
            }
            statement.push_sql(")");
        }
        statement
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end));
        if let Some(release) = release {
            statement.push_sql(" AND release = ");
            statement.push_text_param(release, ParamOptions::plain());
        }
        statement.push_sql(" AND duplicateOf = ''");
        let rows = self
            .clickhouse
            .query_statement_rows::<Value>(&statement, &QuerySettings::interactive())
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?;
        Ok(rows.first().map_or(0, |row| count(row, "cnt")))
    }

    /// The code host's compare of the fix's commit with a deploy's (`compare`): GitHub's, or
    /// for a repository on GitLab, Forgejo or Gitea its server's. An answer is remembered for
    /// good; a failure - no token, a rate limit, the server down - is asked again next run.
    async fn compare(
        &self,
        fix: &FollowedFix,
        repository: &(String, String),
        fix_commit_sha: &str,
        deploy_commit_sha: &str,
        key: &str,
        run: &mut VerifierRun,
    ) -> Option<String> {
        let hosted_at = fix
            .repository
            .as_ref()
            .and_then(|repository| repository.hosted_at.as_deref());
        if CodeRepositoryType::read(hosted_at) != CodeRepositoryType::GitHub {
            return self
                .compare_on_code_host(fix, fix_commit_sha, deploy_commit_sha, key, run)
                .await;
        }
        let answered = match (self.token_for(fix, run).await, self.github_app.as_ref()) {
            (Some(token), Some(github_app)) => Some(
                github_app
                    .compare_commits(
                        token,
                        &repository.0,
                        &repository.1,
                        fix_commit_sha,
                        deploy_commit_sha,
                    )
                    .await,
            ),
            _ => None,
        };
        match answered {
            Some(Ok(CommitComparison::Answered(status)))
                if COMPARE_STATUSES.contains(&status.as_str()) =>
            {
                self.known_compares.lock().remember(key, &status);
                return Some(status);
            }
            // No such commit in the repository, or no history the two share.
            Some(Ok(CommitComparison::Unrelated)) => {
                self.known_compares.lock().remember(key, "");
                return None;
            }
            // An answer GitHub does not document is not taken as one.
            Some(Ok(CommitComparison::Answered(_))) => {}
            Some(Err(error)) => tracing::debug!(
                "Fix verification: could not compare {fix_commit_sha} with {deploy_commit_sha}: {error}"
            ),
            None => {}
        }
        run.failed_compares.insert(key.to_string());
        None
    }

    /// Whether a deploy contains the fix, asked of the fix's repository's own server through
    /// its connection (`compareOnCodeHost`): "ahead" when it does, "diverged" when it does not,
    /// "" for a commit the repository does not have. A plain Git server has no API to ask: only
    /// a deploy of the fix's own commit counts there.
    async fn compare_on_code_host(
        &self,
        fix: &FollowedFix,
        fix_commit_sha: &str,
        deploy_commit_sha: &str,
        key: &str,
        run: &mut VerifierRun,
    ) -> Option<String> {
        if let Some(reader) = self.reader_for(fix, run).await {
            if reader.can_compare_commits() {
                match reader.contains_commit(fix_commit_sha, deploy_commit_sha).await {
                    Ok(contains) => {
                        let status = if contains { "ahead" } else { "diverged" };
                        self.known_compares.lock().remember(key, status);
                        return Some(status.to_string());
                    }
                    Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                        self.known_compares.lock().remember(key, "");
                        return None;
                    }
                    Err(error) => tracing::debug!(
                        "Fix verification: could not compare {fix_commit_sha} with {deploy_commit_sha} on the repository's server: {error}"
                    ),
                }
            }
        }
        run.failed_compares.insert(key.to_string());
        None
    }

    /// The fix's repository's server, read once a run (`readerFor`).
    async fn reader_for<'run>(
        &self,
        fix: &FollowedFix,
        run: &'run mut VerifierRun,
    ) -> Option<&'run mut CodeHostConnectionApi> {
        let repository_id = fix.repository.as_ref()?.id;
        if let Entry::Vacant(vacant) = run.readers.entry(repository_id) {
            let reader = match &self.code_hosts {
                Some(code_hosts) => match CodeHostConnectionApi::for_repository(
                    Arc::clone(code_hosts.db()),
                    Arc::clone(code_hosts.transport()),
                    repository_id,
                )
                .await
                {
                    Ok(reader) => reader,
                    Err(error) => {
                        tracing::debug!(
                            "Fix verification: no reader for repository {repository_id}: {error}"
                        );
                        None
                    }
                },
                None => None,
            };
            vacant.insert(reader);
        }
        run.readers.get_mut(&repository_id)?.as_mut()
    }

    /// A read-only token of the installation the fix's repository is bound through - never one
    /// of another project's installation (`tokenFor`). It reads commits and pull requests.
    async fn token_for<'run>(
        &self,
        fix: &FollowedFix,
        run: &'run mut VerifierRun,
    ) -> Option<&'run CommitReadToken> {
        let repository = fix.repository.as_ref()?;
        let installation_id = repository.github_app_installation_id.clone()?;
        if let Entry::Vacant(vacant) = run.tokens.entry(installation_id.clone()) {
            let mut token = None;
            if let Some(github_app) = &self.github_app {
                match is_repository_installation_bound(
                    &self.db,
                    repository.project_id,
                    Some(&installation_id),
                )
                .await
                {
                    Ok(true) => match github_app.commit_read_token(&installation_id).await {
                        Ok(minted) => token = Some(minted),
                        Err(error) => tracing::debug!(
                            "Fix verification: no token for GitHub App installation {installation_id}: {error}"
                        ),
                    },
                    Ok(false) => {}
                    Err(error) => tracing::debug!(
                        "Fix verification: no token for GitHub App installation {installation_id}: {error}"
                    ),
                }
            }
            vacant.insert(token);
        }
        run.tokens.get(&installation_id)?.as_ref()
    }

    /// What the check measured before the merge, kept for every later check (`saveBaseline`):
    /// the sections a check's own never replaces are kept beside it; any other is not.
    pub async fn save_baseline(
        &self,
        fix: &mut FollowedFix,
        section: &str,
        value: Value,
    ) -> Result<(), AiError> {
        let mut baseline: Map<String, Value> = PRESERVED_BASELINE_SECTIONS
            .iter()
            .filter(|key| **key != section)
            .filter_map(|key| {
                fix.production_baseline
                    .get(*key)
                    .filter(|value| !value.is_null())
                    .map(|value| ((*key).to_string(), value.clone()))
            })
            .collect();
        baseline.insert(section.to_string(), value);
        let statement = if fix.is_linked_data_security_fix() {
            SAVE_LINKED_FIX_BASELINE_SQL
        } else {
            SAVE_BASELINE_SQL
        };
        sqlx::query(statement)
            .bind(fix.id)
            .bind(Value::Object(baseline.clone()))
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        fix.production_baseline = baseline;
        Ok(())
    }

    /// Writes `productionStatus`, `productionStatusAt`, and `productionSummary` directly on a
    /// linked Data Security fix (`FixProductionVerifier.writeFix`, used when a telemetry leak
    /// baseline is unreadable on link creation).
    pub async fn write_linked_fix_verdict(
        &self,
        fix: &mut FollowedFix,
        status: FixProductionStatus,
        summary: &str,
        at: DateTime<Utc>,
    ) -> Result<(), AiError> {
        let verdict = fit_verdict(FixProductionVerdict::new(status, summary));
        let statement = if fix.is_linked_data_security_fix() {
            SETTLE_LINKED_FIX_SQL
        } else {
            SETTLE_SQL
        };
        sqlx::query(statement)
            .bind(fix.id)
            .bind(verdict.status.as_str())
            .bind(&verdict.summary)
            .bind(Some(at))
            .bind(None::<DateTime<Utc>>)
            .bind(None::<String>)
            .bind(None::<String>)
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        fix.production_status = Some(verdict.status.as_str().to_string());
        fix.production_summary = Some(verdict.summary);
        fix.production_status_at = Some(at);
        if fix.is_linked_data_security_fix() {
            fix.linked_fix_shown_written = true;
        }
        Ok(())
    }

    /// Records a verdict on the fix (`settle`); the status's time moves only when the status
    /// does. A check that learns nothing new writes nothing. A fix newly regressed teaches its
    /// repository a lesson, and one newly verified or regressed is announced to the agents and
    /// MCP clients that follow its project.
    pub async fn settle(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        verdict: FixProductionVerdict,
        deploy: Option<&ShippedFix>,
    ) -> Result<(), AiError> {
        // Held to its column, so a long name never fails the write.
        let verdict = fit_verdict(verdict);
        let status_changed = fix.production_status.as_deref() != Some(verdict.status.as_str());
        if !status_changed
            && fix.production_summary.as_deref() == Some(verdict.summary.as_str())
            && deploy.is_none()
        {
            return Ok(());
        }
        let statement = if fix.is_linked_data_security_fix() {
            SETTLE_LINKED_FIX_SQL
        } else {
            SETTLE_SQL
        };
        sqlx::query(statement)
            .bind(fix.id)
            .bind(verdict.status.as_str())
            .bind(&verdict.summary)
            .bind(status_changed.then_some(run.now))
            .bind(deploy.map(|deploy| deploy.deployed_at))
            .bind(
                deploy
                    .and_then(|deploy| deploy.deployed_version.clone())
                    .filter(|version| !version.is_empty()),
            )
            .bind(
                deploy
                    .and_then(|deploy| deploy.deployed_commit_sha.clone())
                    .filter(|sha| !sha.is_empty()),
            )
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        fix.production_status = Some(verdict.status.as_str().to_string());
        fix.production_summary = Some(verdict.summary.clone());
        if status_changed {
            fix.production_status_at = Some(run.now);
        }
        if let Some(deploy) = deploy {
            fix.deployed_at = Some(deploy.deployed_at);
            if let Some(version) = deploy.deployed_version.clone().filter(|v| !v.is_empty()) {
                fix.deployed_version = Some(version);
            }
            if let Some(sha) = deploy
                .deployed_commit_sha
                .clone()
                .filter(|sha| !sha.is_empty())
            {
                fix.deployed_commit_sha = Some(sha);
            }
        }
        if fix.is_linked_data_security_fix() {
            fix.linked_fix_shown_written = true;
            return Ok(());
        }
        let is_newly_decided = status_changed
            && matches!(
                verdict.status,
                FixProductionStatus::Verified | FixProductionStatus::Regressed
            );
        if is_newly_decided {
            self.after_verdict(fix, &verdict, deploy, run.now).await;
        }
        if status_changed && verdict.status == FixProductionStatus::Regressed {
            self.keep_regression_lesson(fix, &verdict, run.now).await;
            let summary = Some(verdict.summary.as_str())
                .filter(|summary| !summary.is_empty())
                .or(fix.production_summary.as_deref())
                .unwrap_or_default()
                .to_string();
            self.record_regression_demotion(fix, &summary, run.now)
                .await;
        }
        let is_decided = matches!(
            verdict.status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        );
        if status_changed && is_decided {
            self.publish_verdict(fix, &verdict).await;
        }
        Ok(())
    }

    /// The lesson a fix newly regressed teaches its repository, so the next fix there is told
    /// not to repeat it (`CodeRepositoryLessonStore.captureFromProductionRegression`). Best
    /// effort: one that cannot be kept, or that its repository's readers may not all see, is
    /// logged.
    async fn keep_regression_lesson(
        &self,
        fix: &FollowedFix,
        verdict: &FixProductionVerdict,
        now: DateTime<Utc>,
    ) {
        let Some(lessons) = &self.lessons else {
            return;
        };
        let kept = lessons
            .capture_production_regression(
                fix.id,
                &verdict.summary,
                fix.deployed_version.as_deref(),
                now,
            )
            .await;
        match kept {
            CaptureOutcome::Recorded(recorded) => tracing::info!(
                "Fix verification: fix pull request {} regressed; its repository keeps {} new and {} reinforced lesson(s).",
                fix.id,
                recorded.added_count,
                recorded.reinforced_count
            ),
            CaptureOutcome::Skipped(reason) => tracing::debug!(
                "Fix verification: fix pull request {} regressed; no lesson kept ({reason}).",
                fix.id
            ),
        }
    }

    /// `fix.verified` or `fix.regressed`, to the agents and MCP clients that follow the
    /// project (`McpEventBroadcaster.publishFixVerdict`). Best effort.
    async fn publish_verdict(&self, fix: &FollowedFix, verdict: &FixProductionVerdict) {
        let Some(publisher) = &self.publisher else {
            return;
        };
        let mut details = Map::new();
        details.insert("pullRequestRecordId".to_string(), json!(fix.id.to_string()));
        if let Some(ai_run_id) = fix.ai_run_id {
            details.insert("aiRunId".to_string(), json!(ai_run_id.to_string()));
        }
        if let Some(version) = &fix.deployed_version {
            details.insert("deployedVersion".to_string(), json!(version));
        }
        if let Some(sha) = &fix.deployed_commit_sha {
            details.insert("deployedCommitSha".to_string(), json!(sha));
        }
        let summary = if verdict.summary.is_empty() {
            fix.production_summary.clone().unwrap_or_default()
        } else {
            verdict.summary.clone()
        };
        publisher
            .publish(ClosedLoopEventNotification {
                event_type: if verdict.status == FixProductionStatus::Verified {
                    "fix.verified".to_string()
                } else {
                    "fix.regressed".to_string()
                },
                project_id: fix.project_id.to_string(),
                service_id: None,
                service_name: None,
                code_repository_id: fix.code_repository_id.map(|id| id.to_string()),
                repository_full_name: None,
                pull_request_number: fix
                    .pull_request_number
                    .and_then(|number| u64::try_from(number).ok()),
                pull_request_url: fix.pull_request_url.clone(),
                severity: None,
                summary,
                details,
                is_private_record: false,
            })
            .await;
    }

    /// A fix shown working in production resolves its exception; one that did not reopens it,
    /// as an occurrence after a person's resolve reopens it at ingest (`markException`).
    async fn mark_exception(
        &self,
        exception: &WatchedException,
        is_resolved: bool,
        now: DateTime<Utc>,
    ) -> Result<(), AiError> {
        if exception.is_resolved == is_resolved {
            return Ok(());
        }
        let now = json!(now.to_rfc3339());
        let data: Map<String, Value> = if is_resolved {
            Map::from_iter([
                ("isResolved".to_string(), json!(true)),
                ("markedAsResolvedAt".to_string(), now),
            ])
        } else {
            Map::from_iter([
                ("isResolved".to_string(), json!(false)),
                ("regressedAt".to_string(), now),
            ])
        };
        let table = ou_db_pg::metadata::find_table("TelemetryException")
            .ok_or_else(|| AiError::Internal("The exceptions' table is not known.".to_string()))?;
        self.db
            .update_one_by_id(table, exception.id, data, None, &InteractionProps::root())
            .await
            .map_err(database_error)?;
        Ok(())
    }

    /// A verified fix resolves the insight that asked for it; a regressed one puts it back in
    /// front of people (`markInsight`). An insight someone dismissed stays dismissed, and one
    /// already where the verdict would put it is left as it is. A failure is logged: the
    /// verdict stands either way.
    async fn mark_insight(&self, fix: &FollowedFix, insight_id: Uuid, status: FixProductionStatus) {
        let marked = async {
            let current: Option<String> = sqlx::query_scalar(
                r#"SELECT "status" FROM "AIInsight"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(insight_id)
            .bind(fix.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
            let Some(current) = current else {
                return Ok(());
            };
            if current == INSIGHT_DISMISSED {
                return Ok(());
            }
            let next = if status == FixProductionStatus::Verified {
                INSIGHT_RESOLVED
            } else {
                INSIGHT_ACTION_REQUIRED
            };
            if current == next {
                return Ok(());
            }
            let table = ou_db_pg::metadata::find_table("AIInsight").ok_or_else(|| {
                AiError::Internal("The insights' table is not known.".to_string())
            })?;
            self.db
                .update_one_by_id(
                    table,
                    insight_id,
                    Map::from_iter([("status".to_string(), json!(next))]),
                    None,
                    &InteractionProps::root(),
                )
                .await
                .map_err(database_error)?;
            Ok::<(), AiError>(())
        };
        if let Err(error) = marked.await {
            tracing::error!(
                "Fix verification: could not update insight {insight_id} after fix pull request {} was decided: {error}",
                fix.id
            );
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
mod tests {
    use super::*;

    #[test]
    fn a_github_repository_is_named_from_its_address_however_written() {
        for (value, named) in [
            ("https://github.com/acme/api", Some(("acme", "api"))),
            ("https://github.com/acme/api.git", Some(("acme", "api"))),
            ("https://www.github.com/acme/api/", Some(("acme", "api"))),
            ("git@github.com:acme/api.git", Some(("acme", "api"))),
            ("ssh://git@github.com/acme/api", Some(("acme", "api"))),
            ("acme/api", Some(("acme", "api"))),
            (" acme/api.js ", Some(("acme", "api.js"))),
            ("https://gitlab.com/acme/api", None),
            ("acme", None),
            ("acme/api/extra", None),
            ("", None),
        ] {
            assert_eq!(
                parse_github_repository_name(value),
                named.map(|(owner, name)| (owner.to_string(), name.to_string())),
                "{value}"
            );
        }
    }

    #[test]
    fn a_deploy_of_another_repository_is_no_deploy_of_the_fix() {
        let repository = ("Acme".to_string(), "API".to_string());
        assert!(is_same_repository(
            Some(&repository),
            Some("https://github.com/acme/api.git")
        ));
        assert!(!is_same_repository(Some(&repository), Some("acme/web")));
        // One it cannot name, or none named, may be it.
        assert!(is_same_repository(
            Some(&repository),
            Some("https://gitlab.example.com/acme/api")
        ));
        assert!(is_same_repository(Some(&repository), None));
        assert!(is_same_repository(None, Some("acme/web")));
    }

    #[test]
    fn compare_answers_are_remembered_and_the_oldest_forgotten_past_the_cap() {
        let mut known = KnownCompares::default();
        for index in 0..=MAX_KNOWN_COMPARES {
            known.remember(&format!("key-{index}"), "ahead");
        }
        assert_eq!(known.len(), MAX_KNOWN_COMPARES);
        assert_eq!(known.get("key-0"), None);
        assert_eq!(known.get("key-1").as_deref(), Some("ahead"));
        known.remember("key-1", "");
        assert_eq!(known.get("key-1").as_deref(), Some(""));
        assert_eq!(known.len(), MAX_KNOWN_COMPARES);
    }

    #[test]
    fn the_first_check_of_the_hour_is_the_first_quarter() {
        let at = |minute: u32| Utc::now().with_minute(minute).unwrap_or_default();
        assert!(is_first_check_of_the_hour(at(0)));
        assert!(is_first_check_of_the_hour(at(14)));
        assert!(!is_first_check_of_the_hour(at(15)));
        assert!(!is_first_check_of_the_hour(at(59)));
    }

    #[test]
    fn a_compare_key_is_the_projects_own_and_reads_the_same_in_any_case() {
        let project = Uuid::from_u128(7);
        let key = compare_key(
            project,
            &("Acme".to_string(), "API".to_string()),
            "ABC1234",
            "def5678",
        );
        assert_eq!(key, format!("{project}:acme/api:abc1234...def5678"));
        assert_ne!(
            key,
            compare_key(
                Uuid::from_u128(8),
                &("Acme".to_string(), "API".to_string()),
                "ABC1234",
                "def5678"
            )
        );
    }

    #[test]
    fn a_run_summary_says_what_was_left_and_why() {
        let report = VerifyReport {
            due: 5,
            checked: 2,
            failed: 1,
            not_checked_here: 1,
            stopped_at_deadline: true,
        };
        assert_eq!(
            report.summary(),
            "AIAgent:VerifyFixesInProduction: checked 2 of 5 merged fix pull request(s) not decided yet; 1 could not be checked and are checked again next time; 1 are watched with a check this server does not run yet, and are left as they are; out of time, the rest are checked next time."
        );
    }
}
