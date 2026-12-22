//! Whether a merged AI log fix resolved its log problem in production (Node's `LogFixVerdict`):
//! the pure decisions behind the LogPattern check, so every threshold is pinned by tests.
//!
//! It covers every Logs lane insight type and `ErrorLogSpike`:
//!
//! - ErrorPattern / ErrorLogSpike: the hourly rate of matching Error and Fatal logs after the
//!   deploy against the week before the merge. Verified once the rate falls by at least half
//!   over enough expected occurrences; Regressed when it is unchanged or higher.
//! - NoisyPattern: the pattern's share of the service's logs before the merge against after the
//!   deploy. Verified once its share falls by at least half; Regressed when unchanged or higher.
//! - NoTraceContext: the share of the service's logs carrying a trace ID before the merge
//!   against after the deploy. Verified once it rises by at least 10 points (and reaches 10%);
//!   Regressed when it did not rise at all.
//! - SilentFailures: whether the operation's failed requests now write a log line. Verified once
//!   at least half of the sampled failed requests log; Regressed when enough failed requests
//!   log nothing.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, js_round, js_to_fixed, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};

/// What a log fix is watched for (`LogPatternFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum LogPatternFixKind {
    ErrorPattern,
    NoisyPattern,
    ErrorLogSpike,
    NoTraceContext,
    SilentFailures,
}

impl LogPatternFixKind {
    /// The kind a stored value names, or none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ErrorPattern" => Some(Self::ErrorPattern),
            "NoisyPattern" => Some(Self::NoisyPattern),
            "ErrorLogSpike" => Some(Self::ErrorLogSpike),
            "NoTraceContext" => Some(Self::NoTraceContext),
            "SilentFailures" => Some(Self::SilentFailures),
            _ => None,
        }
    }
}

/// The LogPattern check's thresholds (`LOG_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    pub baseline_days: i64,
    /// The least occurrences expected at the baseline rate before a drop counts, for
    /// ErrorPattern and ErrorLogSpike.
    pub min_expected_occurrences: f64,
    /// The least relative reduction for ErrorPattern, ErrorLogSpike and NoisyPattern.
    pub min_rate_reduction: f64,
    /// The least logs in a window for NoisyPattern and NoTraceContext.
    pub min_total_logs: f64,
    /// The least traced-log share (0-100), and gain in points, for NoTraceContext.
    pub min_traced_log_percent: f64,
    /// The least failed requests sampled to call a SilentFailures fix regressed.
    pub min_failed_requests: f64,
}

/// The thresholds of a log fix.
pub const LOG_FIX_THRESHOLDS: LogFixThresholds = LogFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
    min_expected_occurrences: 5.0,
    min_rate_reduction: 0.5,
    min_total_logs: 100.0,
    min_traced_log_percent: 10.0,
    min_failed_requests: 5.0,
};

/// What one window measured for a log check (`LogMeasure`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LogMeasure {
    pub matched_count: f64,
    pub total_count: f64,
}

/// What a summary calls the check's subject (`describeLogSubject`).
pub fn describe_log_subject(
    kind: LogPatternFixKind,
    pattern: Option<&str>,
    operation_name: Option<&str>,
    service_name: Option<&str>,
) -> String {
    let named = |value: Option<&str>| value.filter(|value| !value.is_empty()).map(quote_name);
    match kind {
        LogPatternFixKind::ErrorPattern => named(pattern).map_or_else(
            || "the error log pattern".to_string(),
            |pattern| format!("error log {pattern}"),
        ),
        LogPatternFixKind::NoisyPattern => named(pattern).map_or_else(
            || "the noisy log pattern".to_string(),
            |pattern| format!("noisy log {pattern}"),
        ),
        LogPatternFixKind::ErrorLogSpike => named(service_name).map_or_else(
            || "the project's error logs".to_string(),
            |service| format!("error logs from {service}"),
        ),
        LogPatternFixKind::NoTraceContext => named(service_name).map_or_else(
            || "the service's logs".to_string(),
            |service| format!("logs from {service}"),
        ),
        LogPatternFixKind::SilentFailures => named(operation_name).map_or_else(
            || "the service's failed requests".to_string(),
            |operation| format!("failed requests of {operation}"),
        ),
    }
}

/// "0/hr", "<0.1/hr", "3.5/hr", "1,204/hr" (`formatRatePerHour`).
fn format_rate_per_hour(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "0/hr".to_string();
    }
    if rate < 0.1 {
        return "<0.1/hr".to_string();
    }
    if rate < 10.0 {
        return format!("{}/hr", js_to_fixed(rate, 1));
    }
    format!("{}/hr", format_count(rate))
}

/// "0%", "<0.1%", "3.5%", "42%" (`formatPercent`).
fn format_percent(percent: f64) -> String {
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

/// A baseline too thin to compare with, Unverifiable at once - no later check can add logs to
/// the week before the merge - or none when it will do (`decideLogBaseline`).
pub fn decide_log_baseline(
    kind: LogPatternFixKind,
    baseline: LogMeasure,
    subject_label: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = LOG_FIX_THRESHOLDS;
    let days = thresholds.baseline_days;
    let subject = capitalize(subject_label);
    let summary = match kind {
        LogPatternFixKind::ErrorPattern | LogPatternFixKind::ErrorLogSpike => {
            if baseline.matched_count >= thresholds.min_expected_occurrences {
                return None;
            }
            format!(
                "{subject} appeared {} times in the {days} days before the fix merged: too rarely to compare after deploy.",
                format_count(baseline.matched_count)
            )
        }
        LogPatternFixKind::NoisyPattern => {
            if baseline.total_count >= thresholds.min_total_logs && baseline.matched_count > 0.0 {
                return None;
            }
            format!(
                "{subject} had too few baseline logs ({} of {}) in the {days} days before the fix merged to measure a reduction against.",
                format_count(baseline.matched_count),
                format_count(baseline.total_count)
            )
        }
        LogPatternFixKind::NoTraceContext => {
            if baseline.total_count >= thresholds.min_total_logs {
                return None;
            }
            format!(
                "{subject} had only {} lines in the {days} days before the fix merged: too few to measure trace context coverage against.",
                format_count(baseline.total_count)
            )
        }
        LogPatternFixKind::SilentFailures => {
            if baseline.total_count > 0.0 {
                return None;
            }
            format!(
                "No failed requests were found for {subject_label} in the {days} days before the fix merged, so there is no baseline to compare against."
            )
        }
    };
    Some(fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        summary,
    )))
}

/// What a deployed log fix is decided on (`decideLogVerdict`'s input).
#[derive(Debug, Clone, Copy)]
pub struct LogVerdictInput<'a> {
    pub kind: LogPatternFixKind,
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: LogMeasure,
    /// The hours the baseline window spans, when it is known.
    pub baseline_hours: Option<f64>,
    /// The deployed fix's reading; none before it is read (too early).
    pub since_deploy: Option<LogMeasure>,
    /// `describeDeploy`'s words for the deploy.
    pub deploy_label: &'a str,
    /// [`describe_log_subject`]'s words for the subject.
    pub subject_label: &'a str,
}

/// A deployed log fix, measured (`decideLogVerdict`): Watching until `min_watch_hours` (and
/// enough data); then Verified, Regressed, or Unverifiable once `max_watch_days` pass.
pub fn decide_log_verdict(input: &LogVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = LOG_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let watched_hours = watched as f64 / HOUR_IN_MS as f64;
    let is_over = watched_hours >= (thresholds.max_watch_days * 24) as f64;
    let baseline_hours = input
        .baseline_hours
        .filter(|hours| *hours > 0.0)
        .unwrap_or((thresholds.baseline_days * 24) as f64);
    let subject = capitalize(input.subject_label);
    let label = input.subject_label;
    let verdict = |status: FixProductionStatus, summary: String| {
        fit_verdict(FixProductionVerdict::new(status, summary))
    };
    let watching = |reason: &str| {
        verdict(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix; watching {label} ({reason}).",
                capitalize(input.deploy_label)
            ),
        )
    };
    let since = match input.since_deploy {
        Some(since) if watched_hours >= thresholds.min_watch_hours as f64 => since,
        _ => return watching("it is compared again once the fix has run for a day"),
    };
    let since_words = format!(
        "in the {} since {} shipped the fix",
        describe_duration(watched),
        input.deploy_label
    );
    let reduction = js_round(thresholds.min_rate_reduction * 100.0);
    match input.kind {
        LogPatternFixKind::ErrorPattern | LogPatternFixKind::ErrorLogSpike => {
            let baseline_rate = input.baseline.matched_count / baseline_hours;
            let since_rate = if watched_hours > 0.0 {
                since.matched_count / watched_hours
            } else {
                0.0
            };
            let expected = baseline_rate * watched_hours;
            let still_occurring = || {
                verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject} is still occurring at {} ({} lines {since_words}), against {} before the fix merged.",
                        format_rate_per_hour(since_rate),
                        format_count(since.matched_count),
                        format_rate_per_hour(baseline_rate)
                    ),
                )
            };
            // A clear regression even before the expected floor: as many as before, already.
            if since.matched_count >= thresholds.min_expected_occurrences
                && baseline_rate > 0.0
                && since_rate >= baseline_rate
            {
                return still_occurring();
            }
            if expected < thresholds.min_expected_occurrences {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "{subject} occurred {} times {since_words}, but its baseline rate ({}) was too low to confirm a fix.",
                            format_count(since.matched_count),
                            format_rate_per_hour(baseline_rate)
                        ),
                    );
                }
                return watching("waiting for more time at the baseline rate to tell");
            }
            let ratio = if baseline_rate > 0.0 {
                since_rate / baseline_rate
            } else {
                1.0
            };
            if ratio <= 1.0 - thresholds.min_rate_reduction {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject} fell from {} to {} ({} lines {since_words}).",
                        format_rate_per_hour(baseline_rate),
                        format_rate_per_hour(since_rate),
                        format_count(since.matched_count)
                    ),
                );
            }
            if ratio >= 1.0 {
                return still_occurring();
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject} fell from {} to {} {since_words}: {}% lower, too small a drop to confirm the fix.",
                        format_rate_per_hour(baseline_rate),
                        format_rate_per_hour(since_rate),
                        js_round((1.0 - ratio) * 100.0)
                    ),
                );
            }
            watching(&format!(
                "the rate is lower since, but not yet by {reduction}%"
            ))
        }
        LogPatternFixKind::NoisyPattern => {
            if since.total_count < thresholds.min_total_logs {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "Only {} logs arrived {since_words}: too few to measure {label}'s share.",
                            format_count(since.total_count)
                        ),
                    );
                }
                return watching("not enough logs have arrived yet to compare");
            }
            let baseline_share = if input.baseline.total_count > 0.0 {
                input.baseline.matched_count / input.baseline.total_count * 100.0
            } else {
                0.0
            };
            let since_share = since.matched_count / since.total_count * 100.0;
            let ratio = if baseline_share > 0.0 {
                since_share / baseline_share
            } else {
                1.0
            };
            if ratio <= 1.0 - thresholds.min_rate_reduction {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject}'s share of logs fell from {} to {} {since_words}.",
                        format_percent(baseline_share),
                        format_percent(since_share)
                    ),
                );
            }
            if ratio >= 1.0 {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject} still makes up {} of logs {since_words}, against {} before the fix merged.",
                        format_percent(since_share),
                        format_percent(baseline_share)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject}'s share fell from {} to {} {since_words}: {}% lower, too small a drop to confirm the fix.",
                        format_percent(baseline_share),
                        format_percent(since_share),
                        js_round((1.0 - ratio) * 100.0)
                    ),
                );
            }
            watching(&format!(
                "its share is lower since, but not yet by {reduction}%"
            ))
        }
        LogPatternFixKind::NoTraceContext => {
            if since.total_count < thresholds.min_total_logs {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "Only {} logs arrived {since_words}: too few to check trace context coverage.",
                            format_count(since.total_count)
                        ),
                    );
                }
                return watching("not enough logs have arrived yet to check trace IDs");
            }
            let baseline_percent = if input.baseline.total_count > 0.0 {
                input.baseline.matched_count / input.baseline.total_count * 100.0
            } else {
                0.0
            };
            let since_percent = since.matched_count / since.total_count * 100.0;
            let target_percent = (baseline_percent + thresholds.min_traced_log_percent)
                .max(thresholds.min_traced_log_percent)
                .min(100.0);
            if since_percent >= target_percent {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject} carrying trace context rose from {} to {} {since_words}.",
                        format_percent(baseline_percent),
                        format_percent(since_percent)
                    ),
                );
            }
            if since_percent <= baseline_percent {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "Only {} of {label} carry trace context {since_words}, against {} before the fix merged.",
                        format_percent(since_percent),
                        format_percent(baseline_percent)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject} carrying trace context rose only from {} to {} {since_words}: too little to confirm trace context propagation.",
                        format_percent(baseline_percent),
                        format_percent(since_percent)
                    ),
                );
            }
            watching("trace context coverage is rising, still watching")
        }
        LogPatternFixKind::SilentFailures => {
            if since.total_count > 0.0 && since.matched_count / since.total_count >= 0.5 {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{} of {} {label} wrote logs {since_words}.",
                        format_count(since.matched_count),
                        format_count(since.total_count)
                    ),
                );
            }
            if since.total_count >= thresholds.min_failed_requests && since.matched_count == 0.0 {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "None of the {} {label} wrote a log line {since_words}, so failures are still silent.",
                        format_count(since.total_count)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    if since.total_count == 0.0 {
                        format!(
                            "No {label} occurred {since_words}, so whether failures now log cannot be told."
                        )
                    } else {
                        format!(
                            "Only {} of {} {label} wrote logs {since_words}: inconclusive.",
                            format_count(since.matched_count),
                            format_count(since.total_count)
                        )
                    },
                );
            }
            watching("waiting for enough failed requests to confirm failure logging")
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn after_grace(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(LOG_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR_IN_MS as f64) as i64)
    }

    fn measure(matched: f64, total: f64) -> LogMeasure {
        LogMeasure {
            matched_count: matched,
            total_count: total,
        }
    }

    fn decide(
        kind: LogPatternFixKind,
        hours: f64,
        baseline: LogMeasure,
        since: Option<LogMeasure>,
        label: &str,
    ) -> FixProductionVerdict {
        decide_log_verdict(&LogVerdictInput {
            kind,
            deployed_at: deployed_at(),
            now: after_grace(hours),
            baseline,
            baseline_hours: None,
            since_deploy: since,
            deploy_label: "version 1.4.0",
            subject_label: label,
        })
    }

    #[test]
    fn a_subject_is_named_for_every_kind() {
        use LogPatternFixKind::*;
        assert_eq!(
            describe_log_subject(
                ErrorPattern,
                Some("Connection refused to redis:<num>"),
                None,
                None
            ),
            "error log \"Connection refused to redis:<num>\""
        );
        assert_eq!(
            describe_log_subject(NoisyPattern, Some("Healthcheck OK"), None, None),
            "noisy log \"Healthcheck OK\""
        );
        assert_eq!(
            describe_log_subject(ErrorLogSpike, None, None, Some("payments")),
            "error logs from \"payments\""
        );
        assert_eq!(
            describe_log_subject(NoTraceContext, None, None, Some("worker")),
            "logs from \"worker\""
        );
        assert_eq!(
            describe_log_subject(SilentFailures, None, Some("POST /checkout"), None),
            "failed requests of \"POST /checkout\""
        );
        assert_eq!(
            describe_log_subject(ErrorLogSpike, None, None, None),
            "the project's error logs"
        );
        for kind in [
            ErrorPattern,
            NoisyPattern,
            ErrorLogSpike,
            NoTraceContext,
            SilentFailures,
        ] {
            assert_eq!(LogPatternFixKind::parse(&format!("{kind:?}")), Some(kind));
        }
    }

    #[test]
    fn an_error_pattern_falls_by_half_to_verify_and_holds_to_regress() {
        let kind = LogPatternFixKind::ErrorPattern;
        let label = "error log \"Timeout reading cache\"";
        assert_eq!(
            decide_log_baseline(kind, measure(4.0, 4.0), label).map(|v| v.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert_eq!(decide_log_baseline(kind, measure(5.0, 5.0), label), None);
        // 1680 in 168 hours is 10 an hour.
        let base = measure(1680.0, 1680.0);
        assert_eq!(
            decide(kind, 12.0, base, None, label).status,
            FixProductionStatus::Watching
        );
        let zero = decide(kind, 24.0, base, Some(measure(0.0, 0.0)), label);
        assert_eq!(zero.status, FixProductionStatus::Verified);
        assert_eq!(
            zero.summary,
            "Error log \"Timeout reading cache\" fell from 10/hr to 0/hr (0 lines in the 24 hours since version 1.4.0 shipped the fix)."
        );
        // 120 in 24 hours is 5 an hour: half.
        assert_eq!(
            decide(kind, 24.0, base, Some(measure(120.0, 120.0)), label).status,
            FixProductionStatus::Verified
        );
        let spike = decide(
            LogPatternFixKind::ErrorLogSpike,
            24.0,
            base,
            Some(measure(280.0, 280.0)),
            "error logs from \"checkout\"",
        );
        // 280 in 24 hours is 11.7 an hour; a rate of 10 or more is a whole count, as Node's is.
        assert_eq!(
            spike,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Error logs from \"checkout\" is still occurring at 12/hr (280 lines in the 24 hours since version 1.4.0 shipped the fix), against 10/hr before the fix merged."
            )
        );
    }

    #[test]
    fn a_rare_baseline_is_watched_and_a_small_drop_ends_unverifiable() {
        let kind = LogPatternFixKind::ErrorPattern;
        let label = "error log \"Timeout reading cache\"";
        // 5 in 168 hours: at a day, 0.71 are expected.
        assert_eq!(
            decide(
                kind,
                24.0,
                measure(5.0, 5.0),
                Some(measure(0.0, 0.0)),
                label
            )
            .status,
            FixProductionStatus::Watching
        );
        // 5 in a 336-hour window: at 7 days, 2.5 are expected.
        let rare = decide_log_verdict(&LogVerdictInput {
            kind,
            deployed_at: deployed_at(),
            now: after_grace(7.0 * 24.0),
            baseline: measure(5.0, 5.0),
            baseline_hours: Some(336.0),
            since_deploy: Some(measure(0.0, 0.0)),
            deploy_label: "version 1.4.0",
            subject_label: label,
        });
        assert_eq!(
            rare,
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Error log \"Timeout reading cache\" occurred 0 times in the 7 days since version 1.4.0 shipped the fix, but its baseline rate (<0.1/hr) was too low to confirm a fix."
            )
        );
        // 10 an hour to 7 an hour is 30% lower.
        let base = measure(1680.0, 1680.0);
        let mid = decide(kind, 48.0, base, Some(measure(336.0, 336.0)), label);
        assert_eq!(mid.status, FixProductionStatus::Watching);
        assert_eq!(
            mid.summary,
            "Version 1.4.0 shipped the fix; watching error log \"Timeout reading cache\" (the rate is lower since, but not yet by 50%)."
        );
        assert_eq!(
            decide(kind, 7.0 * 24.0, base, Some(measure(1176.0, 1176.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Error log \"Timeout reading cache\" fell from 10/hr to 7.0/hr in the 7 days since version 1.4.0 shipped the fix: 30% lower, too small a drop to confirm the fix."
            )
        );
    }

    #[test]
    fn a_noisy_patterns_share_falls_by_half_to_verify() {
        let kind = LogPatternFixKind::NoisyPattern;
        let label = "noisy log \"GET /healthz 200\"";
        for thin in [measure(40.0, 99.0), measure(0.0, 500.0)] {
            assert_eq!(
                decide_log_baseline(kind, thin, label).map(|v| v.status),
                Some(FixProductionStatus::Unverifiable)
            );
        }
        assert_eq!(
            decide_log_baseline(kind, measure(300.0, 1000.0), label),
            None
        );
        let base = measure(400.0, 1000.0);
        assert_eq!(
            decide(kind, 24.0, base, Some(measure(150.0, 1000.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Noisy log \"GET /healthz 200\"'s share of logs fell from 40% to 15% in the 24 hours since version 1.4.0 shipped the fix."
            )
        );
        assert_eq!(
            decide(kind, 24.0, base, Some(measure(450.0, 1000.0)), label).status,
            FixProductionStatus::Regressed
        );
        assert_eq!(
            decide(kind, 7.0 * 24.0, base, Some(measure(5.0, 50.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Only 50 logs arrived in the 7 days since version 1.4.0 shipped the fix: too few to measure noisy log \"GET /healthz 200\"'s share."
            )
        );
    }

    #[test]
    fn trace_context_must_rise_ten_points_to_verify() {
        let kind = LogPatternFixKind::NoTraceContext;
        let label = "logs from \"billing\"";
        assert_eq!(
            decide_log_baseline(kind, measure(0.0, 50.0), label).map(|v| v.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert_eq!(
            decide(kind, 24.0, measure(2.0, 1000.0), Some(measure(850.0, 1000.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Logs from \"billing\" carrying trace context rose from 0.2% to 85% in the 24 hours since version 1.4.0 shipped the fix."
            )
        );
        assert_eq!(
            decide(kind, 24.0, measure(5.0, 1000.0), Some(measure(0.0, 1000.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Only 0% of logs from \"billing\" carry trace context in the 24 hours since version 1.4.0 shipped the fix, against 0.5% before the fix merged."
            )
        );
        assert_eq!(
            decide(
                kind,
                7.0 * 24.0,
                measure(0.0, 1000.0),
                Some(measure(40.0, 1000.0)),
                label
            )
            .status,
            FixProductionStatus::Unverifiable
        );
    }

    #[test]
    fn half_the_failed_requests_logging_verifies_and_five_silent_ones_regress() {
        let kind = LogPatternFixKind::SilentFailures;
        let label = "failed requests of \"POST /orders\"";
        assert_eq!(
            decide_log_baseline(kind, measure(0.0, 0.0), label),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "No failed requests were found for failed requests of \"POST /orders\" in the 7 days before the fix merged, so there is no baseline to compare against."
            ))
        );
        let base = measure(0.0, 20.0);
        assert_eq!(
            decide(kind, 24.0, base, Some(measure(6.0, 8.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "6 of 8 failed requests of \"POST /orders\" wrote logs in the 24 hours since version 1.4.0 shipped the fix."
            )
        );
        assert_eq!(
            decide(kind, 24.0, base, Some(measure(0.0, 5.0)), label).status,
            FixProductionStatus::Regressed
        );
        assert_eq!(
            decide(kind, 48.0, base, Some(measure(0.0, 2.0)), label).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(kind, 7.0 * 24.0, base, Some(measure(0.0, 0.0)), label),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "No failed requests of \"POST /orders\" occurred in the 7 days since version 1.4.0 shipped the fix, so whether failures now log cannot be told."
            )
        );
    }
}

#[cfg(test)]
#[path = "log_verdict_tests.rs"]
mod coverage_tests;
