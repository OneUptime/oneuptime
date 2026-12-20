//! Whether a fix in infrastructure code took (Node's `StoreConfigurationFixVerdict.ts`, #10368) —
//! the pure decisions behind `StoreConfigurationFixWatch`.
//!
//! Terraform, CloudFormation, or Bicep changes nothing until it is applied. Every issue applied is
//! `Verified`; one still open a day after the merge (after a read made a day after the merge) says
//! "Merged, not applied"; past 14 days, `Unverifiable`.

use chrono::{DateTime, Utc};

use super::check::FixProductionStatus;
use super::verdict::{capitalize, format_count, FixProductionVerdict, HOUR_IN_MS};

/// Thresholds for `StoreConfiguration` verification (`STORE_CONFIGURATION_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreConfigurationFixThresholds {
    /// How long after the merge a failing check is "merged, not applied".
    pub not_applied_after_hours: i64,
    /// How long a read must be old before its result is trusted.
    pub read_settle_minutes: i64,
    /// How long the change is waited for before it is decided either way.
    pub max_wait_days: i64,
}

/// Exact Node thresholds (`STORE_CONFIGURATION_FIX_THRESHOLDS`).
pub const STORE_CONFIGURATION_FIX_THRESHOLDS: StoreConfigurationFixThresholds =
    StoreConfigurationFixThresholds {
        not_applied_after_hours: 24,
        read_settle_minutes: 15,
        max_wait_days: 14,
    };

/// Where the fix's issues stand, as the watch counted them (`StoreConfigurationFixCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreConfigurationFixCounts {
    /// Resolved after the merge as their check passed.
    pub applied: u64,
    /// Still open.
    pub open: u64,
    /// Of the open ones, those a read a day after the merge found still failing.
    pub open_after_a_day: u64,
    /// Not this fix's to prove: accepted, set aside, fixed from here, gone.
    pub not_this_fix: u64,
}

fn stores(count: u64) -> String {
    if count == 1 {
        "1 store".to_string()
    } else {
        format!("{} stores", format_count(count as f64))
    }
}

/// Whether a read of a store, made at `read_at`, tells how it stood a day after the merge
/// (`isReadADayAfterMerge`).
pub fn is_read_a_day_after_merge(
    read_at: Option<DateTime<Utc>>,
    merged_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    let Some(read_at) = read_at else {
        return false;
    };
    let read_ms = read_at.timestamp_millis();
    read_ms
        >= merged_at.timestamp_millis()
            + STORE_CONFIGURATION_FIX_THRESHOLDS.not_applied_after_hours * HOUR_IN_MS
        && now.timestamp_millis() - read_ms
            >= STORE_CONFIGURATION_FIX_THRESHOLDS.read_settle_minutes * 60 * 1000
}

/// Whether a day has passed since the merge (`isADayAfterMerge`).
pub fn is_a_day_after_merge(merged_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.timestamp_millis() - merged_at.timestamp_millis()
        >= STORE_CONFIGURATION_FIX_THRESHOLDS.not_applied_after_hours * HOUR_IN_MS
}

/// The fix's verdict from where its issues stand (`decideStoreConfigurationVerdict`).
pub fn decide_store_configuration_verdict(
    merged_at: DateTime<Utc>,
    now: DateTime<Utc>,
    counts: StoreConfigurationFixCounts,
) -> FixProductionVerdict {
    let total = counts.applied + counts.open;
    let waited = now.timestamp_millis() - merged_at.timestamp_millis();

    if counts.open == 0 {
        if counts.applied > 0 {
            return FixProductionVerdict::new(
                FixProductionStatus::Verified,
                if counts.applied == 1 {
                    "Applied: the store, read again after the merge, passes its check.".to_string()
                } else {
                    format!(
                        "Applied: each of the {}, read again after the merge, passes its check.",
                        stores(counts.applied)
                    )
                },
            );
        }
        return FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "None of the issues this fix was for was left for it to fix: each was accepted, set aside, fixed from here or gone before its check passed.",
        );
    }

    if waited >= STORE_CONFIGURATION_FIX_THRESHOLDS.max_wait_days * 24 * HOUR_IN_MS {
        return FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "{} of {} still failed {} check {} days after the merge: the change was never applied, or did not fix the check.",
                capitalize(&stores(counts.open)),
                format_count(total as f64),
                if counts.open == 1 { "its" } else { "their" },
                STORE_CONFIGURATION_FIX_THRESHOLDS.max_wait_days,
            ),
        );
    }

    let status = if counts.applied > 0 {
        FixProductionStatus::Watching
    } else {
        FixProductionStatus::AwaitingDeploy
    };
    let applied = if counts.applied > 0 {
        format!(
            " {} of {} {} check now.",
            capitalize(&stores(counts.applied)),
            format_count(total as f64),
            if counts.applied == 1 {
                "passes its"
            } else {
                "pass their"
            },
        )
    } else {
        String::new()
    };

    if counts.open_after_a_day > 0 {
        return FixProductionVerdict::new(
            status,
            format!(
                "Merged, not applied: a day after the merge, {} still {} check when read again. An apply is usually what is missing.{applied}",
                stores(counts.open),
                if counts.open == 1 {
                    "fails its"
                } else {
                    "fail their"
                },
            ),
        );
    }

    FixProductionVerdict::new(
        status,
        format!(
            "Merged. Waiting for the change to be applied: {} still {} check.{applied}",
            stores(counts.open),
            if counts.open == 1 {
                "fails its"
            } else {
                "fail their"
            },
        ),
    )
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn merged() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn verifies_when_all_issues_applied_and_unverifiable_when_none_left() {
        let m = merged();
        let one = decide_store_configuration_verdict(
            m,
            m + Duration::hours(2),
            StoreConfigurationFixCounts {
                applied: 1,
                ..Default::default()
            },
        );
        assert_eq!(one.status, FixProductionStatus::Verified);
        assert_eq!(
            one.summary,
            "Applied: the store, read again after the merge, passes its check."
        );

        let three = decide_store_configuration_verdict(
            m,
            m + Duration::hours(2),
            StoreConfigurationFixCounts {
                applied: 3,
                ..Default::default()
            },
        );
        assert_eq!(three.status, FixProductionStatus::Verified);
        assert_eq!(
            three.summary,
            "Applied: each of the 3 stores, read again after the merge, passes its check."
        );

        let none = decide_store_configuration_verdict(
            m,
            m + Duration::hours(2),
            StoreConfigurationFixCounts {
                not_this_fix: 2,
                ..Default::default()
            },
        );
        assert_eq!(none.status, FixProductionStatus::Unverifiable);
    }

    #[test]
    fn distinguishes_waiting_not_applied_and_expired() {
        let m = merged();
        let waiting = decide_store_configuration_verdict(
            m,
            m + Duration::hours(4),
            StoreConfigurationFixCounts {
                applied: 1,
                open: 2,
                ..Default::default()
            },
        );
        assert_eq!(waiting.status, FixProductionStatus::Watching);
        assert_eq!(
            waiting.summary,
            "Merged. Waiting for the change to be applied: 2 stores still fail their check. 1 store of 3 passes its check now."
        );

        let not_applied = decide_store_configuration_verdict(
            m,
            m + Duration::hours(26),
            StoreConfigurationFixCounts {
                open: 1,
                open_after_a_day: 1,
                ..Default::default()
            },
        );
        assert_eq!(not_applied.status, FixProductionStatus::AwaitingDeploy);
        assert!(not_applied.summary.starts_with("Merged, not applied:"));

        let expired = decide_store_configuration_verdict(
            m,
            m + Duration::days(14),
            StoreConfigurationFixCounts {
                open: 1,
                ..Default::default()
            },
        );
        assert_eq!(expired.status, FixProductionStatus::Unverifiable);
        assert!(expired.summary.contains("14 days after the merge"));

        assert!(is_read_a_day_after_merge(
            Some(m + Duration::hours(24)),
            m,
            m + Duration::hours(24) + Duration::minutes(15),
        ));
        assert!(!is_read_a_day_after_merge(
            Some(m + Duration::hours(24)),
            m,
            m + Duration::hours(24) + Duration::minutes(14),
        ));
    }
}
