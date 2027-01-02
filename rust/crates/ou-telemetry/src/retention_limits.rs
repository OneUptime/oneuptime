//! The most days a project may keep its telemetry, and what a save of more days is told
//! (`packages/Common/Types/Telemetry/TelemetryRetentionLimits.ts`).
//!
//! Session replays are not held to it: how long they may be kept is a list of its own.

use ou_config::js;
use serde_json::Value;

use crate::service_resolution::TelemetryPillar;
use crate::validation::TelemetryValidationError;

/// The types of telemetry with days of their own in `telemetryRetentionConfig`: what a person
/// calls each, and where its finer days are.
const TYPES: [(TelemetryPillar, &str, Option<&str>); 5] = [
    (TelemetryPillar::Logs, "Logs", Some("bySeverity")),
    (TelemetryPillar::Traces, "Traces", Some("byStatus")),
    (TelemetryPillar::Metrics, "Metrics", None),
    (TelemetryPillar::Profiles, "Profiles", None),
    (TelemetryPillar::SecurityEvents, "Security events", None),
];

/// The most days a project may keep its telemetry, and who set them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionMaximum {
    /// The days, 1 or more.
    pub days: i64,
    /// Whether an instance admin gave the project a maximum of its own; else it is the server's.
    pub is_the_projects_own: bool,
}

impl RetentionMaximum {
    /// The maximum of a project whose own is `own`, on a server whose maximum is `server`; none is
    /// no limit. An own maximum of 0 is no limit too, and a project without one follows the server
    /// (`resolveEffectiveTelemetryRetentionMaximum`).
    pub fn of(own: Option<i64>, server: Option<i64>) -> Option<Self> {
        let (days, is_the_projects_own) = match own.filter(|days| *days >= 0) {
            Some(days) => (days, true),
            None => (server?, false),
        };
        (days > 0).then_some(Self {
            days,
            is_the_projects_own,
        })
    }

    /// Refuses more `days` than this maximum; `what` says to a person which number it is.
    ///
    /// # Errors
    ///
    /// The refusal, in words for whoever saves the number.
    pub fn check(self, days: f64, what: &str) -> Result<(), TelemetryValidationError> {
        let most = self.days;
        if days <= most as f64 {
            return Ok(());
        }
        let whose = if self.is_the_projects_own {
            "this project's"
        } else {
            "this server's"
        };
        Err(TelemetryValidationError(format!(
            "{what} ({}) cannot exceed {whose} maximum telemetry retention of {}. Set {most} or fewer days.",
            in_days(days),
            in_days(most as f64),
        )))
    }

    /// Refuses the first number in `config` (a `telemetryRetentionConfig`) that is more days than
    /// this maximum: a type of telemetry's, a log severity's or a span status's
    /// (`getTelemetryRetentionConfigAgainstMaxProblem`).
    ///
    /// # Errors
    ///
    /// The refusal, in words for whoever saves the settings.
    pub fn check_config(self, config: &Value) -> Result<(), TelemetryValidationError> {
        days_of_config(config)
            .iter()
            .try_for_each(|(days, what)| self.check(*days, what))
    }
}

/// The first number in `config` (a `telemetryRetentionConfig`) that is more than `most` days, as a
/// person calls it: a type of telemetry's, a log severity's or a span status's.
pub fn longer_than(config: &Value, most: i64) -> Option<String> {
    days_of_config(config)
        .into_iter()
        .find_map(|(days, what)| (days > most as f64).then_some(what))
}

/// Each number of days that `config` (a `telemetryRetentionConfig`) sets, and what a person calls
/// it.
fn days_of_config(config: &Value) -> Vec<(f64, String)> {
    let mut set = Vec::new();
    for (pillar, name, finer) in TYPES {
        let of_type = &config[pillar.config_key()];
        if let Some(days) = positive_days(&of_type["default"]) {
            set.push((days, format!("{name} retention")));
        }
        let finer = finer.and_then(|key| of_type[key].as_object());
        for (bucket, days) in finer.into_iter().flatten() {
            if let Some(days) = positive_days(days) {
                let bucket = bucket_name(pillar, bucket);
                set.push((days, format!("{name} ({bucket}) retention")));
            }
        }
    }
    set
}

/// A number of days above 0, also when it is given as text. Anything else sets none.
fn positive_days(value: &Value) -> Option<f64> {
    let days = match value {
        Value::Number(days) => days.as_f64()?,
        Value::String(days) => js::number(days),
        _ => return None,
    };
    (days.is_finite() && days > 0.0).then_some(days)
}

/// The severity as it is saved, and the status of a span, which is saved as a number, in words.
fn bucket_name(pillar: TelemetryPillar, bucket: &str) -> &str {
    match (pillar, bucket) {
        (TelemetryPillar::Traces, "0") => "Unset",
        (TelemetryPillar::Traces, "1") => "Ok",
        (TelemetryPillar::Traces, "2") => "Error",
        _ => bucket,
    }
}

fn in_days(days: f64) -> String {
    let unit = if days == 1.0 { "day" } else { "days" };
    format!("{}\u{a0}{unit}", js::number_to_string(days))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SERVERS: RetentionMaximum = RetentionMaximum {
        days: 30,
        is_the_projects_own: false,
    };

    fn refusal(answer: Result<(), TelemetryValidationError>) -> String {
        answer
            .err()
            .map(|refused| refused.to_string().replace('\u{a0}', " "))
            .unwrap_or_default()
    }

    #[test]
    fn a_projects_own_maximum_goes_before_the_servers_and_zero_is_no_limit() {
        let of = |own, server| {
            RetentionMaximum::of(own, server)
                .map(|maximum| (maximum.days, maximum.is_the_projects_own))
        };
        assert_eq!(of(None, None), None);
        assert_eq!(of(None, Some(30)), Some((30, false)));
        assert_eq!(of(Some(90), Some(30)), Some((90, true)));
        assert_eq!(of(Some(90), None), Some((90, true)));
        assert_eq!(of(Some(0), Some(30)), None);
        // Numbers that cannot be saved set nothing.
        assert_eq!(of(Some(-1), Some(30)), Some((30, false)));
        assert_eq!(of(None, Some(0)), None);
        assert_eq!(of(None, Some(-1)), None);
    }

    #[test]
    fn more_days_than_the_maximum_are_refused_in_words() {
        let default = "Default Telemetry Retention (Days)";
        assert_eq!(refusal(SERVERS.check(30.0, default)), "");
        assert_eq!(
            refusal(SERVERS.check(31.0, default)),
            "Default Telemetry Retention (Days) (31 days) cannot exceed this server's maximum telemetry retention of 30 days. Set 30 or fewer days."
        );
        let one_day = RetentionMaximum {
            days: 1,
            is_the_projects_own: true,
        };
        assert_eq!(
            refusal(one_day.check(1.5, default)),
            "Default Telemetry Retention (Days) (1.5 days) cannot exceed this project's maximum telemetry retention of 1 day. Set 1 or fewer days."
        );
    }

    #[test]
    fn the_days_of_every_type_of_telemetry_are_held_to_the_maximum() {
        for (config, what) in [
            (json!({ "logs": { "default": 90 } }), "Logs retention"),
            (json!({ "traces": { "default": 90 } }), "Traces retention"),
            (json!({ "metrics": { "default": 90 } }), "Metrics retention"),
            (
                json!({ "profiles": { "default": 90 } }),
                "Profiles retention",
            ),
            (
                json!({ "securityEvents": { "default": 90 } }),
                "Security events retention",
            ),
            (
                json!({ "logs": { "default": 7, "bySeverity": { "Debug": 1, "Error": 90 } } }),
                "Logs (Error) retention",
            ),
            (
                json!({ "traces": { "default": null, "byStatus": { "0": 7, "2": 90 } } }),
                "Traces (Error) retention",
            ),
            (json!({ "logs": { "default": "90" } }), "Logs retention"),
        ] {
            assert_eq!(
                refusal(SERVERS.check_config(&config)),
                format!("{what} (90 days) cannot exceed this server's maximum telemetry retention of 30 days. Set 30 or fewer days."),
                "{config}"
            );
        }
    }

    #[test]
    fn days_within_the_maximum_and_what_sets_no_days_are_not_refused() {
        for config in [
            json!({}),
            json!(null),
            json!([90]),
            json!({ "logs": { "default": 30, "bySeverity": { "Error": 30 } } }),
            json!({ "logs": { "default": 0 }, "traces": { "default": -90 }, "metrics": null }),
            json!({ "logs": { "bySeverity": { "Error": null, "Fatal": "" } } }),
            json!({ "sessionReplay": { "default": 90 } }),
        ] {
            assert_eq!(refusal(SERVERS.check_config(&config)), "", "{config}");
        }
    }
}
