//! Whether a code fix stopped a telemetry leak in production (Node's
//! `TelemetryLeakFixVerdict.ts`, #10368) — the pure decisions behind `TelemetryLeakFixWatch`.
//!
//! One value changed by a containing scrub rule, or one record holding the data after the fix
//! shipped, is `Regressed`. Silence counts only once the deployed version has run a day AND sent
//! at least as many of each store's records as the old version sent in the hour the leak was last
//! seen; a version that never does within 7 days is `Unverifiable`.

use chrono::{DateTime, Utc};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, format_count, watched_milliseconds, FixProductionVerdict,
    FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};

/// Thresholds for `TelemetryLeak` production verification (`TELEMETRY_LEAK_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryLeakFixThresholds {
    /// Old pods still write for a while after a deploy starts.
    pub rollout_grace_minutes: i64,
    /// The least time the new version runs before it can be called fixed.
    pub min_watch_hours: i64,
    /// The longest it is watched; then it is decided either way.
    pub max_watch_days: i64,
    /// The window before the merge whose rule changes are kept for the summary.
    pub baseline_days: i64,
}

/// Exact Node thresholds (`TELEMETRY_LEAK_FIX_THRESHOLDS`).
pub const TELEMETRY_LEAK_FIX_THRESHOLDS: TelemetryLeakFixThresholds = TelemetryLeakFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
};

/// One store's traffic: what the new version sent, against what it must (`TelemetryLeakTraffic`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryLeakTraffic {
    /// "logs", "spans", "exceptions": what the store's records are called.
    pub noun: String,
    /// The store's records the deployed fix sent since it shipped.
    pub since: u64,
    /// What the old version sent in the hour the leak was last seen.
    pub before: u64,
}

/// What a deployed telemetry-leak fix check measured (`TelemetryLeakMeasure`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryLeakMeasure {
    /// Values the containing rules changed in the deployed fix.
    pub values_changed: u64,
    /// Records of the deployed fix read at the places no rule covers.
    pub records_read: u64,
    /// Of them, the ones that still held the data.
    pub records_with_data: u64,
    /// Whether any place is contained by a rule, and any is not.
    pub has_rules: bool,
    pub has_uncovered_places: bool,
    pub traffic: Vec<TelemetryLeakTraffic>,
}

/// Whether every store sent at least what its old version did in the leak's hour
/// (`hasEnoughTraffic`).
pub fn has_enough_traffic(traffic: &[TelemetryLeakTraffic]) -> bool {
    traffic.iter().all(|store| store.since >= store.before)
}

fn describe_traffic(traffic: &[TelemetryLeakTraffic], since: bool) -> String {
    let parts: Vec<String> = traffic
        .iter()
        .map(|store| {
            let value = if since { store.since } else { store.before };
            format!("{} {}", format_count(value as f64), store.noun)
        })
        .collect();
    match parts.len() {
        0 => "none of its records".to_string(),
        1 => parts[0].clone(),
        n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
    }
}

fn describe_how_told(measure: &TelemetryLeakMeasure) -> &'static str {
    if measure.has_rules && measure.has_uncovered_places {
        "the scrub rules that contain it changed no value, and none of its records held the data"
    } else if measure.has_rules {
        "the scrub rules that contain it changed no value"
    } else {
        "none of its records held the data"
    }
}

/// Pure verdict for a deployed telemetry-leak fix (`decideTelemetryLeakVerdict`).
pub fn decide_telemetry_leak_verdict(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    deploy_label: &str,
    measure: &TelemetryLeakMeasure,
) -> FixProductionVerdict {
    if measure.values_changed > 0 {
        return FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "The scrub rules that contain this leak changed {} {} in {deploy_label} after it shipped the fix: the code still writes the data.",
                format_count(measure.values_changed as f64),
                if measure.values_changed == 1 { "value" } else { "values" },
            ),
        );
    }

    if measure.records_with_data > 0 {
        return FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "{} still writes the data: {} of its records held it after it shipped the fix.",
                capitalize(deploy_label),
                format_count(measure.records_with_data as f64),
            ),
        );
    }

    let watched = watched_milliseconds(
        deployed_at,
        now,
        TELEMETRY_LEAK_FIX_THRESHOLDS.rollout_grace_minutes,
    );
    let has_run_a_day = watched >= TELEMETRY_LEAK_FIX_THRESHOLDS.min_watch_hours * HOUR_IN_MS;
    let enough = has_enough_traffic(&measure.traffic);
    let needed = describe_traffic(&measure.traffic, false);

    if has_run_a_day && enough {
        return FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "In the {} since {deploy_label} shipped the fix, {} in {} - at least the {needed} the old version sent in the hour the leak was last seen.",
                describe_duration(watched),
                describe_how_told(measure),
                describe_traffic(&measure.traffic, true),
            ),
        );
    }

    if watched >= TELEMETRY_LEAK_FIX_THRESHOLDS.max_watch_days * 24 * HOUR_IN_MS {
        return FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "{} wrote none of the data in the {} days after it shipped the fix, but sent only {}, fewer than the {needed} the old version sent in the hour the leak was last seen: too little to tell.",
                capitalize(deploy_label),
                TELEMETRY_LEAK_FIX_THRESHOLDS.max_watch_days,
                describe_traffic(&measure.traffic, true),
            ),
        );
    }

    FixProductionVerdict::new(
        FixProductionStatus::Watching,
        format!(
            "{} shipped the fix, and has written none of the data since. It counts as fixed once it has run a day and sent {needed}, as the old version did in the hour the leak was last seen.",
            capitalize(deploy_label),
        ),
    )
}

/// First check of a telemetry-leak fix whose issues hold no watchable place
/// (`decideTelemetryLeakBaseline`).
pub fn decide_telemetry_leak_baseline(
    place_count: usize,
    unreadable_place_count: usize,
) -> Option<FixProductionVerdict> {
    if place_count == 0 {
        return Some(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "The issue this fix was opened for no longer has a finding to watch, so whether the new version still writes the data cannot be told.",
        ));
    }
    if unreadable_place_count >= place_count {
        return Some(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "A metric pipeline rule removes this data, or drops the metric's points, before they are stored, so neither a rule's counter nor a read of the new version's records can tell whether the code still sends it. A Redact Attribute rule leaves its replacement to read.",
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn at(hours_after_grace: i64) -> (DateTime<Utc>, DateTime<Utc>) {
        let deployed = DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default();
        let now = deployed
            + Duration::minutes(TELEMETRY_LEAK_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::hours(hours_after_grace);
        (deployed, now)
    }

    #[test]
    fn regresses_immediately_on_rule_change_or_record_match() {
        let (deployed, now) = at(2);
        let by_rule = decide_telemetry_leak_verdict(
            deployed,
            now,
            "version 2.4.1",
            &TelemetryLeakMeasure {
                values_changed: 1,
                has_rules: true,
                ..Default::default()
            },
        );
        assert_eq!(by_rule.status, FixProductionStatus::Regressed);
        assert_eq!(
            by_rule.summary,
            "The scrub rules that contain this leak changed 1 value in version 2.4.1 after it shipped the fix: the code still writes the data."
        );

        let by_record = decide_telemetry_leak_verdict(
            deployed,
            now,
            "version 2.4.1",
            &TelemetryLeakMeasure {
                records_with_data: 3,
                has_uncovered_places: true,
                ..Default::default()
            },
        );
        assert_eq!(by_record.status, FixProductionStatus::Regressed);
        assert_eq!(
            by_record.summary,
            "Version 2.4.1 still writes the data: 3 of its records held it after it shipped the fix."
        );
    }

    #[test]
    fn verifies_after_a_day_with_enough_traffic_and_settles_quiet_after_a_week() {
        let (deployed, day_after) = at(24);
        let measure = TelemetryLeakMeasure {
            has_rules: true,
            has_uncovered_places: true,
            traffic: vec![
                TelemetryLeakTraffic {
                    noun: "logs".to_string(),
                    since: 4210,
                    before: 1000,
                },
                TelemetryLeakTraffic {
                    noun: "spans".to_string(),
                    since: 980,
                    before: 500,
                },
            ],
            ..Default::default()
        };
        let verified =
            decide_telemetry_leak_verdict(deployed, day_after, "version 2.4.1", &measure);
        assert_eq!(verified.status, FixProductionStatus::Verified);
        assert_eq!(
            verified.summary,
            "In the 24 hours since version 2.4.1 shipped the fix, the scrub rules that contain it changed no value, and none of its records held the data in 4,210 logs and 980 spans - at least the 1,000 logs and 500 spans the old version sent in the hour the leak was last seen."
        );

        let (_, week_after) = at(7 * 24);
        let quiet = TelemetryLeakMeasure {
            has_uncovered_places: true,
            traffic: vec![TelemetryLeakTraffic {
                noun: "logs".to_string(),
                since: 12,
                before: 1000,
            }],
            ..Default::default()
        };
        let unverifiable =
            decide_telemetry_leak_verdict(deployed, week_after, "version 2.4.1", &quiet);
        assert_eq!(unverifiable.status, FixProductionStatus::Unverifiable);
        assert!(unverifiable.summary.contains("too little to tell"));

        let (_, six_hours_after) = at(6);
        let watching =
            decide_telemetry_leak_verdict(deployed, six_hours_after, "version 2.4.1", &quiet);
        assert_eq!(watching.status, FixProductionStatus::Watching);
        assert!(watching
            .summary
            .contains("shipped the fix, and has written none of the data since"));
    }

    #[test]
    fn baseline_rejects_empty_or_all_unreadable_places() {
        assert_eq!(
            decide_telemetry_leak_baseline(0, 0).map(|v| v.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert_eq!(
            decide_telemetry_leak_baseline(2, 2).map(|v| v.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert_eq!(decide_telemetry_leak_baseline(2, 1), None);
    }
}
