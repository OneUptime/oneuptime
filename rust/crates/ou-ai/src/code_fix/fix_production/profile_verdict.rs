//! Whether a merged AI profile fix reduced a slow function's own-code share in production
//! (Node's `ProfileFixVerdict`): the pure decisions behind the Profile check, so every
//! threshold is pinned by tests.
//!
//! A profile fix (`ProfileHotspot`) names one function of a service's own code and the profile
//! kind it was hot in (CPU time, wall time, ...). Its own-code share in the week before the merge
//! is the baseline; its own-code share after the deploy (from the rollout grace on) shows whether
//! the fix worked.
//!
//! Conservative both ways, because a profile's shares move with traffic mix: no verdict before
//! the fix has run a whole day on enough profile samples. Then a share at least a quarter lower
//! (0% included, when the function is optimized away) is Verified, one no lower at all is
//! Regressed (and the insight reopens), and anything between is watched until `max_watch_days`,
//! when it is Unverifiable.

use chrono::{DateTime, Utc};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, js_round, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::code_fix::profile_evidence::{format_share, ProfileCategory};

/// The Profile check's thresholds (`PROFILE_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileFixThresholds {
    pub rollout_grace_minutes: i64,
    /// The least time a deployed fix runs before its profile share is compared.
    pub min_watch_hours: i64,
    /// The longest a deployed fix is watched; after it, it is decided either way.
    pub max_watch_days: i64,
    /// The window before the merge whose share is the baseline.
    pub baseline_days: i64,
    /// Total samples the service's profile window needs before a share means anything.
    pub min_window_samples: f64,
    /// How much lower the own share must be, as a fraction, to count as faster.
    pub min_improvement: f64,
}

/// The thresholds of a profile fix.
pub const PROFILE_FIX_THRESHOLDS: ProfileFixThresholds = ProfileFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
    min_window_samples: 200.0,
    min_improvement: 0.25,
};

/// A function's own-code share over a profile window (`ProfileMeasure`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileMeasure {
    /// 0-100: the function's own-code share of the service's profile window.
    pub own_share: f64,
    /// Total profile samples in the service's window.
    pub window_sample_count: f64,
    /// Samples through the function (0 when it was optimized away or not sampled).
    pub function_sample_count: f64,
}

/// The function watched, in words (`describeProfileFunction`).
pub fn describe_profile_function(function_name: &str) -> String {
    quote_name(function_name)
}

/// What the profile measures, in words (`describeProfileCategory`): "CPU time", "wall time",
/// or "profile time" for a kind this server does not know.
pub fn describe_profile_category(category: Option<&str>) -> String {
    category
        .and_then(|category| ProfileCategory::parse(&category.to_lowercase()))
        .map_or_else(
            || "profile time".to_string(),
            |category| category.noun().to_string(),
        )
}

/// A baseline too thin to compare with, Unverifiable at once - no later check can add profile
/// samples to the week before the merge - or none when it will do (`decideProfileBaseline`).
pub fn decide_profile_baseline(
    baseline: ProfileMeasure,
    function_label: &str,
    category_noun: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = PROFILE_FIX_THRESHOLDS;
    if baseline.own_share.is_finite()
        && baseline.own_share > 0.0
        && baseline.window_sample_count >= thresholds.min_window_samples
    {
        return None;
    }
    if baseline.window_sample_count < thresholds.min_window_samples {
        return Some(fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "The service recorded {} profile samples in the {} days before the fix merged: too few to measure {function_label}'s share of {category_noun} against.",
                format_count(baseline.window_sample_count),
                thresholds.baseline_days
            ),
        )));
    }
    Some(fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        format!(
            "{} took 0% of {category_noun} in the {} days before the fix merged, so there is no baseline share to compare against.",
            capitalize(function_label),
            thresholds.baseline_days
        ),
    )))
}

/// What a deployed profile fix is decided on (`decideProfileVerdict`'s input).
#[derive(Debug, Clone, Copy)]
pub struct ProfileVerdictInput<'a> {
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: ProfileMeasure,
    /// The deployed fix's profile reading; none before it is read (too early).
    pub since_deploy: Option<ProfileMeasure>,
    /// `describeDeploy`'s words for the deploy.
    pub deploy_label: &'a str,
    /// [`describe_profile_function`]'s words for the function.
    pub function_label: &'a str,
    /// [`describe_profile_category`]'s words for the profile's kind.
    pub category_noun: &'a str,
}

/// A deployed profile fix, measured (`decideProfileVerdict`): Watching until it has run
/// `min_watch_hours` on `min_window_samples` samples; then Verified when its own share is at
/// least `min_improvement` lower than the baseline (0% included), Regressed when it is not lower
/// at all, and watched until `max_watch_days` in between, when it is Unverifiable.
pub fn decide_profile_verdict(input: &ProfileVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = PROFILE_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    let function = capitalize(input.function_label);
    let category = input.category_noun;
    // Worded the same on every check, so a check that learns nothing writes nothing.
    let watching = |reason: &str| {
        fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix. {function} took {} of {category} in the {} days before it merged; {reason}",
                capitalize(input.deploy_label),
                format_share(input.baseline.own_share),
                thresholds.baseline_days
            ),
        ))
    };
    let since = match input.since_deploy {
        Some(since) if watched >= thresholds.min_watch_hours * HOUR_IN_MS => since,
        _ => return watching("it is compared again once the fix has run for a day."),
    };
    if since.window_sample_count < thresholds.min_window_samples {
        if is_over {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                format!(
                    "The service recorded {} profile samples in the {} since {} shipped the fix: too few to measure {}'s share of {category}.",
                    format_count(since.window_sample_count),
                    describe_duration(watched),
                    input.deploy_label,
                    input.function_label
                ),
            ));
        }
        return watching("there are not enough profile samples yet to compare.");
    }
    let since_share = if since.own_share.is_finite() {
        since.own_share.max(0.0)
    } else {
        input.baseline.own_share
    };
    let ratio = if input.baseline.own_share > 0.0 {
        since_share / input.baseline.own_share
    } else {
        1.0
    };
    let since_words = format!(
        "in the {} since {} shipped the fix ({} samples)",
        describe_duration(watched),
        input.deploy_label,
        format_count(since.window_sample_count)
    );
    if ratio <= 1.0 - thresholds.min_improvement {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "{function}'s share of {category} fell from {} to {} {since_words}.",
                format_share(input.baseline.own_share),
                format_share(since_share)
            ),
        ));
    }
    if ratio >= 1.0 {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "{function} still takes {} of {category} {since_words}, against {} in the {} days before it merged, so the fix did not make it faster.",
                format_share(since_share),
                format_share(input.baseline.own_share),
                thresholds.baseline_days
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "{function}'s share of {category} fell from {} to {} {since_words}: {}% lower, too little to tell the fix from normal variation.",
                format_share(input.baseline.own_share),
                format_share(since_share),
                js_round((1.0 - ratio) * 100.0)
            ),
        ));
    }
    watching(&format!(
        "its share is lower since, but not yet by {}%.",
        js_round(thresholds.min_improvement * 100.0)
    ))
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::code_fix::fix_production::verdict::MAX_PRODUCTION_SUMMARY_LENGTH;

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn after_grace(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(PROFILE_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR_IN_MS as f64) as i64)
    }

    fn measure(own_share: f64, window: f64, function: f64) -> ProfileMeasure {
        ProfileMeasure {
            own_share,
            window_sample_count: window,
            function_sample_count: function,
        }
    }

    fn decide(now: DateTime<Utc>, since: Option<ProfileMeasure>) -> FixProductionVerdict {
        decide_with("\"parsePayload\"", now, since)
    }

    fn decide_with(
        function_label: &str,
        now: DateTime<Utc>,
        since: Option<ProfileMeasure>,
    ) -> FixProductionVerdict {
        decide_profile_verdict(&ProfileVerdictInput {
            deployed_at: deployed_at(),
            now,
            baseline: measure(40.0, 2000.0, 800.0),
            since_deploy: since,
            deploy_label: "version 2.3.2",
            function_label,
            category_noun: "CPU time",
        })
    }

    #[test]
    fn a_function_is_quoted_and_a_kind_is_named_in_words() {
        assert_eq!(
            describe_profile_function("computeInvoiceTotal"),
            "\"computeInvoiceTotal\""
        );
        assert_eq!(describe_profile_category(Some("cpu")), "CPU time");
        assert_eq!(describe_profile_category(Some("WALL")), "wall time");
        assert_eq!(describe_profile_category(Some("memory")), "memory in use");
        assert_eq!(
            describe_profile_category(Some("unknown-custom")),
            "profile time"
        );
        assert_eq!(describe_profile_category(None), "profile time");
    }

    #[test]
    fn a_thin_or_empty_baseline_cannot_be_compared_with() {
        let label = "\"parsePayload\"";
        assert_eq!(
            decide_profile_baseline(measure(32.0, 200.0, 50.0), label, "CPU time"),
            None
        );
        let thin = decide_profile_baseline(measure(32.0, 199.0, 50.0), label, "CPU time");
        assert_eq!(
            thin,
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The service recorded 199 profile samples in the 7 days before the fix merged: too few to measure \"parsePayload\"'s share of CPU time against."
            ))
        );
        for share in [0.0, f64::NAN] {
            let verdict = decide_profile_baseline(measure(share, 1000.0, 0.0), label, "CPU time");
            assert_eq!(
                verdict,
                Some(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "\"parsePayload\" took 0% of CPU time in the 7 days before the fix merged, so there is no baseline share to compare against."
                ))
            );
        }
    }

    #[test]
    fn it_is_watched_before_a_day_in_the_same_words_on_every_check() {
        let first = decide(after_grace(2.0), None);
        let second = decide(after_grace(23.9), Some(measure(5.0, 5000.0, 250.0)));
        assert_eq!(first.status, FixProductionStatus::Watching);
        assert_eq!(first, second);
        assert_eq!(
            first.summary,
            "Version 2.3.2 shipped the fix. \"parsePayload\" took 40% of CPU time in the 7 days before it merged; it is compared again once the fix has run for a day."
        );
    }

    #[test]
    fn too_few_samples_since_the_deploy_are_watched_then_unverifiable() {
        let early = decide(after_grace(30.0), Some(measure(10.0, 199.0, 20.0)));
        assert_eq!(early.status, FixProductionStatus::Watching);
        assert!(early
            .summary
            .ends_with("there are not enough profile samples yet to compare."));
        let late = decide(after_grace(7.0 * 24.0), Some(measure(10.0, 50.0, 5.0)));
        assert_eq!(
            late,
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The service recorded 50 profile samples in the 7 days since version 2.3.2 shipped the fix: too few to measure \"parsePayload\"'s share of CPU time."
            )
        );
    }

    #[test]
    fn a_quarter_lower_is_verified_and_none_lower_regressed() {
        // 40 to 30 is exactly a quarter lower.
        assert_eq!(
            decide(after_grace(24.0), Some(measure(30.0, 1000.0, 300.0))),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "\"parsePayload\"'s share of CPU time fell from 40% to 30% in the 24 hours since version 2.3.2 shipped the fix (1,000 samples)."
            )
        );
        // Optimized away: 0% with the service's samples.
        let gone = decide(after_grace(24.0), Some(measure(0.0, 1500.0, 0.0)));
        assert_eq!(gone.status, FixProductionStatus::Verified);
        assert!(gone.summary.contains("fell from 40% to 0%"));
        let equal = decide(after_grace(24.0), Some(measure(40.0, 1000.0, 400.0)));
        assert_eq!(equal.status, FixProductionStatus::Regressed);
        assert_eq!(
            decide(after_grace(24.0), Some(measure(52.0, 1000.0, 520.0))),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "\"parsePayload\" still takes 52% of CPU time in the 24 hours since version 2.3.2 shipped the fix (1,000 samples), against 40% in the 7 days before it merged, so the fix did not make it faster."
            )
        );
    }

    #[test]
    fn a_marginal_drop_is_watched_until_the_watch_ends_then_unverifiable() {
        // 40 to 35 is 12.5% lower.
        let mid = decide(after_grace(48.0), Some(measure(35.0, 1000.0, 350.0)));
        assert_eq!(mid.status, FixProductionStatus::Watching);
        assert!(mid
            .summary
            .ends_with("its share is lower since, but not yet by 25%."));
        assert_eq!(
            decide(after_grace(7.0 * 24.0), Some(measure(35.0, 1000.0, 350.0))),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "\"parsePayload\"'s share of CPU time fell from 40% to 35% in the 7 days since version 2.3.2 shipped the fix (1,000 samples): 13% lower, too little to tell the fix from normal variation."
            )
        );
    }

    #[test]
    fn a_very_long_function_name_is_held_to_the_summarys_column() {
        let label = describe_profile_function(&"veryLongFunctionName".repeat(40));
        let verdict = decide_with(
            &label,
            after_grace(24.0),
            Some(measure(10.0, 1000.0, 100.0)),
        );
        assert!(verdict.summary.encode_utf16().count() <= MAX_PRODUCTION_SUMMARY_LENGTH);
    }
}
