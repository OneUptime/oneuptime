//! When a data check alerts, as its monitor says it: what the check's value is compared with,
//! when the alert is over, and the words for it.
//!
//! The condition is the check's own: unusually high or low for the hour of the week, or above or
//! below a threshold.

use crate::data_observability::js::json_number;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

const ANOMALOUSLY_HIGH: &str = "Anomalously High";
const ANOMALOUSLY_LOW: &str = "Anomalously Low";
const GREATER_THAN: &str = "Greater Than";
const LESS_THAN: &str = "Less Than";
const GREATER_THAN_OR_EQUAL_TO: &str = "Greater Than Or Equal To";
const LESS_THAN_OR_EQUAL_TO: &str = "Less Than Or Equal To";

/// Every comparison that a check's monitor is made with.
const FILTER_TYPES: [&str; 6] = [
    ANOMALOUSLY_HIGH,
    ANOMALOUSLY_LOW,
    GREATER_THAN,
    LESS_THAN,
    GREATER_THAN_OR_EQUAL_TO,
    LESS_THAN_OR_EQUAL_TO,
];

/// `Number.MIN_SAFE_INTEGER`: any value is over it, so a learned condition's recovery always holds.
const MIN_SAFE_INTEGER: f64 = -9_007_199_254_740_991.0;

const UNUSUALLY_HIGH: &str = "is unusually high for this hour of the week";
const UNUSUALLY_LOW: &str = "is unusually low for this hour of the week";
const ABOVE: &str = "is above ";
const BELOW: &str = "is below ";

/// The words for a check's condition, after the name of what is checked.
pub(super) fn describe_condition(condition: &str, threshold: Option<f64>) -> String {
    // JavaScript's `${threshold}` of a threshold that may be missing.
    let threshold = || threshold.map_or_else(|| "null".to_string(), number_to_js_string);
    match condition {
        "Unusually High" => UNUSUALLY_HIGH.to_string(),
        "Unusually Low" => UNUSUALLY_LOW.to_string(),
        "Below" => format!("{BELOW}{}", threshold()),
        _ => format!("{ABOVE}{}", threshold()),
    }
}

/// Whether a text is the words for a condition, whatever its threshold.
pub(super) fn describes_a_condition(text: &str) -> bool {
    let is_threshold = |text: &str| text == "null" || text.parse::<f64>().is_ok();
    let compares = |words: &str| text.strip_prefix(words).is_some_and(is_threshold);
    text == UNUSUALLY_HIGH || text == UNUSUALLY_LOW || compares(ABOVE) || compares(BELOW)
}

/// What a filter of a check's monitor compares the check's value with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Comparison {
    filter_type: &'static str,
    value: f64,
}

impl Comparison {
    /// The comparison of a check's condition. A learned one has no threshold.
    pub(super) fn of_condition(condition: &str, threshold: Option<f64>) -> Self {
        let filter_type = match condition {
            "Unusually High" => ANOMALOUSLY_HIGH,
            "Unusually Low" => ANOMALOUSLY_LOW,
            "Below" => LESS_THAN,
            _ => GREATER_THAN,
        };
        let without_threshold = Self {
            filter_type,
            value: 0.0,
        };
        match threshold {
            Some(value) if !value.is_nan() && !without_threshold.is_learned() => {
                Self { filter_type, value }
            }
            _ => without_threshold,
        }
    }

    /// What a saved filter compares with, when it is a comparison that a check's monitor is
    /// made with.
    pub(super) fn in_filter(filter: &Map<String, Value>) -> Option<Self> {
        let saved = filter.get("filterType")?.as_str()?;
        let filter_type = FILTER_TYPES.into_iter().find(|known| *known == saved)?;
        // A form saves the number somebody typed as a text.
        let value = match filter.get("value")? {
            Value::String(typed) => typed.trim().parse().ok()?,
            value => value.as_f64()?,
        };
        Some(Self { filter_type, value })
    }

    fn is_learned(self) -> bool {
        self.filter_type == ANOMALOUSLY_HIGH || self.filter_type == ANOMALOUSLY_LOW
    }

    /// Whether a check alerts when this holds; else it is when an alert is over.
    pub(super) fn is_condition(self) -> bool {
        self.is_learned() || self.filter_type == GREATER_THAN || self.filter_type == LESS_THAN
    }

    /// When the alert of this condition is over.
    pub(super) fn recovery(self) -> Self {
        let (filter_type, value) = match self.filter_type {
            GREATER_THAN => (LESS_THAN_OR_EQUAL_TO, self.value),
            LESS_THAN => (GREATER_THAN_OR_EQUAL_TO, self.value),
            // A value that does not meet a learned condition is a healthy one.
            _ => (GREATER_THAN_OR_EQUAL_TO, MIN_SAFE_INTEGER),
        };
        Self { filter_type, value }
    }

    /// Writes the comparison in a filter. How the filter reads the window stays, and so does how
    /// sensitive a learned one is.
    pub(super) fn put_in(self, filter: &mut Map<String, Value>) {
        filter.insert("filterType".to_string(), json!(self.filter_type));
        filter.insert("value".to_string(), json_number(self.value));
        let options = filter
            .entry("metricMonitorOptions")
            .or_insert_with(|| json!({}));
        let Some(options) = options.as_object_mut() else {
            return;
        };
        if self.is_learned() {
            options
                .entry("anomalyDetection")
                .or_insert_with(|| json!({ "sensitivity": "Medium" }));
        } else {
            options.remove("anomalyDetection");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_for_a_condition_are_known_again_whatever_the_threshold() {
        for (condition, threshold, words) in [
            (
                "Unusually High",
                None,
                "is unusually high for this hour of the week",
            ),
            (
                "Unusually Low",
                None,
                "is unusually low for this hour of the week",
            ),
            ("Above", Some(1.5), "is above 1.5"),
            ("Below", Some(-2.0), "is below -2"),
            ("Above", Some(1e21), "is above 1e+21"),
            ("Above", None, "is above null"),
        ] {
            assert_eq!(describe_condition(condition, threshold), words);
            assert!(describes_a_condition(words), "{words}");
        }
        for words in [
            "",
            "is above",
            "is above five",
            "is above 5 for an hour",
            "is unusually high",
        ] {
            assert!(!describes_a_condition(words), "{words}");
        }
    }

    #[test]
    fn a_saved_filter_is_read_as_what_it_compares_with() {
        let read = |filter: Value| filter.as_object().and_then(Comparison::in_filter);
        let above = Comparison::of_condition("Above", Some(5.0));
        for value in [json!(5), json!(5.0), json!("5"), json!(" 5 ")] {
            let filter = json!({ "filterType": "Greater Than", "value": value });
            assert_eq!(read(filter), Some(above));
        }
        assert_eq!(
            read(json!({ "filterType": "Less Than Or Equal To", "value": 5 })),
            Some(above.recovery())
        );
        for unread in [
            json!({ "filterType": "Equal To", "value": 5 }),
            json!({ "filterType": "Greater Than", "value": "five" }),
            json!({ "filterType": "Greater Than" }),
        ] {
            assert_eq!(read(unread.clone()), None, "{unread}");
        }
        assert!(above.is_condition());
        assert!(!above.recovery().is_condition());
    }

    #[test]
    fn a_comparison_put_in_a_filter_leaves_the_rest_of_it() {
        let mut filter = Map::from_iter([
            ("checkOn".to_string(), json!("Metric Value")),
            (
                "metricMonitorOptions".to_string(),
                json!({ "metricAggregationType": "Average", "metricAlias": "check",
                        "anomalyDetection": { "sensitivity": "High" } }),
            ),
        ]);
        Comparison::of_condition("Unusually Low", Some(3.0)).put_in(&mut filter);
        assert_eq!(
            Value::Object(filter.clone()),
            json!({ "checkOn": "Metric Value", "filterType": "Anomalously Low", "value": 0,
                    "metricMonitorOptions": { "metricAggregationType": "Average", "metricAlias": "check",
                                              "anomalyDetection": { "sensitivity": "High" } } })
        );
        Comparison::of_condition("Below", Some(2.5)).put_in(&mut filter);
        assert_eq!(
            Value::Object(filter.clone()),
            json!({ "checkOn": "Metric Value", "filterType": "Less Than", "value": 2.5,
                    "metricMonitorOptions": { "metricAggregationType": "Average", "metricAlias": "check" } })
        );
        Comparison::of_condition("Unusually High", None).put_in(&mut filter);
        assert_eq!(
            filter["metricMonitorOptions"]["anomalyDetection"],
            json!({ "sensitivity": "Medium" })
        );
    }
}
