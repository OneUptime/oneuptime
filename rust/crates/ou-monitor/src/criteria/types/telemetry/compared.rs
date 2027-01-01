//! What a condition on a metric compared with its threshold (`MetricCriteriaContext`): the reason
//! of an incident or an alert shows it. It is worked out when such a text is written, not when a
//! check is judged: most checks meet nothing.

use super::*;
use crate::criteria::js_string;
use crate::criteria::types::anomalies::NormalOfPoints;
use crate::json::items;
use crate::metric_eval::MetricForecast;
use crate::metric_formula::formula_variables;
use std::collections::HashMap;
use std::sync::OnceLock;

/// When the data points of every series of a check are, once a condition asked for it.
pub(crate) type TimesOfCheck = OnceLock<Vec<EverySeriesTimes>>;

/// The metrics a check read, or one series of them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadMetrics<'a> {
    pub(crate) monitor_type: &'a str,
    pub(crate) check: &'a Value,
    /// Its entry in the `seriesBreakdown` of the check.
    pub(crate) series: Option<&'a Value>,
    /// Those of the check, read once for all its series and conditions.
    pub(crate) times: &'a TimesOfCheck,
}

impl<'a> ReadMetrics<'a> {
    /// What each query and then each formula found.
    fn results(&self) -> &'a [Value] {
        let Some(series) = self.series else {
            return array_at(self.check, "metricResult");
        };
        match array_at(series, "aggregatedResults") {
            [] => array_at(series, "metricResult"),
            results => results,
        }
    }

    fn arrival(&self, slot: usize) -> Option<MetricSeriesArrival> {
        let arrivals = match self.series {
            Some(series) => array_at(series, "arrivals"),
            None => array_at(self.check, "metricResultArrivals"),
        };
        serde_json::from_value(arrivals.get(slot)?.clone()).ok()
    }

    fn labels(&self) -> Option<&'a Map<String, Value>> {
        self.series?.get("labels")?.as_object()
    }
}

/// The conditions of a criteria that are on a metric, each with its place among all of them.
pub(crate) fn conditions_on_metrics(
    criteria: &Map<String, Value>,
) -> impl Iterator<Item = (usize, &Map<String, Value>)> {
    let conditions = items(criteria.get("filters")).iter();
    let conditions = conditions.filter_map(Value::as_object).enumerate();
    conditions.filter(|(_, one)| text_of(one, "checkOn") == extra_check_on::METRIC_VALUE)
}

/// The type of a condition and the number it compares with.
pub(crate) fn limit_of(condition: &Map<String, Value>) -> Option<(&str, f64)> {
    let threshold = parse_float(condition.get("value"))?;
    Some((text_of(condition, "filterType"), threshold))
}

/// A variable of the formula that a condition compares.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FormulaPart {
    pub(crate) alias: String,
    /// Its metric; of a formula in a formula, its title or the formula.
    pub(crate) name: String,
    pub(crate) unit: Option<String>,
    pub(crate) is_formula: bool,
    /// Its place among the queries and then the formulas of the check.
    pub(crate) slot: usize,
    /// The attributes its query filters by.
    pub(crate) attributes: Map<String, Value>,
}

/// A value of the window that is past the threshold.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BreachingSample {
    pub(crate) time_ms: i64,
    pub(crate) value: f64,
    /// Which series it is of.
    pub(crate) labels: Vec<(String, String)>,
    /// What each part of the formula was then; `None` for one that had no value.
    pub(crate) parts: Vec<Option<f64>>,
}

/// The one value of a window that a condition compared, and not each of its values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowValue {
    /// `sum`, `average`, `maximum` or `minimum`.
    pub(crate) name: &'static str,
    pub(crate) value: f64,
    pub(crate) samples: usize,
}

/// What a condition on a metric compared.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ComparedMetric {
    /// The metric; of a formula, the formula itself.
    pub(crate) name: String,
    /// What the condition calls it; empty when it names none.
    pub(crate) alias: String,
    /// The name its owner gave it, when that says more than the alias.
    pub(crate) title: Option<String>,
    /// The unit its values are compared and shown in.
    pub(crate) unit: Option<String>,
    /// The unit the rows of its metric are in.
    pub(crate) native_unit: Option<String>,
    pub(crate) aggregation: Option<String>,
    pub(crate) is_formula: bool,
    /// How a formula is written.
    pub(crate) formula: Option<String>,
    /// Its place among the queries and then the formulas of the check.
    pub(crate) slot: usize,
    /// The attributes its query filters by.
    pub(crate) attributes: Map<String, Value>,
    pub(crate) grouped_by: Vec<String>,
    pub(crate) window_minutes: Option<f64>,
    /// The variables of a formula.
    pub(crate) parts: Vec<FormulaPart>,
    /// How late its data arrives, when that is late.
    pub(crate) lag_ms: Option<f64>,
    pub(crate) threshold: Option<f64>,
    pub(crate) forecast: Option<MetricForecast>,
    pub(crate) window_value: Option<WindowValue>,
    /// How many values the window has.
    pub(crate) samples: usize,
    /// The lowest and the highest of them.
    pub(crate) range: Option<(f64, f64)>,
    /// In the order of their times.
    pub(crate) breaching: Vec<BreachingSample>,
}

/// A text of the options of a query or formula.
fn alias_data<'a>(config: &'a Value, key: &str) -> Option<&'a str> {
    option_text(config.get("metricAliasData"), key)
}

fn metric_of(query: &Value) -> Option<&str> {
    let filters = query.pointer("/metricQueryData/filterData");
    option_text(filters, "metricName")
}

/// The attributes a query filters by.
fn filters_of(query: &Value) -> Map<String, Value> {
    let filters = query.pointer("/metricQueryData/filterData/attributes");
    let filters = filters.and_then(Value::as_object);
    filters.cloned().unwrap_or_default()
}

fn formula_of(formula: &Value) -> Option<&str> {
    option_text(formula.get("metricFormulaData"), "metricFormula")
}

fn native_unit_of(check: &Value, metric: &str) -> Option<String> {
    let units = check.get("nativeUnitsByMetricName");
    option_text(units, &metric.to_lowercase()).map(str::to_string)
}

/// The attributes the series of a query are told apart by.
fn keys_grouped_by(query: &Value) -> Vec<String> {
    let query = query.get("metricQueryData");
    let columns = query.and_then(|query| query.get("groupBy")?.as_object());
    let columns = columns.into_iter().flat_map(Map::keys).map(String::as_str);
    let attributes = query.map_or(&[][..], |query| array_at(query, "groupByAttributeKeys"));
    let mut keys: Vec<String> = Vec::new();
    for key in columns.chain(attributes.iter().filter_map(Value::as_str)) {
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_string());
        }
    }
    keys
}

/// Whether a value is past the threshold by itself.
pub(crate) fn is_past(value: f64, threshold: f64, filter_type: &str) -> bool {
    match filter_type {
        filter_type::GREATER_THAN => value > threshold,
        filter_type::GREATER_THAN_OR_EQUAL_TO => value >= threshold,
        filter_type::LESS_THAN => value < threshold,
        filter_type::LESS_THAN_OR_EQUAL_TO => value <= threshold,
        filter_type::EQUAL_TO => value == threshold,
        filter_type::NOT_EQUAL_TO => value != threshold,
        _ => false,
    }
}

/// The value a condition takes from its window, when it takes one. A window with no value at all
/// is read as 0, as the no-data policy "Treat As Zero" compares it.
fn window_value(condition: &Map<String, Value>, values: &[f64]) -> Option<WindowValue> {
    let of: &[f64] = if values.is_empty() { &[0.0] } else { values };
    let sum: f64 = of.iter().sum();
    let (name, value) = match metric_aggregation_type(condition)? {
        "Average" => ("average", sum / of.len() as f64),
        "Sum" => ("sum", sum),
        "Maximum Value" => ("maximum", of.iter().copied().reduce(f64::max)?),
        "Minimum Value" => ("minimum", of.iter().copied().reduce(f64::min)?),
        _ => return None,
    };
    value.is_finite().then_some(WindowValue {
        name,
        value,
        samples: values.len(),
    })
}

/// The place of a query or formula among the results of a check, by its name in a formula.
fn slot_of(queries: &[Value], formulas: &[Value], alias: &str) -> Option<usize> {
    let is_named = |config: &Value| {
        let name = alias_data(config, "metricVariable");
        name.is_some_and(|name| name.eq_ignore_ascii_case(alias))
    };
    queries.iter().chain(formulas).position(is_named)
}

/// The variables of a formula, with what each stands for.
fn parts_of(
    check: &Value,
    formula: &str,
    queries: &[Value],
    formulas: &[Value],
) -> Vec<FormulaPart> {
    let mut parts: Vec<FormulaPart> = Vec::new();
    for alias in formula_variables(formula) {
        if parts.iter().any(|part| part.alias == alias) {
            continue;
        }
        let Some(slot) = slot_of(queries, formulas, &alias) else {
            continue;
        };
        let title = |config| alias_data(config, "title");
        let part = match queries.get(slot) {
            Some(query) => {
                let metric = metric_of(query);
                let native = metric.and_then(|metric| native_unit_of(check, metric));
                let legend = alias_data(query, "legendUnit").map(str::to_string);
                let name = metric.or_else(|| title(query)).unwrap_or(&alias);
                (name.to_string(), legend.or(native), filters_of(query))
            }
            None => {
                let Some(formula) = formulas.get(slot - queries.len()) else {
                    continue;
                };
                let name = title(formula).or_else(|| formula_of(formula));
                let unit = alias_data(formula, "legendUnit").map(str::to_string);
                (name.unwrap_or(&alias).to_string(), unit, Map::new())
            }
        };
        let (name, unit, attributes) = part;
        parts.push(FormulaPart {
            alias,
            name,
            unit,
            is_formula: slot >= queries.len(),
            slot,
            attributes,
        });
    }
    parts
}

impl ComparedMetric {
    /// What `condition` compared. `None` for a condition on something else than a metric.
    pub(crate) fn of(read: &ReadMetrics<'_>, condition: &Map<String, Value>) -> Option<Self> {
        if text_of(condition, "checkOn") != extra_check_on::METRIC_VALUE {
            return None;
        }
        let check = read.check;
        let nothing = Value::Null;
        let view = check.get("metricViewConfig").unwrap_or(&nothing);
        let queries = array_at(view, "queryConfigs");
        let formulas = array_at(view, "formulaConfigs");
        let options = condition.get("metricMonitorOptions");
        let alias = option_text(options, "metricAlias");
        // A condition that names no query of the step is about the first one.
        let named = resolve_metric_alias_meta(check, alias);
        let meta = match named.index {
            Some(_) => named,
            None => resolve_metric_alias_meta(check, None),
        };
        let slot = meta.index.unwrap_or(0);
        let config = queries.iter().chain(formulas).nth(slot);
        let formula = config.filter(|_| meta.is_formula).and_then(formula_of);
        let title = config.and_then(|config| alias_data(config, "title"));
        let name = meta.metric_name.as_deref().or(formula).or(title);
        let given = config
            .into_iter()
            .flat_map(|config| [alias_data(config, "legend"), alias_data(config, "title")]);
        let judged_by = unknown_query_of(check, condition).map(|query| query.judged_by);
        let alias = judged_by.as_deref().or(alias).unwrap_or_default();
        let is_more = |name: &&str| !name.eq_ignore_ascii_case(alias);
        let query = config.filter(|_| !meta.is_formula);
        let window = condition.get("evaluateOverTimeOptions");
        let minutes = option_number(window.and_then(|window| window.get("timeValueInMinutes")));

        let mut compared = Self {
            name: name.unwrap_or("Metric").to_string(),
            alias: alias.to_string(),
            title: given.flatten().find(is_more).map(str::to_string),
            unit: meta.legend_unit.clone().or(meta.native_unit.clone()),
            native_unit: meta.native_unit.clone(),
            aggregation: meta.query_aggregation_type.clone(),
            is_formula: meta.is_formula,
            formula: formula.map(str::to_string),
            slot,
            attributes: query.map(filters_of).unwrap_or_default(),
            grouped_by: query.map(keys_grouped_by).unwrap_or_default(),
            window_minutes: minutes.filter(|minutes| *minutes > 0.0),
            parts: formula.map_or_else(Vec::new, |formula| {
                parts_of(check, formula, queries, formulas)
            }),
            threshold: parse_float(condition.get("value")),
            ..Self::default()
        };
        let results = read.results();
        let result = results.get(slot).or(results.first());
        let points = result.map(points_of_result).unwrap_or_default();
        compared.read_window(read, condition, &meta, &points);

        let times_of_parts: Vec<Option<HashMap<i64, f64>>> = compared
            .parts
            .iter()
            .map(|part| {
                let points = points_of_result(results.get(part.slot)?);
                let timed = points
                    .into_iter()
                    .filter_map(|(at, value)| Some((at?, value)));
                Some(timed.collect())
            })
            .collect();
        for sample in &mut compared.breaching {
            let parts = compared.parts.iter().zip(&times_of_parts);
            sample.parts = parts
                .map(|(part, values)| {
                    let values = values.as_ref()?;
                    let value = values.get(&sample.time_ms).copied();
                    // The formula read a query that counted nothing then as 0.
                    value.or_else(|| (!part.is_formula).then_some(0.0))
                })
                .collect();
        }
        Some(compared)
    }

    /// Takes down what the window held, and which of its values are past the threshold.
    fn read_window(
        &mut self,
        read: &ReadMetrics<'_>,
        condition: &Map<String, Value>,
        meta: &MetricAliasMeta,
        points: &[(Option<i64>, f64)],
    ) {
        let filter_type = text_of(condition, "filterType");
        self.samples = points.len();
        let mut points = points.to_vec();
        let is_past_threshold: Vec<bool> = if is_anomaly_filter_type(filter_type) {
            let of_series = read.series.unwrap_or(read.check);
            let normal = NormalOfPoints::of((read.check, of_series), condition, meta);
            let is_out = |time_ms, value| normal.breached_by(time_ms, value).is_some();
            points
                .iter()
                .map(|(time_ms, value)| is_out(*time_ms, *value))
                .collect()
        } else if matches!(
            filter_type,
            extra_filter_type::IS_EMPTY | extra_filter_type::IS_NOT_EMPTY
        ) {
            return;
        } else {
            let compared_in = option_text(condition.get("metricMonitorOptions"), "thresholdUnit");
            let compared_in = compared_in.map(str::to_string).or(self.unit.clone());
            for (_, value) in &mut points {
                *value = convert_metric_unit(*value, self.unit.as_deref(), compared_in.as_deref());
            }
            self.unit = compared_in;
            let finite = || {
                points
                    .iter()
                    .map(|(_, value)| *value)
                    .filter(|v| v.is_finite())
            };
            self.range = finite().reduce(f64::min).zip(finite().reduce(f64::max));
            let Some(threshold) = self.threshold else {
                return;
            };
            if judges_freshness(condition) {
                let arrival = read.arrival(meta.index.unwrap_or(0));
                let judged_on = read_window(read.check).zip(arrival);
                self.lag_ms = judged_on.and_then(|(window, arrival)| notable_lag(window, arrival));
            }
            if is_forecast_filter_type(filter_type) {
                self.forecast = forecast_of(read, condition, meta, threshold, &points);
                return;
            }
            let values: Vec<f64> = points.iter().map(|(_, value)| *value).collect();
            self.window_value = window_value(condition, &values);
            // No value of a sum is past the threshold by itself: what added to it is told.
            let is_sum = self.window_value.is_some_and(|value| value.name == "sum");
            let is_shown = |value: &f64| {
                if is_sum {
                    value.is_finite() && *value != 0.0
                } else {
                    is_past(*value, threshold, filter_type)
                }
            };
            values.iter().map(is_shown).collect()
        };
        let labels: Vec<(String, String)> = read
            .labels()
            .into_iter()
            .flatten()
            .filter_map(|(label, value)| Some((label.clone(), stored_text(value)?)))
            .collect();
        let breaching = points.iter().zip(is_past_threshold);
        self.breaching = breaching
            .filter(|(_, is_past)| *is_past)
            .filter_map(|((time_ms, value), _)| {
                Some(BreachingSample {
                    time_ms: (*time_ms)?,
                    value: *value,
                    labels: labels.clone(),
                    parts: Vec::new(),
                })
            })
            .collect();
        self.breaching.sort_by_key(|sample| sample.time_ms);
    }

    /// The name a value can be read by: a formula has none, whatever its text ends with.
    pub(crate) fn metric(&self) -> Option<&str> {
        (!self.is_formula).then_some(self.name.as_str())
    }

    /// The value the condition judged the series by (`getWorstValue`): where a forecast puts it,
    /// the value of the whole window, or the worst of its values. `None` when it has none.
    pub(crate) fn worst(&self, is_lowest_worst: bool) -> Option<f64> {
        if let Some(forecast) = self.forecast {
            return Some(forecast.projected);
        }
        if let Some(window) = self.window_value {
            return Some(window.value);
        }
        let worse = if is_lowest_worst { f64::min } else { f64::max };
        let breaching = self.breaching.iter().map(|sample| sample.value);
        let of_range = |(lowest, highest)| if is_lowest_worst { lowest } else { highest };
        breaching
            .filter(|value| value.is_finite())
            .reduce(worse)
            .or(self.range.map(of_range))
    }
}

/// A label's or an attribute's value as text; `None` for one that says nothing.
pub(crate) fn stored_text(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) => None,
        Value::String(text) => (!text.is_empty()).then(|| text.clone()),
        other => Some(js_string(other)),
    }
}

/// Where a forecast condition puts the series.
fn forecast_of(
    read: &ReadMetrics<'_>,
    condition: &Map<String, Value>,
    meta: &MetricAliasMeta,
    threshold: f64,
    points: &[(Option<i64>, f64)],
) -> Option<MetricForecast> {
    let slot = meta.index.unwrap_or(0);
    let window = read_window(read.check);
    let newest_of_monitor = window.and_then(|_| {
        let times = read.times.get_or_init(|| every_series_times(read.check));
        monitor_freshness(read.monitor_type, read.check, times, condition, slot)
            .newest_data_point_ms
    });
    let timed: Vec<(i64, f64)> = points
        .iter()
        .filter_map(|(time, value)| Some(((*time)?, *value)))
        .collect();
    let freshness = MonitorFreshness {
        newest_data_point_ms: newest_of_monitor,
        arrival: window.and(read.arrival(slot)),
        ..MonitorFreshness::default()
    };
    let input = forecast_input(condition, threshold, &timed, window, freshness);
    MetricForecast::of(&input)
}
