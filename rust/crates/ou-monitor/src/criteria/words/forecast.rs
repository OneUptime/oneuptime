//! What a forecast criteria found that is met (`MetricMonitorCriteria.describeForecast`):
//! "disk.used is forecast to be 92.73% in 2 days, above the 80.00% threshold."

use super::compared::NumberStyle;
use super::lengths::{counted, length_of};
use crate::metric_eval::MetricForecast;

const DAY_IN_HOURS: f64 = 24.0;

/// The trend of the metric `name`, which is past the threshold at the end of its horizon.
pub(crate) fn forecast_found(
    name: &str,
    style: NumberStyle<'_>,
    threshold: f64,
    forecast: &MetricForecast,
) -> String {
    let window = length_of(forecast.window_ms as f64);
    let threshold = style.write(threshold);
    let side = if forecast.is_above { "above" } else { "below" };
    let found = format!(
        "{name} is forecast to be {} in {}, {side} the {threshold} threshold.",
        style.write(forecast.projected),
        horizon_of(forecast),
    );
    let course = course_of(forecast, style);
    // One that is past the threshold already is not on its way there.
    match forecast.reaches_threshold_in_ms.filter(|left| *left > 0.0) {
        Some(left) => format!(
            "{found} Over the last {window} it has been {course}: at that rate it reaches \
             {threshold} in about {}.",
            length_of(left),
        ),
        None => format!(
            "{found} Its trend over the last {window} puts it at {} now, {course}.",
            style.write(forecast.now),
        ),
    }
}

/// How far ahead a forecast looks: "1 hour", "12 hours", "1 day", "7 days".
pub(crate) fn horizon_of(forecast: &MetricForecast) -> String {
    let hours = forecast.horizon_hours;
    if hours >= DAY_IN_HOURS && hours % DAY_IN_HOURS == 0.0 {
        counted(hours / DAY_IN_HOURS, "day")
    } else {
        counted(hours, "hour")
    }
}

/// "rising 2.1% a day", "falling 300 MB an hour" or "flat".
pub(crate) fn course_of(forecast: &MetricForecast, style: NumberStyle<'_>) -> String {
    // What is judged over hours changes too little in one to be told by the day.
    let (change, per) = if forecast.horizon_hours < DAY_IN_HOURS {
        (forecast.change_per_day / DAY_IN_HOURS, "an hour")
    } else {
        (forecast.change_per_day, "a day")
    };
    if change > 0.0 {
        format!("rising {} {per}", style.write(change))
    } else if change < 0.0 {
        format!("falling {} {per}", style.write(-change))
    } else {
        "flat".to_string()
    }
}
