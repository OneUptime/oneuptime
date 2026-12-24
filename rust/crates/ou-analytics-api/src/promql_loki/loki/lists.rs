//! What Grafana offers to choose from among a project's logs: `/labels`, `/label/{name}/values`
//! and `/series` of Loki's HTTP API (`LokiAPI.ts`, `LogQLClickhouseSource.ts`).

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::Response;
use chrono::Utc;
use ou_db_ch::{granules_with_any_attribute_key, ParamOptions, Statement};
use serde::Serialize;
use serde_json::{json, Value};

use super::http::{authorize_loki_caller, loki_eval_error_response, parse_loki_bounds};
use super::labels::{
    append_logql_matcher_sql, label_name_of_attribute, label_of_key_sql, logql_labels_of,
    row_severity_number, DETECTED_LEVEL_SQL, LOGQL_DETECTED_LEVEL_LABEL,
};
use super::parser::{parse_logql_within, LogQLAst, RichLogSelector};
use super::source::{LogRange, LogSource};
use crate::caller::RequestCaller;
use crate::kept_lists::{list_budget, FoundList, Keep, ReadWindow, SortedBy, PROJECT_LIST};
use crate::promql_loki::matcher_sql::values_of_keys;
use crate::promql_loki::prom_http::{list_success, MultiParams};
use crate::promql_loki::{LabelMap, PromEvalError, QueryPatterns};
use crate::scope::TelemetryServiceFilter;
use crate::AnalyticsApiState;

/// The most labels, or values of one, that are answered (`LOKI_METADATA_LIMIT`).
const LIST_LIMIT: usize = 10_000;

/// The most streams that are answered (`LOKI_SERIES_LIMIT`).
const SERIES_LIMIT: usize = 1_000;

/// The most different logs those are made of: logs that differ in how their level is written are
/// one stream's.
const SERIES_LOGS_LIMIT: usize = 4 * SERIES_LIMIT;

/// Who asks for a list, and of which time.
struct Lists<'a> {
    state: &'a AnalyticsApiState,
    project_id: String,
    service_filter: TelemetryServiceFilter,
    params: &'a MultiParams,
}

/// The logs a part of a window holds.
fn range_of(window: ReadWindow) -> LogRange {
    let ns = |ms: i64| i128::from(ms) * 1_000_000;
    LogRange::Lines(ns(window.start_ms), ns(window.end_ms))
}

impl<'a> Lists<'a> {
    async fn of(
        state: &'a AnalyticsApiState,
        headers: &RequestCaller,
        params: &'a MultiParams,
    ) -> Result<Lists<'a>, Response> {
        let (project_id, service_filter) = authorize_loki_caller(state, headers).await?;
        Ok(Lists {
            state,
            project_id,
            service_filter,
            params,
        })
    }

    fn source(&self) -> LogSource<'_> {
        LogSource {
            state: self.state,
            project_id: &self.project_id,
            service_filter: &self.service_filter,
        }
    }

    /// The time the request asks about.
    fn window(&self) -> Result<ReadWindow, PromEvalError> {
        let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
        let (start_ns, end_ns) =
            parse_loki_bounds(self.params, now_ns).map_err(PromEvalError::BadData)?;
        let ms = |ns: i128| i64::try_from(ns / 1_000_000).unwrap_or(i64::MAX);
        Ok(ReadWindow {
            start_ms: ms(start_ns),
            end_ms: ms(end_ns.saturating_add(999_999)),
        })
    }

    /// The logs the list is made of, and the query that picks them: every log without one.
    fn selector(&self) -> Result<(RichLogSelector, &str), PromEvalError> {
        let query = self.params.get("query").map_or("", |query| query.trim());
        if query.is_empty() {
            return Ok((RichLogSelector::default(), query));
        }
        Ok((selector_of(query, &mut QueryPatterns::default())?, query))
    }

    /// The list that `statement` answers in its column `column`, or the one kept of it.
    async fn kept(
        &self,
        keep: Keep,
        question: &Value,
        column: &str,
        statement: impl FnOnce() -> Statement,
    ) -> Result<FoundList<String>, PromEvalError> {
        let read = || async {
            let budget = list_budget(PROJECT_LIST);
            let client = &self.state.client;
            let found = client
                .query_statement_within_budget(&statement(), &budget)
                .await?;
            Ok(FoundList::of(&found, LIST_LIMIT, |row| {
                let text = row.get(column)?.as_str()?;
                (!text.is_empty()).then(|| text.to_string())
            }))
        };
        let list = self
            .state
            .lists
            .list(keep, &self.project_id, question, read);
        Ok(list.await?)
    }

    /// What a kept list is a list of, for the caller: of the logs of `window` that `query` picks.
    fn question(&self, list: &str, window: ReadWindow, query: &str) -> Value {
        json!({
            "list": list,
            "window": [window.start_ms, window.end_ms],
            "query": query,
            "scope": self.service_filter.cache_key(),
        })
    }

    /// The attributes those logs have.
    async fn attributes(
        &self,
        window: ReadWindow,
        (selector, query): (&RichLogSelector, &str),
    ) -> Result<FoundList<String>, PromEvalError> {
        let window = window.widened(Keep::Names);
        let source = self.source();
        let statement = || {
            let mut stmt = Statement::from_sql(
                "SELECT arrayJoin(groupUniqArrayArray(attributeKeys)) AS label FROM ",
            );
            window.append_newest_first(&mut stmt, SortedBy::Time, |stmt, part, _| {
                stmt.push_sql("SELECT attributeKeys FROM ");
                source.append_logs(stmt, selector, range_of(part));
            });
            stmt.push_sql(&format!(" ORDER BY label LIMIT {LIST_LIMIT}"));
            stmt
        };
        let question = self.question("log attributes", window, query);
        self.kept(Keep::Names, &question, "label", statement).await
    }

    /// The labels those logs have.
    async fn labels(&self) -> Result<FoundList<String>, PromEvalError> {
        let window = self.window()?;
        let (selector, query) = self.selector()?;
        let attributes = self.attributes(window, (&selector, query)).await?;
        let mut names: BTreeSet<String> = attributes
            .entries
            .iter()
            .map(|key| label_name_of_attribute(key))
            .filter(|label| !label.is_empty())
            .collect();
        names.insert(LOGQL_DETECTED_LEVEL_LABEL.to_string());
        Ok(FoundList {
            entries: names.into_iter().collect(),
            ..attributes
        })
    }

    /// The values one label has among those logs: of its attributes, a log's own and its
    /// resource's, or the levels there are.
    async fn values(&self, label: &str) -> Result<FoundList<String>, PromEvalError> {
        let window = self.window()?;
        let (selector, query) = self.selector()?;
        // Where it is known which attributes make the label, the logs without them are not read.
        let mut keys = Vec::new();
        if label != LOGQL_DETECTED_LEVEL_LABEL {
            let every_log = (&RichLogSelector::default(), "");
            keys = self.attributes(window, every_log).await?.entries;
            keys.retain(|key| label_name_of_attribute(key) == label);
        }
        let window = window.widened(Keep::Values);
        let source = self.source();
        let statement = || {
            let mut stmt = Statement::from_sql("SELECT DISTINCT val FROM ");
            window.append_newest_first(&mut stmt, SortedBy::Time, |stmt, part, _| {
                stmt.push_sql("SELECT DISTINCT ");
                if label == LOGQL_DETECTED_LEVEL_LABEL {
                    stmt.push_sql(DETECTED_LEVEL_SQL);
                } else if keys.is_empty() {
                    let label_of_key = label_of_key_sql("k");
                    stmt.push_sql(&format!(
                        "arrayJoin(arrayFilter((v, k) -> {label_of_key} = "
                    ));
                    stmt.push_text_param(label, ParamOptions::plain());
                    stmt.push_sql(", mapValues(attributes), mapKeys(attributes)))");
                } else {
                    stmt.append(&values_of_keys(&keys, "attributes"));
                }
                stmt.push_sql(" AS val FROM ");
                source.append_logs(stmt, &selector, range_of(part));
                if !keys.is_empty() {
                    stmt.push_sql(" AND ");
                    stmt.append(&granules_with_any_attribute_key(&keys));
                }
            });
            stmt.push_sql(&format!(" WHERE val != '' ORDER BY val LIMIT {LIST_LIMIT}"));
            stmt
        };
        let mut question = self.question("log label values", window, query);
        question["label"] = json!(label);
        self.kept(Keep::Values, &question, "val", statement).await
    }

    /// The streams the selectors in `match[]` pick, or all without one.
    async fn series(&self) -> Result<FoundList<LabelMap>, PromEvalError> {
        let window = self.window()?.widened(Keep::Values);
        let asked: BTreeSet<&String> = self.params.match_raw().iter().collect();
        let mut patterns = QueryPatterns::default();
        let selectors = asked.iter().map(|query| selector_of(query, &mut patterns));
        let selectors = selectors.collect::<Result<Vec<_>, _>>()?;
        let source = self.source();
        let read = || async {
            let every_log = RichLogSelector::default();
            // Sorted, so what ClickHouse says of the read is of all of it.
            let mut stmt = Statement::from_sql(
                "SELECT severityText, severityNumber, attributes FROM \
                 (SELECT DISTINCT severityText, severityNumber, attributes FROM ",
            );
            window.append_newest_first(&mut stmt, SortedBy::Time, |stmt, part, _| {
                stmt.push_sql("SELECT severityText, severityNumber, attributes FROM ");
                source.append_logs(stmt, &every_log, range_of(part));
                append_any_of(stmt, &selectors);
            });
            stmt.push_sql(&format!(
                " LIMIT {SERIES_LOGS_LIMIT}) ORDER BY severityNumber"
            ));
            let budget = list_budget(PROJECT_LIST);
            let client = &self.state.client;
            let found = client.query_statement_within_budget(&stmt, &budget).await?;
            let mut series = FoundList::of(&found, SERIES_LOGS_LIMIT, |row| {
                let labels = logql_labels_of(
                    row.get("attributes").and_then(Value::as_object),
                    row_severity_number(row),
                    row.get("severityText").and_then(Value::as_str),
                );
                let is_asked = |selector: &RichLogSelector| selector.stream.accepts(&labels);
                let is_wanted = selectors.is_empty() || selectors.iter().any(is_asked);
                is_wanted.then_some(labels)
            });
            series.entries.sort_unstable();
            series.entries.dedup();
            series.is_complete &= series.entries.len() <= SERIES_LIMIT;
            series.entries.truncate(SERIES_LIMIT);
            Ok(series)
        };
        let mut question = self.question("log streams", window, "");
        question["match"] = json!(asked);
        let lists = &self.state.lists;
        let list = lists.list(Keep::Values, &self.project_id, &question, read);
        Ok(list.await?)
    }
}

/// The logs a list is asked of, such as `{service_name="api"}`.
fn selector_of(
    query: &str,
    patterns: &mut QueryPatterns,
) -> Result<RichLogSelector, PromEvalError> {
    match parse_logql_within(query, patterns).map_err(PromEvalError::BadData)? {
        LogQLAst::Logs(selector) => Ok(selector),
        LogQLAst::Metric(_) => Err(PromEvalError::BadData(
            "selector must be a valid LogQL stream selector".to_string(),
        )),
    }
}

/// Adds that a log is of one of the streams that `selectors` pick, unless there are none.
fn append_any_of(stmt: &mut Statement, selectors: &[RichLogSelector]) {
    for (place, selector) in selectors.iter().enumerate() {
        stmt.push_sql(if place == 0 { " AND (" } else { " OR " });
        stmt.push_sql("(1 = 1");
        for matcher in &selector.stream.matchers {
            append_logql_matcher_sql(stmt, matcher);
        }
        stmt.push_sql(")");
    }
    if !selectors.is_empty() {
        stmt.push_sql(")");
    }
}

/// A list as Loki answers it, or its refusal.
fn answered<T: Serialize>(list: Result<FoundList<T>, PromEvalError>) -> Response {
    list.map_or_else(loki_eval_error_response, |list| {
        list_success(json!(list.entries), list.is_complete)
    })
}

pub(in crate::promql_loki) async fn loki_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    match Lists::of(&state, &headers, &params).await {
        Ok(lists) => answered(lists.labels().await),
        Err(refusal) => refusal,
    }
}

pub(in crate::promql_loki) async fn loki_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &Bytes::new());
    match Lists::of(&state, &headers, &params).await {
        // It may be written as the attribute's own key.
        Ok(lists) => answered(lists.values(&label_name_of_attribute(&label)).await),
        Err(refusal) => refusal,
    }
}

pub(in crate::promql_loki) async fn loki_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    match Lists::of(&state, &headers, &params).await {
        Ok(lists) => answered(lists.series().await),
        Err(refusal) => refusal,
    }
}
