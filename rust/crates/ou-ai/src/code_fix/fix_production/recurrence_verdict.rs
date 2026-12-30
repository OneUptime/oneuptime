//! Whether a merged AI fix of an incident's or an alert's root cause stopped it in production
//! (Node's `RecurrenceFixVerdict`): the pure decisions behind the Recurrence check, so every
//! threshold is pinned by tests.
//!
//! A fix opened from an investigation (`FixFromIncident`) is for something a monitor raised.
//! Once a recorded deploy ships it, the monitor's incidents (or alerts) are counted - created
//! after the rollout grace - against how often it raised them in the month before the merge,
//! the exception rule with incidents for occurrences:
//!
//! - any new one is Regressed: the fix did not stop it, however long it was quiet before;
//! - quiet for a day, and long enough that at its rate before it would have raised
//!   `min_expected_recurrences`, is Verified;
//! - quiet for `max_watch_days` without that - a monitor that rarely fires - is Unverifiable.
//!
//! A monitor does not raise another incident while one of its own is still open, so quiet then
//! says nothing: nothing is Verified while one is open, quiet time counts from the last check
//! that found one open, and a watch that ends with one open is Unverifiable.

use chrono::{DateTime, Utc};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, watched_milliseconds,
    FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};

/// What a monitor raised: an incident or an alert (`IncidentAlertAiSubjectKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecurrenceSubjectKind {
    Incident,
    Alert,
}

impl RecurrenceSubjectKind {
    /// Its value on the wire, and its word in a summary.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    /// The kind a stored value names, or none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "incident" => Some(Self::Incident),
            "alert" => Some(Self::Alert),
            _ => None,
        }
    }
}

/// The Recurrence check's thresholds (`RECURRENCE_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecurrenceFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    /// How many incidents the monitor's rate before the fix must predict for the watched time
    /// before their absence shows the fix works.
    pub min_expected_recurrences: i64,
    /// The window before the merge that measures how often the monitor raised them: a month,
    /// since monitors raise incidents far less often than code throws exceptions.
    pub baseline_days: i64,
}

/// The thresholds of a fix of an incident's or an alert's root cause.
pub const RECURRENCE_FIX_THRESHOLDS: RecurrenceFixThresholds = RecurrenceFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: FIX_PRODUCTION_THRESHOLDS.min_watch_hours,
    max_watch_days: 14,
    min_expected_recurrences: FIX_PRODUCTION_THRESHOLDS.min_expected_occurrences,
    baseline_days: 30,
};

/// "1 incident", "3 alerts" (`describeSubjects`).
fn describe_subjects(count: u64, kind: RecurrenceSubjectKind) -> String {
    if count == 1 {
        format!("1 {}", kind.as_str())
    } else {
        format!("{} {}s", format_count(count as f64), kind.as_str())
    }
}

/// What the check counted (`decideRecurrenceVerdict`'s input).
#[derive(Debug, Clone)]
pub struct RecurrenceMeasure<'a> {
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub subject_kind: RecurrenceSubjectKind,
    /// Incidents (or alerts) the monitors raised since the rollout grace.
    pub recurrences: u64,
    /// How the first of them is named ("INC-57", "#57"), when there is one.
    pub first_recurrence_label: Option<&'a str>,
    /// Incidents (or alerts) the monitors raised in the `baseline_days` before the merge.
    pub baseline_count: u64,
    /// Whether one of the monitors' incidents (or alerts) is still open.
    pub has_open_subject: bool,
    /// The last check that found one open after the deploy: the monitor could raise none
    /// before it, so quiet time counts from then.
    pub open_seen_at: Option<DateTime<Utc>>,
    /// `describeDeploy`'s words for the deploy.
    pub deploy_label: &'a str,
    /// Who raises them: `monitor "API health"`, or "its monitors".
    pub monitor_label: &'a str,
}

/// Whether the deployed fix stopped its monitors raising it (`decideRecurrenceVerdict`).
pub fn decide_recurrence_verdict(measure: &RecurrenceMeasure<'_>) -> FixProductionVerdict {
    let thresholds = RECURRENCE_FIX_THRESHOLDS;
    let kind = measure.subject_kind.as_str();
    let monitor = capitalize(measure.monitor_label);
    let first = measure
        .first_recurrence_label
        .filter(|label| !label.is_empty());
    if measure.recurrences > 0 {
        let which = if measure.recurrences == 1 {
            match first {
                Some(label) => format!("{kind} {label}"),
                None => kind.to_string(),
            }
        } else {
            let counted = describe_subjects(measure.recurrences, measure.subject_kind);
            match first {
                Some(label) => format!("{counted}, the first {label},"),
                None => counted,
            }
        };
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "{monitor} raised {which} after {} shipped the fix, so the fix did not stop it.",
                measure.deploy_label
            ),
        ));
    }
    let watched = watched_milliseconds(
        measure.deployed_at,
        measure.now,
        thresholds.rollout_grace_minutes,
    );
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    // Quiet time: since the rollout grace, or since one was last seen open.
    let quiet = match measure.open_seen_at {
        Some(open_seen_at) => watched.min((measure.now - open_seen_at).num_milliseconds().max(0)),
        None => watched,
    };
    let quiet_hours = quiet as f64 / HOUR_IN_MS as f64;
    let expected =
        (measure.baseline_count as f64 / (thresholds.baseline_days * 24) as f64) * quiet_hours;
    let before = format!(
        "it raised {} in the {} days before the fix",
        describe_subjects(measure.baseline_count, measure.subject_kind),
        thresholds.baseline_days
    );
    if measure.has_open_subject {
        if is_over {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                format!(
                    "An {kind} of {} stayed open through the {} since {} shipped the fix, and a monitor raises no other while one is open: whether the fix stopped it cannot be told.",
                    measure.monitor_label,
                    describe_duration(watched),
                    measure.deploy_label
                ),
            ));
        }
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix. {monitor} has raised no {kind} since, but one of its {kind}s is still open, and it raises no other while one is; {before}.",
                capitalize(measure.deploy_label)
            ),
        ));
    }
    // How long it has been quiet, and since what.
    let quiet_words = format!(
        "in the {} since {}",
        describe_duration(quiet),
        if quiet < watched {
            format!("its last {kind} closed")
        } else {
            format!("{} shipped the fix", measure.deploy_label)
        }
    );
    if quiet_hours >= thresholds.min_watch_hours as f64
        && expected >= thresholds.min_expected_recurrences as f64
    {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!("{monitor} raised no {kind} {quiet_words}; {before}."),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "{monitor} raised no {kind} {quiet_words}, but {before}: too rare for its absence to show the fix works."
            ),
        ));
    }
    // Worded the same on every check, so a check that learns nothing writes nothing.
    fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Watching,
        format!(
            "{} shipped the fix, and {} has raised no {kind} since; {before}.",
            capitalize(measure.deploy_label),
            measure.monitor_label
        ),
    ))
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 20, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    /// `hours` of watched time after the rollout grace.
    fn watched(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(RECURRENCE_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR_IN_MS as f64) as i64)
    }

    #[derive(Default)]
    struct Case {
        recurrences: u64,
        first: Option<&'static str>,
        has_open: bool,
        open_seen_at: Option<DateTime<Utc>>,
        alert: bool,
    }

    fn decide(now: DateTime<Utc>, baseline_count: u64, case: Case) -> FixProductionVerdict {
        decide_recurrence_verdict(&RecurrenceMeasure {
            deployed_at: deployed_at(),
            now,
            subject_kind: if case.alert {
                RecurrenceSubjectKind::Alert
            } else {
                RecurrenceSubjectKind::Incident
            },
            recurrences: case.recurrences,
            first_recurrence_label: case.first,
            baseline_count,
            has_open_subject: case.has_open,
            open_seen_at: case.open_seen_at,
            deploy_label: "version 2.3.2",
            monitor_label: "monitor \"API health\"",
        })
    }

    #[test]
    fn the_thresholds_are_a_months_baseline_and_two_weeks_watch() {
        assert_eq!(
            RECURRENCE_FIX_THRESHOLDS,
            RecurrenceFixThresholds {
                rollout_grace_minutes: 10,
                min_watch_hours: 24,
                max_watch_days: 14,
                min_expected_recurrences: 3,
                baseline_days: 30,
            }
        );
    }

    #[test]
    fn one_new_incident_is_regressed_however_early_and_several_name_the_first() {
        let one = Case {
            recurrences: 1,
            first: Some("INC-57"),
            ..Case::default()
        };
        assert_eq!(
            decide(watched(0.5), 9, one),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Monitor \"API health\" raised incident INC-57 after version 2.3.2 shipped the fix, so the fix did not stop it."
            )
        );
        let several = Case {
            recurrences: 3,
            first: Some("#12"),
            alert: true,
            ..Case::default()
        };
        assert_eq!(
            decide(watched(40.0), 9, several).summary,
            "Monitor \"API health\" raised 3 alerts, the first #12, after version 2.3.2 shipped the fix, so the fix did not stop it."
        );
        // A recurrence wins over an open incident.
        let open = Case {
            recurrences: 1,
            has_open: true,
            ..Case::default()
        };
        assert_eq!(
            decide(watched(2.0), 9, open).status,
            FixProductionStatus::Regressed
        );
    }

    #[test]
    fn quiet_for_a_day_and_long_enough_to_expect_three_is_verified() {
        // 9 in 30 days is 0.3 a day: three are expected after 10 days.
        assert_eq!(
            decide(watched(239.0), 9, Case::default()).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(watched(240.0), 9, Case::default()),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Monitor \"API health\" raised no incident in the 10 days since version 2.3.2 shipped the fix; it raised 9 incidents in the 30 days before the fix."
            )
        );
        // Never before a day, however often it fired before.
        assert_eq!(
            decide(watched(23.0), 3000, Case::default()).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(watched(24.0), 3000, Case::default()).status,
            FixProductionStatus::Verified
        );
    }

    #[test]
    fn a_monitor_too_rare_to_tell_is_unverifiable_after_two_weeks() {
        assert_eq!(
            decide(watched(14.0 * 24.0), 1, Case::default()),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Monitor \"API health\" raised no incident in the 14 days since version 2.3.2 shipped the fix, but it raised 1 incident in the 30 days before the fix: too rare for its absence to show the fix works."
            )
        );
    }

    #[test]
    fn an_open_incident_keeps_it_from_being_verified_and_ends_the_watch_unverifiable() {
        let open = || Case {
            has_open: true,
            ..Case::default()
        };
        assert_eq!(
            decide(watched(300.0), 90, open()),
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix. Monitor \"API health\" has raised no incident since, but one of its incidents is still open, and it raises no other while one is; it raised 90 incidents in the 30 days before the fix."
            )
        );
        assert_eq!(
            decide(watched(14.0 * 24.0), 90, open()),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "An incident of monitor \"API health\" stayed open through the 14 days since version 2.3.2 shipped the fix, and a monitor raises no other while one is open: whether the fix stopped it cannot be told."
            )
        );
    }

    #[test]
    fn quiet_time_counts_from_the_last_check_that_found_one_open() {
        // 90 in 30 days is 3 a day: a day of quiet is enough.
        let seen = || Case {
            open_seen_at: Some(watched(20.0)),
            ..Case::default()
        };
        assert_eq!(
            decide(watched(30.0), 90, seen()).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(watched(44.0), 90, seen()),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Monitor \"API health\" raised no incident in the 24 hours since its last incident closed; it raised 90 incidents in the 30 days before the fix."
            )
        );
    }

    #[test]
    fn the_watchs_words_do_not_change_from_one_check_to_the_next() {
        assert_eq!(
            decide(watched(5.0), 2, Case::default()),
            decide(watched(100.0), 2, Case::default())
        );
        assert_eq!(
            decide(watched(5.0), 2, Case::default()).summary,
            "Version 2.3.2 shipped the fix, and monitor \"API health\" has raised no incident since; it raised 2 incidents in the 30 days before the fix."
        );
    }

    #[test]
    fn verified_always_means_quiet_for_a_day_with_three_expected_and_none_open() {
        // A small deterministic generator, as Node's seeded draws.
        let mut state: u64 = 5095;
        let mut random = |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % below
        };
        for _ in 0..2000 {
            let hours = random(16 * 24) as f64;
            let baseline_count = random(200);
            let has_open = random(4) == 0;
            let recurrences = if random(5) == 0 { 1 + random(3) } else { 0 };
            let verdict = decide(
                watched(hours),
                baseline_count,
                Case {
                    recurrences,
                    has_open,
                    ..Case::default()
                },
            );
            if recurrences > 0 {
                assert_eq!(verdict.status, FixProductionStatus::Regressed);
                continue;
            }
            if verdict.status == FixProductionStatus::Verified {
                assert!(!has_open);
                assert!(hours >= 24.0);
                assert!((baseline_count as f64 / (30.0 * 24.0)) * hours >= 3.0);
            }
            assert_ne!(verdict.status, FixProductionStatus::Regressed);
            if hours >= 14.0 * 24.0 {
                assert_ne!(verdict.status, FixProductionStatus::Watching);
            }
        }
    }

    #[test]
    fn a_subject_kind_reads_back_from_its_wire_value() {
        for kind in [
            RecurrenceSubjectKind::Incident,
            RecurrenceSubjectKind::Alert,
        ] {
            assert_eq!(RecurrenceSubjectKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(RecurrenceSubjectKind::parse("Incident"), None);
    }
}
