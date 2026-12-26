//! What a forecast criteria found that is met (`MetricMonitorCriteria.describeForecast`):
//! "disk.used is forecast to be 92.73% in 2 days, above the 80.00% threshold."

use super::compared::NumberStyle;
use super::lengths::{counted, length_of};
use crate::metric_eval::{MetricForecastInput, MetricTrend};

const HOUR_IN_MS: f64 = 60.0 * 60.0 * 1000.0;
const DAY_IN_HOURS: f64 = 24.0;

/// The trend of the metric `name`, which is past the threshold at the end of its horizon.
pub(crate) fn forecast_found(
    name: &str,
    style: NumberStyle<'_>,
    input: &MetricForecastInput<'_>,
    trend: MetricTrend,
) -> String {
    let window = length_of((input.window_end_ms - input.window_start_ms) as f64);
    let threshold = style.write(input.threshold);
    let side = if input.is_above() { "above" } else { "below" };
    let forecast = format!(
        "{name} is forecast to be {} in {}, {side} the {threshold} threshold.",
        style.write(trend.projected),
        horizon_of(input.horizon_hours),
    );
    // What is judged over hours changes too little in one to be told by the day.
    let (rate, per) = if input.horizon_hours < DAY_IN_HOURS {
        (trend.per_hour, "an hour")
    } else {
        (trend.per_hour * DAY_IN_HOURS, "a day")
    };
    let course = if rate > 0.0 {
        format!("rising {} {per}", style.write(rate))
    } else if rate < 0.0 {
        format!("falling {} {per}", style.write(-rate))
    } else {
        "flat".to_string()
    };
    // One that is past the threshold already is not on its way there.
    let hours_left = (input.threshold - trend.current) / trend.per_hour;
    if hours_left > 0.0 && hours_left <= input.horizon_hours {
        let left = length_of(hours_left * HOUR_IN_MS);
        format!(
            "{forecast} Over the last {window} it has been {course}: at that rate it reaches \
             {threshold} in about {left}."
        )
    } else {
        format!(
            "{forecast} Its trend over the last {window} puts it at {} now, {course}.",
            style.write(trend.current),
        )
    }
}

/// "1 hour", "12 hours", "1 day", "7 days".
fn horizon_of(hours: f64) -> String {
    if hours >= DAY_IN_HOURS && hours % DAY_IN_HOURS == 0.0 {
        counted(hours / DAY_IN_HOURS, "day")
    } else {
        counted(hours, "hour")
    }
}
