//! Whether a merged AI frontend UX fix improved what a web or mobile app's users met in
//! production (Node's `RumUxFixVerdict`): the pure decisions behind the RumUx check, so every
//! threshold is pinned by tests.
//!
//! It covers the three RUM UX regressions AI Insights finds:
//!
//! - Frustration (`RumFrustrationSpike`): frustration events per session on the route, the day
//!   before the merge against the deployed fix. Verified once they fall by 40%, or from above
//!   the healthy floor (0.02 a session) to it, over enough sessions; Regressed when they did not
//!   fall.
//! - Web Vitals (`RumWebVitalsRegression`): the p75 of LCP, INP or CLS. Verified once it leaves
//!   Poor or improves by 15%, over enough samples; Regressed when it stays Poor without that
//!   improvement, or got worse.
//! - Funnel (`ProductFunnelDrop`): a step's conversion against the dropped rate before the merge
//!   and the healthy rate before the drop. Verified once half the drop is recovered, over enough
//!   sessions; Regressed when conversion stayed at or below the dropped rate.

use chrono::{DateTime, Utc};
use ou_data_classifier::js::number_to_string;
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, js_round, js_to_fixed, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::insight_scan::rum_web_vitals::CoreWebVital;

/// Which RUM UX regression a fix is watched for (`RumUxFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum RumUxFixKind {
    Frustration,
    WebVitals,
    Funnel,
}

impl RumUxFixKind {
    /// The kind a stored value names, or none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Frustration" => Some(Self::Frustration),
            "WebVitals" => Some(Self::WebVitals),
            "Funnel" => Some(Self::Funnel),
            _ => None,
        }
    }

    /// The value it is stored as.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frustration => "Frustration",
            Self::WebVitals => "WebVitals",
            Self::Funnel => "Funnel",
        }
    }
}

/// The RumUx check's thresholds (`RUM_UX_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RumUxFixThresholds {
    pub rollout_grace_minutes: i64,
    /// The least time a deployed fix runs before its users' telemetry is judged.
    pub min_watch_hours: i64,
    /// The longest a deployed fix is watched before it is decided.
    pub max_watch_days: i64,
    /// The hours before the merge measured, so a recent spike is not diluted.
    pub baseline_window_hours: i64,
    pub min_frustration_sessions: f64,
    /// The share frustration must fall by (0.4: 40%).
    pub min_frustration_relative_drop: f64,
    /// Events a session at or below which frustration is healthy.
    pub frustration_healthy_floor_rate: f64,
    pub min_web_vital_samples: f64,
    /// The share a p75 must improve by (0.15: 15%).
    pub min_web_vital_relative_improvement: f64,
    pub min_funnel_sessions: f64,
    /// The share of the drop a funnel step must recover (0.5: half).
    pub min_funnel_drop_recovery: f64,
    /// The least drop, in points, a funnel recovery is measured against.
    pub min_funnel_baseline_drop_pp: f64,
}

/// `RUM_UX_FIX_THRESHOLDS`.
pub const RUM_UX_FIX_THRESHOLDS: RumUxFixThresholds = RumUxFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_window_hours: 24,
    min_frustration_sessions: 30.0,
    min_frustration_relative_drop: 0.4,
    frustration_healthy_floor_rate: 0.02,
    min_web_vital_samples: 30.0,
    min_web_vital_relative_improvement: 0.15,
    min_funnel_sessions: 30.0,
    min_funnel_drop_recovery: 0.5,
    min_funnel_baseline_drop_pp: 1.0,
};

/// One window's reading (`RumUxMeasure`): frustration events per session over sessions, a p75
/// over observations, or a step's conversion (0-100%) over entered sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RumUxMeasure {
    pub value: f64,
    pub sample_count: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_count: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_count: Option<f64>,
}

/// What a RUM UX summary names (`describeRumUxSubject`'s data).
#[derive(Debug, Clone, Copy, Default)]
pub struct RumUxSubjectNames<'a> {
    pub rum_application_name: Option<&'a str>,
    pub route: Option<&'a str>,
    pub vital: Option<CoreWebVital>,
    pub vital_name: Option<&'a str>,
    pub funnel_name: Option<&'a str>,
    pub from_step_name: Option<&'a str>,
    pub to_step_name: Option<&'a str>,
}

/// What a fix's users' readings are decided from (`decideRumUxVerdict`'s data).
#[derive(Debug, Clone, Copy)]
pub struct RumUxVerdictInput<'a> {
    pub kind: RumUxFixKind,
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: RumUxMeasure,
    /// A funnel's healthy conversion (0-100%) before the drop.
    pub target_value: Option<f64>,
    /// The deployed fix's reading; none before it is due.
    pub since_deploy: Option<RumUxMeasure>,
    pub deploy_label: &'a str,
    pub subject_label: &'a str,
    pub vital: Option<CoreWebVital>,
}

/// A vital's Poor threshold (`getWebVitalPoorThreshold`).
pub fn web_vital_poor_threshold(vital: CoreWebVital) -> f64 {
    vital.rule().poor_threshold
}

/// `0.12/session` (`formatRumUxFrustrationRate`).
pub fn format_frustration_rate(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "0/session".to_string();
    }
    if rate < 0.01 {
        return "<0.01/session".to_string();
    }
    format!("{}/session", js_to_fixed(rate, 2))
}

/// `4,200 ms`, or a layout shift's `0.310` (`formatRumUxVitalValue`).
pub fn format_vital_value(vital: CoreWebVital, value: f64) -> String {
    let safe = if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    };
    if vital == CoreWebVital::Cls {
        return js_to_fixed(safe, 3);
    }
    format!("{}\u{a0}ms", format_count(safe))
}

/// `42.5%` (`formatRumUxConversionRate`).
pub fn format_conversion_rate(percent: f64) -> String {
    if !percent.is_finite() || percent <= 0.0 {
        return "0%".to_string();
    }
    let clamped = percent.min(100.0);
    if clamped >= 99.95 {
        return "100%".to_string();
    }
    format!("{}%", js_to_fixed(clamped, 1))
}

/// `40`: a share as a whole percentage (`Math.round(x * 100)`).
fn whole_percent(share: f64) -> String {
    number_to_string(js_round(share * 100.0))
}

/// A name, none when empty.
fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// What a RUM UX summary calls what it measures, every name a person typed quoted and bounded
/// (`describeRumUxSubject`).
pub fn describe_rum_ux_subject(kind: RumUxFixKind, names: &RumUxSubjectNames<'_>) -> String {
    let app = present(names.rum_application_name)
        .map(|app| format!(" in {}", quote_name(app)))
        .unwrap_or_default();
    match kind {
        RumUxFixKind::Frustration => match present(names.route) {
            Some(route) => format!("user frustration on {}{app}", quote_name(route)),
            None => format!("user frustration{app}"),
        },
        RumUxFixKind::WebVitals => {
            let vital = match (names.vital, present(names.vital_name)) {
                (Some(vital), _) => vital.upper().to_string(),
                (None, Some(name)) => quote_name(name),
                (None, None) => "Web Vital".to_string(),
            };
            let route = present(names.route)
                .map(|route| format!(" on {}", quote_name(route)))
                .unwrap_or_default();
            format!("p75 {vital}{route}{app}")
        }
        RumUxFixKind::Funnel => match (
            present(names.from_step_name),
            present(names.to_step_name),
            present(names.funnel_name),
        ) {
            (Some(from), Some(to), _) => {
                format!(
                    "funnel conversion {}{app}",
                    quote_name(&format!("{from} -> {to}"))
                )
            }
            (_, _, Some(funnel)) => format!("funnel conversion for {}{app}", quote_name(funnel)),
            _ => format!("funnel step conversion{app}"),
        },
    }
}

/// A baseline too thin, or not regressed, to compare with, decided at once before a deploy is
/// waited for (`decideRumUxBaseline`). None when it can be compared with.
pub fn decide_rum_ux_baseline(
    kind: RumUxFixKind,
    baseline: &RumUxMeasure,
    target_value: Option<f64>,
    subject_label: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = RUM_UX_FIX_THRESHOLDS;
    let hours = thresholds.baseline_window_hours;
    let subject = capitalize(subject_label);
    let unverifiable = |summary: String| {
        Some(fit_verdict(FixProductionVerdict {
            status: FixProductionStatus::Unverifiable,
            summary,
        }))
    };
    let positive = baseline.value.is_finite() && baseline.value > 0.0;
    match kind {
        RumUxFixKind::Frustration => {
            if baseline.sample_count < thresholds.min_frustration_sessions {
                return unverifiable(format!(
                    "{subject} had {} sessions in the {hours} hours before the fix merged: too few to verify a frustration drop against.",
                    format_count(baseline.sample_count)
                ));
            }
            if !positive {
                return unverifiable(format!(
                    "{subject} recorded 0 frustration events per session in the {hours} hours before the fix merged, so there is no elevated baseline to compare against."
                ));
            }
            None
        }
        RumUxFixKind::WebVitals => {
            if baseline.sample_count < thresholds.min_web_vital_samples {
                return unverifiable(format!(
                    "{subject} recorded {} samples in the {hours} hours before the fix merged: too few to measure p75 against.",
                    format_count(baseline.sample_count)
                ));
            }
            if !positive {
                return unverifiable(format!(
                    "{subject} had no positive baseline p75 in the {hours} hours before the fix merged, so improvement cannot be verified."
                ));
            }
            None
        }
        RumUxFixKind::Funnel => {
            if baseline.sample_count < thresholds.min_funnel_sessions {
                return unverifiable(format!(
                    "{subject} had {} entered sessions in the {hours} hours before the fix merged: too few to verify conversion recovery against.",
                    format_count(baseline.sample_count)
                ));
            }
            let dropped = match target_value.filter(|target| target.is_finite()) {
                Some(target) if baseline.value.is_finite() => {
                    target - baseline.value >= thresholds.min_funnel_baseline_drop_pp
                }
                _ => false,
            };
            if !dropped {
                return unverifiable(format!(
                    "{subject} had not dropped meaningfully below its prior healthy baseline before the fix merged, so recovery cannot be verified."
                ));
            }
            None
        }
    }
}

/// How the deployed fix's readings are worded: since when, and over what.
struct Since<'a> {
    watched: i64,
    is_over: bool,
    deploy_label: &'a str,
    subject: String,
}

impl Since<'_> {
    /// `in the 26 hours since deploy v2 shipped the fix (412 sessions)`.
    fn words(&self, count: f64, unit: &str) -> String {
        format!(
            "in the {} since {} shipped the fix ({} {unit})",
            describe_duration(self.watched),
            self.deploy_label,
            format_count(count)
        )
    }

    /// `in the 26 hours since deploy v2 shipped the fix`.
    fn bare_words(&self) -> String {
        format!(
            "in the {} since {} shipped the fix",
            describe_duration(self.watched),
            self.deploy_label
        )
    }
}

fn verdict(status: FixProductionStatus, summary: String) -> FixProductionVerdict {
    fit_verdict(FixProductionVerdict { status, summary })
}

/// Where a deployed RUM UX fix stands (`decideRumUxVerdict`): watched until it has run a day with
/// enough sessions or samples, then decided by its kind's improvement.
pub fn decide_rum_ux_verdict(input: &RumUxVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = RUM_UX_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let since = Since {
        watched,
        is_over: watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS,
        deploy_label: input.deploy_label,
        subject: capitalize(input.subject_label),
    };
    // Worded the same on every check, so a watch that has not moved writes nothing.
    let watching = |reason: &str| {
        verdict(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix for {}; {reason}",
                capitalize(input.deploy_label),
                input.subject_label
            ),
        )
    };
    let reading = match input.since_deploy {
        Some(reading) if watched >= thresholds.min_watch_hours * HOUR_IN_MS => reading,
        _ => return watching("it is compared again once the fix has run for a day."),
    };
    match input.kind {
        RumUxFixKind::Frustration => {
            decide_frustration_verdict(&input.baseline, &reading, &since, &watching)
        }
        RumUxFixKind::WebVitals => decide_web_vitals_verdict(
            &input.baseline,
            &reading,
            &since,
            input.vital.unwrap_or(CoreWebVital::Lcp),
            &watching,
        ),
        RumUxFixKind::Funnel => decide_funnel_verdict(
            &input.baseline,
            input.target_value,
            &reading,
            &since,
            &watching,
        ),
    }
}

/// `decideFrustrationVerdict`.
fn decide_frustration_verdict(
    baseline: &RumUxMeasure,
    reading: &RumUxMeasure,
    since: &Since<'_>,
    watching: &dyn Fn(&str) -> FixProductionVerdict,
) -> FixProductionVerdict {
    let thresholds = RUM_UX_FIX_THRESHOLDS;
    let subject = &since.subject;
    let baseline_rate = if baseline.value.is_finite() && baseline.value > 0.0 {
        baseline.value
    } else {
        0.0
    };
    if reading.sample_count < thresholds.min_frustration_sessions {
        if since.is_over {
            return verdict(
                FixProductionStatus::Unverifiable,
                format!(
                    "{subject} had {} sessions {}: too few to tell whether frustration dropped.",
                    format_count(reading.sample_count),
                    since.bare_words()
                ),
            );
        }
        return watching("there are not enough sessions yet to compare.");
    }
    if baseline_rate <= 0.0 {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!("{subject} had no positive baseline frustration rate to compare against."),
        );
    }
    let since_rate = if reading.value.is_finite() {
        reading.value.max(0.0)
    } else {
        baseline_rate
    };
    let ratio = since_rate / baseline_rate;
    let relative_drop = 1.0 - ratio;
    let words = since.words(reading.sample_count, "sessions");
    let dropped_by_enough = relative_drop >= thresholds.min_frustration_relative_drop;
    let dropped_below_floor = baseline_rate > thresholds.frustration_healthy_floor_rate
        && since_rate <= thresholds.frustration_healthy_floor_rate;
    if dropped_by_enough || dropped_below_floor {
        return verdict(
            FixProductionStatus::Verified,
            format!(
                "{subject} dropped from {} to {} {words}.",
                format_frustration_rate(baseline_rate),
                format_frustration_rate(since_rate)
            ),
        );
    }
    if ratio >= 1.0 {
        return verdict(
            FixProductionStatus::Regressed,
            format!(
                "{subject} remained elevated at {} {words}, against {} before merge, so the fix did not reduce user frustration.",
                format_frustration_rate(since_rate),
                format_frustration_rate(baseline_rate)
            ),
        );
    }
    if since.is_over {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{subject} moved from {} to {} {words}: {}% lower, too little to tell the fix from normal variation.",
                format_frustration_rate(baseline_rate),
                format_frustration_rate(since_rate),
                whole_percent(relative_drop)
            ),
        );
    }
    watching(&format!(
        "frustration is lower since, but not yet by {}%.",
        whole_percent(thresholds.min_frustration_relative_drop)
    ))
}

/// `decideWebVitalsVerdict`.
fn decide_web_vitals_verdict(
    baseline: &RumUxMeasure,
    reading: &RumUxMeasure,
    since: &Since<'_>,
    vital: CoreWebVital,
    watching: &dyn Fn(&str) -> FixProductionVerdict,
) -> FixProductionVerdict {
    let thresholds = RUM_UX_FIX_THRESHOLDS;
    let subject = &since.subject;
    let baseline_p75 = if baseline.value.is_finite() && baseline.value > 0.0 {
        baseline.value
    } else {
        0.0
    };
    if reading.sample_count < thresholds.min_web_vital_samples {
        if since.is_over {
            return verdict(
                FixProductionStatus::Unverifiable,
                format!(
                    "{subject} recorded {} samples {}: too few to measure p75.",
                    format_count(reading.sample_count),
                    since.bare_words()
                ),
            );
        }
        return watching("there are not enough Web Vitals samples yet to compare.");
    }
    if baseline_p75 <= 0.0 {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!("{subject} had no positive baseline p75 to compare against."),
        );
    }
    let since_p75 = if reading.value.is_finite() {
        reading.value.max(0.0)
    } else {
        baseline_p75
    };
    let ratio = since_p75 / baseline_p75;
    let relative_improvement = 1.0 - ratio;
    let poor = web_vital_poor_threshold(vital);
    let was_poor = baseline_p75 > poor;
    let is_still_poor = since_p75 > poor;
    let dropped_out_of_poor = was_poor && !is_still_poor;
    let improved_by_enough = relative_improvement >= thresholds.min_web_vital_relative_improvement;
    let baseline_text = format_vital_value(vital, baseline_p75);
    let since_text = format_vital_value(vital, since_p75);
    let words = since.words(reading.sample_count, "samples");
    if dropped_out_of_poor || improved_by_enough {
        let out_of_poor = if dropped_out_of_poor {
            " (out of Poor threshold)"
        } else {
            ""
        };
        return verdict(
            FixProductionStatus::Verified,
            format!(
                "{subject} improved from {baseline_text} to {since_text}{out_of_poor} {words}."
            ),
        );
    }
    if ratio >= 1.0 || is_still_poor {
        let reason = if ratio >= 1.0 {
            format!("did not improve ({since_text} vs {baseline_text} before merge)")
        } else {
            format!("remained Poor at {since_text} (vs {baseline_text} before merge)")
        };
        return verdict(
            FixProductionStatus::Regressed,
            format!(
                "{subject} {reason} {words}, so the fix did not resolve the Web Vital regression."
            ),
        );
    }
    if since.is_over {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{subject} moved from {baseline_text} to {since_text} {words}: {}% better, too little to tell the fix from normal variation.",
                whole_percent(relative_improvement)
            ),
        );
    }
    watching(&format!(
        "p75 is lower since, but not yet by {}%.",
        whole_percent(thresholds.min_web_vital_relative_improvement)
    ))
}

/// `decideFunnelVerdict`.
fn decide_funnel_verdict(
    baseline: &RumUxMeasure,
    target_value: Option<f64>,
    reading: &RumUxMeasure,
    since: &Since<'_>,
    watching: &dyn Fn(&str) -> FixProductionVerdict,
) -> FixProductionVerdict {
    let thresholds = RUM_UX_FIX_THRESHOLDS;
    let subject = &since.subject;
    if reading.sample_count < thresholds.min_funnel_sessions {
        if since.is_over {
            return verdict(
                FixProductionStatus::Unverifiable,
                format!(
                    "{subject} had {} entered sessions {}: too few to verify conversion recovery.",
                    format_count(reading.sample_count),
                    since.bare_words()
                ),
            );
        }
        return watching("there are not enough funnel sessions yet to compare.");
    }
    let baseline_rate = if baseline.value.is_finite() {
        baseline.value.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let healthy = target_value
        .filter(|target| target.is_finite())
        .map(|target| target.clamp(0.0, 100.0));
    let prior_drop = healthy.map_or(0.0, |healthy| healthy - baseline_rate);
    let Some(healthy) = healthy.filter(|_| prior_drop > 0.0) else {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{subject} has no prior healthy conversion baseline above its pre-merge rate to verify recovery against."
            ),
        );
    };
    let since_rate = if reading.value.is_finite() {
        reading.value.clamp(0.0, 100.0)
    } else {
        baseline_rate
    };
    let recovery = (since_rate - baseline_rate) / prior_drop;
    let words = since.words(reading.sample_count, "sessions");
    if recovery >= thresholds.min_funnel_drop_recovery {
        return verdict(
            FixProductionStatus::Verified,
            format!(
                "{subject} recovered from {} to {} (prior healthy {}) {words}.",
                format_conversion_rate(baseline_rate),
                format_conversion_rate(since_rate),
                format_conversion_rate(healthy)
            ),
        );
    }
    if since_rate <= baseline_rate {
        return verdict(
            FixProductionStatus::Regressed,
            format!(
                "{subject} stayed depressed at {} {words}, against {} before merge (prior healthy {}), so the fix did not restore conversion.",
                format_conversion_rate(since_rate),
                format_conversion_rate(baseline_rate),
                format_conversion_rate(healthy)
            ),
        );
    }
    if since.is_over {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{subject} moved from {} to {} {words}: {}% of the prior drop recovered, below the {}% threshold.",
                format_conversion_rate(baseline_rate),
                format_conversion_rate(since_rate),
                whole_percent(recovery),
                whole_percent(thresholds.min_funnel_drop_recovery)
            ),
        );
    }
    watching(&format!(
        "conversion is higher since, but has not yet recovered {}% of the prior drop.",
        whole_percent(thresholds.min_funnel_drop_recovery)
    ))
}

#[cfg(test)]
mod tests {
    //! Node's `RumUxFixVerdict.test.ts`.

    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::code_fix::fix_production::verdict::MAX_PRODUCTION_SUMMARY_LENGTH;

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 10, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    /// `minutes` after the deploy's rollout grace.
    fn after_grace_minutes(minutes: i64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(RUM_UX_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::minutes(minutes)
    }

    fn after_grace(hours: i64) -> DateTime<Utc> {
        after_grace_minutes(hours * 60)
    }

    fn reading(value: f64, sample_count: f64) -> RumUxMeasure {
        RumUxMeasure {
            value,
            sample_count,
            ..RumUxMeasure::default()
        }
    }

    struct Case<'a> {
        kind: RumUxFixKind,
        now: DateTime<Utc>,
        baseline: RumUxMeasure,
        target_value: Option<f64>,
        since: Option<RumUxMeasure>,
        deploy_label: &'a str,
        subject_label: &'a str,
        vital: Option<CoreWebVital>,
    }

    fn decide(case: &Case<'_>) -> FixProductionVerdict {
        decide_rum_ux_verdict(&RumUxVerdictInput {
            kind: case.kind,
            deployed_at: deployed_at(),
            now: case.now,
            baseline: case.baseline,
            target_value: case.target_value,
            since_deploy: case.since,
            deploy_label: case.deploy_label,
            subject_label: case.subject_label,
            vital: case.vital,
        })
    }

    #[test]
    fn rates_vitals_and_conversions_are_written_as_node_writes_them() {
        assert_eq!(web_vital_poor_threshold(CoreWebVital::Lcp), 4000.0);
        assert_eq!(web_vital_poor_threshold(CoreWebVital::Inp), 500.0);
        assert_eq!(web_vital_poor_threshold(CoreWebVital::Cls), 0.25);
        assert_eq!(format_frustration_rate(0.0), "0/session");
        assert_eq!(format_frustration_rate(-1.0), "0/session");
        assert_eq!(format_frustration_rate(f64::NAN), "0/session");
        assert_eq!(format_frustration_rate(0.004), "<0.01/session");
        assert_eq!(format_frustration_rate(0.456), "0.46/session");
        assert_eq!(
            format_vital_value(CoreWebVital::Lcp, 4215.4),
            "4,215\u{a0}ms"
        );
        assert_eq!(format_vital_value(CoreWebVital::Inp, 520.0), "520\u{a0}ms");
        assert_eq!(format_vital_value(CoreWebVital::Cls, 0.3126), "0.313");
        assert_eq!(format_vital_value(CoreWebVital::Cls, f64::NAN), "0.000");
        assert_eq!(format_conversion_rate(0.0), "0%");
        assert_eq!(format_conversion_rate(-5.0), "0%");
        assert_eq!(format_conversion_rate(64.24), "64.2%");
        assert_eq!(format_conversion_rate(100.0), "100%");
        assert_eq!(format_conversion_rate(120.0), "100%");
    }

    #[test]
    fn a_subject_is_named_for_each_kind() {
        let names = |names: RumUxSubjectNames<'static>| names;
        assert_eq!(
            describe_rum_ux_subject(
                RumUxFixKind::Frustration,
                &names(RumUxSubjectNames {
                    route: Some("/checkout"),
                    rum_application_name: Some("storefront-web"),
                    ..RumUxSubjectNames::default()
                })
            ),
            "user frustration on \"/checkout\" in \"storefront-web\""
        );
        assert_eq!(
            describe_rum_ux_subject(RumUxFixKind::Frustration, &RumUxSubjectNames::default()),
            "user frustration"
        );
        assert_eq!(
            describe_rum_ux_subject(
                RumUxFixKind::WebVitals,
                &names(RumUxSubjectNames {
                    vital: Some(CoreWebVital::Inp),
                    route: Some("/products/:id"),
                    rum_application_name: Some("storefront-web"),
                    ..RumUxSubjectNames::default()
                })
            ),
            "p75 INP on \"/products/:id\" in \"storefront-web\""
        );
        assert_eq!(
            describe_rum_ux_subject(
                RumUxFixKind::WebVitals,
                &names(RumUxSubjectNames {
                    vital_name: Some("web_vital.lcp"),
                    ..RumUxSubjectNames::default()
                })
            ),
            "p75 \"web_vital.lcp\""
        );
        assert_eq!(
            describe_rum_ux_subject(
                RumUxFixKind::Funnel,
                &names(RumUxSubjectNames {
                    from_step_name: Some("/cart"),
                    to_step_name: Some("/checkout/confirm"),
                    rum_application_name: Some("storefront-web"),
                    ..RumUxSubjectNames::default()
                })
            ),
            "funnel conversion \"/cart -> /checkout/confirm\" in \"storefront-web\""
        );
        assert_eq!(
            describe_rum_ux_subject(
                RumUxFixKind::Funnel,
                &names(RumUxSubjectNames {
                    funnel_name: Some("Checkout Funnel"),
                    ..RumUxSubjectNames::default()
                })
            ),
            "funnel conversion for \"Checkout Funnel\""
        );
    }

    #[test]
    fn a_thin_or_unregressed_baseline_cannot_be_compared_with() {
        let thresholds = RUM_UX_FIX_THRESHOLDS;
        let status = |kind, baseline: RumUxMeasure, target: Option<f64>| {
            decide_rum_ux_baseline(kind, &baseline, target, "the subject")
                .map(|verdict| verdict.status)
        };
        let unverifiable = Some(FixProductionStatus::Unverifiable);
        // Frustration.
        assert_eq!(
            status(
                RumUxFixKind::Frustration,
                reading(0.4, thresholds.min_frustration_sessions - 1.0),
                None
            ),
            unverifiable
        );
        assert_eq!(
            status(RumUxFixKind::Frustration, reading(0.0, 100.0), None),
            unverifiable
        );
        assert_eq!(
            status(RumUxFixKind::Frustration, reading(f64::NAN, 100.0), None),
            unverifiable
        );
        assert_eq!(
            status(
                RumUxFixKind::Frustration,
                reading(0.35, thresholds.min_frustration_sessions),
                None
            ),
            None
        );
        // Web Vitals.
        assert_eq!(
            status(
                RumUxFixKind::WebVitals,
                reading(4500.0, thresholds.min_web_vital_samples - 1.0),
                None
            ),
            unverifiable
        );
        assert_eq!(
            status(RumUxFixKind::WebVitals, reading(0.0, 200.0), None),
            unverifiable
        );
        assert_eq!(
            status(
                RumUxFixKind::WebVitals,
                reading(0.32, thresholds.min_web_vital_samples),
                None
            ),
            None
        );
        // Funnel.
        assert_eq!(
            status(
                RumUxFixKind::Funnel,
                reading(45.0, thresholds.min_funnel_sessions - 1.0),
                Some(70.0)
            ),
            unverifiable
        );
        assert_eq!(
            status(RumUxFixKind::Funnel, reading(69.5, 150.0), Some(70.0)),
            unverifiable
        );
        assert_eq!(
            status(RumUxFixKind::Funnel, reading(50.0, 150.0), None),
            unverifiable
        );
        assert_eq!(
            status(
                RumUxFixKind::Funnel,
                reading(50.0, thresholds.min_funnel_sessions),
                Some(70.0)
            ),
            None
        );
    }

    fn frustration(
        now: DateTime<Utc>,
        baseline: RumUxMeasure,
        since: Option<RumUxMeasure>,
    ) -> FixProductionVerdict {
        decide(&Case {
            kind: RumUxFixKind::Frustration,
            now,
            baseline,
            target_value: None,
            since,
            deploy_label: "version 2.1.0",
            subject_label: "user frustration on \"/checkout\" in \"storefront-web\"",
            vital: None,
        })
    }

    #[test]
    fn a_frustration_fix_is_watched_a_day_in_the_same_words() {
        let baseline = reading(0.5, 200.0);
        let first = frustration(after_grace(2), baseline, None);
        let later = frustration(
            after_grace_minutes(23 * 60 + 30),
            baseline,
            Some(reading(0.05, 500.0)),
        );
        assert_eq!(first.status, FixProductionStatus::Watching);
        assert_eq!(later, first);
        assert_eq!(
            first.summary,
            "Version 2.1.0 shipped the fix for user frustration on \"/checkout\" in \"storefront-web\"; it is compared again once the fix has run for a day."
        );
    }

    #[test]
    fn a_frustration_fix_is_verified_on_a_40_percent_drop_or_reaching_the_healthy_floor() {
        let baseline = reading(0.5, 200.0);
        let boundary = frustration(after_grace(24), baseline, Some(reading(0.3, 120.0)));
        assert_eq!(boundary.status, FixProductionStatus::Verified);
        assert_eq!(
            boundary.summary,
            "User frustration on \"/checkout\" in \"storefront-web\" dropped from 0.50/session to 0.30/session in the 24 hours since version 2.1.0 shipped the fix (120 sessions)."
        );
        let none = frustration(after_grace(24), baseline, Some(reading(0.0, 120.0)));
        assert_eq!(none.status, FixProductionStatus::Verified);
        assert!(none.summary.contains("to 0/session"), "{}", none.summary);
        let floor = frustration(
            after_grace(24),
            reading(0.03, 400.0),
            Some(reading(
                RUM_UX_FIX_THRESHOLDS.frustration_healthy_floor_rate,
                400.0,
            )),
        );
        assert_eq!(floor.status, FixProductionStatus::Verified);
        // Already below the floor, and unchanged: no false verify.
        let below = frustration(
            after_grace(24),
            reading(0.015, 400.0),
            Some(reading(0.015, 400.0)),
        );
        assert_eq!(below.status, FixProductionStatus::Regressed);
    }

    #[test]
    fn a_frustration_fix_that_did_not_lower_it_is_regressed_and_a_small_drop_watched() {
        let baseline = reading(0.5, 200.0);
        for after in [0.5, 0.72] {
            let verdict = frustration(after_grace(24), baseline, Some(reading(after, 120.0)));
            assert_eq!(verdict.status, FixProductionStatus::Regressed, "{after}");
        }
        let mid = frustration(after_grace(48), baseline, Some(reading(0.4, 120.0)));
        assert_eq!(mid.status, FixProductionStatus::Watching);
        assert!(
            mid.summary
                .ends_with("frustration is lower since, but not yet by 40%."),
            "{}",
            mid.summary
        );
        let end = frustration(
            after_grace(RUM_UX_FIX_THRESHOLDS.max_watch_days * 24),
            baseline,
            Some(reading(0.4, 120.0)),
        );
        assert_eq!(end.status, FixProductionStatus::Unverifiable);
        assert!(end.summary.contains("20% lower"), "{}", end.summary);
        let thin = Some(reading(
            0.05,
            RUM_UX_FIX_THRESHOLDS.min_frustration_sessions - 1.0,
        ));
        assert_eq!(
            frustration(after_grace(36), baseline, thin).status,
            FixProductionStatus::Watching
        );
        let thin_end = frustration(
            after_grace(RUM_UX_FIX_THRESHOLDS.max_watch_days * 24),
            baseline,
            thin,
        );
        assert_eq!(thin_end.status, FixProductionStatus::Unverifiable);
        assert_eq!(
            thin_end.summary,
            "User frustration on \"/checkout\" in \"storefront-web\" had 29 sessions in the 7 days since version 2.1.0 shipped the fix: too few to tell whether frustration dropped."
        );
    }

    fn vitals(
        vital: CoreWebVital,
        hours: i64,
        baseline: RumUxMeasure,
        since: RumUxMeasure,
    ) -> FixProductionVerdict {
        decide(&Case {
            kind: RumUxFixKind::WebVitals,
            now: after_grace(hours),
            baseline,
            target_value: None,
            since: Some(since),
            deploy_label: "version 3.0.0",
            subject_label: "p75 LCP on \"/home\"",
            vital: Some(vital),
        })
    }

    #[test]
    fn a_web_vitals_fix_is_verified_out_of_poor_or_15_percent_better() {
        let lcp = CoreWebVital::Lcp;
        let out_of_poor = vitals(lcp, 24, reading(4200.0, 200.0), reading(3900.0, 150.0));
        assert_eq!(out_of_poor.status, FixProductionStatus::Verified);
        assert_eq!(
            out_of_poor.summary,
            "P75 LCP on \"/home\" improved from 4,200\u{a0}ms to 3,900\u{a0}ms (out of Poor threshold) in the 24 hours since version 3.0.0 shipped the fix (150 samples)."
        );
        assert_eq!(
            vitals(lcp, 24, reading(3400.0, 200.0), reading(2850.0, 150.0)).status,
            FixProductionStatus::Verified
        );
        assert_eq!(
            vitals(lcp, 24, reading(6000.0, 200.0), reading(4800.0, 150.0)).status,
            FixProductionStatus::Verified
        );
        assert_eq!(
            vitals(
                CoreWebVital::Inp,
                24,
                reading(640.0, 100.0),
                reading(460.0, 100.0)
            )
            .status,
            FixProductionStatus::Verified
        );
        let cls = CoreWebVital::Cls;
        assert_eq!(
            vitals(cls, 24, reading(0.34, 100.0), reading(0.21, 100.0)).status,
            FixProductionStatus::Verified
        );
        assert_eq!(
            vitals(cls, 24, reading(0.2, 100.0), reading(0.16, 100.0)).status,
            FixProductionStatus::Verified
        );
    }

    #[test]
    fn a_web_vitals_fix_still_poor_or_worse_is_regressed_and_a_small_gain_watched() {
        let lcp = CoreWebVital::Lcp;
        let stayed_poor = vitals(lcp, 24, reading(4800.0, 200.0), reading(4550.0, 150.0));
        assert_eq!(stayed_poor.status, FixProductionStatus::Regressed);
        assert_eq!(
            stayed_poor.summary,
            "P75 LCP on \"/home\" remained Poor at 4,550\u{a0}ms (vs 4,800\u{a0}ms before merge) in the 24 hours since version 3.0.0 shipped the fix (150 samples), so the fix did not resolve the Web Vital regression."
        );
        assert_eq!(
            vitals(lcp, 24, reading(3200.0, 200.0), reading(3500.0, 150.0)).status,
            FixProductionStatus::Regressed
        );
        assert_eq!(
            vitals(
                CoreWebVital::Inp,
                24,
                reading(640.0, 100.0),
                reading(600.0, 100.0)
            )
            .status,
            FixProductionStatus::Regressed
        );
        let cls = CoreWebVital::Cls;
        assert_eq!(
            vitals(cls, 24, reading(0.34, 100.0), reading(0.31, 100.0)).status,
            FixProductionStatus::Regressed
        );
        assert_eq!(
            vitals(cls, 48, reading(0.2, 100.0), reading(0.185, 100.0)).status,
            FixProductionStatus::Watching
        );
        let expired = vitals(
            cls,
            RUM_UX_FIX_THRESHOLDS.max_watch_days * 24,
            reading(0.2, 100.0),
            reading(0.185, 100.0),
        );
        assert_eq!(expired.status, FixProductionStatus::Unverifiable);
        assert!(
            expired.summary.contains("0.200 to 0.185"),
            "{}",
            expired.summary
        );
        let thin = reading(2000.0, RUM_UX_FIX_THRESHOLDS.min_web_vital_samples - 1.0);
        assert_eq!(
            vitals(lcp, 30, reading(4500.0, 100.0), thin).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            vitals(
                lcp,
                RUM_UX_FIX_THRESHOLDS.max_watch_days * 24,
                reading(4500.0, 100.0),
                thin
            )
            .status,
            FixProductionStatus::Unverifiable
        );
    }

    fn funnel(
        hours: i64,
        since: RumUxMeasure,
        subject_label: &str,
        deploy_label: &str,
    ) -> FixProductionVerdict {
        decide(&Case {
            kind: RumUxFixKind::Funnel,
            now: after_grace(hours),
            baseline: reading(50.0, 250.0),
            target_value: Some(70.0),
            since: Some(since),
            deploy_label,
            subject_label,
            vital: None,
        })
    }

    #[test]
    fn a_funnel_fix_is_verified_once_half_the_drop_is_recovered() {
        let subject = "funnel conversion \"/cart -> /checkout\" in \"storefront-web\"";
        let half = funnel(24, reading(60.0, 180.0), subject, "version 4.0.0");
        assert_eq!(half.status, FixProductionStatus::Verified);
        assert_eq!(
            half.summary,
            "Funnel conversion \"/cart -> /checkout\" in \"storefront-web\" recovered from 50.0% to 60.0% (prior healthy 70.0%) in the 24 hours since version 4.0.0 shipped the fix (180 sessions)."
        );
        assert_eq!(
            funnel(24, reading(72.0, 180.0), subject, "version 4.0.0").status,
            FixProductionStatus::Verified
        );
        for after in [50.0, 41.5] {
            assert_eq!(
                funnel(24, reading(after, 180.0), subject, "version 4.0.0").status,
                FixProductionStatus::Regressed,
                "{after}"
            );
        }
        assert_eq!(
            funnel(48, reading(56.0, 180.0), subject, "version 4.0.0").status,
            FixProductionStatus::Watching
        );
        let expired = funnel(
            RUM_UX_FIX_THRESHOLDS.max_watch_days * 24,
            reading(56.0, 180.0),
            subject,
            "version 4.0.0",
        );
        assert_eq!(expired.status, FixProductionStatus::Unverifiable);
        assert!(
            expired.summary.contains("30% of the prior drop recovered"),
            "{}",
            expired.summary
        );
        let thin = reading(70.0, RUM_UX_FIX_THRESHOLDS.min_funnel_sessions - 1.0);
        assert_eq!(
            funnel(24, thin, subject, "version 4.0.0").status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            funnel(
                RUM_UX_FIX_THRESHOLDS.max_watch_days * 24,
                thin,
                subject,
                "version 4.0.0"
            )
            .status,
            FixProductionStatus::Unverifiable
        );
    }

    #[test]
    fn a_summary_is_cut_to_its_column_whatever_the_names() {
        let (from, to, app) = ("a".repeat(300), "b".repeat(300), "c".repeat(300));
        let label = describe_rum_ux_subject(
            RumUxFixKind::Funnel,
            &RumUxSubjectNames {
                from_step_name: Some(&from),
                to_step_name: Some(&to),
                rum_application_name: Some(&app),
                ..RumUxSubjectNames::default()
            },
        );
        let deploy = format!("version {}", "1.2.3-".repeat(40));
        let verdict = funnel(24, reading(65.0, 200.0), &label, &deploy);
        assert!(verdict.summary.encode_utf16().count() <= MAX_PRODUCTION_SUMMARY_LENGTH);
    }

    #[test]
    fn a_reading_keeps_nodes_keys() {
        let stored = serde_json::json!({ "value": 0.5, "sampleCount": 200, "eventCount": 100 });
        let read: RumUxMeasure = serde_json::from_value(stored).unwrap_or_default();
        assert_eq!(read.event_count, Some(100.0));
        assert_eq!(
            RumUxFixKind::parse("WebVitals"),
            Some(RumUxFixKind::WebVitals)
        );
        assert_eq!(RumUxFixKind::Funnel.as_str(), "Funnel");
    }
}
