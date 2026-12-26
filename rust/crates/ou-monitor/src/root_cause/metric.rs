//! What a reason says of the metric a criteria compared (`buildMetricRootCauseContext`): what it
//! is, where its trend leads and which of its values are past the threshold.

use super::list::{bold, code_line, codes, joined, line, numbered, section, text_line, Item};
use crate::criteria::js_number;
use crate::criteria::words::compared::NumberStyle;
use crate::criteria::words::forecast::{course_of, horizon_of};
use crate::criteria::words::lengths::{counted, length_of};
use crate::criteria_types::compared::{stored_text, ComparedMetric, FormulaPart, WindowValue};
use crate::metric_eval::MetricForecast;
use crate::metric_value::{metric_value_text, unit_text};
use chrono::{DateTime, SecondsFormat};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};

/// How many values past the threshold are listed. The explorer that is linked has them all.
const MAX_SAMPLES_LISTED: usize = 20;

/// How late the data of a metric arrives, as the last line of its details.
pub(super) fn lateness(compared: &ComparedMetric) -> Option<MarkdownText> {
    let late = format!("about {} late", length_of(compared.lag_ms?));
    Some(text_line("- Data Arrives: ", &late))
}

/// What the metric is, its forecast and its values past the threshold.
pub(super) fn sections_of(compared: &ComparedMetric) -> Vec<MarkdownText> {
    let mut sections = vec![details_of(compared)];
    let forecast = compared.forecast.as_ref();
    sections.extend(forecast.map(|forecast| describe_forecast(compared, forecast)));
    if !compared.breaching.is_empty() {
        sections.push(list_breaching(compared));
    }
    sections
}

fn details_of(compared: &ComparedMetric) -> MarkdownText {
    let mut lines = vec![code_line("- Metric: ", &compared.name)];
    if !compared.alias.is_empty() {
        lines.push(code_line("- Alias: ", &compared.alias));
    }
    let unit = unit_text(compared.unit.as_deref(), compared.metric());
    lines.extend(unit.map(|unit| text_line("- Unit: ", &unit)));
    let aggregation = compared.aggregation.as_deref();
    lines.extend(aggregation.map(|name| text_line("- Aggregation: ", name)));
    let formula = compared.formula.as_deref();
    lines.extend(formula.map(|formula| code_line("- Formula: ", formula)));
    let window = compared.window_minutes.map(js_number);
    lines.extend(window.map(|minutes| {
        FeedMarkdown::template(
            &["- Time Window: last ", " minutes"],
            &[MarkdownArg::Text(&minutes)],
        )
    }));
    if !compared.parts.is_empty() {
        let parts: Vec<MarkdownText> = compared.parts.iter().map(describe_part).collect();
        lines.push(line("- Components:\n", &joined(&parts, "\n")));
    }
    if !compared.attributes.is_empty() {
        lines.push(line(
            "- Filters:\n",
            &describe_filters(&compared.attributes),
        ));
    }
    if !compared.grouped_by.is_empty() {
        let keys = codes(compared.grouped_by.iter().map(String::as_str));
        lines.push(line("- Grouped By: ", &keys));
    }
    lines.extend(lateness(compared));
    line("**Metric Details**\n", &joined(&lines, "\n"))
}

/// What a variable of a formula stands for.
fn describe_part(part: &FormulaPart) -> MarkdownText {
    let (alias, name) = (
        FeedMarkdown::code(&part.alias),
        FeedMarkdown::code(&part.name),
    );
    let metric = (!part.is_formula).then_some(part.name.as_str());
    let unit = unit_text(part.unit.as_deref(), metric);
    let unit = unit.map_or_else(MarkdownText::default, |unit| text_line(" — unit: ", &unit));
    let kind = FeedMarkdown::as_markdown(if part.is_formula { " (formula)" } else { "" });
    FeedMarkdown::template(
        &["  - ", " = ", "", "", ""],
        &[&alias, &name, &kind, &unit].map(MarkdownArg::Markdown),
    )
}

/// The attributes a query filters by. A filter other than an exact one is shown by its value.
fn describe_filters(attributes: &Map<String, Value>) -> MarkdownText {
    let filters: Vec<MarkdownText> = attributes
        .iter()
        .map(|(attribute, filter)| {
            let value = filter.get("value").unwrap_or(filter);
            let value = match value.as_array() {
                Some(several) => {
                    let several: Vec<String> = several.iter().filter_map(stored_text).collect();
                    several.join(", ")
                }
                None => stored_text(value).unwrap_or_default(),
            };
            let (attribute, value) = (FeedMarkdown::code(attribute), FeedMarkdown::code(&value));
            let parts = [&attribute, &value].map(MarkdownArg::Markdown);
            FeedMarkdown::template(&["  - ", " = ", ""], &parts)
        })
        .collect();
    joined(&filters, "\n")
}

/// Where the trend of the metric puts it now and at the end of the horizon, and when it crosses
/// the threshold.
fn describe_forecast(compared: &ComparedMetric, forecast: &MetricForecast) -> MarkdownText {
    let style = NumberStyle {
        unit: compared.unit.as_deref(),
        metric_name: compared.metric(),
    };
    let written = |value: f64| style.write(value);
    let horizon = horizon_of(forecast);
    let trend = course_of(forecast, style);
    let window = length_of(forecast.window_ms as f64);
    let samples = counted(forecast.samples as f64, "sample");
    let projected = bold(&written(forecast.projected));
    let mut lines = vec![
        line("- Now, on its trend: ", &bold(&written(forecast.now))),
        FeedMarkdown::template(
            &["- In ", ": ", ""],
            &[
                MarkdownArg::Text(&horizon),
                MarkdownArg::Markdown(&projected),
            ],
        ),
        FeedMarkdown::template(
            &["- Trend: ", " over the last ", ", from ", ""],
            &[&trend, &window, &samples].map(|part| MarkdownArg::Text(part)),
        ),
    ];
    if let Some((reaches_in, threshold)) = forecast.reaches_threshold_in_ms.zip(compared.threshold)
    {
        let when = if reaches_in > 0.0 {
            format!("in about {}", length_of(reaches_in))
        } else if forecast.is_above {
            "already above it".to_string()
        } else {
            "already below it".to_string()
        };
        let threshold = written(threshold);
        lines.push(FeedMarkdown::template(
            &["- Reaches ", ": ", ""],
            &[&threshold, &when].map(|part| MarkdownArg::Text(part)),
        ));
    }
    section("Forecast", &joined(&lines, "\n"))
}

/// The values past the threshold, the oldest first, each with what the parts of a formula were
/// then and which series it is of.
fn list_breaching(compared: &ComparedMetric) -> MarkdownText {
    let breaching = &compared.breaching;
    let shown = &breaching[..breaching.len().min(MAX_SAMPLES_LISTED)];
    let items: Vec<Item> = shown
        .iter()
        .map(|sample| {
            let parts = compared.parts.iter().zip(&sample.parts);
            let parts = parts.filter_map(|(part, value)| {
                let metric = (!part.is_formula).then_some(part.name.as_str());
                let value = metric_value_text((*value)?, part.unit.as_deref(), metric);
                let alias = FeedMarkdown::code(&part.alias);
                let detail = [MarkdownArg::Markdown(&alias), MarkdownArg::Text(&value)];
                Some(FeedMarkdown::template(&["", ": ", ""], &detail))
            });
            let labels = sample.labels.iter().map(|(label, value)| {
                let (label, value) = (FeedMarkdown::code(label), FeedMarkdown::code(value));
                let detail = [&label, &value].map(MarkdownArg::Markdown);
                FeedMarkdown::template(&["", ": ", ""], &detail)
            });
            let value =
                metric_value_text(sample.value, compared.unit.as_deref(), compared.metric());
            Item {
                title: FeedMarkdown::code(&time_text(sample.time_ms)),
                value: bold(&value),
                details: parts.chain(labels).collect(),
            }
        })
        .collect();
    let mut parts = vec![summary_of(compared), numbered(&items)];
    if shown.len() < breaching.len() {
        let (shown, all) = (shown.len().to_string(), breaching.len().to_string());
        parts.push(FeedMarkdown::template(
            &["_Showing the first ", " of ", " breaching samples._"],
            &[&shown, &all].map(|count| MarkdownArg::Text(count)),
        ));
    }
    section("Breaching Samples", &joined(&parts, "\n\n"))
}

/// What the list under it is. A criteria that takes one value from its window compared that one,
/// and none of the list.
fn summary_of(compared: &ComparedMetric) -> MarkdownText {
    let count = compared.breaching.len().to_string();
    let Some(WindowValue {
        name,
        value,
        samples,
    }) = compared.window_value
    else {
        let all = compared.samples.to_string();
        return FeedMarkdown::template(
            &["", " of ", " samples breached the threshold."],
            &[&count, &all].map(|count| MarkdownArg::Text(count)),
        );
    };
    let samples = counted(samples as f64, "sample");
    let value = bold(&metric_value_text(
        value,
        compared.unit.as_deref(),
        compared.metric(),
    ));
    let lead = FeedMarkdown::template(
        &["The ", " of the ", " in the window was ", "."],
        &[
            MarkdownArg::Text(name),
            MarkdownArg::Text(&samples),
            MarkdownArg::Markdown(&value),
        ],
    );
    let lead = MarkdownArg::Markdown(&lead);
    if name == "sum" {
        return FeedMarkdown::template(&["", " The samples that added to it:"], &[lead]);
    }
    FeedMarkdown::template(
        &["", " ", " of them breached the threshold on their own:"],
        &[lead, MarkdownArg::Text(&count)],
    )
}

/// A time as the Dashboard reads it, to show it in the time zone of who looks at it.
fn time_text(time_ms: i64) -> String {
    let time = DateTime::from_timestamp_millis(time_ms).unwrap_or_default();
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}
