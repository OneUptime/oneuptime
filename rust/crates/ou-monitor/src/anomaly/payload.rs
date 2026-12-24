//! What is normal for the values of a check, as the check carries it from where it is read to
//! the criteria that judge by it. It is not kept with the check.

use super::hour_baseline::{BaselineWindow, HourBaseline, JudgedHour};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The fields they are in: lists of [`QueryBaseline`] for a metric check and for each of its
/// series, of `CountBaseline` for a Logs or Traces check, and of `ExceptionBaseline` for an
/// Exceptions check.
pub(crate) use crate::evidence_redaction::{
    COUNT_BASELINES, EXCEPTION_BASELINES, METRIC_BASELINES,
};

/// What is normal for a query of a metric step in one of the hours its data points are in.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueryBaseline {
    /// The query's place among those of the step.
    pub(crate) query: usize,
    pub(crate) window: BaselineWindow,
    pub(crate) hour: JudgedHour,
    pub(crate) normal: HourBaseline,
}

/// The baselines a check carries in `field`.
pub(crate) fn baselines_of<T: DeserializeOwned>(check: &Value, field: &str) -> Vec<T> {
    let baselines = check.get(field).cloned().map(serde_json::from_value);
    match baselines {
        Some(Ok(baselines)) => baselines,
        Some(Err(error)) => {
            tracing::error!(field, %error, "what is normal for a check could not be read back");
            Vec::new()
        }
        None => Vec::new(),
    }
}

/// Adds the baselines to a check, if there are any.
pub(crate) fn add_baselines<T: Serialize>(check: &mut Value, field: &str, baselines: &[T]) {
    if let Some(check) = check.as_object_mut().filter(|_| !baselines.is_empty()) {
        check.insert(field.to_string(), json!(baselines));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence_redaction::to_stored_check;
    use chrono::NaiveDate;

    #[test]
    fn a_check_carries_what_is_normal_and_is_kept_without_it() {
        let baseline = QueryBaseline {
            query: 1,
            window: BaselineWindow {
                days: 14,
                min_samples: 5.0,
            },
            hour: JudgedHour {
                day: NaiveDate::default(),
                hour_of_week: 72,
            },
            normal: HourBaseline {
                sample_count: 120.0,
                mean: 40.5,
                stddev: 2.0,
                is_reliable: true,
                left_flat_history: false,
            },
        };
        let mut check = json!({ "seriesBreakdown": [{ "fingerprint": "one" }, "no object"] });
        let without = check.clone();
        add_baselines::<QueryBaseline>(&mut check, METRIC_BASELINES, &[]);
        assert_eq!(check, without);
        add_baselines(&mut check, METRIC_BASELINES, &[baseline, baseline]);
        add_baselines(
            &mut check["seriesBreakdown"][0],
            METRIC_BASELINES,
            &[baseline],
        );
        assert_eq!(
            baselines_of::<QueryBaseline>(&check, METRIC_BASELINES),
            [baseline, baseline]
        );
        assert_eq!(
            baselines_of::<QueryBaseline>(&check["seriesBreakdown"][0], METRIC_BASELINES),
            [baseline]
        );
        for unreadable in [json!({}), json!({ METRIC_BASELINES: "none" })] {
            assert!(baselines_of::<QueryBaseline>(&unreadable, METRIC_BASELINES).is_empty());
        }
        for field in [COUNT_BASELINES, EXCEPTION_BASELINES] {
            add_baselines(&mut check, field, &[baseline]);
        }
        assert_eq!(to_stored_check(&check, None, None, true, true), without);
    }
}
