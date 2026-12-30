//! How far a count of logs, spans or exceptions is from the counts of earlier windows (Node's
//! `CountAnomaly`).

use crate::anomaly::settings::CenterMethod;
use crate::criteria_types::extra_filter_type;
use serde::{Deserialize, Serialize};

/// A median absolute deviation as the standard deviation of a normal distribution.
const MEDIAN_TO_SIGMA: f64 = 1.4826;

/// What the counts of a set of windows are like (`CountBaselineStats`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CountStats {
    /// How many windows.
    pub(crate) windows: f64,
    pub(crate) mean: f64,
    pub(crate) stddev: f64,
    pub(crate) median: f64,
    /// The median absolute deviation, on the scale of a standard deviation.
    pub(crate) median_spread: f64,
}

/// How a count compares with what is normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Distance {
    /// Spreads from the center, below 0 when it is lower.
    pub(crate) sigmas: f64,
    pub(crate) center: f64,
    pub(crate) spread: f64,
    pub(crate) lowest: f64,
    pub(crate) highest: f64,
}

impl CountStats {
    pub(crate) fn of(counts: &[f64]) -> Option<Self> {
        if counts.is_empty() {
            return None;
        }
        let windows = counts.len() as f64;
        let mean = counts.iter().sum::<f64>() / windows;
        let squares = counts.iter().map(|count| (count - mean).powi(2));
        let median = median_of(counts.to_vec());
        let deviations = counts.iter().map(|count| (count - median).abs());
        Some(Self {
            windows,
            mean,
            stddev: (squares.sum::<f64>() / windows).sqrt(),
            median,
            median_spread: median_of(deviations.collect()) * MEDIAN_TO_SIGMA,
        })
    }

    /// The same with a spread no narrower than a count is by chance, the square root of its
    /// mean: a service that threw 4, 4 and 4 can throw 5. The mean counts as at least one, so
    /// that a burst after a silent history is judged.
    pub(crate) fn with_counting_noise(self) -> Self {
        let noise = self.mean.max(1.0).sqrt();
        Self {
            stddev: self.stddev.max(noise),
            median_spread: self.median_spread.max(noise),
            ..self
        }
    }

    /// `None` when there is no spread to measure by.
    pub(crate) fn distance(
        &self,
        count: f64,
        method: CenterMethod,
        sigmas: f64,
    ) -> Option<Distance> {
        let (center, spread) = if method.is_median() {
            (self.median, self.median_spread)
        } else {
            (self.mean, self.stddev)
        };
        (spread.is_finite() && spread > 0.0).then_some(Distance {
            sigmas: (count - center) / spread,
            center,
            spread,
            lowest: center - sigmas * spread,
            highest: center + sigmas * spread,
        })
    }
}

/// Which way out of its range a condition asks about.
pub(crate) fn asks_for_more(filter_type: &str) -> bool {
    matches!(
        filter_type,
        extra_filter_type::ANOMALOUSLY_HIGH | extra_filter_type::ANOMALOUS
    )
}

pub(crate) fn asks_for_fewer(filter_type: &str) -> bool {
    matches!(
        filter_type,
        extra_filter_type::ANOMALOUSLY_LOW | extra_filter_type::ANOMALOUS
    )
}

fn median_of(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    match (values.len() % 2, values.get(middle)) {
        (_, None) => 0.0,
        (1, Some(value)) => *value,
        (_, Some(value)) => (values[middle - 1] + value) / 2.0,
    }
}
