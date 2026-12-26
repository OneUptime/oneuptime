//! How much autonomy a code-fix lane has earned (Node's `Utils/AI/AutonomyTrustScorer` over
//! `Types/AI/AutonomyTrustLevel`): from the pull requests AI opened for one kind of task, how
//! many were merged, green in CI and verified in production, scored against each level's
//! thresholds, and held back after a production regression until enough verified fixes follow.
//!
//! The words a lane shows (its next level's first unmet requirement) are Node's, so the AI
//! Insights overview reads the same whichever server answers.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use serde_json::{json, Value};

/// A lane's autonomy (`AutonomyTrustLevel`), lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AutonomyTrustLevel {
    /// Level 0: people start every fix.
    Manual,
    /// Level 1: AI opens pull requests on its own.
    AutoPullRequest,
    /// Level 2: AI opens pull requests and repairs failing CI.
    AutoPullRequestWithCiRepair,
    /// Level 3: AI may merge into canary when every gate passes.
    AutoMergeCanary,
}

impl AutonomyTrustLevel {
    /// Every level, lowest first.
    pub const ALL: [Self; 4] = [
        Self::Manual,
        Self::AutoPullRequest,
        Self::AutoPullRequestWithCiRepair,
        Self::AutoMergeCanary,
    ];

    /// Its number, as the API carries it.
    pub const fn value(self) -> u8 {
        match self {
            Self::Manual => 0,
            Self::AutoPullRequest => 1,
            Self::AutoPullRequestWithCiRepair => 2,
            Self::AutoMergeCanary => 3,
        }
    }

    /// The level a JSON value names exactly (`isValidAutonomyTrustLevel`): an integer from 0
    /// to 3.
    pub fn from_json(value: &Value) -> Option<Self> {
        let number = value.as_f64()?;
        if number.fract() != 0.0 {
            return None;
        }
        Self::ALL
            .into_iter()
            .find(|level| f64::from(level.value()) == number)
    }

    /// Its label (`AUTONOMY_TRUST_LEVEL_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Manual => "Level 0: Manual",
            Self::AutoPullRequest => "Level 1: Auto-PR",
            Self::AutoPullRequestWithCiRepair => "Level 2: Auto-PR + CI Self-Repair",
            Self::AutoMergeCanary => "Level 3: Policy-Gated Auto-Merge into Canary",
        }
    }

    /// The level above, if any.
    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Manual => Some(Self::AutoPullRequest),
            Self::AutoPullRequest => Some(Self::AutoPullRequestWithCiRepair),
            Self::AutoPullRequestWithCiRepair => Some(Self::AutoMergeCanary),
            Self::AutoMergeCanary => None,
        }
    }
}

/// The lanes AI may auto-merge in, once earned (`DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES`),
/// which are also the lanes the overview always shows (`CLOSED_LOOP_CORE_AUTONOMY_LANES`).
pub const DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES: [CodeFixTaskType; 6] = [
    CodeFixTaskType::ImproveInstrumentation,
    CodeFixTaskType::ImproveLogging,
    CodeFixTaskType::ImproveTracing,
    CodeFixTaskType::FixSensitiveDataInTelemetry,
    CodeFixTaskType::ImproveExceptionHandling,
    CodeFixTaskType::FixException,
];

/// The lanes AI never auto-merges in (`NEVER_AUTO_MERGE_TASK_TYPES`).
pub(super) const NEVER_AUTO_MERGE_TASK_TYPES: [CodeFixTaskType; 7] = [
    CodeFixTaskType::CodeRequest,
    CodeFixTaskType::FixInfrastructureCode,
    CodeFixTaskType::FixCostOptimization,
    CodeFixTaskType::WriteRegressionTest,
    CodeFixTaskType::GitHubPullRequestReview,
    CodeFixTaskType::GitHubPullRequestProductionReview,
    CodeFixTaskType::GitHubPullRequestRevision,
];

/// The task type a stored value names exactly, if any (`CodeFixTaskTypeHelper.isValidTaskType`).
pub fn parse_task_type(value: &str) -> Option<CodeFixTaskType> {
    CodeFixTaskType::ALL
        .into_iter()
        .find(|task_type| task_type.as_str() == value)
}

/// A lane's name on the overview (`CLOSED_LOOP_LANE_LABELS`).
pub const fn lane_label(task_type: CodeFixTaskType) -> &'static str {
    match task_type {
        CodeFixTaskType::FixException => "Exception Fixes",
        CodeFixTaskType::ImproveInstrumentation => "Instrumentation Improvements",
        CodeFixTaskType::ImproveLogging => "Logging Hygiene",
        CodeFixTaskType::ImproveTracing => "Tracing Hygiene",
        CodeFixTaskType::FixSensitiveDataInTelemetry => "Telemetry Leak Scrubbing",
        CodeFixTaskType::ImproveExceptionHandling => "Exception Handling",
        CodeFixTaskType::WriteRegressionTest => "Regression Tests",
        CodeFixTaskType::FixPerformance => "Performance Fixes",
        CodeFixTaskType::FixFromIncident => "Incident Root Cause Fixes",
        CodeFixTaskType::GitHubIssueFix => "GitHub Issue Fixes",
        CodeFixTaskType::GitHubPullRequestRevision => "Pull Request Revisions",
        CodeFixTaskType::GitHubPullRequestReview => "Pull Request Reviews",
        CodeFixTaskType::GitHubPullRequestProductionReview => "Production Reviews",
        CodeFixTaskType::CodeRequest => "Code Requests",
        CodeFixTaskType::FixInfrastructureCode => "Infrastructure Code Fixes",
        CodeFixTaskType::FixRumUx => "Frontend UX Fixes",
        CodeFixTaskType::FixCostOptimization => "Cost Optimization Fixes",
        CodeFixTaskType::FixLlmQuality => "LLM Quality & Eval Fixes",
    }
}

/// Whether a lane may reach Level 3 (`AutonomyTrustScorer.isAllowlistedTaskType`, with no
/// project allowlist).
pub fn is_allowlisted_task_type(task_type: CodeFixTaskType) -> bool {
    !NEVER_AUTO_MERGE_TASK_TYPES.contains(&task_type)
        && DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.contains(&task_type)
}

/// What each level asks for (`AutonomyTrustThresholds`, `DEFAULT_AUTONOMY_TRUST_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutonomyTrustThresholds {
    /// How many days back outcomes count.
    pub lookback_window_days: i64,
    /// Level 1: decided pull requests.
    pub level1_min_sample_size: u64,
    /// Level 1: merged share of decided pull requests.
    pub level1_min_acceptance_rate: f64,
    /// Level 1: green share of CI results.
    pub level1_min_ci_green_rate: f64,
    /// Level 2: decided pull requests.
    pub level2_min_sample_size: u64,
    /// Level 2: merged share of decided pull requests.
    pub level2_min_acceptance_rate: f64,
    /// Level 2: CI results seen.
    pub level2_min_ci_observed: u64,
    /// Level 2: green share of CI results.
    pub level2_min_ci_green_rate: f64,
    /// Level 2: settled production verifications.
    pub level2_min_settled_verifications: u64,
    /// Level 2: verified share of settled verifications.
    pub level2_min_verified_rate: f64,
    /// Level 3: decided pull requests.
    pub level3_min_sample_size: u64,
    /// Level 3: merged share of decided pull requests.
    pub level3_min_acceptance_rate: f64,
    /// Level 3: CI results seen.
    pub level3_min_ci_observed: u64,
    /// Level 3: green share of CI results.
    pub level3_min_ci_green_rate: f64,
    /// Level 3: settled production verifications.
    pub level3_min_settled_verifications: u64,
    /// Level 3: verified share of settled verifications.
    pub level3_min_verified_rate: f64,
    /// Level 3: verified fixes in a row since the last regression.
    pub level3_min_zero_regression_streak: u64,
    /// Hours a demotion holds whatever follows it.
    pub demotion_cooldown_hours: i64,
}

/// Hard minimum sample floor for Level 3 policy-gated auto-merge
/// (`AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE`): callers can never weaken Level 3 below 20
/// decided pull requests, 20 CI observations, or 20 settled production verifications.
pub const AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE: u64 = 20;

/// The default lookback (`DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS`).
pub(super) const DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS: i64 = 90;

impl Default for AutonomyTrustThresholds {
    fn default() -> Self {
        Self {
            lookback_window_days: DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS,
            level1_min_sample_size: 3,
            level1_min_acceptance_rate: 0.6,
            level1_min_ci_green_rate: 0.6,
            level2_min_sample_size: 10,
            level2_min_acceptance_rate: 0.75,
            level2_min_ci_observed: 5,
            level2_min_ci_green_rate: 0.75,
            level2_min_settled_verifications: 5,
            level2_min_verified_rate: 0.8,
            level3_min_sample_size: 20,
            level3_min_acceptance_rate: 0.9,
            level3_min_ci_observed: 20,
            level3_min_ci_green_rate: 0.9,
            level3_min_settled_verifications: 20,
            level3_min_verified_rate: 0.95,
            level3_min_zero_regression_streak: 10,
            demotion_cooldown_hours: 0,
        }
    }
}

impl AutonomyTrustThresholds {
    /// The defaults, looking `days` back (`resolveThresholds({ lookbackWindowDays })`): a
    /// window under a day is the default one.
    pub fn looking_back(days: i64) -> Self {
        Self {
            lookback_window_days: if days < 1 {
                DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS
            } else {
                days
            },
            ..Self::default()
        }
    }

    /// Clamps `self` so Level 3's hard minimum sample floor
    /// ([`AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE`]) can never be bypassed (`resolveThresholds`).
    #[must_use]
    pub fn clamped(&self) -> Self {
        Self {
            lookback_window_days: if self.lookback_window_days < 1 {
                DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS
            } else {
                self.lookback_window_days
            },
            level3_min_sample_size: self
                .level3_min_sample_size
                .max(AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE),
            level3_min_ci_observed: self
                .level3_min_ci_observed
                .max(AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE),
            level3_min_settled_verifications: self
                .level3_min_settled_verifications
                .max(AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE),
            ..*self
        }
    }
}

/// One pull request AI opened, as the scorer reads it (`AutonomyTaskOutcomeRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct AutonomyTaskOutcome {
    /// The pull request's record.
    pub pull_request_id: String,
    /// Its number on the code host.
    pub pull_request_number: Option<i64>,
    /// Its project.
    pub project_id: String,
    /// Its repository, or the project's scope.
    pub code_repository_id: String,
    /// The lane it belongs to.
    pub task_type: CodeFixTaskType,
    /// `open`, `closed` or `merged`.
    pub pull_request_state: String,
    /// What CI said of it.
    pub ci_status: Option<String>,
    /// What production showed after it was merged.
    pub production_status: Option<String>,
    /// When it was opened.
    pub created_at: DateTime<Utc>,
    /// When it was merged.
    pub merged_at: Option<DateTime<Utc>>,
    /// When its outcome settled.
    pub settled_at: Option<DateTime<Utc>>,
}

/// A lane held back after a production regression (`AutonomyDemotionRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct AutonomyDemotion {
    /// Its project.
    pub project_id: String,
    /// Its repository, or the project's scope.
    pub code_repository_id: String,
    /// The lane.
    pub task_type: CodeFixTaskType,
    /// When it was demoted, as stored.
    pub demoted_at: String,
    /// Why.
    pub reason: String,
    /// The number of the pull request that regressed, if known.
    pub regressed_pull_request_number: Option<i64>,
}

impl AutonomyDemotion {
    /// When it was demoted, if the stored time reads.
    pub fn demoted_at_time(&self) -> Option<DateTime<Utc>> {
        parse_time(&self.demoted_at)
    }
}

/// A time as `Date.parse` reads the ISO times OneUptime stores.
pub(super) fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// A time as `Date.toISOString` writes it.
pub(super) fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a lane's outcomes add up to (`AutonomyTrustMetrics`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutonomyTrustMetrics {
    /// Pull requests in the window.
    pub total_pull_requests: u64,
    /// Merged.
    pub merged_count: u64,
    /// Closed without being merged.
    pub closed_unmerged_count: u64,
    /// Still open.
    pub open_count: u64,
    /// Merged or closed.
    pub decided_pull_requests: u64,
    /// Merged share of decided.
    pub acceptance_rate: Option<f64>,
    /// Green in CI.
    pub ci_green_count: u64,
    /// Red in CI.
    pub ci_failed_count: u64,
    /// Green or red in CI.
    pub ci_observed_count: u64,
    /// Green share of those.
    pub ci_green_rate: Option<f64>,
    /// Merged and verified in production.
    pub verified_count: u64,
    /// Merged and regressed in production.
    pub regressed_count: u64,
    /// Merged and not verifiable.
    pub unverifiable_count: u64,
    /// Merged and still being watched.
    pub pending_verification_count: u64,
    /// Verified or regressed.
    pub settled_verification_count: u64,
    /// Verified share of those.
    pub verified_rate: Option<f64>,
    /// Verified in a row, latest last.
    pub zero_regression_streak: u64,
    /// Verified in a row since the demotion.
    pub post_demotion_verified_streak: u64,
    /// When the latest regression settled.
    pub last_regressed_at: Option<String>,
}

/// One requirement of a level (`AutonomyRequirementCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutonomyRequirementCheck {
    /// Whether it is met.
    pub met: bool,
    /// What it says.
    pub message: String,
}

/// How a lane scored (`AutonomyTrustEvaluation`), as far as the overview reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct AutonomyTrustEvaluation {
    /// The lane.
    pub task_type: CodeFixTaskType,
    /// The level it earned.
    pub earned_level: AutonomyTrustLevel,
    /// Whether a regression holds it back.
    pub is_demoted: bool,
    /// The demotion that does.
    pub active_demotion: Option<AutonomyDemotion>,
    /// Whether it may reach Level 3.
    pub is_allowlisted_task_type: bool,
    /// What its outcomes add up to.
    pub metrics: AutonomyTrustMetrics,
    /// The level above, if any.
    pub next_level: Option<AutonomyTrustLevel>,
    /// The next level's requirements met and in all.
    pub promotion_progress: Option<(usize, usize)>,
    /// What the next level still needs, in its order.
    pub blocking_reasons: Vec<String>,
}

/// A settled outcome, in the order streaks are read (`NormalizedSettledOutcome`).
#[derive(Debug, Clone)]
struct Settled {
    verified: bool,
    at: DateTime<Utc>,
    pull_request_number: i64,
    pull_request_id: String,
    index: usize,
}

fn normalize_id(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn ratio(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        return None;
    }
    Some(part as f64 / whole as f64)
}

/// A rate as `Math.round(rate * 100)` shows it.
pub(super) fn round_percent(rate: f64) -> i64 {
    (rate * 100.0).round() as i64
}

fn format_percent(rate: Option<f64>) -> String {
    match rate {
        Some(rate) if rate.is_finite() => format!("{}%", round_percent(rate)),
        _ => "N/A".to_string(),
    }
}

fn format_threshold(rate: f64) -> String {
    format!("{}%", round_percent(rate))
}

/// Verified outcomes at the end of `settled`, in a row (`computeTrailingVerifiedStreak`).
fn trailing_verified_streak<'a>(settled: impl DoubleEndedIterator<Item = &'a Settled>) -> u64 {
    settled.rev().take_while(|entry| entry.verified).count() as u64
}

/// How a lane scored (`AutonomyTrustScorer.score`): its outcomes in `project_id` and
/// `code_repository_id` within the lookback, the levels they pass, and the demotion that
/// holds it below Level 3 until enough verified fixes follow.
pub fn score(
    project_id: &str,
    code_repository_id: &str,
    task_type: CodeFixTaskType,
    outcomes: &[AutonomyTaskOutcome],
    active_demotion: Option<&AutonomyDemotion>,
    thresholds: &AutonomyTrustThresholds,
    now: DateTime<Utc>,
) -> AutonomyTrustEvaluation {
    let clamped_thresholds = thresholds.clamped();
    let thresholds = &clamped_thresholds;
    let window_start = now - Duration::days(thresholds.lookback_window_days);
    let target_project = normalize_id(project_id);
    let target_repository = normalize_id(code_repository_id);
    let mut metrics = AutonomyTrustMetrics::default();
    let mut settled: Vec<Settled> = Vec::new();
    for (index, outcome) in outcomes.iter().enumerate() {
        if normalize_id(&outcome.project_id) != target_project
            || normalize_id(&outcome.code_repository_id) != target_repository
            || outcome.task_type != task_type
        {
            continue;
        }
        let at = outcome
            .settled_at
            .or(outcome.merged_at)
            .unwrap_or(outcome.created_at);
        if at < window_start || at > now {
            continue;
        }
        metrics.total_pull_requests += 1;
        let merged = outcome.pull_request_state == "merged";
        match outcome.pull_request_state.as_str() {
            "merged" => metrics.merged_count += 1,
            "closed" => metrics.closed_unmerged_count += 1,
            "open" => metrics.open_count += 1,
            _ => {}
        }
        match outcome.ci_status.as_deref() {
            Some("Green") => metrics.ci_green_count += 1,
            Some("Red") => metrics.ci_failed_count += 1,
            _ => {}
        }
        if !merged {
            continue;
        }
        match outcome.production_status.as_deref() {
            Some(status @ ("Verified" | "Regressed")) => {
                let verified = status == "Verified";
                if verified {
                    metrics.verified_count += 1;
                } else {
                    metrics.regressed_count += 1;
                }
                settled.push(Settled {
                    verified,
                    at,
                    pull_request_number: outcome.pull_request_number.unwrap_or(0),
                    pull_request_id: outcome.pull_request_id.clone(),
                    index,
                });
            }
            Some("Unverifiable") => metrics.unverifiable_count += 1,
            Some("AwaitingDeploy" | "Watching") => metrics.pending_verification_count += 1,
            _ => {}
        }
    }
    settled.sort_by(|a, b| {
        a.at.cmp(&b.at)
            .then(a.pull_request_number.cmp(&b.pull_request_number))
            .then_with(|| a.pull_request_id.cmp(&b.pull_request_id))
            .then(a.index.cmp(&b.index))
    });
    metrics.decided_pull_requests = metrics.merged_count + metrics.closed_unmerged_count;
    metrics.acceptance_rate = ratio(metrics.merged_count, metrics.decided_pull_requests);
    metrics.ci_observed_count = metrics.ci_green_count + metrics.ci_failed_count;
    metrics.ci_green_rate = ratio(metrics.ci_green_count, metrics.ci_observed_count);
    metrics.settled_verification_count = metrics.verified_count + metrics.regressed_count;
    metrics.verified_rate = ratio(metrics.verified_count, metrics.settled_verification_count);
    metrics.zero_regression_streak = trailing_verified_streak(settled.iter());
    metrics.last_regressed_at = settled
        .iter()
        .rev()
        .find(|entry| !entry.verified)
        .map(|entry| iso(entry.at));

    let matched_demotion = active_demotion.filter(|demotion| {
        normalize_id(&demotion.project_id) == target_project
            && normalize_id(&demotion.code_repository_id) == target_repository
            && demotion.task_type == task_type
    });
    metrics.post_demotion_verified_streak = metrics.zero_regression_streak;
    let mut is_demotion_active = false;
    let mut cooldown_ends_at: Option<String> = None;
    if let Some(demotion) = matched_demotion {
        match demotion.demoted_at_time() {
            None => {
                metrics.post_demotion_verified_streak = 0;
                is_demotion_active = true;
            }
            Some(demoted_at) => {
                metrics.post_demotion_verified_streak =
                    trailing_verified_streak(settled.iter().filter(|entry| entry.at > demoted_at));
                let cooldown = Duration::hours(thresholds.demotion_cooldown_hours);
                let cooling = thresholds.demotion_cooldown_hours > 0 && now - demoted_at < cooldown;
                if cooling {
                    cooldown_ends_at = Some(iso(demoted_at + cooldown));
                }
                if metrics.post_demotion_verified_streak
                    < thresholds.level3_min_zero_regression_streak
                    || cooling
                {
                    is_demotion_active = true;
                }
            }
        }
    }

    let is_allowlisted = is_allowlisted_task_type(task_type);
    let level1 = level1_checks(&metrics, thresholds);
    let passes_level1 = level1.iter().all(|check| check.met);
    let level2 = level2_checks(&metrics, thresholds);
    let passes_level2 = passes_level1 && level2.iter().all(|check| check.met);
    let level3 = level3_checks(&metrics, thresholds, is_allowlisted, task_type);
    let passes_level3 = passes_level2 && level3.iter().all(|check| check.met);
    let raw_level = if passes_level3 {
        AutonomyTrustLevel::AutoMergeCanary
    } else if passes_level2 {
        AutonomyTrustLevel::AutoPullRequestWithCiRepair
    } else if passes_level1 {
        AutonomyTrustLevel::AutoPullRequest
    } else {
        AutonomyTrustLevel::Manual
    };
    let earned_level = if is_demotion_active {
        raw_level.min(AutonomyTrustLevel::AutoPullRequestWithCiRepair)
    } else {
        raw_level
    };

    let next_level = earned_level.next();
    let mut promotion_progress = None;
    let mut blocking_reasons = Vec::new();
    if let Some(next) = next_level {
        let mut checks = match next {
            AutonomyTrustLevel::AutoPullRequest => level1,
            AutonomyTrustLevel::AutoPullRequestWithCiRepair => level2,
            _ => level3,
        };
        if next == AutonomyTrustLevel::AutoMergeCanary && is_demotion_active {
            if let Some(demotion) = matched_demotion {
                let required = thresholds.level3_min_zero_regression_streak;
                let current = metrics.post_demotion_verified_streak;
                let on_pull_request = demotion
                    .regressed_pull_request_number
                    .filter(|number| *number != 0)
                    .map(|number| format!(" on PR #{number}"))
                    .unwrap_or_default();
                checks.push(AutonomyRequirementCheck {
                    met: false,
                    message: format!(
                        "Demoted to Level 2 after production regression{on_pull_request}; need {required} consecutive verified fixes after demotion to re-earn Level 3 (currently {current}/{required})."
                    ),
                });
                if let Some(ends_at) = &cooldown_ends_at {
                    checks.push(AutonomyRequirementCheck {
                        met: false,
                        message: format!(
                            "Post-regression demotion cooldown is active until {ends_at}."
                        ),
                    });
                }
            }
        }
        let met = checks.iter().filter(|check| check.met).count();
        promotion_progress = Some((met, checks.len()));
        blocking_reasons = checks
            .into_iter()
            .filter(|check| !check.met)
            .map(|check| check.message)
            .collect();
    }

    AutonomyTrustEvaluation {
        task_type,
        earned_level,
        is_demoted: is_demotion_active,
        active_demotion: if is_demotion_active {
            matched_demotion.cloned()
        } else {
            None
        },
        is_allowlisted_task_type: is_allowlisted,
        metrics,
        next_level,
        promotion_progress,
        blocking_reasons,
    }
}

/// A count requirement: met at `required` or more.
fn count_check(
    current: u64,
    required: u64,
    met_text: String,
    unmet_text: String,
) -> AutonomyRequirementCheck {
    let met = current >= required;
    AutonomyRequirementCheck {
        met,
        message: if met { met_text } else { unmet_text },
    }
}

/// A rate requirement: met at `required` or more, never when there is no rate.
fn rate_check(
    current: Option<f64>,
    required: f64,
    met_text: String,
    unmet_text: String,
) -> AutonomyRequirementCheck {
    let met = current.is_some_and(|rate| rate >= required);
    AutonomyRequirementCheck {
        met,
        message: if met { met_text } else { unmet_text },
    }
}

/// The decided pull requests and acceptance checks of a level.
fn sample_and_acceptance(
    metrics: &AutonomyTrustMetrics,
    level: u8,
    min_sample: u64,
    min_acceptance: f64,
) -> [AutonomyRequirementCheck; 2] {
    let decided = metrics.decided_pull_requests;
    let acceptance = format_percent(metrics.acceptance_rate);
    let floor = format_threshold(min_acceptance);
    [
        count_check(
            decided,
            min_sample,
            format!("Decided pull requests ({decided}) meet the Level {level} minimum ({min_sample})."),
            format!("Need at least {min_sample} decided pull requests for Level {level} (currently {decided}/{min_sample})."),
        ),
        rate_check(
            metrics.acceptance_rate,
            min_acceptance,
            format!("Acceptance rate ({acceptance}) meets the Level {level} floor ({floor})."),
            format!("Acceptance rate ({acceptance}) is below the {floor} Level {level} threshold."),
        ),
    ]
}

/// The CI count, CI rate, verification count and verified rate checks of Levels 2 and 3.
fn ci_and_verification(
    metrics: &AutonomyTrustMetrics,
    level: u8,
    min_ci_observed: u64,
    min_ci_green_rate: f64,
    min_settled: u64,
    min_verified_rate: f64,
) -> [AutonomyRequirementCheck; 4] {
    let observed = metrics.ci_observed_count;
    let green = format_percent(metrics.ci_green_rate);
    let green_floor = format_threshold(min_ci_green_rate);
    let settled = metrics.settled_verification_count;
    let verified = format_percent(metrics.verified_rate);
    let verified_floor = format_threshold(min_verified_rate);
    [
        count_check(
            observed,
            min_ci_observed,
            format!("Observed CI runs ({observed}) meet the Level {level} minimum ({min_ci_observed})."),
            format!("Need at least {min_ci_observed} pull requests with observed CI results for Level {level} (currently {observed}/{min_ci_observed})."),
        ),
        rate_check(
            metrics.ci_green_rate,
            min_ci_green_rate,
            format!("CI green rate ({green}) meets the Level {level} floor ({green_floor})."),
            format!("CI green rate ({green}) is below the {green_floor} Level {level} threshold."),
        ),
        count_check(
            settled,
            min_settled,
            format!("Settled production verifications ({settled}) meet the Level {level} minimum ({min_settled})."),
            format!("Need at least {min_settled} settled production verifications for Level {level} (currently {settled}/{min_settled})."),
        ),
        rate_check(
            metrics.verified_rate,
            min_verified_rate,
            format!("Production verified rate ({verified}) meets the Level {level} floor ({verified_floor})."),
            format!("Production verified rate ({verified}) is below the {verified_floor} Level {level} threshold."),
        ),
    ]
}

/// Level 1's requirements (`evaluateLevel1Checks`).
fn level1_checks(
    metrics: &AutonomyTrustMetrics,
    thresholds: &AutonomyTrustThresholds,
) -> Vec<AutonomyRequirementCheck> {
    let mut checks: Vec<AutonomyRequirementCheck> = sample_and_acceptance(
        metrics,
        1,
        thresholds.level1_min_sample_size,
        thresholds.level1_min_acceptance_rate,
    )
    .into();
    let floor = format_threshold(thresholds.level1_min_ci_green_rate);
    let green = format_percent(metrics.ci_green_rate);
    let met = metrics.ci_observed_count == 0
        || metrics
            .ci_green_rate
            .is_some_and(|rate| rate >= thresholds.level1_min_ci_green_rate);
    checks.push(AutonomyRequirementCheck {
        met,
        message: if !met {
            format!("CI green rate ({green}) is below the {floor} Level 1 threshold.")
        } else if metrics.ci_observed_count == 0 {
            "No CI failures observed for Level 1.".to_string()
        } else {
            format!("CI green rate ({green}) meets the Level 1 floor ({floor}).")
        },
    });
    checks
}

/// Level 2's requirements (`evaluateLevel2Checks`).
fn level2_checks(
    metrics: &AutonomyTrustMetrics,
    thresholds: &AutonomyTrustThresholds,
) -> Vec<AutonomyRequirementCheck> {
    let mut checks: Vec<AutonomyRequirementCheck> = sample_and_acceptance(
        metrics,
        2,
        thresholds.level2_min_sample_size,
        thresholds.level2_min_acceptance_rate,
    )
    .into();
    checks.extend(ci_and_verification(
        metrics,
        2,
        thresholds.level2_min_ci_observed,
        thresholds.level2_min_ci_green_rate,
        thresholds.level2_min_settled_verifications,
        thresholds.level2_min_verified_rate,
    ));
    checks
}

/// Level 3's requirements (`evaluateLevel3Checks`).
fn level3_checks(
    metrics: &AutonomyTrustMetrics,
    thresholds: &AutonomyTrustThresholds,
    is_allowlisted: bool,
    task_type: CodeFixTaskType,
) -> Vec<AutonomyRequirementCheck> {
    let task = task_type.as_str();
    let mut checks = vec![AutonomyRequirementCheck {
        met: is_allowlisted,
        message: if is_allowlisted {
            format!("Task type {task} is allowlisted for Level 3 auto-merge.")
        } else {
            format!("Task type {task} is not allowlisted for Level 3 policy-gated auto-merge.")
        },
    }];
    checks.extend(sample_and_acceptance(
        metrics,
        3,
        thresholds.level3_min_sample_size,
        thresholds.level3_min_acceptance_rate,
    ));
    checks.extend(ci_and_verification(
        metrics,
        3,
        thresholds.level3_min_ci_observed,
        thresholds.level3_min_ci_green_rate,
        thresholds.level3_min_settled_verifications,
        thresholds.level3_min_verified_rate,
    ));
    let streak = metrics.zero_regression_streak;
    let required = thresholds.level3_min_zero_regression_streak;
    let since = metrics
        .last_regressed_at
        .as_ref()
        .map(|at| format!(" since last regression ({at})"))
        .unwrap_or_default();
    checks.push(count_check(
        streak,
        required,
        format!("Zero-regression streak ({streak}) meets the Level 3 minimum ({required})."),
        format!("Zero-regression streak is {streak}/{required} consecutive verified fixes{since}."),
    ));
    checks
}

/// A lane as the overview shows it (`buildAutonomyLaneSummary`): the level it runs at is the
/// level it earned, held to Level 2 unless the project opted it in to auto-merge, and capped
/// by a person's choice, `held`. A person may hold a lane that earned no level yet, and let go
/// of one whatever it earned since.
pub fn lane_summary(
    evaluation: &AutonomyTrustEvaluation,
    is_opted_in: bool,
    held: Option<AutonomyTrustLevel>,
    can_manage_autonomy: bool,
) -> Value {
    let earned = evaluation.earned_level;
    let mut active = earned;
    if active == AutonomyTrustLevel::AutoMergeCanary
        && (!is_opted_in || !evaluation.is_allowlisted_task_type || evaluation.is_demoted)
    {
        active = AutonomyTrustLevel::AutoPullRequestWithCiRepair;
    }
    if let Some(held) = held.filter(|held| *held < active) {
        active = held;
    }
    let at_top = u8::from(earned == AutonomyTrustLevel::AutoMergeCanary);
    let (requirements_met, requirements_total) = evaluation
        .promotion_progress
        .unwrap_or((usize::from(at_top), usize::from(at_top)));
    let next_level_summary = if evaluation.is_demoted {
        evaluation.blocking_reasons.first().cloned().or_else(|| {
            evaluation
                .active_demotion
                .as_ref()
                .map(|demotion| demotion.reason.clone())
        })
    } else if evaluation.next_level.is_some() {
        evaluation.blocking_reasons.first().cloned()
    } else {
        None
    };
    let can_tighten = can_manage_autonomy && held != Some(AutonomyTrustLevel::Manual);
    let can_opt_in =
        active < earned && evaluation.is_allowlisted_task_type && !evaluation.is_demoted;
    let can_loosen = can_manage_autonomy && (held.is_some() || can_opt_in);
    let metrics = &evaluation.metrics;
    json!({
        "taskType": evaluation.task_type.as_str(),
        "label": lane_label(evaluation.task_type),
        "earnedLevel": earned.value(),
        "earnedLevelLabel": earned.label(),
        "activeLevel": active.value(),
        "activeLevelLabel": active.label(),
        "heldLevel": held.map(AutonomyTrustLevel::value),
        "verifiedStreak": if evaluation.is_demoted {
            metrics.post_demotion_verified_streak
        } else {
            metrics.zero_regression_streak
        },
        "sampleCount": metrics.total_pull_requests,
        "verifiedCount": metrics.verified_count,
        "regressedCount": metrics.regressed_count,
        "verifiedRatePercent": metrics.verified_rate.map(round_percent),
        "acceptanceRatePercent": metrics.acceptance_rate.map(round_percent),
        "isAllowlisted": evaluation.is_allowlisted_task_type,
        "isOptedIn": is_opted_in
            && evaluation.is_allowlisted_task_type
            && !evaluation.is_demoted
            && active == AutonomyTrustLevel::AutoMergeCanary,
        "isDemoted": evaluation.is_demoted,
        "demotionReason": evaluation.active_demotion.as_ref().map(|demotion| demotion.reason.clone()),
        "nextLevel": evaluation.next_level.map(AutonomyTrustLevel::value),
        "nextLevelLabel": evaluation.next_level.map(AutonomyTrustLevel::label),
        "nextLevelSummary": next_level_summary,
        "requirementsMet": requirements_met,
        "requirementsTotal": requirements_total,
        "canLoosen": can_loosen,
        "canTighten": can_tighten,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(
        index: i64,
        state: &str,
        ci: Option<&str>,
        production: Option<&str>,
        days_ago: i64,
        now: DateTime<Utc>,
    ) -> AutonomyTaskOutcome {
        AutonomyTaskOutcome {
            pull_request_id: format!("pr-{index}"),
            pull_request_number: Some(index),
            project_id: "project".to_string(),
            code_repository_id: "project-scope".to_string(),
            task_type: CodeFixTaskType::ImproveLogging,
            pull_request_state: state.to_string(),
            ci_status: ci.map(str::to_string),
            production_status: production.map(str::to_string),
            created_at: now - Duration::days(days_ago),
            merged_at: None,
            settled_at: Some(now - Duration::days(days_ago) + Duration::minutes(index)),
        }
    }

    #[test]
    fn a_lane_with_no_outcomes_is_manual_and_says_what_level_1_needs() {
        let now = Utc::now();
        let evaluation = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &[],
            None,
            &AutonomyTrustThresholds::default(),
            now,
        );
        assert_eq!(evaluation.earned_level, AutonomyTrustLevel::Manual);
        assert_eq!(
            evaluation.next_level,
            Some(AutonomyTrustLevel::AutoPullRequest)
        );
        assert_eq!(evaluation.promotion_progress, Some((1, 3)));
        assert_eq!(
            evaluation.blocking_reasons,
            vec![
                "Need at least 3 decided pull requests for Level 1 (currently 0/3).".to_string(),
                "Acceptance rate (N/A) is below the 60% Level 1 threshold.".to_string(),
            ]
        );
        let lane = lane_summary(&evaluation, false, None, true);
        assert_eq!(lane["activeLevel"], json!(0));
        assert_eq!(lane["heldLevel"], Value::Null);
        assert_eq!(lane["canTighten"], json!(true));
        assert_eq!(lane["canLoosen"], json!(false));
        assert_eq!(lane["acceptanceRatePercent"], Value::Null);
    }

    #[test]
    fn merged_green_fixes_earn_level_1_and_a_cap_holds_the_lane_below_it() {
        let now = Utc::now();
        let outcomes: Vec<AutonomyTaskOutcome> = (1..=4)
            .map(|index| outcome(index, "merged", Some("Green"), Some("Verified"), 3, now))
            .chain([outcome(5, "closed", Some("Red"), None, 2, now)])
            .collect();
        let evaluation = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &outcomes,
            None,
            &AutonomyTrustThresholds::looking_back(30),
            now,
        );
        assert_eq!(evaluation.earned_level, AutonomyTrustLevel::AutoPullRequest);
        assert_eq!(evaluation.metrics.acceptance_rate, Some(0.8));
        assert_eq!(evaluation.metrics.zero_regression_streak, 4);
        assert_eq!(
            evaluation.blocking_reasons.first().map(String::as_str),
            Some("Need at least 10 decided pull requests for Level 2 (currently 5/10).")
        );
        let lane = lane_summary(&evaluation, false, Some(AutonomyTrustLevel::Manual), true);
        assert_eq!(lane["earnedLevel"], json!(1));
        assert_eq!(lane["activeLevel"], json!(0));
        assert_eq!(lane["heldLevel"], json!(0));
        assert_eq!(lane["canTighten"], json!(false));
        assert_eq!(lane["canLoosen"], json!(true));
        assert_eq!(lane["acceptanceRatePercent"], json!(80));
        assert_eq!(lane["verifiedRatePercent"], json!(100));
        assert_eq!(lane["label"], json!("Logging Hygiene"));
    }

    #[test]
    fn outcomes_outside_the_window_or_of_another_lane_do_not_count() {
        let now = Utc::now();
        let mut other_lane = outcome(2, "merged", Some("Green"), Some("Verified"), 1, now);
        other_lane.task_type = CodeFixTaskType::FixException;
        let outcomes = vec![
            outcome(1, "merged", Some("Green"), Some("Verified"), 40, now),
            other_lane,
        ];
        let evaluation = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &outcomes,
            None,
            &AutonomyTrustThresholds::looking_back(30),
            now,
        );
        assert_eq!(evaluation.metrics.total_pull_requests, 0);
    }

    #[test]
    fn a_demotion_says_how_many_verified_fixes_it_still_needs() {
        let now = Utc::now();
        let demotion = AutonomyDemotion {
            project_id: "project".to_string(),
            code_repository_id: "project-scope".to_string(),
            task_type: CodeFixTaskType::ImproveLogging,
            demoted_at: iso(now - Duration::days(10)),
            reason: "Production verification settled as Regressed.".to_string(),
            regressed_pull_request_number: Some(42),
        };
        let outcomes: Vec<AutonomyTaskOutcome> = (1..=3)
            .map(|index| outcome(index, "merged", Some("Green"), Some("Verified"), 2, now))
            .collect();
        let evaluation = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &outcomes,
            Some(&demotion),
            &AutonomyTrustThresholds::default(),
            now,
        );
        assert!(evaluation.is_demoted);
        assert_eq!(evaluation.metrics.post_demotion_verified_streak, 3);
        let lane = lane_summary(&evaluation, true, None, true);
        assert_eq!(lane["isDemoted"], json!(true));
        assert_eq!(
            lane["demotionReason"],
            json!("Production verification settled as Regressed.")
        );
        assert_eq!(lane["verifiedStreak"], json!(3));
    }

    #[test]
    fn a_level_is_read_only_from_a_whole_number_from_0_to_3() {
        assert_eq!(
            AutonomyTrustLevel::from_json(&json!(2)),
            Some(AutonomyTrustLevel::AutoPullRequestWithCiRepair)
        );
        assert_eq!(AutonomyTrustLevel::from_json(&json!(2.5)), None);
        assert_eq!(AutonomyTrustLevel::from_json(&json!(4)), None);
        assert_eq!(AutonomyTrustLevel::from_json(&json!("2")), None);
    }

    #[test]
    fn level3_hard_sample_floor_cannot_be_lowered_below_20() {
        let now = Utc::now();
        let outcomes: Vec<AutonomyTaskOutcome> = (1..=12)
            .map(|index| outcome(index, "merged", Some("Green"), Some("Verified"), index, now))
            .collect();
        let tampered = AutonomyTrustThresholds {
            level3_min_sample_size: 5,
            level3_min_ci_observed: 5,
            level3_min_settled_verifications: 5,
            ..AutonomyTrustThresholds::default()
        };
        assert_eq!(
            tampered.clamped().level3_min_sample_size,
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE
        );
        assert_eq!(
            tampered.clamped().level3_min_ci_observed,
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE
        );
        assert_eq!(
            tampered.clamped().level3_min_settled_verifications,
            AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE
        );
        let evaluation = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &outcomes,
            None,
            &tampered,
            now,
        );
        assert_eq!(
            evaluation.earned_level,
            AutonomyTrustLevel::AutoPullRequestWithCiRepair
        );

        // Exercise closed/open states, Red CI, Unverifiable, Watching, Regressed, out-of-window,
        // and both invalid and cooling-down demotions in `score`.
        let mixed = vec![
            outcome(1, "closed", Some("Red"), None, 1, now),
            outcome(2, "open", None, None, 2, now),
            outcome(3, "merged", Some("Green"), Some("Unverifiable"), 3, now),
            outcome(4, "merged", Some("Green"), Some("Watching"), 4, now),
            outcome(5, "merged", Some("Green"), Some("Regressed"), 5, now),
            outcome(6, "merged", Some("Green"), Some("Verified"), 6, now),
            outcome(7, "merged", Some("Green"), Some("Verified"), 120, now),
        ];
        let bad_date_demotion = AutonomyDemotion {
            project_id: "project".to_string(),
            code_repository_id: "project-scope".to_string(),
            task_type: CodeFixTaskType::ImproveLogging,
            demoted_at: "not-a-timestamp".to_string(),
            reason: "bad date".to_string(),
            regressed_pull_request_number: None,
        };
        let ev_bad_dem = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &mixed,
            Some(&bad_date_demotion),
            &AutonomyTrustThresholds::default(),
            now,
        );
        assert!(ev_bad_dem.is_demoted);
        assert_eq!(ev_bad_dem.metrics.closed_unmerged_count, 1);
        assert_eq!(ev_bad_dem.metrics.open_count, 1);
        assert_eq!(ev_bad_dem.metrics.ci_failed_count, 1);
        assert_eq!(ev_bad_dem.metrics.unverifiable_count, 1);
        assert_eq!(ev_bad_dem.metrics.pending_verification_count, 1);
        assert!(ev_bad_dem.metrics.last_regressed_at.is_some());

        let cooling_demotion = AutonomyDemotion {
            demoted_at: iso(now - Duration::hours(1)),
            ..bad_date_demotion
        };
        let ev_cool = score(
            "project",
            "project-scope",
            CodeFixTaskType::ImproveLogging,
            &mixed,
            Some(&cooling_demotion),
            &AutonomyTrustThresholds::default(),
            now,
        );
        assert!(ev_cool.is_demoted);
        assert!(ev_cool.active_demotion.is_some());
    }
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod coverage_tests;
