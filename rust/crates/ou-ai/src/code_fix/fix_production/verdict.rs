//! Whether a merged fix fixed what it was for in production - the pure decisions behind the
//! verifier, so every threshold is pinned by tests - and what every kind of fix shares: the
//! wait for the deploy that ships it, and the words for a deploy, a time and a count (Node's
//! `FixProductionVerdict`).
//!
//! A merged pull request has fixed nothing until it runs. The fix counts as shipped once a
//! recorded deploy of its service contains its commit, and as working once what it was for
//! has stayed away long enough to mean something. One occurrence of an exception in the
//! deployed fix is a regression, however long it was quiet before.

use chrono::{DateTime, Duration, Utc};

use super::check::{FixProductionCheck, FixProductionStatus};
use crate::suspect_commits::short_commit_sha;

/// When an exception's fix counts as shipped, working, not working, or impossible to tell
/// (`FIX_PRODUCTION_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixProductionThresholds {
    /// Old pods can still throw for a while after a deploy starts.
    pub rollout_grace_minutes: i64,
    /// The least time a deployed fix is watched before it counts as working.
    pub min_watch_hours: i64,
    /// The longest a deployed fix is watched; after it, it is decided either way.
    pub max_watch_days: i64,
    /// How many occurrences the exception's rate before the fix must predict for the watched
    /// time before their absence shows the fix works.
    pub min_expected_occurrences: i64,
    /// How long after merging a deploy that contains the fix is waited for.
    pub max_deploy_wait_days: i64,
    /// The window before the merge that measures how often the exception happened.
    pub baseline_days: i64,
}

/// The thresholds of an exception's fix.
pub const FIX_PRODUCTION_THRESHOLDS: FixProductionThresholds = FixProductionThresholds {
    rollout_grace_minutes: 10,
    min_watch_hours: 24,
    max_watch_days: 7,
    min_expected_occurrences: 3,
    max_deploy_wait_days: 14,
    baseline_days: 7,
};

/// An hour, in milliseconds.
pub const HOUR_IN_MS: i64 = 60 * 60 * 1000;

/// What `AIAgentTaskPullRequest.productionSummary` holds.
pub const MAX_PRODUCTION_SUMMARY_LENGTH: usize = 500;

/// The longest a name (an operation, a monitor, a span) runs in a summary.
pub const MAX_SUMMARY_NAME_LENGTH: usize = 80;

/// How often the checks run (`AIAgent:VerifyFixesInProduction`).
pub const CHECK_EVERY_MINUTES: i64 = 15;

/// How often a deployed fix's telemetry is measured once it may be decided.
pub const MEASURE_EVERY_MINUTES: i64 = 60;

/// What a check found (`FixProductionVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixProductionVerdict {
    /// Where the fix stands.
    pub status: FixProductionStatus,
    /// One or two sentences for people.
    pub summary: String,
}

impl FixProductionVerdict {
    /// A verdict of `status`, saying `summary`.
    pub fn new(status: FixProductionStatus, summary: impl Into<String>) -> Self {
        Self {
            status,
            summary: summary.into(),
        }
    }
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice` takes them.
fn js_prefix(text: &str, units: usize) -> String {
    let taken: Vec<u16> = text.encode_utf16().take(units).collect();
    String::from_utf16_lossy(&taken)
}

/// `text`'s length as JavaScript counts it: in UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A name as a summary quotes it: on one line, and cut short with "…" when it is long - a
/// span can be named by a whole SQL statement (`quoteName`).
pub fn quote_name(name: &str) -> String {
    let one_line = name
        .split(crate::llm::is_js_white_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if js_length(&one_line) > MAX_SUMMARY_NAME_LENGTH {
        format!("\"{}…\"", js_prefix(&one_line, MAX_SUMMARY_NAME_LENGTH - 1))
    } else {
        format!("\"{one_line}\"")
    }
}

/// A verdict held to its column: a summary past it is cut short with "…" (`fitVerdict`).
pub fn fit_verdict(verdict: FixProductionVerdict) -> FixProductionVerdict {
    if js_length(&verdict.summary) <= MAX_PRODUCTION_SUMMARY_LENGTH {
        return verdict;
    }
    FixProductionVerdict {
        status: verdict.status,
        summary: format!(
            "{}…",
            js_prefix(&verdict.summary, MAX_PRODUCTION_SUMMARY_LENGTH - 1)
        ),
    }
}

/// How far into its watch a deployed fix is: the time since the deploy's rollout grace, never
/// less than none, in milliseconds (`watchedMilliseconds`).
pub fn watched_milliseconds(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    rollout_grace_minutes: i64,
) -> i64 {
    (now - (deployed_at + Duration::minutes(rollout_grace_minutes)))
        .num_milliseconds()
        .max(0)
}

/// `Math.round`: half up, towards positive infinity.
pub(crate) fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// "1,204": a count as people read it (`formatCount`).
pub fn format_count(count: f64) -> String {
    let rounded = js_round(count);
    let negative = rounded < 0.0;
    let digits = format!("{:.0}", rounded.abs());
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if negative {
        grouped.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Whether a check measures a deployed fix's telemetry now (`isMeasureDue`): once the fix has
/// run `min_watch_hours`, then at the first check of each hour after that, and at every check
/// once the watch is over and must be decided.
pub fn is_measure_due(watched_ms: i64, min_watch_hours: i64, max_watch_days: i64) -> bool {
    let past_minimum = watched_ms - min_watch_hours * HOUR_IN_MS;
    if past_minimum < 0 {
        return false;
    }
    if watched_ms >= max_watch_days * 24 * HOUR_IN_MS {
        return true;
    }
    (past_minimum / (60 * 1000)) % MEASURE_EVERY_MINUTES < CHECK_EVERY_MINUTES
}

/// "version 2.3.2", "commit 1a2b3c4", or "a deploy" (`describeDeploy`).
pub fn describe_deploy(version: Option<&str>, commit_sha: Option<&str>) -> String {
    if let Some(version) = version.filter(|version| !version.is_empty()) {
        return format!("version {version}");
    }
    if let Some(commit_sha) = commit_sha.filter(|sha| !sha.is_empty()) {
        return format!("commit {}", short_commit_sha(commit_sha));
    }
    "a deploy".to_string()
}

/// "30 minutes", "5 hours", "3 days" (`describeDuration`).
pub fn describe_duration(milliseconds: i64) -> String {
    let hours = milliseconds as f64 / HOUR_IN_MS as f64;
    let plural = |count: f64, unit: &str| {
        format!("{count:.0} {unit}{}", if count == 1.0 { "" } else { "s" })
    };
    if hours < 1.0 {
        let minutes = js_round(milliseconds as f64 / 60_000.0).max(1.0);
        return plural(minutes, "minute");
    }
    if hours < 48.0 {
        return plural(js_round(hours), "hour");
    }
    plural(js_round(hours / 24.0), "day")
}

/// "once", or "1,204 times" (`describeCount`).
pub fn describe_count(count: f64) -> String {
    if count == 1.0 {
        "once".to_string()
    } else {
        format!("{} times", format_count(count))
    }
}

/// Whether a recorded deploy contains the fix (`deployContainsFix`): the same commit - either
/// may be abbreviated - or, by the code host's compare of the fix's commit with the deploy's,
/// a later one. "behind" and "diverged" deploys do not contain it.
pub fn deploy_contains_fix(
    deploy_commit_sha: &str,
    fix_commit_sha: &str,
    compare_status: Option<&str>,
) -> bool {
    let deploy = deploy_commit_sha.trim().to_lowercase();
    let fix = fix_commit_sha.trim().to_lowercase();
    if !deploy.is_empty()
        && !fix.is_empty()
        && (deploy.starts_with(&fix) || fix.starts_with(&deploy))
    {
        return true;
    }
    matches!(compare_status, Some("ahead" | "identical"))
}

/// A merged fix no recorded deploy contains yet: still waited for, or, past
/// `max_deploy_wait_days`, unverifiable (`decideDeployWait`).
pub fn decide_deploy_wait(
    merged_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<FixProductionVerdict> {
    let waited = (now - merged_at).num_milliseconds();
    let days = FIX_PRODUCTION_THRESHOLDS.max_deploy_wait_days;
    if waited < days * 24 * HOUR_IN_MS {
        return None;
    }
    Some(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        format!(
            "No recorded deploy of the service contained the fix in the {days} days after it merged. Record deploys with their commit (the oneuptime deploy command, or the vcs.ref.head.revision resource attribute) to verify fixes in production."
        ),
    ))
}

/// What a deployed exception fix's watch found (`decideWatchVerdict`): regressed on any
/// occurrence since it shipped, verified once its quiet time would have held
/// `min_expected_occurrences` at the rate before the fix (and at least `min_watch_hours`),
/// unverifiable once `max_watch_days` passed without that, watching until then.
/// `occurrences_since_deploy` count after the rollout grace, or in the deploy's version;
/// `baseline_occurrences` in the `baseline_days` before the merge; `deploy_label` is
/// [`describe_deploy`]'s.
pub fn decide_watch_verdict(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    occurrences_since_deploy: u64,
    baseline_occurrences: u64,
    deploy_label: &str,
) -> FixProductionVerdict {
    let thresholds = FIX_PRODUCTION_THRESHOLDS;
    if occurrences_since_deploy > 0 {
        return FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "The exception happened {} after {deploy_label} shipped the fix, so the fix did not stop it.",
                describe_count(occurrences_since_deploy as f64)
            ),
        );
    }
    let watched = watched_milliseconds(deployed_at, now, thresholds.rollout_grace_minutes);
    let watched_hours = watched as f64 / HOUR_IN_MS as f64;
    let baseline_per_hour = baseline_occurrences as f64 / (thresholds.baseline_days * 24) as f64;
    let expected = baseline_per_hour * watched_hours;
    let before = format!(
        "before the fix it happened {} in {} days",
        describe_count(baseline_occurrences as f64),
        thresholds.baseline_days
    );
    if watched_hours >= thresholds.min_watch_hours as f64
        && expected >= thresholds.min_expected_occurrences as f64
    {
        return FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "No occurrence in the {} since {deploy_label} shipped the fix; {before}.",
                describe_duration(watched)
            ),
        );
    }
    if watched_hours >= (thresholds.max_watch_days * 24) as f64 {
        return FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "No occurrence in the {} since {deploy_label} shipped the fix, but {before}: too rare for its absence to show the fix works.",
                describe_duration(watched)
            ),
        );
    }
    // Worded the same on every check, so a check that learns nothing writes nothing.
    FixProductionVerdict::new(
        FixProductionStatus::Watching,
        format!(
            "{} shipped the fix, and the exception has not happened since; {before}.",
            capitalize(deploy_label)
        ),
    )
}

/// The first character in upper case (`capitalize`).
pub fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

/// What the summary of a fix whose watch starts says (`fieldsWhenMerged`).
pub const AWAITING_DEPLOY_SUMMARY: &str =
    "Merged. Waiting for a recorded deploy of the service that contains the fix.";

/// What a fix pull request's row records when its host says it merged (`FixMergedFields`):
/// only what is set is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixMergedFields {
    /// When it merged.
    pub merged_at: DateTime<Utc>,
    /// The commit it merged as, when the host said.
    pub merge_commit_sha: Option<String>,
    /// The start of its production watch, for a fix whose effect production shows.
    pub production: Option<FixProductionStart>,
}

/// A production watch, started (`productionCheck`, `productionStatus`, `productionStatusAt`,
/// `productionSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixProductionStart {
    /// What it is watched for.
    pub check: FixProductionCheck,
    /// [`FixProductionStatus::AwaitingDeploy`].
    pub status: FixProductionStatus,
    /// When the watch started.
    pub status_at: DateTime<Utc>,
    /// [`AWAITING_DEPLOY_SUMMARY`].
    pub summary: &'static str,
}

/// The merge commit and time, and - for a fix whose effect production shows - the start of
/// its production watch, and which check it is watched with (`fieldsWhenMerged`).
pub fn fields_when_merged(
    merge_commit_sha: Option<&str>,
    merged_at: Option<DateTime<Utc>>,
    production_check: Option<FixProductionCheck>,
    now: DateTime<Utc>,
) -> FixMergedFields {
    FixMergedFields {
        merged_at: merged_at.unwrap_or(now),
        merge_commit_sha: merge_commit_sha
            .filter(|sha| !sha.is_empty())
            .map(str::to_string),
        production: production_check.map(|check| FixProductionStart {
            check,
            status: FixProductionStatus::AwaitingDeploy,
            status_at: now,
            summary: AWAITING_DEPLOY_SUMMARY,
        }),
    }
}

/// When a failing operation's fix counts (`OPERATION_FAILURE_FIX_THRESHOLDS`), watched under
/// the exception check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OperationFailureFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    pub baseline_days: i64,
    pub min_spans: u64,
    pub min_failed_spans: u64,
    /// The least relative fall of the failure rate (0.5: half as many failing).
    pub min_failure_reduction: f64,
}

/// The thresholds of a failing operation's fix.
pub const OPERATION_FAILURE_FIX_THRESHOLDS: OperationFailureFixThresholds =
    OperationFailureFixThresholds {
        rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
        min_watch_hours: 24,
        max_watch_days: 7,
        baseline_days: 7,
        min_spans: 100,
        min_failed_spans: 10,
        min_failure_reduction: 0.5,
    };

/// An operation's spans and how many of them failed, over a window (`OperationFailureMeasure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OperationFailureMeasure {
    pub span_count: u64,
    pub failed_span_count: u64,
}

/// JavaScript's `Number.prototype.toFixed`: an exact half of the last digit kept goes away
/// from zero, where Rust's formatting breaks it to even.
pub(crate) fn js_to_fixed(value: f64, digits: usize) -> String {
    let places = i32::try_from(digits).unwrap_or(2);
    let scale = 10f64.powi(places);
    let halves = value.abs() * 2f64.powi(places + 1);
    let is_tie = halves.fract() == 0.0 && halves % 2.0 == 1.0;
    let text = if is_tie {
        let whole = (value.abs() * scale).floor() + 1.0;
        format!("{:.*}", digits, whole / scale)
    } else {
        format!("{:.*}", digits, value.abs())
    };
    if value < 0.0
        && text
            .chars()
            .any(|digit| digit.is_ascii_digit() && digit != '0')
    {
        format!("-{text}")
    } else {
        text
    }
}

/// "0%", "<0.1%", "2.5%", "43%": a failure rate as people read it (`formatFailureRate`).
fn format_failure_rate(rate: f64) -> String {
    let percent = rate * 100.0;
    if !percent.is_finite() || percent <= 0.0 {
        return "0%".to_string();
    }
    if percent < 0.1 {
        return "<0.1%".to_string();
    }
    if percent < 10.0 {
        return format!("{}%", js_to_fixed(percent, 1));
    }
    format!("{}%", js_round(percent))
}

/// A failing operation too rarely failing before the merge to compare against, or none
/// (`decideOperationFailureBaseline`).
pub fn decide_operation_failure_baseline(
    baseline: OperationFailureMeasure,
    operation_name: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = OPERATION_FAILURE_FIX_THRESHOLDS;
    if baseline.span_count >= thresholds.min_spans
        && baseline.failed_span_count >= thresholds.min_failed_spans
    {
        return None;
    }
    Some(fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        format!(
            "Operation {} had {} failed spans out of {} in the {} days before the fix merged: too few to compare failure rates against.",
            quote_name(operation_name),
            format_count(baseline.failed_span_count as f64),
            format_count(baseline.span_count as f64),
            thresholds.baseline_days
        ),
    )))
}

/// What a deployed failing operation's fix's watch found (`decideOperationFailureVerdict`):
/// verified once its failure rate fell by `min_failure_reduction`, regressed when it did not
/// fall at all, unverifiable when the watch ended with too little traffic or too small a fall.
pub fn decide_operation_failure_verdict(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    baseline: OperationFailureMeasure,
    since_deploy: Option<OperationFailureMeasure>,
    deploy_label: &str,
    operation_name: &str,
) -> FixProductionVerdict {
    let thresholds = OPERATION_FAILURE_FIX_THRESHOLDS;
    let watched = watched_milliseconds(deployed_at, now, thresholds.rollout_grace_minutes);
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    let operation = quote_name(operation_name);
    let baseline_rate = if baseline.span_count > 0 {
        baseline.failed_span_count as f64 / baseline.span_count as f64
    } else {
        0.0
    };
    let watching = |reason: &str| {
        fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix. Operation {operation} failed {} of the time in the {} days before it merged; {reason}",
                capitalize(deploy_label),
                format_failure_rate(baseline_rate),
                thresholds.baseline_days
            ),
        ))
    };
    let since = match since_deploy {
        Some(since) if watched >= thresholds.min_watch_hours * HOUR_IN_MS => since,
        _ => return watching("it is compared again once the fix has run for a day."),
    };
    if since.span_count < thresholds.min_spans {
        if is_over {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                format!(
                    "Operation {operation} ran {} in the {} since {deploy_label} shipped the fix: too few to measure its failure rate.",
                    describe_count(since.span_count as f64),
                    describe_duration(watched)
                ),
            ));
        }
        return watching("it has not run often enough since to compare.");
    }
    let since_rate = if since.span_count > 0 {
        since.failed_span_count as f64 / since.span_count as f64
    } else {
        0.0
    };
    let ratio = if baseline_rate > 0.0 {
        since_rate / baseline_rate
    } else {
        1.0
    };
    let since_words = format!(
        "in the {} since {deploy_label} shipped the fix ({} of {} spans)",
        describe_duration(watched),
        format_count(since.failed_span_count as f64),
        format_count(since.span_count as f64)
    );
    if ratio <= 1.0 - thresholds.min_failure_reduction {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "The failure rate of {operation} fell from {} to {} {since_words}.",
                format_failure_rate(baseline_rate),
                format_failure_rate(since_rate)
            ),
        ));
    }
    if ratio >= 1.0 {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "Operation {operation} still fails {} of the time {since_words}, against {} before the fix merged.",
                format_failure_rate(since_rate),
                format_failure_rate(baseline_rate)
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "The failure rate of {operation} fell from {} to {} {since_words}: {}% lower, too little to confirm the fix.",
                format_failure_rate(baseline_rate),
                format_failure_rate(since_rate),
                js_round((1.0 - ratio) * 100.0)
            ),
        ));
    }
    watching(&format!(
        "its failure rate is lower since, but not yet by {}%.",
        js_round(thresholds.min_failure_reduction * 100.0)
    ))
}

/// When a fix of missing stack traces counts (`MISSING_STACK_TRACE_FIX_THRESHOLDS`), watched
/// under the exception check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingStackTraceFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    pub baseline_days: i64,
    /// The least exceptions since the deploy, none with a stack trace, before it regressed.
    pub min_exceptions: u64,
}

/// The thresholds of a fix of missing stack traces.
pub const MISSING_STACK_TRACE_FIX_THRESHOLDS: MissingStackTraceFixThresholds =
    MissingStackTraceFixThresholds {
        rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
        min_watch_hours: 24,
        max_watch_days: 7,
        baseline_days: 7,
        min_exceptions: 5,
    };

/// A service's exceptions over a window, and how many carried a stack trace
/// (`MissingStackTraceMeasure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MissingStackTraceMeasure {
    pub total_count: u64,
    pub with_stack_trace_count: u64,
}

/// A service that sent no exception without a stack trace before the merge, so there is
/// nothing to compare against, or none (`decideMissingStackTraceBaseline`).
pub fn decide_missing_stack_trace_baseline(
    baseline: MissingStackTraceMeasure,
    service_label: &str,
) -> Option<FixProductionVerdict> {
    let missing = baseline
        .total_count
        .saturating_sub(baseline.with_stack_trace_count);
    if missing > 0 {
        return None;
    }
    Some(fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        format!(
            "{} recorded no exceptions missing stack traces in the {} days before the fix merged, so there is no baseline to compare against.",
            capitalize(service_label),
            MISSING_STACK_TRACE_FIX_THRESHOLDS.baseline_days
        ),
    )))
}

/// What a deployed fix of missing stack traces' watch found (`decideMissingStackTraceVerdict`).
pub fn decide_missing_stack_trace_verdict(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    baseline: MissingStackTraceMeasure,
    since_deploy: Option<MissingStackTraceMeasure>,
    deploy_label: &str,
    service_label: &str,
) -> FixProductionVerdict {
    let thresholds = MISSING_STACK_TRACE_FIX_THRESHOLDS;
    let watched = watched_milliseconds(deployed_at, now, thresholds.rollout_grace_minutes);
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    let watching = |reason: &str| {
        fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix; watching exceptions from {service_label} ({reason}).",
                capitalize(deploy_label)
            ),
        ))
    };
    let since = match since_deploy {
        Some(since) if watched >= thresholds.min_watch_hours * HOUR_IN_MS => since,
        _ => return watching("it is checked again once the fix has run for a day"),
    };
    let since_words = format!(
        "in the {} since {deploy_label} shipped the fix",
        describe_duration(watched)
    );
    let baseline_share = if baseline.total_count > 0 {
        baseline.with_stack_trace_count as f64 / baseline.total_count as f64
    } else {
        0.0
    };
    let since_share = if since.total_count > 0 {
        since.with_stack_trace_count as f64 / since.total_count as f64
    } else {
        0.0
    };
    if since.with_stack_trace_count > 0
        && (baseline_share == 0.0 || since_share >= (baseline_share + 0.25).min(1.0))
    {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "{} of {} exceptions from {service_label} carried stack traces {since_words}.",
                format_count(since.with_stack_trace_count as f64),
                format_count(since.total_count as f64)
            ),
        ));
    }
    if since.total_count >= thresholds.min_exceptions && since_share <= baseline_share {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "{} of {} exceptions from {service_label} still arrived without stack traces {since_words}.",
                format_count(since.total_count.saturating_sub(since.with_stack_trace_count) as f64),
                format_count(since.total_count as f64)
            ),
        ));
    }
    if is_over {
        let summary = if since.total_count == 0 {
            format!(
                "{} recorded no exceptions {since_words}, so whether stack traces now arrive cannot be told.",
                capitalize(service_label)
            )
        } else {
            format!(
                "Only {} of {} exceptions from {service_label} carried stack traces {since_words}: too little to confirm the fix.",
                format_count(since.with_stack_trace_count as f64),
                format_count(since.total_count as f64)
            )
        };
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            summary,
        ));
    }
    watching("waiting for more exceptions to confirm stack traces arrive")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = HOUR_IN_MS;
    const FIX_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

    fn deployed_at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-20T10:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    /// `hours` of watched time after the rollout grace.
    fn watched(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR as f64) as i64)
    }

    fn watch(now: DateTime<Utc>, occurrences: u64, baseline: u64) -> FixProductionVerdict {
        decide_watch_verdict(deployed_at(), now, occurrences, baseline, "version 2.3.2")
    }

    #[test]
    fn the_thresholds_are_pinned() {
        assert_eq!(
            FIX_PRODUCTION_THRESHOLDS,
            FixProductionThresholds {
                rollout_grace_minutes: 10,
                min_watch_hours: 24,
                max_watch_days: 7,
                min_expected_occurrences: 3,
                max_deploy_wait_days: 14,
                baseline_days: 7,
            }
        );
    }

    #[test]
    fn a_deploy_is_named_by_its_version_else_its_commit() {
        assert_eq!(
            describe_deploy(Some("2.3.2"), Some(FIX_SHA)),
            "version 2.3.2"
        );
        assert_eq!(describe_deploy(None, Some(FIX_SHA)), "commit 1a2b3c4");
        assert_eq!(describe_deploy(None, None), "a deploy");
    }

    #[test]
    fn a_duration_reads_in_minutes_hours_or_days() {
        assert_eq!(describe_duration(0), "1 minute");
        assert_eq!(describe_duration(25 * 60 * 1000), "25 minutes");
        assert_eq!(describe_duration(HOUR), "1 hour");
        assert_eq!(describe_duration(26 * HOUR), "26 hours");
        assert_eq!(describe_duration(72 * HOUR), "3 days");
    }

    #[test]
    fn a_deploy_contains_the_fix_by_its_commit_or_by_the_compare() {
        assert!(deploy_contains_fix(FIX_SHA, FIX_SHA, None));
        assert!(deploy_contains_fix(&FIX_SHA[..7], FIX_SHA, None));
        assert!(deploy_contains_fix(
            &FIX_SHA.to_uppercase(),
            &FIX_SHA[..10],
            None
        ));
        for status in ["ahead", "identical"] {
            assert!(deploy_contains_fix("ffffffffffff", FIX_SHA, Some(status)));
        }
        for status in [Some("behind"), Some("diverged"), Some(""), None] {
            assert!(!deploy_contains_fix("ffffffffffff", FIX_SHA, status));
        }
        assert!(!deploy_contains_fix("", FIX_SHA, None));
    }

    #[test]
    fn the_deploy_is_waited_for_until_the_wait_is_over_then_says_how_to_record_one() {
        let merged_at = deployed_at();
        let wait = Duration::days(FIX_PRODUCTION_THRESHOLDS.max_deploy_wait_days);
        assert_eq!(
            decide_deploy_wait(merged_at, merged_at + wait - Duration::milliseconds(1)),
            None
        );
        assert_eq!(
            decide_deploy_wait(merged_at, merged_at + wait),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "No recorded deploy of the service contained the fix in the 14 days after it merged. Record deploys with their commit (the oneuptime deploy command, or the vcs.ref.head.revision resource attribute) to verify fixes in production."
            ))
        );
    }

    #[test]
    fn one_occurrence_in_the_deployed_fix_is_a_regression_however_soon() {
        assert_eq!(
            watch(deployed_at() + Duration::minutes(1), 1, 500),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "The exception happened once after version 2.3.2 shipped the fix, so the fix did not stop it."
            )
        );
        assert_eq!(
            watch(watched(100.0), 12, 0).summary,
            "The exception happened 12 times after version 2.3.2 shipped the fix, so the fix did not stop it."
        );
    }

    #[test]
    fn a_frequent_exception_gone_for_a_day_is_fixed_but_never_sooner() {
        assert_eq!(
            watch(watched(24.0), 0, 21),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "No occurrence in the 24 hours since version 2.3.2 shipped the fix; before the fix it happened 21 times in 7 days."
            )
        );
        assert_eq!(
            watch(watched(23.9), 0, 10_000).status,
            FixProductionStatus::Watching
        );
        // The rollout grace is not watched time.
        assert_eq!(
            watch(deployed_at() + Duration::hours(24), 0, 10_000).status,
            FixProductionStatus::Watching
        );
    }

    #[test]
    fn a_rarer_exception_is_watched_until_its_absence_would_have_held_three() {
        assert_eq!(
            watch(watched(35.0), 0, 14).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            watch(watched(36.0), 0, 14).status,
            FixProductionStatus::Verified
        );
    }

    #[test]
    fn an_exception_too_rare_to_tell_is_not_verified_and_says_why() {
        let max_hours = (FIX_PRODUCTION_THRESHOLDS.max_watch_days * 24) as f64;
        assert_eq!(
            watch(watched(max_hours - 1.0), 0, 2).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            watch(watched(max_hours), 0, 2),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "No occurrence in the 7 days since version 2.3.2 shipped the fix, but before the fix it happened 2 times in 7 days: too rare for its absence to show the fix works."
            )
        );
        assert_eq!(
            watch(watched(max_hours), 0, 0).status,
            FixProductionStatus::Unverifiable
        );
    }

    #[test]
    fn a_watch_says_so_in_words_that_do_not_change_from_check_to_check() {
        let early = watch(watched(2.0), 0, 1);
        assert_eq!(
            early,
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix, and the exception has not happened since; before the fix it happened once in 7 days."
            )
        );
        assert_eq!(watch(watched(40.0), 0, 1), early);
    }

    #[test]
    fn a_merged_fix_records_its_merge_and_the_start_of_its_watch_when_it_has_a_check() {
        let now = deployed_at();
        let merged_at = now - Duration::minutes(2);
        assert_eq!(
            fields_when_merged(
                Some(FIX_SHA),
                Some(merged_at),
                Some(FixProductionCheck::Exception),
                now
            ),
            FixMergedFields {
                merged_at,
                merge_commit_sha: Some(FIX_SHA.to_string()),
                production: Some(FixProductionStart {
                    check: FixProductionCheck::Exception,
                    status: FixProductionStatus::AwaitingDeploy,
                    status_at: now,
                    summary: "Merged. Waiting for a recorded deploy of the service that contains the fix.",
                }),
            }
        );
        assert_eq!(
            fields_when_merged(Some(FIX_SHA), Some(merged_at), None, now),
            FixMergedFields {
                merged_at,
                merge_commit_sha: Some(FIX_SHA.to_string()),
                production: None,
            }
        );
        assert_eq!(
            fields_when_merged(None, None, None, now),
            FixMergedFields {
                merged_at: now,
                merge_commit_sha: None,
                production: None,
            }
        );
    }

    #[test]
    fn a_name_is_quoted_on_one_line_and_cut_short_past_80_characters() {
        assert_eq!(quote_name("GET /orders"), "\"GET /orders\"");
        assert_eq!(
            quote_name("SELECT *\n  FROM   users"),
            "\"SELECT * FROM users\""
        );
        let long = quote_name(&format!("SELECT {}FROM t", "x, ".repeat(60)));
        assert_eq!(long.chars().count(), MAX_SUMMARY_NAME_LENGTH + 2);
        assert!(long.ends_with("…\""));
    }

    #[test]
    fn a_verdict_is_held_to_its_column() {
        let short = FixProductionVerdict::new(FixProductionStatus::Verified, "Fixed.");
        assert_eq!(fit_verdict(short.clone()), short);
        let fitted = fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            "a".repeat(MAX_PRODUCTION_SUMMARY_LENGTH + 40),
        ));
        assert_eq!(fitted.status, FixProductionStatus::Regressed);
        assert_eq!(
            fitted.summary.chars().count(),
            MAX_PRODUCTION_SUMMARY_LENGTH
        );
        assert!(fitted.summary.ends_with('…'));
    }

    #[test]
    fn watched_time_starts_after_the_rollout_grace_and_counts_read_grouped() {
        assert_eq!(
            watched_milliseconds(deployed_at(), deployed_at() + Duration::minutes(5), 10),
            0
        );
        assert_eq!(
            watched_milliseconds(deployed_at(), watched(3.0), 10),
            3 * HOUR
        );
        assert_eq!(format_count(1204.0), "1,204");
        assert_eq!(format_count(7.0), "7");
        assert_eq!(describe_count(1.0), "once");
        assert_eq!(describe_count(52000.0), "52,000 times");
    }

    #[test]
    fn telemetry_is_measured_once_a_fix_has_run_a_day_then_about_hourly() {
        let due = |minutes: i64| is_measure_due(minutes * 60 * 1000, 24, 7);
        assert!(!due(0));
        assert!(!due(24 * 60 - 1));
        assert!(due(24 * 60));
        assert!(due(24 * 60 + 14));
        assert!(!due(24 * 60 + 15));
        assert!(!due(24 * 60 + 59));
        assert!(due(25 * 60 + 3));
        let measured = (24 * 60..48 * 60)
            .step_by(15)
            .filter(|minute| due(*minute))
            .count();
        assert_eq!(measured, 24);
        assert!(due(7 * 24 * 60 + 20));
        assert!(due(7 * 24 * 60 + 35));
    }

    #[test]
    fn a_failing_operation_is_compared_by_its_failure_rate() {
        let baseline = OperationFailureMeasure {
            span_count: 1000,
            failed_span_count: 100,
        };
        // Too few failing before the merge.
        assert_eq!(
            decide_operation_failure_baseline(
                OperationFailureMeasure {
                    span_count: 1000,
                    failed_span_count: 9
                },
                "POST /pay"
            ),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Operation \"POST /pay\" had 9 failed spans out of 1,000 in the 7 days before the fix merged: too few to compare failure rates against."
            ))
        );
        assert_eq!(
            decide_operation_failure_baseline(baseline, "POST /pay"),
            None
        );
        let decide = |hours: f64, since: Option<OperationFailureMeasure>| {
            decide_operation_failure_verdict(
                deployed_at(),
                watched(hours),
                baseline,
                since,
                "version 2.3.2",
                "POST /pay",
            )
        };
        assert_eq!(
            decide(2.0, None),
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix. Operation \"POST /pay\" failed 10% of the time in the 7 days before it merged; it is compared again once the fix has run for a day."
            )
        );
        assert_eq!(
            decide(
                30.0,
                Some(OperationFailureMeasure {
                    span_count: 1000,
                    failed_span_count: 25
                })
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "The failure rate of \"POST /pay\" fell from 10% to 2.5% in the 30 hours since version 2.3.2 shipped the fix (25 of 1,000 spans)."
            )
        );
        assert_eq!(
            decide(
                30.0,
                Some(OperationFailureMeasure {
                    span_count: 1000,
                    failed_span_count: 120
                })
            )
            .status,
            FixProductionStatus::Regressed
        );
        assert_eq!(
            decide(
                30.0,
                Some(OperationFailureMeasure {
                    span_count: 1000,
                    failed_span_count: 70
                })
            )
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(
                (7 * 24) as f64,
                Some(OperationFailureMeasure {
                    span_count: 1000,
                    failed_span_count: 70
                })
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The failure rate of \"POST /pay\" fell from 10% to 7.0% in the 7 days since version 2.3.2 shipped the fix (70 of 1,000 spans): 30% lower, too little to confirm the fix."
            )
        );
        assert_eq!(
            decide(
                (7 * 24) as f64,
                Some(OperationFailureMeasure {
                    span_count: 40,
                    failed_span_count: 0
                })
            )
            .status,
            FixProductionStatus::Unverifiable
        );
    }

    #[test]
    fn missing_stack_traces_are_compared_by_the_share_that_carry_one() {
        let baseline = MissingStackTraceMeasure {
            total_count: 100,
            with_stack_trace_count: 10,
        };
        assert_eq!(
            decide_missing_stack_trace_baseline(
                MissingStackTraceMeasure {
                    total_count: 40,
                    with_stack_trace_count: 40
                },
                "the service"
            ),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The service recorded no exceptions missing stack traces in the 7 days before the fix merged, so there is no baseline to compare against."
            ))
        );
        assert_eq!(
            decide_missing_stack_trace_baseline(baseline, "the service"),
            None
        );
        let decide = |hours: f64, since: Option<MissingStackTraceMeasure>| {
            decide_missing_stack_trace_verdict(
                deployed_at(),
                watched(hours),
                baseline,
                since,
                "version 2.3.2",
                "\"api\"",
            )
        };
        assert_eq!(
            decide(1.0, None),
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix; watching exceptions from \"api\" (it is checked again once the fix has run for a day)."
            )
        );
        assert_eq!(
            decide(
                25.0,
                Some(MissingStackTraceMeasure {
                    total_count: 20,
                    with_stack_trace_count: 18
                })
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "18 of 20 exceptions from \"api\" carried stack traces in the 25 hours since version 2.3.2 shipped the fix."
            )
        );
        assert_eq!(
            decide(
                25.0,
                Some(MissingStackTraceMeasure {
                    total_count: 20,
                    with_stack_trace_count: 1
                })
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "19 of 20 exceptions from \"api\" still arrived without stack traces in the 25 hours since version 2.3.2 shipped the fix."
            )
        );
        assert_eq!(
            decide((7 * 24) as f64, Some(MissingStackTraceMeasure::default())).summary,
            "\"api\" recorded no exceptions in the 7 days since version 2.3.2 shipped the fix, so whether stack traces now arrive cannot be told."
        );
    }

    #[test]
    fn to_fixed_breaks_an_exact_half_away_from_zero() {
        assert_eq!(js_to_fixed(2.25, 1), "2.3");
        assert_eq!(js_to_fixed(2.5, 1), "2.5");
        assert_eq!(js_to_fixed(7.0, 1), "7.0");
        assert_eq!(js_to_fixed(0.125, 2), "0.13");
    }
}
