//! What a forecast criteria found (`MetricMonitorCriteria.describeForecast`): "disk.used is
//! forecast to be 92.73% in 2 days, above the 80.00% threshold."

use super::compared::NumberStyle;
use super::lengths::{counted, length_of};
use crate::metric_eval::{ForecastOutcome, MetricForecast, MetricForecastInput};

const DAY_IN_HOURS: f64 = 24.0;

/// Where the metric `name` is headed, or why nobody can say.
pub(crate) fn forecast_told(
    name: &str,
    style: NumberStyle<'_>,
    input: &MetricForecastInput<'_>,
    outcome: ForecastOutcome,
) -> String {
    let window = length_of((input.window_end_ms - input.window_start_ms) as f64);
    match outcome {
        ForecastOutcome::Met(forecast) => {
            forecast_past_threshold(name, style, input.threshold, &forecast)
        }
        ForecastOutcome::NotMet(forecast) => format!(
            "{name} is forecast to be {} in {}, from its trend over the last {window}. The \
             condition requires the forecast to be {} the {} threshold.",
            style.write(forecast.projected),
            horizon_of(&forecast),
            side_of(&forecast),
            style.write(input.threshold),
        ),
        ForecastOutcome::Learning { data_points: 0, .. } => {
            format!("{name} has no data in the last {window} to forecast from.")
        }
        ForecastOutcome::Learning { history_ms, .. } => format!(
            "{name} is not forecast yet: its data covers {} of the last {window}, and a forecast \
             needs at least half of it.",
            length_of(history_ms),
        ),
        ForecastOutcome::Stale { age_ms } => format!(
            "{name} is not forecast: its newest value is {} old.",
            length_of(age_ms),
        ),
    }
}

const fn side_of(forecast: &MetricForecast) -> &'static str {
    if forecast.is_above {
        "above"
    } else {
        "below"
    }
}

/// The trend of the metric `name`, which is past the threshold at the end of its horizon.
fn forecast_past_threshold(
    name: &str,
    style: NumberStyle<'_>,
    threshold: f64,
    forecast: &MetricForecast,
) -> String {
    let window = length_of(forecast.window_ms as f64);
    let threshold = style.write(threshold);
    let found = format!(
        "{name} is forecast to be {} in {}, {} the {threshold} threshold.",
        style.write(forecast.projected),
        horizon_of(forecast),
        side_of(forecast),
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
