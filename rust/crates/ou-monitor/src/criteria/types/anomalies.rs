//! Judges a value by what is normal for it: a condition of the type "Anomalously High",
//! "Anomalously Low" or "Anomalous". Without a baseline, or with one that is still being
//! learned, it is not met.

use super::*;
use crate::anomaly::count_stats::{asks_for_fewer, asks_for_more};
use crate::anomaly::count_window::{CountBaseline, CountBreach};
use crate::anomaly::exception_history::{days_of_exceptions, ExceptionBaseline};
use crate::anomaly::hour_baseline::{BaselineWindow, HourBaseline, JudgedHour};
use crate::anomaly::payload::{
    baselines_of, QueryBaseline, COUNT_BASELINES, EXCEPTION_BASELINES, METRIC_BASELINES,
};
use crate::anomaly::settings::AnomalySettings;
use std::collections::{BTreeMap, BTreeSet};

/// The interfaces a finding names after the one that is furthest from normal.
const MAX_OTHER_INTERFACES: usize = 5;

/// What the texts of a Logs or Traces monitor call what it counts.
#[derive(Debug, Clone, Copy)]
pub(super) struct Counted {
    pub(super) subject: &'static str,
    pub(super) per_minute: &'static str,
}

/// Whether the count of a Logs or Traces check is anomalous (`evaluateLogCountAnomaly`).
pub(super) fn judge_count_anomaly(
    counted: Counted,
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let settings = AnomalySettings::of(filter);
    let baseline = baselines_of::<CountBaseline>(response, COUNT_BASELINES)
        .into_iter()
        .find(|baseline| {
            baseline.window_days == settings.window_days
                && baseline.min_samples == settings.min_samples
        })?;
    let CountBreach { distance, windows } =
        baseline.find_breach(count, &settings, text_of(filter, "filterType"))?;
    let Counted {
        subject,
        per_minute,
    } = counted;
    let center = if settings.method.is_median() {
        "median"
    } else {
        "mean"
    };
    Some(format!(
        "{subject} {} over the last {} seconds ({:.2} {per_minute}) is {:.2}σ {} the same-hour \
         baseline ({center} {:.2} {per_minute}, σ {:.2}, {} samples over {} days, sensitivity {}).",
        js_number(count),
        baseline.window_seconds,
        baseline.per_minute(count),
        distance.sigmas.abs(),
        side_of(distance.sigmas),
        distance.center,
        distance.spread,
        js_number(windows),
        baseline.window_days,
        settings.sensitivity.name(),
    ))
}

/// Whether the count of an Exceptions check is anomalous (`ExceptionLearnedBaseline.judge`).
pub(super) fn judge_exception_anomaly(
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let settings = AnomalySettings::of(filter);
    let baseline = baselines_of::<ExceptionBaseline>(response, EXCEPTION_BASELINES)
        .into_iter()
        .find(|baseline| baseline.window_days == days_of_exceptions(&settings))?;
    let distance = baseline.find_breach(count, &settings, text_of(filter, "filterType"))?;
    Some(baseline.describe_breach(count, &distance, &settings))
}

/// Whether a data point of a metric is anomalous, each judged by its own hour
/// (`MetricMonitorCriteria.evaluateAnomaly`). The first one that is says so.
pub(super) fn judge_metric_anomaly(
    response: &Value,
    filter: &Map<String, Value>,
    meta: &MetricAliasMeta,
    points: &[(Option<i64>, f64)],
) -> Option<String> {
    // A formula has no history of its own to compare with.
    if meta.is_formula {
        return None;
    }
    let settings = AnomalySettings::of(filter);
    let window = BaselineWindow::of(&settings);
    let query = meta.index.unwrap_or(0);
    let normal: BTreeMap<JudgedHour, HourBaseline> =
        baselines_of::<QueryBaseline>(response, METRIC_BASELINES)
            .into_iter()
            .filter(|baseline| {
                baseline.query == query && baseline.window == window && baseline.normal.is_reliable
            })
            .map(|baseline| (baseline.hour, baseline.normal))
            .collect();
    let aggregation = meta.query_aggregation_type.as_deref().unwrap_or_default();
    let is_total =
        aggregation.eq_ignore_ascii_case("Sum") || aggregation.eq_ignore_ascii_case("Count");
    let read = read_window(response);
    let filter_type = text_of(filter, "filterType");
    points.iter().find_map(|(time, value)| {
        let time = DateTime::from_timestamp_millis((*time)?)?;
        let normal = normal.get(&JudgedHour::of(time))?;
        let (lowest, highest) = normal.band(settings.sensitivity.sigmas())?;
        // A sum or a count is what has arrived so far, so only a bucket inside the window with a
        // whole bucket after it can read low.
        let can_read_low = match read {
            Some(read) if is_total => {
                let start_ms = time.timestamp_millis();
                start_ms >= read.start_ms && start_ms + 2 * read.data_point_ms <= read.end_ms
            }
            _ => true,
        };
        let is_out = (asks_for_more(filter_type) && *value > highest)
            || (asks_for_fewer(filter_type) && can_read_low && *value < lowest);
        is_out.then(|| describe_data_point(*value, normal, meta, window.days, &settings))
    })
}

fn describe_data_point(
    value: f64,
    normal: &HourBaseline,
    meta: &MetricAliasMeta,
    window_days: u32,
    settings: &AnomalySettings,
) -> String {
    let metric = meta.metric_name.as_deref().unwrap_or("Metric");
    let unit = meta.legend_unit.as_deref().or(meta.native_unit.as_deref());
    let written = |value: f64| with_unit(value, unit);
    let side = side_of(value - normal.mean);
    let samples = js_number(normal.sample_count);
    let sensitivity = settings.sensitivity.name();
    if normal.stddev > 0.0 {
        format!(
            "{metric} value {} is {:.2}σ {side} the same-hour baseline (mean {}, σ {}, {samples} \
             samples over {window_days} days, sensitivity {sensitivity}).",
            written(value),
            ((value - normal.mean) / normal.stddev).abs(),
            written(normal.mean),
            written(normal.stddev),
        )
    } else {
        // One that held one value has no σ to count.
        format!(
            "{metric} value {} is {side} the same-hour baseline, which held at {} for all \
             {samples} samples over {window_days} days (sensitivity {sensitivity}).",
            written(value),
            written(normal.mean),
        )
    }
}

/// An interface of a network device that is outside its own band.
struct InterfaceBreach<'a> {
    name: &'a str,
    used_percent: f64,
    normal: HourBaseline,
}

impl InterfaceBreach<'_> {
    /// How many spreads from normal: a flat history has none, and is the furthest of all.
    fn sigmas(&self) -> f64 {
        if self.normal.stddev > 0.0 {
            (self.used_percent - self.normal.mean).abs() / self.normal.stddev
        } else {
            f64::INFINITY
        }
    }

    fn describe(&self, window_days: u32, sensitivity: &str) -> String {
        let Self {
            name,
            used_percent,
            normal,
        } = self;
        let of_interface = if name.is_empty() {
            String::new()
        } else {
            format!(" {name}")
        };
        let side = side_of(used_percent - normal.mean);
        let samples = js_number(normal.sample_count);
        if normal.stddev > 0.0 {
            format!(
                "SNMP interface{of_interface} utilization {used_percent:.2}% is {:.2}σ {side} its \
                 same-hour baseline (mean {:.2}%, σ {:.2}%, {samples} samples over {window_days} \
                 days, sensitivity {sensitivity}).",
                self.sigmas(),
                normal.mean,
                normal.stddev,
            )
        } else {
            format!(
                "SNMP interface{of_interface} utilization {used_percent:.2}% is {side} its \
                 same-hour baseline, which held at {:.2}% for all {samples} samples over \
                 {window_days} days (sensitivity {sensitivity}).",
                normal.mean,
            )
        }
    }
}

/// Whether an interface a condition is about carries an anomalous share of what it can, by what
/// is `normal` for each of them (`SnmpMonitorCriteria.evaluateUtilizationAnomaly`). The one
/// furthest from normal says so.
pub(crate) fn judge_interface_anomaly(
    response: &Value,
    filter: &Map<String, Value>,
    normal: &BTreeMap<String, HourBaseline>,
) -> Option<String> {
    let settings = AnomalySettings::of(filter);
    let filter_type = text_of(filter, "filterType");
    let mut breaches: Vec<InterfaceBreach<'_>> = interfaces_asked_about(response, filter)
        .filter_map(|interface| {
            let name = interface_name(interface);
            let used_percent = interface.get("utilizationPercent")?.as_f64()?;
            let normal = *normal.get(name).filter(|normal| normal.is_reliable)?;
            let (lowest, highest) = normal.band(settings.sensitivity.sigmas())?;
            let is_out = (asks_for_more(filter_type) && used_percent > highest)
                || (asks_for_fewer(filter_type) && used_percent < lowest);
            is_out.then_some(InterfaceBreach {
                name,
                used_percent,
                normal,
            })
        })
        .collect();
    breaches.sort_by(|a, b| b.sigmas().total_cmp(&a.sigmas()));
    let (furthest, others) = breaches.split_first()?;
    let mut finding = furthest.describe(settings.window_days, settings.sensitivity.name());
    if !others.is_empty() {
        let named = others.iter().take(MAX_OTHER_INTERFACES);
        let names: Vec<&str> = named.map(|breach| breach.name).collect();
        let more = if others.len() > MAX_OTHER_INTERFACES {
            ", …"
        } else {
            ""
        };
        finding.push_str(&format!(
            " {} more interface(s) are outside their own baselines too: {}{more}.",
            others.len(),
            names.join(", "),
        ));
    }
    Some(finding)
}

/// The names of the interfaces a condition is about that a walk measured.
pub(crate) fn interfaces_with_utilization<'a>(
    response: &'a Value,
    filter: &'a Map<String, Value>,
) -> BTreeSet<&'a str> {
    interfaces_asked_about(response, filter)
        .filter(|interface| {
            interface
                .get("utilizationPercent")
                .is_some_and(Value::is_number)
        })
        .map(interface_name)
        .collect()
}

/// The interfaces of a walk that a condition is about.
fn interfaces_asked_about<'a>(
    response: &'a Value,
    filter: &'a Map<String, Value>,
) -> impl Iterator<Item = &'a Value> {
    let scope = filter
        .get("snmpMonitorOptions")
        .and_then(|options| options.get("interfaceName"))
        .and_then(Value::as_str);
    response
        .pointer("/snmpResponse/interfaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(move |interface| interface_matches_scope(interface, scope))
}

/// The name a walk gave an interface, as its checks are kept by: empty when it gave none.
fn interface_name(interface: &Value) -> &str {
    let name = interface.get("name").and_then(Value::as_str);
    name.unwrap_or_default()
}

fn side_of(distance: f64) -> &'static str {
    if distance >= 0.0 {
        "above"
    } else {
        "below"
    }
}

/// A value in a sentence, with its unit when that says something.
fn with_unit(value: f64, unit: Option<&str>) -> String {
    // Two digits of a fraction say how large it is, and two decimals of a larger number.
    let decimals = if value == 0.0 || value.abs() >= 1.0 {
        2
    } else {
        (1 - value.abs().log10().floor() as i32).clamp(2, 12) as usize
    };
    let written = format!("{value:.decimals$}").parse().map(js_number);
    let written = written.unwrap_or_else(|_| js_number(value));
    match unit.map(str::trim) {
        // A dimensionless number, and a note of what is counted ("{requests}").
        None | Some("" | "1") => written,
        Some(note) if note.starts_with('{') => written,
        Some("%") => format!("{written}%"),
        Some(unit) => format!("{written} {unit}"),
    }
}

#[cfg(test)]
#[path = "anomalies_tests.rs"]
mod tests;
