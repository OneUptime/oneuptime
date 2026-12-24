//! What people's verdicts on AI Insights say of the detectors that filed them (the detectors'
//! half of Node's `Utils/AI/AdaptiveAutonomyPolicy.ts`).
//!
//! A detector whose findings people keep dismissing is held to a higher bar, and one whose
//! findings nearly all are is silent for two weeks; both ease off as the noise does. A finding
//! dismissed again and again is silenced alone. Fewer than 20 verdicts of the last 30 days
//! raise no bar.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::js;
use serde_json::{json, Value};

use crate::auto_remediation::iso_time;

/// The detectors of AI Insights, as an insight keeps which one filed it (`AIInsightType`).
pub const DETECTORS: [&str; 26] = [
    "NewException",
    "ExceptionSpike",
    "ErrorLogSpike",
    "TraceLatencyRegression",
    "MetricDrift",
    "DataDrift",
    "DeployRegression",
    "FeatureFlagRegression",
    "ProfileHotspot",
    "TraceSlowOperation",
    "TraceFailingOperation",
    "TraceMissingTracing",
    "ExceptionMissingStackTrace",
    "LogErrorPattern",
    "LogMissingLogging",
    "LogNoisyPattern",
    "MetricHighCardinality",
    "MetricHistogramBuckets",
    "MetricMissingMetrics",
    "MetricMissingRequestMetrics",
    "LlmBadAnswerSpike",
    "LlmToolLoop",
    "LlmCostRegression",
    "RumFrustrationSpike",
    "RumWebVitalsRegression",
    "ProductFunnelDrop",
];

/// How far back verdicts are read.
pub const LOOKBACK_DAYS: i64 = 30;
/// The fewest verdicts that raise a detector's bar.
pub const MIN_VERDICTS: usize = 20;
/// The share dismissed from which its bar is raised.
const RAISED_AT: f64 = 0.5;
/// The share from which it is silenced.
const SILENCED_AT: f64 = 0.85;
/// The share up to which its bar comes down again.
const LOWERED_AT: f64 = 0.25;
/// The bar of a detector nobody complains of.
pub const LOWEST_BAR: f64 = 1.0;
/// The highest bar there is.
pub const HIGHEST_BAR: f64 = 3.0;
/// The least a bar is raised by.
const STEP: f64 = 0.25;
/// How much a bar comes down a day.
const LOWERED_A_DAY: f64 = 0.05;
/// How long a silenced detector stays so with nothing new to judge it by.
const SILENCED_DAYS: f64 = 14.0;
/// How many times one finding has to be dismissed to be silenced alone.
const MIN_DISMISSALS_OF_ONE: usize = 5;
/// The most findings silenced alone.
const MAX_SILENCED_FINDINGS: usize = 50;

/// A person's verdict on an insight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// Whether it was dismissed, rather than confirmed.
    pub is_dismissed: bool,
    /// When.
    pub at: DateTime<Utc>,
    /// Which finding it was of: the same one is filed again under the same.
    pub fingerprint: Option<String>,
}

/// What was done with a detector (`DetectorNoiseTuningAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuningAction {
    /// Nothing: there is too little to judge by.
    TooFewVerdicts,
    /// Nothing: it has the lowest bar.
    Baseline,
    /// Its bar was raised, or is held up.
    Raised,
    /// Its bar is held: neither noisy enough to raise nor quiet enough to lower.
    Held,
    /// Its bar came down.
    Lowered,
    /// It was silenced.
    Silenced,
    /// It stays silenced.
    StaysSilenced,
    /// It files again.
    Released,
}

impl TuningAction {
    /// The name it is stored by.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooFewVerdicts => "insufficient_data",
            Self::Baseline => "baseline",
            Self::Raised => "tighten",
            Self::Held => "hold_hysteresis",
            Self::Lowered => "recover",
            Self::Silenced => "suppress",
            Self::StaysSilenced => "hold_suppressed",
            Self::Released => "release_suppression",
        }
    }
}

/// How a detector is tuned, as it is kept between evaluations and read by AI Insights' scan
/// (`DetectorNoiseTuningState`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectorTuning {
    /// What its thresholds are multiplied by, from [`LOWEST_BAR`] to [`HIGHEST_BAR`].
    pub bar: f64,
    /// Whether it files nothing.
    pub is_silenced: bool,
    /// The findings it files no more.
    pub silenced_findings: Vec<String>,
    /// The share of its insights people dismissed.
    pub dismissed_share: Option<f64>,
    /// How many they judged.
    pub verdicts: usize,
    /// When it was last evaluated.
    pub evaluated_at: Option<DateTime<Utc>>,
    /// When the last verdict was given.
    pub last_verdict_at: Option<DateTime<Utc>>,
    /// When its bar was last raised.
    pub raised_at: Option<DateTime<Utc>>,
}

impl DetectorTuning {
    /// The tuning `value` holds, or none when it is none (`parseCachedDetectorState`).
    pub fn parse(value: &Value) -> Option<Self> {
        let kept = value.as_object()?;
        let time = |key: &str| {
            let text = kept.get(key)?.as_str()?;
            Some(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc))
        };
        Some(Self {
            bar: kept
                .get("sensitivityMultiplier")
                .and_then(Value::as_f64)
                .map_or(LOWEST_BAR, held_bar),
            is_silenced: kept.get("suppressed") == Some(&Value::Bool(true)),
            silenced_findings: kept
                .get("suppressedFingerprints")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|fingerprint| !fingerprint.trim().is_empty())
                .map(str::to_string)
                .collect(),
            dismissed_share: kept.get("dismissRate").and_then(Value::as_f64),
            verdicts: kept
                .get("verdictCount")
                .and_then(Value::as_f64)
                .filter(|count| *count >= 0.0)
                .map_or(0, |count| count as usize),
            evaluated_at: time("lastEvaluatedAt"),
            last_verdict_at: time("lastVerdictAt"),
            raised_at: time("lastTightenedAt"),
        })
    }

    /// The tuning as it is kept, after `action`.
    pub fn to_json(&self, action: TuningAction) -> Value {
        json!({
            "sensitivityMultiplier": js::number_value(self.bar),
            "suppressed": self.is_silenced,
            "suppressedFingerprints": self.silenced_findings,
            "dismissRate": self.dismissed_share.map(js::number_value),
            "verdictCount": self.verdicts,
            "lastEvaluatedAt": self.evaluated_at.map(iso_time),
            "lastVerdictAt": self.last_verdict_at.map(iso_time),
            "lastTightenedAt": self.raised_at.map(iso_time),
            "action": action.as_str(),
        })
    }

    /// Whether it is that of a detector nobody judged: the one a detector has with none kept.
    pub fn is_default(&self) -> bool {
        self.bar == LOWEST_BAR
            && !self.is_silenced
            && self.silenced_findings.is_empty()
            && self.verdicts == 0
    }
}

/// A detector's new tuning.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuned {
    /// The tuning.
    pub tuning: DetectorTuning,
    /// What was done.
    pub action: TuningAction,
    /// Whether it files otherwise than before.
    pub has_changed: bool,
}

/// `bar` inside its bounds, to two decimals (`clampSensitivityMultiplier`).
fn held_bar(bar: f64) -> f64 {
    if bar.is_finite() {
        js::round(bar.clamp(LOWEST_BAR, HIGHEST_BAR) * 100.0) / 100.0
    } else {
        LOWEST_BAR
    }
}

/// The whole and part days from `from` to `to`; none when `from` is not before it.
fn days_between(from: Option<DateTime<Utc>>, to: DateTime<Utc>) -> f64 {
    from.map_or(0.0, |from| {
        ((to - from).num_milliseconds() as f64 / 86_400_000.0).max(0.0)
    })
}

/// The findings people dismissed again and again, the most dismissed first.
fn noisy_findings(verdicts: &[&Verdict]) -> Vec<String> {
    let mut by_finding: HashMap<&str, (usize, usize)> = HashMap::new();
    for verdict in verdicts {
        let Some(finding) = verdict.fingerprint.as_deref().map(str::trim) else {
            continue;
        };
        if finding.is_empty() {
            continue;
        }
        let (dismissed, judged) = by_finding.entry(finding).or_default();
        *judged += 1;
        *dismissed += usize::from(verdict.is_dismissed);
    }
    let mut noisy: Vec<(&str, usize)> = by_finding
        .into_iter()
        .filter(|(_, (dismissed, judged))| {
            *dismissed >= MIN_DISMISSALS_OF_ONE && *dismissed as f64 / *judged as f64 >= SILENCED_AT
        })
        .map(|(finding, (dismissed, _))| (finding, dismissed))
        .collect();
    noisy.sort_by(|(a, dismissed_a), (b, dismissed_b)| {
        dismissed_b.cmp(dismissed_a).then_with(|| a.cmp(b))
    });
    noisy
        .into_iter()
        .take(MAX_SILENCED_FINDINGS)
        .map(|(finding, _)| finding.to_string())
        .collect()
}

/// Tunes a detector tuned as `before` by people's `verdicts` on what it filed, at `now`
/// (`evaluateDetectorNoiseTuning`). The same verdicts at the same time tune it the same.
pub fn tune(before: Option<&DetectorTuning>, verdicts: &[Verdict], now: DateTime<Utc>) -> Tuned {
    let start = now - Duration::days(LOOKBACK_DAYS);
    let verdicts: Vec<&Verdict> = verdicts
        .iter()
        .filter(|verdict| verdict.at >= start && verdict.at <= now)
        .collect();
    let was = DetectorTuning {
        bar: before.map_or(LOWEST_BAR, |before| held_bar(before.bar)),
        ..before.cloned().unwrap_or_default()
    };
    let dismissed = verdicts
        .iter()
        .filter(|verdict| verdict.is_dismissed)
        .count();
    let share = (!verdicts.is_empty()).then_some(dismissed as f64 / verdicts.len() as f64);
    let newest = verdicts.iter().map(|verdict| verdict.at).max();
    let days = days_between(was.evaluated_at, now);
    let lowered = |days: f64| held_bar(was.bar - LOWERED_A_DAY * days);
    let is_raised = was.bar > LOWEST_BAR;
    let mut raised_at = was.raised_at;

    let (bar, is_silenced, action) = match share.filter(|_| verdicts.len() >= MIN_VERDICTS) {
        // Too few verdicts: what was done wears off by itself.
        None if was.is_silenced => {
            let quiet = days_between(was.raised_at.or(was.last_verdict_at).or(newest), now);
            if quiet >= SILENCED_DAYS {
                let down = STEP.max(LOWERED_A_DAY * days.max(1.0));
                (held_bar(was.bar - down), false, TuningAction::Released)
            } else {
                (was.bar, true, TuningAction::StaysSilenced)
            }
        }
        None if is_raised && days > 0.0 => {
            let bar = lowered(days);
            let action = if bar < was.bar {
                TuningAction::Lowered
            } else {
                TuningAction::TooFewVerdicts
            };
            (bar, false, action)
        }
        None => (was.bar, false, TuningAction::TooFewVerdicts),
        Some(share) if share >= SILENCED_AT => {
            raised_at = Some(now);
            (HIGHEST_BAR, true, TuningAction::Silenced)
        }
        Some(share) if share >= RAISED_AT => {
            let nearness = ((share - RAISED_AT) / (SILENCED_AT - RAISED_AT)).clamp(0.0, 1.0);
            let least = LOWEST_BAR + STEP;
            let target = held_bar(least + nearness * (HIGHEST_BAR - least));
            if target >= was.bar {
                raised_at = Some(now);
                (target, false, TuningAction::Raised)
            } else if days > 0.0 {
                // Still noisy, and less than it was: down towards what it would get today.
                let bar = held_bar(target.max(was.bar - LOWERED_A_DAY * days));
                let action = if bar < was.bar {
                    TuningAction::Lowered
                } else {
                    TuningAction::Raised
                };
                (bar, false, action)
            } else {
                (was.bar, false, TuningAction::Raised)
            }
        }
        Some(share) if share <= LOWERED_AT => {
            let bar = if is_raised {
                lowered(if was.evaluated_at.is_none() {
                    1.0
                } else {
                    days
                })
            } else {
                LOWEST_BAR
            };
            let action = if bar < was.bar || was.is_silenced {
                TuningAction::Lowered
            } else {
                TuningAction::Baseline
            };
            (bar, false, action)
        }
        // In between: what it has is held, so it does not swing.
        Some(_) => {
            let action = if was.is_silenced {
                TuningAction::Released
            } else if is_raised {
                TuningAction::Held
            } else {
                TuningAction::Baseline
            };
            (was.bar, false, action)
        }
    };
    let silenced_findings = noisy_findings(&verdicts);
    let has_changed = bar != was.bar
        || is_silenced != was.is_silenced
        || silenced_findings != was.silenced_findings;
    Tuned {
        tuning: DetectorTuning {
            bar,
            is_silenced,
            silenced_findings,
            dismissed_share: share,
            verdicts: verdicts.len(),
            evaluated_at: Some(now),
            last_verdict_at: newest.or(was.last_verdict_at),
            raised_at,
        },
        action,
        has_changed,
    }
}

/// How a detector was tuned, in a sentence for the server's log (`buildDetectorTuningAuditNote`).
pub fn audit_note(
    project_id: &str,
    detector: &str,
    before: Option<&DetectorTuning>,
    tuned: &Tuned,
) -> String {
    let was = before.map_or(LOWEST_BAR, |before| before.bar);
    let DetectorTuning {
        bar,
        is_silenced,
        dismissed_share,
        verdicts,
        silenced_findings,
        ..
    } = &tuned.tuning;
    let share = dismissed_share.map_or_else(
        || "N/A".to_string(),
        |share| format!("{}%", js::round(share * 100.0)),
    );
    let dismissed = js::round(dismissed_share.unwrap_or_default() * *verdicts as f64);
    format!(
        "Adaptive Autonomy detector tuning for {detector} (project {project_id}): action={}, multiplier={was:.2}x->{bar:.2}x, suppressed={is_silenced}, dismissRate={share} ({dismissed}/{verdicts} over {LOOKBACK_DAYS}d), suppressedFingerprints={}.",
        tuned.action.as_str(),
        silenced_findings.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_797_494_700, 0).unwrap_or_default()
    }

    /// `dismissed` and `confirmed` verdicts, each on a finding of its own, given a day ago.
    fn verdicts(dismissed: usize, confirmed: usize) -> Vec<Verdict> {
        (0..dismissed + confirmed)
            .map(|index| Verdict {
                is_dismissed: index < dismissed,
                at: now() - Duration::days(1),
                fingerprint: Some(format!("finding-{index}")),
            })
            .collect()
    }

    fn tuned(before: Option<&DetectorTuning>, dismissed: usize, confirmed: usize) -> Tuned {
        tune(before, &verdicts(dismissed, confirmed), now())
    }

    /// A detector evaluated a day ago with `bar`.
    fn at_bar(bar: f64) -> DetectorTuning {
        DetectorTuning {
            bar,
            evaluated_at: Some(now() - Duration::days(1)),
            raised_at: Some(now() - Duration::days(3)),
            ..DetectorTuning::default()
        }
    }

    #[test]
    fn a_noisy_detector_gets_a_higher_bar_and_a_noisier_one_is_silenced() {
        // Nineteen verdicts are too few, whatever they say.
        let few = tuned(None, 19, 0);
        assert_eq!(
            (few.tuning.bar, few.action),
            (1.0, TuningAction::TooFewVerdicts)
        );
        assert!(!few.has_changed);

        let half = tuned(None, 10, 10);
        assert_eq!((half.tuning.bar, half.action), (1.25, TuningAction::Raised));
        // 70% is 4/7 of the way from half to silenced.
        let more = tuned(None, 14, 6);
        assert_eq!(more.tuning.bar, 2.25);
        assert!(more.has_changed);

        let silenced = tuned(None, 17, 3);
        assert_eq!(
            (silenced.tuning.bar, silenced.tuning.is_silenced),
            (3.0, true)
        );
        assert_eq!(silenced.tuning.raised_at, Some(now()));
    }

    #[test]
    fn a_bar_comes_down_as_the_noise_does() {
        let quiet = tuned(Some(&at_bar(2.0)), 5, 15);
        assert_eq!(
            (quiet.tuning.bar, quiet.action),
            (1.95, TuningAction::Lowered)
        );
        // Between a quarter and a half, it is held.
        let between = tuned(Some(&at_bar(2.0)), 8, 12);
        assert_eq!(
            (between.tuning.bar, between.action),
            (2.0, TuningAction::Held)
        );
        // Still noisy, less than it was: down towards today's bar, a day's worth.
        let less = tuned(Some(&at_bar(2.0)), 10, 10);
        assert_eq!(
            (less.tuning.bar, less.action),
            (1.95, TuningAction::Lowered)
        );
        // Nobody judges it any more: it comes down by itself.
        let unjudged = tuned(Some(&at_bar(2.0)), 0, 0);
        assert_eq!(
            (unjudged.tuning.bar, unjudged.action),
            (1.95, TuningAction::Lowered)
        );
        // Evaluated again at the same time: nothing more.
        let again = tune(Some(&unjudged.tuning), &[], now());
        assert_eq!(again.tuning.bar, 1.95);
        assert!(!again.has_changed);
    }

    #[test]
    fn a_silenced_detector_files_again_after_two_quiet_weeks() {
        let silenced = |days: i64| DetectorTuning {
            is_silenced: true,
            raised_at: Some(now() - Duration::days(days)),
            ..at_bar(3.0)
        };
        let held = tune(Some(&silenced(13)), &[], now());
        assert_eq!(
            (held.tuning.is_silenced, held.action),
            (true, TuningAction::StaysSilenced)
        );
        let released = tune(Some(&silenced(14)), &[], now());
        assert_eq!(
            (
                released.tuning.is_silenced,
                released.tuning.bar,
                released.action
            ),
            (false, 2.75, TuningAction::Released)
        );
    }

    #[test]
    fn one_finding_dismissed_again_and_again_is_silenced_alone() {
        let mut all = verdicts(0, 14);
        for (finding, times) in [("b", 5), ("a", 5), ("c", 6), ("d", 4)] {
            for _ in 0..times {
                all.push(Verdict {
                    is_dismissed: true,
                    at: now(),
                    fingerprint: Some(finding.to_string()),
                });
            }
        }
        // Confirmed once: 5 in 6 is under 85%.
        all.push(Verdict {
            is_dismissed: false,
            at: now(),
            fingerprint: Some("b".to_string()),
        });
        let tuned = tune(None, &all, now());
        assert_eq!(tuned.tuning.silenced_findings, ["c", "a"]);
        assert!(tuned.has_changed);
    }

    #[test]
    fn a_tuning_is_read_back_as_it_was_kept() {
        let tuned = tuned(Some(&at_bar(2.0)), 14, 6);
        let kept = tuned.tuning.to_json(tuned.action);
        assert_eq!(kept["sensitivityMultiplier"], json!(2.25));
        assert_eq!(kept["action"], json!("tighten"));
        assert_eq!(DetectorTuning::parse(&kept), Some(tuned.tuning));
        // Anything else is read as a detector nobody judged.
        let odd = DetectorTuning::parse(&json!({ "sensitivityMultiplier": 40, "suppressed": 1 }));
        assert_eq!(
            odd.map(|odd| (odd.bar, odd.is_silenced)),
            Some((3.0, false))
        );
        assert_eq!(DetectorTuning::parse(&json!("2")), None);
    }
}
