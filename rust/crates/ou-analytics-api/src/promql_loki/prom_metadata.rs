//! What a project's metrics are called, which labels they have and what describes them:
//! `/series`, `/labels`, `/label/{name}/values` and `/metadata` of the Prometheus HTTP API
//! (Node's `PromQLMetricCatalog.ts` and `PrometheusHttpApi.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use ou_db_ch::{granules_with_any_attribute_key, ParamOptions, Statement};
use serde_json::{json, Value};

use super::matcher_sql::{
    keys_of_labels, keys_of_single_value, single_value_of_label, values_of_keys,
};
use super::metric_catalog::{
    found_in_time, held_metrics, listed_metrics, stored_metrics, HeldMetric,
};
use super::metric_names::{
    is_ignored_attribute, is_label_of_ignored_attribute, prometheus_family_name,
    prometheus_series_names, to_prometheus_unit, to_promql_label_name, LabelMap, StoredMetric,
    METRIC_NAME_LABEL,
};
use super::metric_sql::{Measurements, MetricSource, ReadWindow, Reading};
use super::prom_http::{
    authorize_counted_reader, list_success, parse_prom_time_ms, prom_error,
    prom_eval_error_response, MultiParams,
};
use super::{
    AnalyticsApiState, CompatibleQueryApi, PromEvalError, RequestCaller, TelemetryServiceFilter,
    VectorSelector,
};
use crate::kept_lists::{list_budget, whole_list, FoundList, Keep, SortedBy, PROJECT_LIST};
use crate::scope::CallerContext;

/// The most answers one request gets (`PROMETHEUS_METADATA_LIMIT`).
const METADATA_LIMIT: usize = 10_000;

/// How far back a request that names no start looks (`PROMETHEUS_DEFAULT_METADATA_WINDOW_MS`).
const DEFAULT_WINDOW_MS: i64 = 3_600_000;

/// The labels every metric can have besides its attributes.
const STRUCTURAL_LABELS: [&str; 5] = [METRIC_NAME_LABEL, "instance", "job", "le", "quantile"];

/// How many answers a request wants: 0 is as many as there are, and none gets more than
/// [`METADATA_LIMIT`].
fn read_limit(params: &MultiParams) -> Result<usize, PromEvalError> {
    let Some(text) = params.get("limit").map(|limit| limit.trim()) else {
        return Ok(METADATA_LIMIT);
    };
    if text.is_empty() {
        return Ok(METADATA_LIMIT);
    }
    match text.parse::<f64>() {
        // A fraction is cut off.
        Ok(limit) if limit.is_finite() && limit >= 0.0 => Ok(match limit as usize {
            0 => METADATA_LIMIT,
            limit => limit.min(METADATA_LIMIT),
        }),
        _ => Err(PromEvalError::BadData(
            "The limit parameter must be a whole number.".to_string(),
        )),
    }
}

/// The time a request names, by default the last hour.
fn read_window(params: &MultiParams) -> Result<ReadWindow, PromEvalError> {
    let time = |name: &str, default_ms: i64| {
        parse_prom_time_ms(params.get(name), default_ms).map_err(PromEvalError::BadData)
    };
    let end_ms = time("end", Utc::now().timestamp_millis())?;
    let start_ms = time("start", end_ms.saturating_sub(DEFAULT_WINDOW_MS))?;
    if start_ms > end_ms {
        return Err(PromEvalError::BadData(
            "The start parameter is after the end parameter.".to_string(),
        ));
    }
    Ok(ReadWindow { start_ms, end_ms })
}

/// What a request asks for: the series it is about, when they had points, and how many answers.
#[derive(Debug)]
struct Asked {
    selectors: Vec<VectorSelector>,
    window: ReadWindow,
    limit: usize,
}

impl Asked {
    fn of(params: &MultiParams) -> Result<Self, PromEvalError> {
        Ok(Self {
            selectors: params.match_selectors().map_err(PromEvalError::BadData)?,
            limit: read_limit(params)?,
            window: read_window(params)?,
        })
    }
}

/// Who reads a project's metrics, and which of them.
struct Reader<'a> {
    state: &'a AnalyticsApiState,
    caller: CallerContext,
    project_id: String,
    filter: TelemetryServiceFilter,
}

impl<'a> Reader<'a> {
    async fn of(
        state: &'a AnalyticsApiState,
        headers: &RequestCaller,
    ) -> Result<Reader<'a>, Response> {
        let (caller, project_id, filter) =
            authorize_counted_reader(state, headers, CompatibleQueryApi::Prometheus).await?;
        Ok(Reader {
            state,
            caller,
            project_id,
            filter,
        })
    }

    fn source(&self) -> MetricSource<'_> {
        MetricSource {
            store: self.state.into(),
            project_id: &self.project_id,
            service_filter: &self.filter,
            origins: None,
        }
    }

    /// What `answers_of` takes of the labels of each series the selectors pick, sorted, no more
    /// than were asked for. Refused if there may be answers that were not reached.
    async fn answers<A: Ord, I: IntoIterator<Item = A>>(
        &self,
        asked: &Asked,
        reading: Reading<'_>,
        answers_of: impl Fn(LabelMap) -> I,
    ) -> Result<Vec<A>, PromEvalError> {
        let source = self.source();
        let mut answers = BTreeSet::new();
        let mut is_complete = true;
        for selector in &asked.selectors {
            // The window is the request's own: an offset moves no metadata.
            let selected = source.select(selector, asked.window, reading).await?;
            is_complete &= selected.is_complete;
            for series in selected.series {
                answers.extend(answers_of(series.labels));
            }
        }
        if !is_complete && answers.len() < asked.limit {
            return Err(PromEvalError::Execution(
                "match[] selects more series than one request can list. Add label matchers or \
                 shorten the time range."
                    .to_string(),
            ));
        }
        Ok(answers.into_iter().take(asked.limit).collect())
    }

    /// A list kept of the text column `answer` of both tables, sorted, as far as `of_points` and
    /// `of_measurements` answer it.
    async fn kept_answers(
        &self,
        keep: Keep,
        question: &Value,
        of_points: impl FnOnce() -> Statement,
        of_measurements: impl FnOnce() -> Statement,
    ) -> Result<FoundList<String>, PromEvalError> {
        let read = || async {
            let client = &self.state.client;
            let (points, measurements) = (of_points(), of_measurements());
            let (budget, whole) = (list_budget(PROJECT_LIST), whole_list());
            let (points, measurements) = tokio::try_join!(
                client.query_statement_within_budget(&points, &budget),
                client.query_statement_within_budget(&measurements, &whole)
            )?;
            let answers = |rows| {
                FoundList::of(rows, METADATA_LIMIT, |row| {
                    let answer = row.get("answer").and_then(Value::as_str);
                    let answer = answer.filter(|answer| !answer.is_empty());
                    answer.map(ToString::to_string)
                })
            };
            let mut answers = answers(&points).and(answers(&measurements));
            answers.entries.sort_unstable();
            answers.entries.dedup();
            Ok(answers)
        };
        let list = self
            .state
            .lists
            .list(keep, &self.project_id, question, read);
        Ok(list.await?)
    }

    /// What a kept list of `window` is a list of, for the caller.
    fn question(&self, list: &str, window: ReadWindow) -> Value {
        json!({
            "list": list,
            "window": [window.start_ms, window.end_ms],
            "scope": self.filter.cache_key(),
        })
    }

    /// The attributes the caller's metrics have.
    async fn attributes(&self, window: ReadWindow) -> Result<FoundList<String>, PromEvalError> {
        let window = window.widened(Keep::Names);
        let source = self.source();
        let end = format!(" ORDER BY answer LIMIT {METADATA_LIMIT}");
        let of_points = || {
            let mut points = Statement::from_sql(
                "SELECT arrayJoin(groupUniqArrayArray(attributeKeys)) AS answer FROM ",
            );
            window.append_newest_first(&mut points, SortedBy::MetricName, |points, part, _| {
                points.push_sql("SELECT attributeKeys FROM ");
                source.append_points(points, part);
            });
            points.push_sql(&end);
            points
        };
        let of_measurements = || {
            let mut latest = Statement::from_sql(
                "SELECT arrayJoin(groupUniqArrayArray(mapKeys(latestAttributes))) AS answer FROM ",
            );
            source.append_latest_points(&mut latest, window, Measurements::AllBut(&[]));
            latest.push_sql(&end);
            latest
        };
        let question = self.question("metric attributes", window);
        self.kept_answers(Keep::Names, &question, of_points, of_measurements)
            .await
    }

    /// The labels the caller's metrics have.
    async fn label_names(&self, window: ReadWindow) -> Result<FoundList<String>, PromEvalError> {
        let attributes = self.attributes(window).await?;
        let names: BTreeSet<String> = attributes
            .entries
            .iter()
            .filter(|key| !is_ignored_attribute(key))
            .map(|key| to_promql_label_name(key))
            .chain(STRUCTURAL_LABELS.map(ToString::to_string))
            .collect();
        Ok(FoundList {
            entries: names.into_iter().collect(),
            ..attributes
        })
    }

    /// The values one label has among the caller's metrics, their name aside.
    ///
    /// `le` and `quantile` are read like any other: a histogram's and a summary's are made of
    /// their points, but a classic histogram or summary sent as its series (Prometheus remote
    /// write) has them as attributes.
    async fn label_values(
        &self,
        label: &str,
        window: ReadWindow,
    ) -> Result<FoundList<String>, PromEvalError> {
        if is_label_of_ignored_attribute(label) {
            return Ok(FoundList {
                entries: Vec::new(),
                is_complete: true,
            });
        }
        // Where it is known which attributes make the label, the points without them are not read.
        let keys = match keys_of_single_value(label) {
            Some(keys) => keys,
            None => {
                let mut keys = self.attributes(window).await?.entries;
                keys.retain(|key| to_promql_label_name(key) == label);
                keys
            }
        };
        let window = window.widened(Keep::Values);
        let source = self.source();
        let append_value = |stmt: &mut Statement, attributes: &str| {
            stmt.push_sql("SELECT DISTINCT ");
            if let Some(value) = single_value_of_label(label, attributes) {
                stmt.append(&value);
            } else if keys.is_empty() {
                stmt.push_sql("arrayJoin(mapValues(mapFilter((k, v) -> match(k, ");
                let pattern = keys_of_labels(std::iter::once(label));
                stmt.push_regex_param(&pattern, ParamOptions::plain());
                stmt.push_sql(&format!("), {attributes})))"));
            } else {
                stmt.append(&values_of_keys(&keys, attributes));
            }
            stmt.push_sql(" AS answer FROM ");
        };
        let end = format!(" ORDER BY answer LIMIT {METADATA_LIMIT}");
        let of_points = || {
            let mut points = Statement::from_sql("SELECT DISTINCT answer FROM ");
            window.append_newest_first(&mut points, SortedBy::MetricName, |points, part, _| {
                append_value(points, "attributes");
                source.append_points(points, part);
                if !keys.is_empty() {
                    points.push_sql(" AND ");
                    points.append(&granules_with_any_attribute_key(&keys));
                }
            });
            points.push_sql(" WHERE answer != ''");
            points.push_sql(&end);
            points
        };
        let of_measurements = || {
            let mut latest = Statement::new();
            append_value(&mut latest, "latestAttributes");
            source.append_latest_points(&mut latest, window, Measurements::AllBut(&[]));
            latest.push_sql(&end);
            latest
        };
        let mut question = self.question("metric label values", window);
        question["label"] = json!(label);
        self.kept_answers(Keep::Values, &question, of_points, of_measurements)
            .await
    }

    /// The names of the caller's metrics, one for each series: of those the catalogue lists for
    /// them, and of those with points in the window that it does not.
    async fn metric_names(&self, window: ReadWindow) -> Result<FoundList<String>, PromEvalError> {
        let metrics = self.described_metrics(window).await?;
        let names: BTreeSet<String> = metrics
            .entries
            .iter()
            .flat_map(|metric| prometheus_series_names(&metric.stored, metric.named_point_type()))
            .collect();
        Ok(FoundList {
            entries: names.into_iter().collect(),
            is_complete: metrics.is_complete,
        })
    }

    /// The metrics the caller may see, with what is known of each: once for each type of point
    /// that `window` holds, and once where it holds none.
    async fn described_metrics(
        &self,
        window: ReadWindow,
    ) -> Result<FoundList<DescribedMetric>, PromEvalError> {
        let listed = listed_metrics(self.state, &self.caller, &self.project_id).await?;
        let stored = stored_metrics(self.state.into(), &self.project_id).await?;
        let held = held_metrics(&self.source(), window, &[]).await;
        let held = found_in_time(held, !listed.is_empty())?;

        let declared: HashMap<&str, &StoredMetric> = stored
            .iter()
            .map(|metric| (metric.name.as_str(), metric))
            .collect();
        let help: HashMap<&str, &str> = listed
            .iter()
            .map(|metric| (metric.name.as_str(), metric.description.as_str()))
            .collect();
        let held_names: BTreeSet<&str> = held
            .entries
            .iter()
            .map(|metric| metric.name.as_str())
            .collect();
        let described = |metric: &HeldMetric| {
            let name = metric.name.as_str();
            // Its unit is part of its name, whoever reads its points.
            let stored = declared.get(name).map_or_else(
                || StoredMetric {
                    is_monotonic: metric.is_counter(),
                    ..StoredMetric::named(name)
                },
                |declared| (*declared).clone(),
            );
            DescribedMetric {
                is_counter: stored.is_monotonic || metric.is_counter(),
                stored,
                help: help.get(name).copied().unwrap_or_default().to_string(),
                point_type: metric.point_type.clone(),
            }
        };
        let mut metrics: Vec<DescribedMetric> = held.entries.iter().map(described).collect();
        metrics.extend(
            listed
                .iter()
                .filter(|metric| !held_names.contains(metric.name.as_str()))
                .map(|metric| DescribedMetric {
                    stored: metric.stored(),
                    is_counter: metric.is_monotonic == Some(true),
                    help: metric.description.clone(),
                    point_type: None,
                }),
        );
        Ok(FoundList {
            entries: metrics,
            is_complete: held.is_complete,
        })
    }
}

/// A metric, and what its exporter and its points say of it.
struct DescribedMetric {
    /// As its names are made of it.
    stored: StoredMetric,
    is_counter: bool,
    help: String,
    /// None where nothing says.
    point_type: Option<String>,
}

impl DescribedMetric {
    /// The point type its names depend on: a histogram's or a summary's series have their own.
    /// Any other metric is named by whether it only goes up, as a selector's pattern reads it.
    fn named_point_type(&self) -> Option<&str> {
        self.point_type
            .as_deref()
            .filter(|kind| matches!(*kind, "Histogram" | "ExponentialHistogram" | "Summary"))
    }

    /// Its type, as Prometheus calls it.
    fn prometheus_type(&self) -> &'static str {
        match self.point_type.as_deref() {
            Some("Histogram" | "ExponentialHistogram") => "histogram",
            Some("Summary") => "summary",
            _ if self.is_counter => "counter",
            Some(_) => "gauge",
            None => "unknown",
        }
    }
}

/// A list in the API's shape, told whether it is complete, or its refusal.
fn answered(answer: Result<(Value, bool), PromEvalError>) -> Response {
    answer.map_or_else(prom_eval_error_response, |(data, is_complete)| {
        list_success(data, is_complete)
    })
}

/// The first `limit` entries of a list, as [`answered`] takes them.
fn first_of(list: FoundList<String>, limit: usize) -> (Value, bool) {
    let entries: Vec<String> = list.entries.into_iter().take(limit).collect();
    (json!(entries), list.is_complete)
}

/// `/series`: the label sets of the series `match[]` selects.
pub(super) async fn prom_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let reader = match Reader::of(&state, &headers).await {
        Ok(reader) => reader,
        Err(refusal) => return refusal,
    };
    let asked = match Asked::of(&params) {
        Ok(asked) => asked,
        Err(error) => return prom_eval_error_response(error),
    };
    if asked.selectors.is_empty() {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "Send at least one match[] selector, such as match[]=up{job=\"api\"}.",
        );
    }
    let series = reader
        .answers(&asked, Reading::LabelSets, |labels| [labels])
        .await;
    answered(series.map(|series| (json!(series), true)))
}

/// `/labels`: the label names of the series `match[]` selects, or of every metric.
pub(super) async fn prom_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let reader = match Reader::of(&state, &headers).await {
        Ok(reader) => reader,
        Err(refusal) => return refusal,
    };
    let names = async {
        let asked = Asked::of(&params)?;
        if !asked.selectors.is_empty() {
            let names = reader.answers(&asked, Reading::LabelNames, LabelMap::into_keys);
            return Ok((json!(names.await?), true));
        }
        Ok(first_of(
            reader.label_names(asked.window).await?,
            asked.limit,
        ))
    };
    answered(names.await)
}

/// `/label/{name}/values`: one label's values among the series `match[]` selects, or among every
/// metric.
pub(super) async fn prom_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &Bytes::new());
    let reader = match Reader::of(&state, &headers).await {
        Ok(reader) => reader,
        Err(refusal) => return refusal,
    };
    // It may be written as the attribute's own key.
    let label = to_promql_label_name(&label);
    let values = async {
        let asked = Asked::of(&params)?;
        if !asked.selectors.is_empty() {
            let values = reader.answers(&asked, Reading::LabelValues(&label), |mut labels| {
                labels.remove(&label)
            });
            return Ok((json!(values.await?), true));
        }
        let values = if label == METRIC_NAME_LABEL {
            reader.metric_names(asked.window).await?
        } else {
            reader.label_values(&label, asked.window).await?
        };
        Ok(first_of(values, asked.limit))
    };
    answered(values.await)
}

/// `/metadata`: each metric's type, help and unit, under the name Prometheus gives the metric. A
/// histogram's and a summary's series share the entry of the name they add their endings to.
pub(super) async fn prom_metadata(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &Bytes::new());
    let reader = match Reader::of(&state, &headers).await {
        Ok(reader) => reader,
        Err(refusal) => return refusal,
    };
    let metadata = async {
        let limit = read_limit(&params)?;
        let wanted = params.get("metric").filter(|metric| !metric.is_empty());
        let now_ms = Utc::now().timestamp_millis();
        let window = ReadWindow {
            start_ms: now_ms - DEFAULT_WINDOW_MS,
            end_ms: now_ms,
        };
        let metrics = reader.described_metrics(window).await?;
        let mut families: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for metric in metrics.entries {
            let family = prometheus_family_name(&metric.stored, metric.named_point_type());
            if family.is_empty() || wanted.is_some_and(|wanted| *wanted != family) {
                continue;
            }
            let entry = json!({
                "type": metric.prometheus_type(),
                "help": metric.help,
                "unit": to_prometheus_unit(&metric.stored.unit),
            });
            let entries = families.entry(family).or_default();
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        let families: BTreeMap<_, _> = families.into_iter().take(limit).collect();
        Ok((json!(families), metrics.is_complete))
    };
    answered(metadata.await)
}
