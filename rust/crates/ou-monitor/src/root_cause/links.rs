//! Where the Dashboard shows more of what a reason is about: the metric as the check read it, and
//! the logs and traces of the same time. The explorers read their addresses back with
//! `MetricExplorerUrl.ts`, `CrossSignalScope.ts` and the grammar of `TelemetrySearchQuery.ts`.

use super::list::codes;
use crate::criteria_types::compared::{stored_text, ComparedMetric};
use crate::criteria_types::monitor_type;
use crate::infra_scoping::{non_empty_str, string_list, ResolvedInfraScope};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::js;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use url::form_urlencoded;

const HOST_NAME: &str = "resource.host.name";
const CONTAINER_RUNTIME: &str = "resource.container.runtime";
const FLEET_NAME: &str = "resource.iot.fleet.name";

/// Attributes that only the metrics of a resource carry, by its type of monitor: a link to its
/// logs and traces cannot keep them, and says so.
fn only_on_metrics(monitor_type: &str) -> &'static [&'static str] {
    match monitor_type {
        monitor_type::DOCKER | monitor_type::PODMAN => {
            &["resource.container.name", "resource.container.image.name"]
        }
        monitor_type::IOT_DEVICE => &["device.id", "iot.device.type"],
        _ => &[],
    }
}

/// The attributes the logs, or the traces, of a resource are found by, each with the one its
/// metrics carry. `None` for a monitor that watches no single resource
/// (`MonitorResourceSignalScope.ts`).
fn carried(monitor_type: &str, signal: Signal) -> Option<&'static [(&'static str, &'static str)]> {
    const HOST: &[(&str, &str)] = &[(HOST_NAME, HOST_NAME)];
    Some(match (monitor_type, signal) {
        // The lines of a systemd unit's journal name it.
        (monitor_type::HOST, Signal::Logs) => &[
            (HOST_NAME, HOST_NAME),
            ("resource.systemd.unit.name", "systemd.unit.name"),
        ],
        (monitor_type::DOCKER | monitor_type::PODMAN, Signal::Logs) => &[
            (HOST_NAME, HOST_NAME),
            (CONTAINER_RUNTIME, CONTAINER_RUNTIME),
        ],
        (monitor_type::HOST | monitor_type::DOCKER | monitor_type::PODMAN, Signal::Traces) => HOST,
        (monitor_type::IOT_DEVICE, _) => &[(FLEET_NAME, FLEET_NAME)],
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Logs,
    Traces,
}

/// What the links of a criteria are made of.
pub(super) struct Links<'a> {
    /// The Dashboard of the project: `https://oneuptime.example.com/dashboard/<project>`.
    pub(super) dashboard: &'a str,
    pub(super) monitor_type: &'a str,
    /// The settings of the monitor's step.
    pub(super) settings: Option<&'a Map<String, Value>>,
    pub(super) queries: &'a [Value],
    pub(super) formulas: &'a [Value],
    /// What the monitor narrowed its queries to.
    pub(super) scope: &'a ResolvedInfraScope,
    /// Its entry in the check, of a check that was judged series by series.
    pub(super) series: Option<&'a Value>,
    pub(super) now: DateTime<Utc>,
}

/// The logs or traces a link opens, and what it had to leave out.
struct SignalScope {
    attributes: BTreeMap<String, String>,
    left_out: Vec<String>,
    /// Whether the link says what it filters by: a PromQL series is shown by labels that have
    /// other names than its attributes.
    is_told: bool,
}

/// A query in the address of the metric explorer (`SerializedMetricQuery`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkedQuery<'a> {
    metric_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    variable: Option<&'a str>,
    attributes: Map<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    service_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aggregation_type: Option<&'a str>,
    /// How the query is grouped and shown. The explorer passes over what it does not know.
    #[serde(flatten)]
    shown: Map<String, Value>,
}

/// A formula in the address of the metric explorer (`SerializedMetricFormula`).
#[derive(Serialize)]
struct LinkedFormula<'a> {
    formula: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    variable: Option<&'a str>,
    #[serde(flatten)]
    shown: Map<String, Value>,
}

fn text_at<'a>(config: &'a Value, pointer: &str) -> Option<&'a str> {
    non_empty_str(config.pointer(pointer))
}

/// How a query or formula is shown, as its form saved it.
fn shown_as(config: &Value) -> Map<String, Value> {
    let is_said = |value: &Value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(true) | Value::Number(_) => true,
    };
    let of = |from: Option<&Value>, keys: &[&str]| -> Map<String, Value> {
        let kept = keys.iter().filter_map(|key| {
            let value = from?.get(*key).filter(|value| is_said(value))?;
            Some(((*key).to_string(), value.clone()))
        });
        kept.collect()
    };
    let alias = of(
        config.get("metricAliasData"),
        &["title", "description", "legend", "legendUnit"],
    );
    let mut shown = of(
        config.get("metricQueryData"),
        &["groupByAttributeKeys", "topN"],
    );
    shown.extend(of(
        Some(config),
        &[
            "chartType",
            "color",
            "colorsByGroup",
            "warningThreshold",
            "criticalThreshold",
            "transformAsRate",
            "overlayWithPreviousQuery",
        ],
    ));
    if !alias.is_empty() {
        shown.insert("alias".to_string(), Value::Object(alias));
    }
    shown
}

/// The one value an attribute's filter asks for, when it asks for one: no address can name
/// several, nor a pattern.
pub(super) fn single_value(filter: &Value) -> Option<String> {
    let value = match filter.get("_type").and_then(Value::as_str) {
        None => filter,
        Some("EqualTo") => filter.get("value")?,
        Some("Includes") => match filter.get("value")?.as_array()?.as_slice() {
            [only] => only,
            _ => return None,
        },
        Some(_) => return None,
    };
    stored_text(value).filter(|value| !value.trim().is_empty())
}

impl Links<'_> {
    /// Links to the metric, and to the logs and traces of the same time.
    pub(super) fn sections_of(&self, compared: &ComparedMetric) -> Vec<MarkdownText> {
        let window = self.window_of(compared);
        let metric = self.metric_address(compared, window).map(|address| {
            let link = [MarkdownArg::Text(&address)];
            FeedMarkdown::template(&["\n\n[Open metric in dashboard](", ")"], &link)
        });
        let signals = [Signal::Logs, Signal::Traces].map(|signal| {
            let scope = self.signal_scope(signal, compared);
            let address = self.signal_address(signal, &scope, window);
            let label = match signal {
                Signal::Logs => "\n\n[Open logs in dashboard](",
                Signal::Traces => "\n\n[Open traces in dashboard](",
            };
            let hint = scope.hint();
            let parts = [MarkdownArg::Text(&address), MarkdownArg::Markdown(&hint)];
            FeedMarkdown::template(&[label, ")", ""], &parts)
        });
        metric.into_iter().chain(signals).collect()
    }

    /// The time around the first value past the threshold, or the last hour.
    fn window_of(&self, compared: &ComparedMetric) -> (DateTime<Utc>, DateTime<Utc>) {
        let first = compared.breaching.first();
        let breached_at = first.and_then(|sample| DateTime::from_timestamp_millis(sample.time_ms));
        match breached_at {
            Some(at) => (at - Duration::minutes(30), at + Duration::minutes(15)),
            None => (self.now - Duration::hours(1), self.now),
        }
    }

    fn address(&self, page: &str, parameters: &[(&str, String)]) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.extend_pairs(parameters);
        format!("{}/{page}?{}", self.dashboard, query.finish())
    }

    /// The services a Metrics monitor reads its queries for.
    fn services(&self) -> Vec<String> {
        let settings = self
            .settings
            .filter(|_| self.monitor_type == monitor_type::METRICS);
        settings.map_or_else(Vec::new, |settings| {
            string_list(settings.get("telemetryServiceIds"))
        })
    }

    /// The PromQL expression of a step that is written in it.
    fn promql(&self) -> Option<&str> {
        let settings = self.settings?;
        let language = settings.get("queryLanguage")?.as_str();
        non_empty_str(settings.get("promQLQuery")).filter(|_| language == Some("PromQL"))
    }

    /// The metric as the check read it: a query with its own filters and those of the monitor. A
    /// formula opens with the queries it is computed from.
    fn metric_address(
        &self,
        compared: &ComparedMetric,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> Option<String> {
        if let Some(expression) = self.promql() {
            return Some(self.address("metrics/promql", &[("query", expression.to_string())]));
        }
        let mut parameters = Vec::new();
        if compared.is_formula {
            // Without what it is computed from its page would be empty.
            if self.formulas.is_empty() {
                return None;
            }
            let queries: Vec<LinkedQuery<'_>> = self
                .queries
                .iter()
                .map(|query| {
                    let own = query.pointer("/metricQueryData/filterData/attributes");
                    LinkedQuery {
                        metric_name: text_at(query, "/metricQueryData/filterData/metricName")
                            .unwrap_or_default(),
                        variable: text_at(query, "/metricAliasData/metricVariable"),
                        attributes: self.read_with(own.and_then(Value::as_object)),
                        service_ids: self.services(),
                        aggregation_type: text_at(
                            query,
                            "/metricQueryData/filterData/aggegationType",
                        ),
                        shown: shown_as(query),
                    }
                })
                .collect();
            let formulas: Vec<LinkedFormula<'_>> = self
                .formulas
                .iter()
                .filter_map(|formula| {
                    Some(LinkedFormula {
                        formula: text_at(formula, "/metricFormulaData/metricFormula")?,
                        variable: text_at(formula, "/metricAliasData/metricVariable"),
                        shown: shown_as(formula),
                    })
                })
                .collect();
            parameters.push(("metricQueries", json!(queries).to_string()));
            parameters.push(("metricFormulas", json!(formulas).to_string()));
        } else {
            let query = LinkedQuery {
                metric_name: &compared.name,
                variable: None,
                attributes: self.read_with(Some(&compared.attributes)),
                service_ids: self.services(),
                aggregation_type: compared.aggregation.as_deref(),
                shown: Map::new(),
            };
            parameters.push(("metricQueries", json!([query]).to_string()));
        }
        parameters.push(("startTime", time_text(start)));
        parameters.push(("endTime", time_text(end)));
        Some(self.address("metrics/view", &parameters))
    }

    /// The filters a query was read with: its own, and what the monitor narrows it to.
    fn read_with(&self, own: Option<&Map<String, Value>>) -> Map<String, Value> {
        let mut filters = own.cloned().unwrap_or_default();
        let added = self.scope.applied_attributes.iter();
        filters.extend(added.map(|(attribute, value)| (attribute.clone(), json!(value))));
        filters
    }

    /// What the logs or traces of the breach are found by.
    fn signal_scope(&self, signal: Signal, compared: &ComparedMetric) -> SignalScope {
        if self.promql().is_some() {
            return self.scope_of_promql_series();
        }
        let labels = self
            .series
            .and_then(|series| series.get("labels")?.as_object());
        let Some(carried) = carried(self.monitor_type, signal) else {
            // The metric's own attributes: those made from spans have the spans' own.
            let filters = [Some(&compared.attributes), labels].into_iter().flatten();
            let attributes = filters
                .flatten()
                .filter_map(|(attribute, value)| Some((attribute.clone(), stored_text(value)?)));
            return SignalScope {
                attributes: attributes.collect(),
                left_out: Vec::new(),
                is_told: false,
            };
        };
        // The later says it better: a label names the one of many that a monitor watches.
        let filters_on = |attribute: &str| {
            let added = self.scope.applied_attributes.get(attribute);
            let filters = [
                compared.attributes.get(attribute).cloned(),
                added.map(|value| json!(value)),
                labels.and_then(|labels| labels.get(attribute)).cloned(),
            ];
            let mut filters = filters.into_iter().flatten();
            filters.rfind(|filter| match filter {
                Value::Null => false,
                Value::String(text) => !text.trim().is_empty(),
                _ => true,
            })
        };
        let mut attributes = BTreeMap::new();
        let mut left_out = Vec::new();
        for (on_metric, on_signal) in carried {
            let Some(filter) = filters_on(on_metric) else {
                continue;
            };
            match single_value(&filter) {
                Some(value) => {
                    attributes.insert((*on_signal).to_string(), value);
                }
                None => left_out.push((*on_metric).to_string()),
            }
        }
        let only_on_metrics = only_on_metrics(self.monitor_type).iter();
        let only_on_metrics = only_on_metrics.filter(|name| filters_on(name).is_some());
        left_out.extend(only_on_metrics.map(|name| (*name).to_string()));
        SignalScope {
            attributes,
            left_out,
            is_told: false,
        }
    }

    /// The attributes that the labels of a PromQL series were made from. A label the expression
    /// made itself is no attribute of anything.
    fn scope_of_promql_series(&self) -> SignalScope {
        let origins = self.series.and_then(|series| series.get("labelAttributes"));
        let known = |key: &str| origins.and_then(|origins| origins.get(key));
        let attributes = known("attributes").and_then(Value::as_object);
        let attributes = attributes
            .into_iter()
            .flatten()
            .filter_map(|(attribute, value)| Some((attribute.clone(), stored_text(value)?)));
        let left_out = known("notCarried").and_then(Value::as_array);
        let left_out = left_out.into_iter().flatten().filter_map(stored_text);
        SignalScope {
            attributes: attributes.collect(),
            left_out: left_out.collect(),
            is_told: true,
        }
    }

    fn signal_address(
        &self,
        signal: Signal,
        scope: &SignalScope,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> String {
        let mut parameters: Vec<(&str, String)> = Vec::new();
        let services = self.services();
        let page = match signal {
            Signal::Logs => {
                let mut filters: Vec<(String, Vec<String>)> = Vec::new();
                if !services.is_empty() {
                    filters.push(("primaryEntityId".to_string(), services));
                }
                filters.extend(scope.attributes.iter().map(|(attribute, value)| {
                    (format!("attributes.{attribute}"), vec![search_token(value)])
                }));
                if !filters.is_empty() {
                    parameters.push(("filters", json!(filters).to_string()));
                }
                "logs"
            }
            Signal::Traces => {
                let mut filters: Vec<(String, String)> = services
                    .into_iter()
                    .map(|service| ("primaryEntityId".to_string(), service))
                    .collect();
                let mut search: Vec<String> = Vec::new();
                for (attribute, value) in &scope.attributes {
                    let token = search_token(value);
                    if fits_search(attribute, value) {
                        search.push(format!("@{attribute}:{token}"));
                    } else {
                        filters.push((format!("attributes.{attribute}"), token));
                    }
                }
                if !search.is_empty() {
                    parameters.push(("search", search.join(" ")));
                }
                if !filters.is_empty() {
                    parameters.push(("filters", json!(filters).to_string()));
                }
                "traces"
            }
        };
        parameters.push(("range", "Custom".to_string()));
        parameters.push(("start", time_text(start)));
        parameters.push(("end", time_text(end)));
        self.address(page, &parameters)
    }
}

impl SignalScope {
    /// What a link says after it: what it could not keep, and what it filters by when the reader
    /// knows that by another name.
    fn hint(&self) -> MarkdownText {
        if !self.is_told {
            if self.left_out.is_empty() {
                return MarkdownText::default();
            }
            let left_out: Vec<MarkdownArg<'_>> =
                self.left_out.iter().map(MarkdownArg::from).collect();
            return partially_kept(&FeedMarkdown::join(&left_out, ", "));
        }
        let left_out = codes(self.left_out.iter().map(String::as_str));
        if self.attributes.is_empty() {
            return if self.left_out.is_empty() {
                MarkdownText::default()
            } else {
                partially_kept(&left_out)
            };
        }
        let filters: Vec<MarkdownText> = self
            .attributes
            .iter()
            .map(|(attribute, value)| {
                let parts = [FeedMarkdown::code(attribute), FeedMarkdown::code(value)];
                let parts = [&parts[0], &parts[1]].map(MarkdownArg::Markdown);
                FeedMarkdown::template(&["", " = ", ""], &parts)
            })
            .collect();
        let filters: Vec<MarkdownArg<'_>> = filters.iter().map(MarkdownArg::Markdown).collect();
        let filters = FeedMarkdown::join(&filters, ", ");
        let filters = MarkdownArg::Markdown(&filters);
        if self.left_out.is_empty() {
            return FeedMarkdown::template(&[" _(scoped by ", ")_"], &[filters]);
        }
        FeedMarkdown::template(
            &[" _(scoped by ", "; not applied: ", ")_"],
            &[filters, MarkdownArg::Markdown(&left_out)],
        )
    }
}

fn partially_kept(left_out: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(
        &[" _(scope partially carried — not applied: ", ")_"],
        &[MarkdownArg::Markdown(left_out)],
    )
}

fn time_text(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Whether a filter can stand in the text of the traces search. One whose name ends early there
/// cannot, nor a value with a percent sign, which that page decodes twice.
fn fits_search(attribute: &str, value: &str) -> bool {
    let ends_early = |c: char| js::is_whitespace(c) || matches!(c, '"' | ':');
    !attribute.starts_with(['@', '-']) && !attribute.contains(ends_early) && !value.contains('%')
}

/// A value as the search of the explorers reads it back, character for character
/// (`buildSearchTokenValue`).
fn search_token(value: &str) -> String {
    let mut token = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '\\' | '*' | '?' | '"') {
            token.push('\\');
        }
        token.push(character);
    }
    let is_on_one_line = !token.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    let is_in_brackets = |open: char, close: char| {
        token.len() > 1 && token.starts_with(open) && token.ends_with(close)
    };
    let is_list = is_on_one_line && (is_in_brackets('(', ')') || is_in_brackets('[', ']'));
    if is_list || token.starts_with(['-', '~', '!', '<', '>']) {
        token.insert(0, '\\');
    }
    let ends_elsewhere =
        token.contains(js::is_whitespace) || leaves_bracket_open(&token) || token.ends_with(':');
    if ends_elsewhere {
        format!("\"{token}\"")
    } else {
        token
    }
}

/// Whether a bracket of the token is still open at its end. The search counts them to find where
/// a list ends.
fn leaves_bracket_open(token: &str) -> bool {
    let mut open = 0_usize;
    let mut characters = token.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                characters.next();
            }
            '(' | '[' => open += 1,
            ')' | ']' => open = open.saturating_sub(1),
            _ => {}
        }
    }
    open > 0
}
