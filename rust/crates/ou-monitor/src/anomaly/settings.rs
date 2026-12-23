//! What an anomaly condition judges with (`metricMonitorOptions.anomalyDetection`): each option
//! as it was saved, or its default. The API and Terraform save them as raw JSON, so one that is
//! not a usable number counts as not set.

use crate::criteria_types::{is_anomaly_filter_type, option_number};
use serde_json::{Map, Value};

/// How many days back a baseline reads when the condition does not say
/// (`DEFAULT_ANOMALY_WINDOW_DAYS`), and at most: the rollups keep no more.
const DEFAULT_WINDOW_DAYS: u32 = 14;
const MAX_WINDOW_DAYS: u32 = 90;

/// How far from normal a value has to be (`AnomalyDetectionSensitivity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sensitivity {
    Low,
    Medium,
    High,
}

impl Sensitivity {
    /// How many spreads from its center a value is still normal.
    pub(crate) const fn sigmas(self) -> f64 {
        match self {
            Self::Low => 4.0,
            Self::Medium => 3.0,
            Self::High => 2.0,
        }
    }

    /// The fewest that can read as unusually many, when the condition does not say: the first
    /// few of a quiet service are no reason to wake anyone (`EXCEPTION_ANOMALY_MINIMUM_COUNT`).
    const fn minimum_count(self) -> f64 {
        match self {
            Self::Low => 20.0,
            Self::Medium => 10.0,
            Self::High => 5.0,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

/// What the middle and the spread of the earlier counts are (`AnomalyDetectionMethod`). Only
/// counts of logs, spans and exceptions have a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CenterMethod {
    MeanAndDeviation,
    /// A single burst in the history moves neither.
    MedianAndDeviation,
}

impl CenterMethod {
    pub(crate) const fn is_median(self) -> bool {
        matches!(self, Self::MedianAndDeviation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AnomalySettings {
    pub(crate) sensitivity: Sensitivity,
    pub(crate) method: CenterMethod,
    pub(crate) minimum_count: f64,
    pub(crate) window_days: u32,
    /// `None` when the condition does not say.
    pub(crate) min_samples: Option<f64>,
    /// Of a count of exceptions only.
    sigma_count: Option<f64>,
}

impl AnomalySettings {
    pub(crate) fn of(filter: &Map<String, Value>) -> Self {
        let options = filter
            .get("metricMonitorOptions")
            .and_then(|options| options.get("anomalyDetection"));
        let option = |name: &str| options.and_then(|options| options.get(name));
        let positive = |name: &str| option_number(option(name)).filter(|number| *number > 0.0);
        let sensitivity = match option("sensitivity").and_then(Value::as_str) {
            Some("Low") => Sensitivity::Low,
            Some("High") => Sensitivity::High,
            _ => Sensitivity::Medium,
        };
        Self {
            sensitivity,
            method: match option("method").and_then(Value::as_str) {
                Some("Median & MAD") => CenterMethod::MedianAndDeviation,
                _ => CenterMethod::MeanAndDeviation,
            },
            minimum_count: option_number(option("minimumCount"))
                .filter(|count| *count >= 0.0)
                .unwrap_or_else(|| sensitivity.minimum_count()),
            window_days: positive("windowDays").map_or(DEFAULT_WINDOW_DAYS, |days| {
                (days as u32).clamp(1, MAX_WINDOW_DAYS)
            }),
            min_samples: positive("minSamples"),
            sigma_count: positive("sigmaCount"),
        }
    }

    /// The spreads a count of exceptions may be from its center: this condition can name its own.
    pub(crate) fn sigmas_of_exceptions(&self) -> f64 {
        self.sigma_count
            .unwrap_or_else(|| self.sensitivity.sigmas())
    }
}

/// The conditions of a step on `check_on` that compare with what is normal, those that say when
/// a criteria has recovered included.
pub(crate) fn anomaly_conditions<'a>(
    step: &'a Map<String, Value>,
    check_on: &'a str,
) -> impl Iterator<Item = &'a Map<String, Value>> {
    step.get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|criteria| criteria.get("value"))
        .filter(|criteria| criteria.get("isEnabled") != Some(&Value::Bool(false)))
        .flat_map(|criteria| [criteria.get("filters"), criteria.get("recoveryFilters")])
        .filter_map(|conditions| conditions?.as_array())
        .flatten()
        .filter_map(Value::as_object)
        .filter(move |condition| {
            let written = |name: &str| condition.get(name).and_then(Value::as_str);
            written("checkOn") == Some(check_on)
                && written("filterType").is_some_and(is_anomaly_filter_type)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_conditions_that_compare_with_normal_are_found_in_every_criteria() {
        let of = |check_on: &str, filter_type: &str, value: i64| json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
        let step = json!({ "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [
            { "value": {
                "filters": [
                    of("Log Count", "Anomalously High", 1), of("Log Count", "Greater Than", 2),
                ],
                "recoveryFilters": [of("Log Count", "Anomalous", 3), "no condition"],
            } },
            { "value": { "isEnabled": false, "filters": [of("Log Count", "Anomalous", 4)] } },
            { "value": { "filters": [
                of("Span Count", "Anomalous", 5), of("Log Count", "Anomalously Low", 6),
            ] } },
            "no criteria",
        ] } } });
        let step = step.as_object().cloned().unwrap_or_default();
        let found: Vec<&Value> = anomaly_conditions(&step, "Log Count")
            .map(|condition| &condition["value"])
            .collect();
        assert_eq!(found, [&json!(1), &json!(3), &json!(6)]);
        assert_eq!(anomaly_conditions(&Map::new(), "Log Count").count(), 0);
    }

    fn settings(options: Value) -> AnomalySettings {
        let filter = json!({ "metricMonitorOptions": { "anomalyDetection": options } });
        AnomalySettings::of(filter.as_object().unwrap_or(&Map::new()))
    }

    #[test]
    fn an_option_is_read_as_saved_or_as_its_default() {
        let default = AnomalySettings {
            sensitivity: Sensitivity::Medium,
            method: CenterMethod::MeanAndDeviation,
            minimum_count: 10.0,
            window_days: 14,
            min_samples: None,
            sigma_count: None,
        };
        assert_eq!(AnomalySettings::of(&Map::new()), default);
        let written = settings(json!({
            "sensitivity": "High", "method": "Median & MAD", "windowDays": 30, "minSamples": "12",
            "minimumCount": 0, "sigmaCount": 2.5,
        }));
        let read = AnomalySettings {
            sensitivity: Sensitivity::High,
            method: CenterMethod::MedianAndDeviation,
            minimum_count: 0.0,
            window_days: 30,
            min_samples: Some(12.0),
            sigma_count: Some(2.5),
        };
        assert_eq!(written, read);
        assert_eq!(written.sigmas_of_exceptions(), 2.5);
        // What says nothing usable is as if it were not there.
        for unusable in [
            json!(null),
            json!({ "sensitivity": "high", "method": "MedianMad", "windowDays": 0 }),
            json!({ "windowDays": "a month", "minSamples": -3, "minimumCount": -1, "sigmaCount": 0 }),
        ] {
            assert_eq!(settings(unusable), default);
        }
        // Each sensitivity: how far from normal, and the fewest that read as many.
        let by_sensitivity = [
            ("Low", 4.0, 20.0),
            ("Medium", 3.0, 10.0),
            ("High", 2.0, 5.0),
        ];
        for (name, sigmas, minimum) in by_sensitivity {
            let settings = settings(json!({ "sensitivity": name, "windowDays": 400 }));
            assert_eq!(settings.sensitivity.sigmas(), sigmas, "{name}");
            assert_eq!(settings.sigmas_of_exceptions(), sigmas, "{name}");
            assert_eq!(settings.minimum_count, minimum, "{name}");
            assert_eq!(settings.sensitivity.name(), name);
            assert_eq!(settings.window_days, 90);
        }
    }
}
