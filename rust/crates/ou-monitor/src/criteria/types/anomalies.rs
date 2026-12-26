//! Judges a value by what is normal for it: a condition of the type "Anomalously High",
//! "Anomalously Low" or "Anomalous".
//!
//! While what is normal is still being learned, such a condition is not met, and says so. While
//! the earlier weeks cannot be read, nobody knows whether it is met: it is undecided, as one
//! over a window of checks that cannot be read.

use super::*;
use crate::anomaly::count_stats::{asks_for_fewer, asks_for_more};
use crate::anomaly::count_window::CountBreach;
use crate::anomaly::exception_history::days_of_exceptions;
use crate::anomaly::hour_baseline::{BaselineWindow, HourBaseline, JudgedHour};
use crate::anomaly::payload::{
    baselines_of, Normal, NormalCount, NormalExceptions, QueryBaseline, COUNT_BASELINES,
    EXCEPTION_BASELINES, METRIC_BASELINES,
};
use crate::anomaly::settings::AnomalySettings;
use std::collections::{BTreeMap, BTreeSet};

/// The interfaces a finding names after the one that is furthest from normal.
const MAX_OTHER_INTERFACES: usize = 5;

/// What the monitor's log says of a condition that had nothing to compare with.
const UNREAD: &str =
    "What is normal at this hour of the week could not be read, so this was not judged.";
const STILL_LEARNED: &str = "OneUptime is still learning what is normal at this hour of the \
     week, so this was not judged yet.";

/// The judgement of a value whose earlier weeks could not be read.
pub(crate) fn unread() -> CheckJudgement {
    CheckJudgement::unread(UNREAD.to_string())
}

fn still_learned() -> CheckJudgement {
    CheckJudgement::not_met(STILL_LEARNED.to_string())
}

/// The baseline, or the judgement of a value that has none.
fn baseline_of<T>(normal: Normal<T>) -> Result<T, CheckJudgement> {
    match normal {
        Normal::Known(baseline) => Ok(baseline),
        Normal::StillLearned => Err(still_learned()),
        Normal::Unread => Err(unread()),
    }
}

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
) -> CheckJudgement {
    let settings = AnomalySettings::of(filter);
    let normal = baselines_of::<NormalCount>(response, COUNT_BASELINES)
        .into_iter()
        .find(|normal| {
            normal.window_days == settings.window_days && normal.min_samples == settings.min_samples
        });
    // One of a week or more has no earlier week to compare with.
    let Some(normal) = normal else {
        return None.into();
    };
    let baseline = match baseline_of(normal.normal) {
        Ok(baseline) => baseline,
        Err(not_judged) => return not_judged,
    };
    let breach = baseline.find_breach(count, &settings, text_of(filter, "filterType"));
    let Some(CountBreach { distance, windows }) = breach else {
        return None.into();
    };
    let Counted {
        subject,
        per_minute,
    } = counted;
    let center = if settings.method.is_median() {
        "median"
    } else {
        "mean"
    };
    let finding = format!(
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
    );
    Some(EvaluationText::from(finding)).into()
}

/// Whether the count of an Exceptions check is anomalous (`ExceptionLearnedBaseline.judge`).
pub(super) fn judge_exception_anomaly(
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> CheckJudgement {
    let settings = AnomalySettings::of(filter);
    let normal = baselines_of::<NormalExceptions>(response, EXCEPTION_BASELINES)
        .into_iter()
        .find(|normal| normal.window_days == days_of_exceptions(&settings));
    // One of a week or more has no earlier week to compare with.
    let Some(normal) = normal else {
        return None.into();
    };
    let baseline = match baseline_of(normal.normal) {
        Ok(baseline) if baseline.is_reliable(&settings) => baseline,
        Ok(_) => return still_learned(),
        Err(not_judged) => return not_judged,
    };
    let distance = baseline.find_breach(count, &settings, text_of(filter, "filterType"));
    let finding = distance.map(|distance| baseline.describe_breach(count, &distance, &settings));
    finding.map(EvaluationText::from).into()
}

/// Whether a data point of a metric is anomalous, each judged by its own hour
/// (`MetricMonitorCriteria.evaluateAnomaly`). The first one that is says so. When none is, it is
/// unknown as long as one of them is of an hour that could not be read.
pub(super) fn judge_metric_anomaly(
    response: &Value,
    filter: &Map<String, Value>,
    meta: &MetricAliasMeta,
    points: &[(Option<i64>, f64)],
) -> CheckJudgement {
    let normal = NormalOfPoints::of((response, response), filter, meta);
    let finding = points.iter().find_map(|(time_ms, value)| {
        let usual = normal.breached_by(*time_ms, *value)?;
        let (days, settings) = (normal.window.days, &normal.settings);
        Some(describe_data_point(*value, usual, meta, days, settings))
    });
    let hours = points
        .iter()
        .filter_map(|(time_ms, _)| normal.in_hour_of(*time_ms));
    let hours: Vec<&Normal<HourBaseline>> = hours.collect();
    if finding.is_some() || hours.is_empty() {
        finding.map(EvaluationText::from).into()
    } else if hours.iter().any(|normal| matches!(normal, Normal::Unread)) {
        unread()
    } else if hours
        .iter()
        .all(|normal| matches!(normal, Normal::StillLearned))
    {
        still_learned()
    } else {
        None.into()
    }
}

/// What a check knows of what is normal for the data points of a query, hour by hour.
pub(super) struct NormalOfPoints<'a> {
    filter_type: &'a str,
    settings: AnomalySettings,
    window: BaselineWindow,
    hours: BTreeMap<JudgedHour, Normal<HourBaseline>>,
    /// The window that was read, when each point is a sum or a count over a part of it.
    summed_over: Option<ReadWindow>,
}

impl<'a> NormalOfPoints<'a> {
    /// The window is the one the check read, and what is normal is that of the check or of one of
    /// its series.
    pub(super) fn of(
        (check, of_series): (&Value, &Value),
        filter: &'a Map<String, Value>,
        meta: &MetricAliasMeta,
    ) -> Self {
        let settings = AnomalySettings::of(filter);
        let window = BaselineWindow::of(&settings);
        let query = meta.index.unwrap_or(0);
        // A formula has no history of its own to compare with.
        let known = if meta.is_formula {
            Vec::new()
        } else {
            baselines_of::<QueryBaseline>(of_series, METRIC_BASELINES)
        };
        let aggregation = meta.query_aggregation_type.as_deref().unwrap_or_default();
        let is_total =
            aggregation.eq_ignore_ascii_case("Sum") || aggregation.eq_ignore_ascii_case("Count");
        Self {
            filter_type: text_of(filter, "filterType"),
            settings,
            window,
            hours: known
                .into_iter()
                .filter(|baseline| baseline.query == query && baseline.window == window)
                .map(|baseline| (baseline.hour, baseline.normal))
                .collect(),
            summed_over: is_total.then(|| read_window(check)).flatten(),
        }
    }

    fn in_hour_of(&self, time_ms: Option<i64>) -> Option<&Normal<HourBaseline>> {
        let time = DateTime::from_timestamp_millis(time_ms?)?;
        self.hours.get(&JudgedHour::of(time))
    }

    /// What is normal in the hour of a data point, when the point is out of that.
    pub(super) fn breached_by(&self, time_ms: Option<i64>, value: f64) -> Option<&HourBaseline> {
        let Normal::Known(normal) = self.in_hour_of(time_ms)? else {
            return None;
        };
        let (lowest, highest) = normal.band(self.settings.sensitivity.sigmas())?;
        // A sum or a count is what has arrived so far, so only a bucket inside the window with a
        // whole bucket after it can read low.
        let can_read_low = self
            .summed_over
            .zip(time_ms)
            .is_none_or(|(read, start_ms)| {
                start_ms >= read.start_ms && start_ms + 2 * read.data_point_ms <= read.end_ms
            });
        let is_out = (asks_for_more(self.filter_type) && value > highest)
            || (asks_for_fewer(self.filter_type) && can_read_low && value < lowest);
        is_out.then_some(normal)
    }
}

fn describe_data_point(
    value: f64,
    normal: &HourBaseline,
    meta: &MetricAliasMeta,
    window_days: u32,
    settings: &AnomalySettings,
) -> String {
    let metric = meta.name();
    let written = |value: f64| meta.number_style(meta.unit()).write(value);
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
struct MeasuredInterface<'a> {
    name: &'a str,
    used_percent: f64,
    normal: HourBaseline,
}

impl MeasuredInterface<'_> {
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
) -> CheckJudgement {
    let settings = AnomalySettings::of(filter);
    let filter_type = text_of(filter, "filterType");
    let known: Vec<MeasuredInterface<'_>> = interfaces_asked_about(response, filter)
        .filter_map(|interface| {
            let name = interface_name(interface);
            Some(MeasuredInterface {
                name,
                used_percent: interface.get("utilizationPercent")?.as_f64()?,
                normal: *normal.get(name).filter(|normal| normal.is_reliable)?,
            })
        })
        .collect();
    if known.is_empty() {
        return still_learned();
    }
    let is_out = |interface: &MeasuredInterface<'_>| {
        let band = interface.normal.band(settings.sensitivity.sigmas());
        band.is_some_and(|(lowest, highest)| {
            (asks_for_more(filter_type) && interface.used_percent > highest)
                || (asks_for_fewer(filter_type) && interface.used_percent < lowest)
        })
    };
    let mut breaches: Vec<MeasuredInterface<'_>> = known.into_iter().filter(is_out).collect();
    breaches.sort_by(|a, b| b.sigmas().total_cmp(&a.sigmas()));
    let Some((furthest, others)) = breaches.split_first() else {
        return None.into();
    };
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
    Some(EvaluationText::from(finding)).into()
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

#[cfg(test)]
#[path = "anomalies_tests.rs"]
mod tests;
