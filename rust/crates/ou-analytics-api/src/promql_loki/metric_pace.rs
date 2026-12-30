//! How often a project's metrics are sent, which Grafana's `$__rate_interval` goes by (#22196).
//!
//! `rate()` needs two points in its window. In Grafana, `$__rate_interval` is at least four times
//! the scrape interval of the data source: 15 seconds, unless somebody set another. A window of a
//! minute holds one point, or none, of a metric that is sent once a minute, as OpenTelemetry sends
//! them unless it is told otherwise, and its chart had no data. Here nobody has to say how often
//! metrics are sent, because their points do: this one gets a window of four minutes, and one that
//! is sent every 15 seconds keeps its minute, and its chart.
//!
//! No chart waits long for this, and none fails with it. Where the points do not tell, or not in
//! time, its window is the one that Grafana gives it.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::join_all;
use ou_db_ch::{is_mutable_metric_name, QuerySettings, Statement, TimeoutOverflowMode};
use ou_runtime::requests;
use serde_json::{json, Value};

use super::label_matchers::SelectorTest;
use super::matcher_sql::append_label_matchers;
use super::metric_catalog::stored_metrics;
use super::metric_sql::{append_names, MetricSource, ReadWindow};
use super::promql_eval::{
    each_selector, requests_by_name, requests_by_pattern, Look, PromEvalError,
};
use super::promql_parser::{parse_promql_rich, LabelMatcher, RichPromExpr, VectorSelector};
use crate::kept_lists::{list_budget, FoundList, Keep, LOOKUP};
use crate::promql_check::{
    apply_grafana_interval_macros, fill_in_macros_at_pace, names_rate_interval,
};
use crate::scope::TelemetryServiceFilter;
use crate::{AnalyticsApiError, AnalyticsApiState};

/// The most selectors of a query that are asked about: the first it is written with.
const MOST_SELECTORS: usize = 5;

/// How long one look at the points may take, in seconds. Those that were read by then tell enough.
const MAX_SECONDS: u32 = 3;

/// The longest that a query waits to be told, as somebody waits for its chart. The look goes on
/// without it, and the next query finds what it found.
const MAX_WAIT: Duration = Duration::from_secs(1);

const HOUR_MS: i64 = 3_600_000;

/// How often the points are sent that the rows after it are, in seconds: 0 where they do not tell.
///
/// A series tells the usual time from one of its points to the next, once it has four: a service
/// that is stopped sends its last ones early. A delta is sent only when there was something to
/// count, but says since when it was counted. A sender sends as often as most of its series tell,
/// and the window has to be long enough for the slowest sender. But a tenth of them may be slower
/// than that, and one that is very slow makes it at most four times as long as the others need.
const PACE: &str = "SELECT toUInt32(round(least(\
     quantileExactHigh(0.9)(ofSender), 4 * greatest(15000, quantileExactHigh(0.5)(ofSender))\
     ) / 1000)) AS seconds FROM \
     (SELECT quantileExactHigh(0.5)(ofSeries) AS ofSender FROM \
     (SELECT primaryEntityId, arraySort(groupUniqArray(sentMs)) AS sent, \
     arrayMin(arrayFilter(ms -> ms > 0, arrayMap(\
     apart -> arraySort(apart)[intDiv(length(apart), 2) + 1], \
     [arrayDifference(sent), groupArray(countedMs)]))) AS ofSeries FROM \
     (SELECT name, primaryEntityId, aggregationTemporality, attributes, \
     if(timeUnixNano > 0, toInt64(intDiv(timeUnixNano, 1000000)), \
     toUnixTimestamp64Milli(time)) AS sentMs, \
     if(lower(aggregationTemporality) IN ('delta', '1') AND startTimeUnixNano > 0, \
     sentMs - toInt64(intDiv(startTimeUnixNano, 1000000)), 0) AS countedMs FROM ";

/// The rest of [`PACE`], after its rows.
const OF_EACH_SENDER: &str =
    ") GROUP BY name, primaryEntityId, aggregationTemporality, attributes \
     HAVING length(sent) > 3) GROUP BY primaryEntityId)";

impl AnalyticsApiState {
    /// `query` with Grafana's interval macros filled in, as a chart of a project's metrics over
    /// `time` needs them with a point every `step_in_seconds`. `$__rate_interval` goes by how
    /// often the metrics of the query are sent, of the services that `filter` keeps, as it goes by
    /// a data source's scrape interval in Grafana. Where that is not known, or not in time, it is
    /// as long as Grafana makes it for a data source that says nothing.
    pub async fn fill_in_grafana_macros(
        self: &Arc<Self>,
        project_id: &str,
        filter: &TelemetryServiceFilter,
        query: &str,
        time: (DateTime<Utc>, DateTime<Utc>),
        step_in_seconds: u64,
    ) -> String {
        let as_in_grafana = apply_grafana_interval_macros(query, time.0, time.1, step_in_seconds);
        if !names_rate_interval(query) {
            return as_in_grafana;
        }
        // What is wrong with a query that does not parse is told where it is worked out.
        let Ok(expr) = parse_promql_rich(&as_in_grafana) else {
            return as_in_grafana;
        };
        let query_ms = (time.0.timestamp_millis(), time.1.timestamp_millis());
        let state = Arc::clone(self);
        let (project_id, filter) = (project_id.to_string(), filter.clone());
        let told = requests::spawn(async move {
            let source = MetricSource {
                store: state.as_ref().into(),
                project_id: &project_id,
                service_filter: &filter,
                origins: None,
            };
            source.pace(&expr, query_ms).await
        });
        match tokio::time::timeout(MAX_WAIT, told).await {
            Ok(Ok(Some(pace))) => fill_in_macros_at_pace(query, time, step_in_seconds, pace),
            _ => as_in_grafana,
        }
    }
}

impl MetricSource<'_> {
    /// How often the metrics are sent that `expr` reads ranges of, in seconds: as often as the
    /// slowest of them, as the macro is one window for the whole query. `None` where the points of
    /// none of them tell.
    async fn pace(&self, expr: &RichPromExpr, query_ms: (i64, i64)) -> Option<u64> {
        let mut looks: Vec<Look<'_>> = Vec::new();
        each_selector(expr, query_ms, |look| {
            if look.range.is_some() && looks.len() < MOST_SELECTORS && !looks.contains(&look) {
                looks.push(look);
            }
        });
        let asked = looks
            .iter()
            .map(|look| self.pace_of(look.selector, look.window));
        let mut slowest = None;
        for told in join_all(asked).await {
            match told {
                Ok(pace) => slowest = slowest.max(pace),
                Err(error) => tracing::warn!(
                    project = %self.project_id,
                    %error,
                    "how often a metric is sent could not be read"
                ),
            }
        }
        slowest
    }

    /// How often the metrics are sent that `selector` picks, in seconds, as their points in
    /// `window` or in the hour before its end tell.
    async fn pace_of(
        &self,
        selector: &VectorSelector,
        window: ReadWindow,
    ) -> Result<Option<u64>, PromEvalError> {
        // What is wrong with a matcher is told where the query is worked out, too.
        let Ok(test) = SelectorTest::of(selector) else {
            return Ok(None);
        };
        let stored = stored_metrics(self.store, self.project_id).await?;
        let requests = match test.written_name() {
            Some(name) => requests_by_name(name, &stored).0,
            None => requests_by_pattern(&test, stored.iter()),
        };
        // What OneUptime measures of an incident is not sent again and again.
        let names: BTreeSet<String> = requests
            .into_iter()
            .map(|request| request.stored_name)
            .filter(|name| !is_mutable_metric_name(name))
            .collect();
        if names.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> = names.into_iter().collect();
        let window = ReadWindow {
            start_ms: window.start_ms.min(window.end_ms.saturating_sub(HOUR_MS)),
            ..window
        };
        let window = window.widened(Keep::Pace);

        let mut matchers: Vec<&LabelMatcher> = selector.matchers.iter().collect();
        matchers.sort_unstable();
        let matchers: Vec<Value> = matchers
            .into_iter()
            .map(|matcher| json!([matcher.name, format!("{:?}", matcher.op), matcher.value]))
            .collect();
        let question = json!({
            "list": "pace",
            "metrics": names,
            "matchers": matchers,
            "window": [window.start_ms, window.end_ms],
            "scope": self.service_filter.cache_key(),
        });
        let read = || self.read_pace(&names, &test, window);
        let lists = self.store.lists;
        let told = lists
            .list(Keep::Pace, self.project_id, &question, read)
            .await?;
        Ok(told.entries.first().copied())
    }

    /// How often `names` are sent, as far as `test` keeps their points. The newest minutes of
    /// `window` tell it of most metrics, and all of it of one that is seldom sent, or no more.
    async fn read_pace(
        &self,
        names: &[String],
        test: &SelectorTest,
        window: ReadWindow,
    ) -> Result<FoundList<u64>, AnalyticsApiError> {
        let budget = QuerySettings {
            max_execution_time_secs: Some(MAX_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Break),
            ..list_budget(LOOKUP)
        };
        let newest = window.newest_minutes_first(Utc::now().timestamp_millis());
        for window in newest.into_iter().take(1).chain([window]) {
            let statement = self.pace_statement(names, test, window);
            let client = self.store.client;
            let rows = client
                .query_statement_within_budget(&statement, &budget)
                .await?;
            let told = FoundList::of(&rows, usize::MAX, |row| {
                let seconds = row.get("seconds").and_then(Value::as_u64);
                seconds.filter(|seconds| *seconds > 0)
            });
            if !told.entries.is_empty() {
                return Ok(told);
            }
        }
        Ok(FoundList::default())
    }

    fn pace_statement(
        &self,
        names: &[String],
        test: &SelectorTest,
        window: ReadWindow,
    ) -> Statement {
        let mut stmt = Statement::from_sql(PACE);
        self.append_points(&mut stmt, window);
        append_names(&mut stmt, " AND name IN ", names);
        append_label_matchers(&mut stmt, test, "attributes");
        stmt.push_sql(OF_EACH_SENDER);
        stmt
    }
}
