//! WHEN SOMETHING FILLS UP, AT ITS RECENT GROWTH (Node's `Common/Types/Capacity/GrowthForecast.ts`
//! and `Common/Types/OpenStack/OpenStackForecast.ts`): one straight line through what was
//! used, by least squares, against what there is. Past a year out it says it is not growing,
//! because nobody plans around a line that far off.

use crate::capacity_series::{series_key, SeriesRow};
use crate::capacity_snapshot::{CapacityForecastRow, FORECAST_MINIMUM_HOURS};
use ou_kubernetes::js_builtins::serialize_number;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Past this many days a line says it is not growing (`GROWTH_FORECAST_MAXIMUM_DAYS`).
pub const GROWTH_FORECAST_MAXIMUM_DAYS: f64 = 365.0;

/// A day, in milliseconds (`DAY_IN_MS`).
pub const DAY_IN_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// The fewest samples an OpenStack forecast reads (`FORECAST_MINIMUM_SAMPLES`).
const OPENSTACK_FORECAST_MINIMUM_SAMPLES: usize = 3;
/// The least history a part's page settles for, in hours (`FORECAST_MINIMUM_HOURS`).
const OPENSTACK_FORECAST_MINIMUM_HOURS: f64 = 6.0;

/// When something fills up (`GrowthForecast`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Forecast {
    /// At capacity already.
    Full,
    /// In so many days.
    Days {
        /// How many.
        #[serde(serialize_with = "serialize_number")]
        days: f64,
    },
    /// Flat or shrinking, or so slow it would take more than a year.
    NotGrowing,
    /// Too little of it to tell.
    NotEnoughHistory,
}

/// One reading of what was used (`GrowthSample`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrowthSample {
    /// When, in milliseconds since 1970.
    pub time: f64,
    /// What was used.
    pub value: f64,
}

/// `sortGrowthSamples`: the samples that are numbers, oldest first.
pub fn sort_growth_samples(samples: &[GrowthSample]) -> Vec<GrowthSample> {
    let mut sorted: Vec<GrowthSample> = samples
        .iter()
        .copied()
        .filter(|sample| sample.time.is_finite() && sample.value.is_finite())
        .collect();
    sorted.sort_by(|first, second| {
        (first.time - second.time)
            .partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    sorted
}

/// `getLeastSquaresSlope`: the slope of the least-squares line through the samples, per
/// millisecond; 0 when they all share one time, `None` for fewer than two.
pub fn least_squares_slope(samples: &[GrowthSample]) -> Option<f64> {
    if samples.len() < 2 {
        return None;
    }
    let count = samples.len() as f64;
    let mut time_sum = 0.0;
    let mut value_sum = 0.0;
    for sample in samples {
        time_sum += sample.time;
        value_sum += sample.value;
    }
    let mean_time = time_sum / count;
    let mean_value = value_sum / count;
    let mut covariance = 0.0;
    let mut variance = 0.0;
    for sample in samples {
        covariance += (sample.time - mean_time) * (sample.value - mean_value);
        variance += (sample.time - mean_time) * (sample.time - mean_time);
    }
    Some(if variance > 0.0 {
        covariance / variance
    } else {
        0.0
    })
}

/// `getGrowthForecastAtRate`: the days from `current` to `capacity` at `per_day`.
pub fn growth_forecast_at_rate(
    current: f64,
    capacity: Option<f64>,
    per_day: Option<f64>,
    maximum_days: Option<f64>,
) -> Forecast {
    let Some(capacity) = capacity.filter(|capacity| !capacity.is_nan() && *capacity > 0.0) else {
        return Forecast::NotEnoughHistory;
    };
    if !current.is_finite() {
        return Forecast::NotEnoughHistory;
    }
    if current >= capacity {
        return Forecast::Full;
    }
    let Some(per_day) = per_day.filter(|per_day| per_day.is_finite()) else {
        return Forecast::NotEnoughHistory;
    };
    if per_day <= 0.0 {
        return Forecast::NotGrowing;
    }
    let days = (capacity - current) / per_day;
    if days > maximum_days.unwrap_or(GROWTH_FORECAST_MAXIMUM_DAYS) {
        Forecast::NotGrowing
    } else {
        Forecast::Days { days }
    }
}

/// `getLinearGrowthForecast`: it takes `minimum_samples` (3 by default), over at least
/// `minimum_hours` (0 by default), to say anything.
pub fn linear_growth_forecast(
    samples: &[GrowthSample],
    capacity: Option<f64>,
    minimum_samples: Option<usize>,
    minimum_hours: Option<f64>,
    maximum_days: Option<f64>,
) -> Forecast {
    // `capacity <= 0` is false for NaN, which `growth_forecast_at_rate` refuses.
    let Some(capacity) = capacity.filter(|capacity| capacity.is_nan() || *capacity > 0.0) else {
        return Forecast::NotEnoughHistory;
    };
    let samples = sort_growth_samples(samples);
    let (Some(oldest), Some(newest)) = (samples.first(), samples.last()) else {
        return Forecast::NotEnoughHistory;
    };
    if newest.value >= capacity {
        return Forecast::Full;
    }
    if samples.len() < minimum_samples.unwrap_or(3)
        || newest.time - oldest.time < minimum_hours.unwrap_or(0.0) * 60.0 * 60.0 * 1000.0
    {
        return Forecast::NotEnoughHistory;
    }
    growth_forecast_at_rate(
        newest.value,
        Some(capacity),
        Some(least_squares_slope(&samples).unwrap_or(0.0) * DAY_IN_MS),
        maximum_days,
    )
}

/// `getOpenStackForecast`: a straight line through what was used, against what there is.
pub fn openstack_forecast(
    samples: &[GrowthSample],
    capacity: Option<f64>,
    minimum_hours: Option<f64>,
) -> Forecast {
    linear_growth_forecast(
        samples,
        capacity,
        Some(OPENSTACK_FORECAST_MINIMUM_SAMPLES),
        Some(minimum_hours.unwrap_or(OPENSTACK_FORECAST_MINIMUM_HOURS)),
        None,
    )
}

/// `getOpenStackCapacityForecasts`: one forecast per thing the snapshot says fills up, from a
/// week of what was allocated by the labels it was written with. Nothing written yet is a new
/// cloud, which says it hasn't enough history.
pub fn capacity_forecasts(
    rows: &[SeriesRow],
    history_by_key: &HashMap<String, Vec<GrowthSample>>,
) -> Vec<CapacityForecastRow> {
    rows.iter()
        .map(|row| {
            let forecast = if row.capacity <= 0.0 && row.allocated > 0.0 {
                Forecast::Full
            } else {
                openstack_forecast(
                    history_by_key.get(&row.key).map_or(&[], Vec::as_slice),
                    Some(row.capacity),
                    Some(FORECAST_MINIMUM_HOURS),
                )
            };
            CapacityForecastRow {
                scope: row.scope,
                name: row.name.clone(),
                id: row.id.clone(),
                region_name: row.region_name.clone(),
                resource_class: row.resource_class.clone(),
                forecast,
            }
        })
        .collect()
}

/// One point of what was allocated, as the metric store answered a grouped read.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPoint {
    /// The labels it was grouped by.
    pub attributes: Map<String, Value>,
    /// When, in milliseconds since 1970; `None` when it could not be read.
    pub time: Option<f64>,
    /// The value.
    pub value: f64,
}

/// `readOpenStackCapacityHistory`: the points, by the series each belongs to.
pub fn read_capacity_history(points: &[HistoryPoint]) -> HashMap<String, Vec<GrowthSample>> {
    let mut history: HashMap<String, Vec<GrowthSample>> = HashMap::new();
    for point in points {
        let label = |name: &str| point.attributes.get(name).and_then(Value::as_str);
        let key = series_key(
            label("openstack.region.name"),
            label(crate::capacity_series::SCOPE_LABEL),
            label(crate::capacity_series::NAME_LABEL),
            label(crate::capacity_series::ID_LABEL),
            label(crate::capacity_series::RESOURCE_LABEL),
        );
        let Some(time) = point.time.filter(|time| time.is_finite()) else {
            continue;
        };
        if !point.value.is_finite() {
            continue;
        }
        history.entry(key).or_default().push(GrowthSample {
            time,
            value: point.value,
        });
    }
    history
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hourly(values: &[f64]) -> Vec<GrowthSample> {
        values
            .iter()
            .enumerate()
            .map(|(hour, value)| GrowthSample {
                time: hour as f64 * 3_600_000.0,
                value: *value,
            })
            .collect()
    }

    #[test]
    fn a_line_says_when_it_reaches_capacity() {
        // One a day, 48 hours of it, 10 left.
        let samples: Vec<GrowthSample> = hourly(
            &(0..49)
                .map(|hour| f64::from(hour) / 24.0)
                .collect::<Vec<_>>(),
        );
        let forecast = openstack_forecast(&samples, Some(12.0), Some(24.0));
        let days = match forecast {
            Forecast::Days { days } => Some(days),
            _ => None,
        };
        assert!(
            days.is_some_and(|days| (days - 10.0).abs() < 1e-9),
            "{forecast:?}"
        );
        assert_eq!(
            openstack_forecast(&samples, Some(2.0), Some(24.0)),
            Forecast::Full
        );
        assert_eq!(
            openstack_forecast(&samples[..10], Some(12.0), Some(24.0)),
            Forecast::NotEnoughHistory
        );
        assert_eq!(
            openstack_forecast(&hourly(&[5.0; 30]), Some(12.0), Some(24.0)),
            Forecast::NotGrowing
        );
        assert_eq!(
            openstack_forecast(&samples, Some(0.0), Some(24.0)),
            Forecast::NotEnoughHistory
        );
    }

    #[test]
    fn a_forecast_is_written_as_node_wrote_it() {
        assert_eq!(
            serde_json::to_value(Forecast::Days { days: 3.0 }).ok(),
            Some(serde_json::json!({ "state": "days", "days": 3 }))
        );
        assert_eq!(
            serde_json::to_value(Forecast::NotEnoughHistory).ok(),
            Some(serde_json::json!({ "state": "not-enough-history" }))
        );
        assert_eq!(
            serde_json::from_value::<Forecast>(serde_json::json!({ "state": "full" })).ok(),
            Some(Forecast::Full)
        );
    }
}
