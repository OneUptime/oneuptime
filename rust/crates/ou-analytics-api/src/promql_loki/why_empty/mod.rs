//! Why a PromQL query answered nothing (#22007).
//!
//! Prometheus answers a typo as it answers a quiet night: with an empty list. Whoever has a query
//! that came back empty asks here, and is told which of its metrics or labels is not there and
//! what is like it, which has no data in the time it looks at, or that nothing is wrong with it.
//!
//! A query that answers something is never asked about, so it costs nothing more. What is asked
//! is read within limits: the points of the metrics a query names, in the time it looks at, up to
//! a budget of rows, and all of it in ten seconds. The reasons are kept as answers are, a minute
//! at least, so a dashboard that is broken asks for them once a minute, whoever has it open.
//!
//! Metrics and labels are told of as the caller may read them, those of a service that is not
//! theirs as if they were not there. A public dashboard is served by its own routes, which answer
//! nothing of this.

mod clauses;
mod closeness;
mod reads;
mod wording;

use std::collections::BTreeSet;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use serde::Serialize;
use tokio::sync::OnceCell;

use super::label_matchers::SelectorTest;
use super::metric_catalog::{
    found_in_time, held_metrics, listed_metrics, stored_metrics, unlisted_metrics, ListedMetric,
};
use super::metric_names::{
    is_name_of, prometheus_family_name, prometheus_series_names, StoredMetric,
};
use super::metric_sql::{MetricSource, ReadWindow, Reading};
use super::*;
use crate::promql_check::{apply_grafana_interval_macros, default_step_in_seconds};
use crate::scope::CallerContext;
use crate::telemetry_api::parse_opt_body_datetime;
use clauses::{labels_not_there, Picked};
use closeness::closest;
use reads::{names_of, Named, Points};
use wording::{
    ending_of, has_quantile_of_no_buckets, missing_labels, range_of_enough, usual_gap_ms,
    without_ending, written_selector,
};

/// The most selectors of a query that are looked at: the first it is written with.
const MOST_SELECTORS: usize = 5;
/// How many of them are looked at at once.
const SELECTORS_AT_ONCE: usize = 2;
/// The most reasons that are told.
const MOST_REASONS: usize = 3;
/// The most names that are suggested for one that is not there.
const MOST_SUGGESTIONS: usize = 3;

/// How long the reasons may take. What is not found out by then is not told.
const MAX_TIME: Duration = Duration::from_secs(10);

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// The functions that answer nothing for a range with one sample in it.
const OF_TWO_SAMPLES: [&str; 9] = [
    "rate",
    "irate",
    "increase",
    "delta",
    "idelta",
    "deriv",
    "predict_linear",
    "holt_winters",
    "double_exponential_smoothing",
];

/// A reason why a query answers nothing. The names in it are those of the query, or as a query
/// has to be written with them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
enum Reason {
    /// No metric has this name.
    UnknownMetric {
        metric: String,
        /// Names that metrics have which are like it, the closest first.
        suggestions: Vec<String>,
    },
    /// It has no data in the time the query looks at.
    NoData {
        metric: String,
        /// How long before the time asked about that is, such as `1w` for `offset 1w`.
        #[serde(skip_serializing_if = "Option::is_none")]
        earlier_by: Option<String>,
    },
    /// The query names labels that no series of the metric has: it asks for a value of them, groups
    /// by them, or joins on them.
    MissingLabels {
        metric: String,
        missing: Vec<String>,
        /// Those it has, the ones like the missing first.
        labels: Vec<String>,
        /// How many it has besides.
        more_labels: usize,
    },
    /// The metric has data, but none that these matchers keep.
    NoMatch {
        metric: String,
        matchers: Vec<String>,
    },
    /// `histogram_quantile()` is given buckets that nothing tells apart.
    NoBucketLabel,
    /// `rate()` and those like it need two samples in each range, and the metric has fewer.
    ShortRange {
        metric: String,
        function: String,
        range: String,
        /// A range that would hold enough of them, where that is known.
        #[serde(skip_serializing_if = "Option::is_none")]
        enough: Option<String>,
    },
    /// Its metrics and labels are there, and nothing of them matched.
    NothingMatched,
}

impl Reason {
    /// Its place among the reasons that are told: what has to be put right first.
    const fn rank(&self) -> u8 {
        match self {
            Self::UnknownMetric { .. } => 0,
            Self::MissingLabels { .. } => 1,
            Self::NoData { .. } => 2,
            Self::NoMatch { .. } => 3,
            Self::NoBucketLabel | Self::ShortRange { .. } | Self::NothingMatched => 4,
        }
    }
}

/// What is known of one selector.
#[derive(Debug)]
enum Verdict {
    /// Why it picks nothing.
    Nothing(Reason),
    /// It picks something of `metric`, whose series have `labels`, where all of them are known.
    Picks {
        metric: String,
        labels: Option<BTreeSet<String>>,
    },
    /// It names no metric, or it was not found out.
    NotKnown,
}

/// A query that answered nothing, as it was worked out.
struct EmptyQuery {
    /// With Grafana's interval macros filled in.
    text: String,
    expr: RichPromExpr,
    /// The first and the last time it was worked out at.
    query_ms: (i64, i64),
}

impl EmptyQuery {
    fn of(body: &Value) -> Result<Self, AnalyticsApiError> {
        let refused = AnalyticsApiError::BadData;
        let nothing = Map::new();
        let fields = body.as_object().unwrap_or(&nothing);
        let text = fields.get("query").and_then(Value::as_str).map(str::trim);
        let text = text
            .filter(|text| !text.is_empty())
            .ok_or_else(|| refused("The query is required.".to_string()))?;
        let time = |name: &str| {
            parse_opt_body_datetime(fields, &[name])?
                .ok_or_else(|| refused(format!("{name} is required.")))
        };
        let (start, end) = (time("startTime")?, time("endTime")?);
        if start > end {
            return Err(refused("startTime is after endTime.".to_string()));
        }
        let step = fields.get("stepInSeconds").and_then(Value::as_u64);
        let step = step
            .filter(|step| *step > 0)
            .unwrap_or_else(|| default_step_in_seconds(start, end));
        let text = apply_grafana_interval_macros(text, start, end, step);
        let expr = parse_promql_rich(&text).map_err(refused)?;
        let end_ms = end.timestamp_millis();
        // A table is worked out once, at the end of its time.
        let is_instant = fields.get("isInstant").and_then(Value::as_bool) == Some(true);
        let start_ms = if is_instant {
            end_ms
        } else {
            start.timestamp_millis()
        };
        Ok(Self {
            text,
            expr,
            query_ms: (start_ms, end_ms),
        })
    }
}

/// `POST /telemetry/metrics/explain-empty-query`: why a query that is sent as it was asked
/// (`query`, `startTime`, `endTime`, `stepInSeconds`, and `isInstant` where it was worked out at
/// the end alone) answers nothing: `{"reasons": [...]}`, the most serious first. There are none
/// where it cannot be told.
pub(crate) async fn explain_empty_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(body): Json<Value>,
) -> Response {
    let api = CompatibleQueryApi::Prometheus;
    let (caller, project_id, filter) = match authorize_request(&state, &headers, api).await {
        Ok(reader) => reader,
        Err(refusal) => return refusal,
    };
    let EmptyQuery {
        text,
        expr,
        query_ms,
    } = match EmptyQuery::of(&body) {
        Ok(query) => query,
        Err(refusal) => return refusal.into_response(),
    };
    let asked = CompatibleAnswerKey {
        api,
        route: CompatibleAnswerRoute::WhyEmpty,
        project_id: &project_id,
        service_filter: &filter,
        start_ms: query_ms.0,
        end_ms: query_ms.1,
        now_ms: Utc::now().timestamp_millis(),
        exact_window: None,
        parameters: json!({ "query": text }),
    };
    let asker = Asker {
        state: &state,
        caller: &caller,
        source: MetricSource {
            store: state.as_ref().into(),
            project_id: &project_id,
            service_filter: &filter,
            origins: None,
        },
        listed: OnceCell::new(),
    };
    let work = || async {
        let found = tokio::time::timeout(MAX_TIME, asker.reasons(&expr, query_ms)).await;
        let reasons = match found {
            Ok(Ok(reasons)) => reasons,
            Err(_) | Ok(Err(PromEvalError::Timeout(_))) => Vec::new(),
            Ok(Err(error)) => return Err(error),
        };
        Ok(json!({ "reasons": reasons }).to_string())
    };
    query_response(api, kept_answer(&state, &asked, work).await)
}

/// Whoever asks why a query answers nothing, and whose metrics they may read.
struct Asker<'a> {
    state: &'a AnalyticsApiState,
    caller: &'a CallerContext,
    source: MetricSource<'a>,
    /// What the catalogue lists for them, once it was read.
    listed: OnceCell<Vec<ListedMetric>>,
}

impl Asker<'_> {
    /// Why `expr`, worked out at times from the first of `query_ms` to the second, answers
    /// nothing.
    async fn reasons(
        &self,
        expr: &RichPromExpr,
        query_ms: (i64, i64),
    ) -> Result<Vec<Reason>, PromEvalError> {
        let mut looks: Vec<Look<'_>> = Vec::new();
        each_selector(expr, query_ms, |look| {
            if look.is_needed && !looks.contains(&look) {
                looks.push(look);
            }
        });
        // A query that picks nothing answers what it says.
        if looks.is_empty() {
            return Ok(Vec::new());
        }
        let is_all_looked_at = looks.len() <= MOST_SELECTORS;
        looks.truncate(MOST_SELECTORS);
        let asked: Vec<_> = looks
            .iter()
            .map(|look| self.verdict(look.clone(), query_ms.1))
            .collect();
        let verdicts: Vec<Verdict> = futures::stream::iter(asked)
            .buffered(SELECTORS_AT_ONCE)
            .try_collect()
            .await?;
        let picked: Vec<Picked<'_>> = looks
            .iter()
            .zip(&verdicts)
            .filter_map(|(look, verdict)| match verdict {
                Verdict::Picks { metric, labels } => Some(Picked {
                    selector: look.selector,
                    metric,
                    labels: labels.as_ref(),
                }),
                _ => None,
            })
            .collect();
        if is_all_looked_at && picked.len() == looks.len() {
            return self.reasons_beyond(expr, &looks, &picked).await;
        }
        let mut reasons: Vec<Reason> = Vec::new();
        for verdict in verdicts {
            match verdict {
                Verdict::Nothing(reason) if !reasons.contains(&reason) => reasons.push(reason),
                _ => {}
            }
        }
        reasons.sort_by_key(Reason::rank);
        reasons.truncate(MOST_REASONS);
        Ok(reasons)
    }

    /// Whether a selector picks something, or why not, in a query about a time that ends at
    /// `query_end_ms`.
    async fn verdict(&self, look: Look<'_>, query_end_ms: i64) -> Result<Verdict, PromEvalError> {
        let test = SelectorTest::of(look.selector).map_err(PromEvalError::BadData)?;
        let Some(metric) = test
            .written_name()
            .filter(|metric| test.accepts_name(metric))
        else {
            return Ok(Verdict::NotKnown);
        };
        // An offset, or an `@`, makes it look at another time than the one asked about.
        let earlier_by_ms = query_end_ms.saturating_sub(look.window.end_ms);
        if earlier_by_ms < 0 {
            return Ok(Verdict::NotKnown);
        }
        let earlier_by = (earlier_by_ms > 0).then(|| written_duration(earlier_by_ms));

        let named = self.named(metric, look.window).await?;
        if named.points.is_empty() {
            return self.why_none(metric, named, look.window, earlier_by).await;
        }
        let lacking = missing_labels(metric, &test, &named.labels);
        let names = named.stored_names();
        // Of a metric with very many points, not all were asked for their labels.
        if lacking.is_none() || !named.is_complete {
            let picked = self.has_picked(&names, &test, look.window).await?;
            if !picked.entries.is_empty() {
                return Ok(Verdict::Picks {
                    metric: metric.to_string(),
                    labels: named.is_complete.then_some(named.labels),
                });
            }
            if lacking.is_none() && !picked.is_complete {
                return Ok(Verdict::NotKnown);
            }
        }
        if let Some(reason) = lacking {
            return Ok(Verdict::Nothing(reason));
        }
        if earlier_by.is_some() {
            return Ok(Verdict::Nothing(Reason::NoData {
                metric: written_selector(metric, look.selector),
                earlier_by,
            }));
        }
        let refusing = self
            .refusing_matchers(&names, look.selector, look.window)
            .await?;
        Ok(Verdict::Nothing(Reason::NoMatch {
            metric: metric.to_string(),
            matchers: refusing,
        }))
    }

    /// Why `metric` has no series in `window`, where `named` is all there is of that name.
    async fn why_none(
        &self,
        metric: &str,
        named: Named,
        window: ReadWindow,
        earlier_by: Option<String>,
    ) -> Result<Verdict, PromEvalError> {
        let unknown = |suggestions: Vec<String>| {
            Verdict::Nothing(Reason::UnknownMetric {
                metric: metric.to_string(),
                suggestions,
            })
        };
        if !named.otherwise.is_empty() {
            return Ok(unknown(self.series_of(&named.otherwise).await?));
        }
        if !named.is_complete {
            return Ok(Verdict::NotKnown);
        }
        let no_data = Verdict::Nothing(Reason::NoData {
            metric: metric.to_string(),
            earlier_by,
        });
        let listed = self.listed().await?;
        if listed
            .iter()
            .any(|known| is_name_of(metric, &known.stored()))
        {
            return Ok(no_data);
        }
        // One the catalogue does not list may have been sent at another time.
        let stored = stored_metrics(self.source.store, self.source.project_id).await?;
        let (requests, _) = requests_by_name(metric, &stored);
        let ever = ReadWindow {
            start_ms: 0,
            end_ms: Utc::now().timestamp_millis(),
        };
        let ever = self.named_by(&requests, ever).await?;
        if !ever.points.is_empty() {
            return Ok(no_data);
        }
        if !ever.otherwise.is_empty() {
            return Ok(unknown(self.series_of(&ever.otherwise).await?));
        }
        if named.may_be_another || !ever.is_complete {
            return Ok(Verdict::NotKnown);
        }
        Ok(unknown(self.suggestions(metric, window).await?))
    }

    /// The metrics of the catalogue that the caller may see.
    async fn listed(&self) -> Result<&[ListedMetric], PromEvalError> {
        let read = || listed_metrics(self.state, self.caller, self.source.project_id);
        let listed = self.listed.get_or_try_init(read).await?;
        Ok(listed)
    }

    /// What the series of `points` are called.
    async fn series_of(&self, points: &[Points]) -> Result<Vec<String>, PromEvalError> {
        let stored = stored_metrics(self.source.store, self.source.project_id).await?;
        let mut names: Vec<String> = Vec::new();
        for points in points {
            let known = stored.iter().find(|metric| metric.name == points.name);
            let metric = known
                .cloned()
                .unwrap_or_else(|| StoredMetric::named(&points.name));
            for name in prometheus_series_names(&metric, Some(&points.point_type)) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names.truncate(MOST_SUGGESTIONS);
        Ok(names)
    }

    /// The names that are like `metric` among those the caller's metrics have, where nothing has
    /// that name itself.
    async fn suggestions(
        &self,
        metric: &str,
        window: ReadWindow,
    ) -> Result<Vec<String>, PromEvalError> {
        let stored = stored_metrics(self.source.store, self.source.project_id).await?;
        let listed = self.listed().await?;
        // The caller may read points of a metric whose entry in the catalogue is not for them.
        let is_all_listed = listed.len() == stored.len();
        let known: &[StoredMetric] = if is_all_listed { &stored } else { &[] };
        let held = found_in_time(held_metrics(&self.source, window, known).await, true)?;
        let mut metrics: Vec<StoredMetric> = listed.iter().map(ListedMetric::stored).collect();
        for held in unlisted_metrics(&held.entries) {
            if !metrics.iter().any(|metric| metric.name == held.name) {
                metrics.push(held);
            }
        }

        let wanted = metric.to_lowercase();
        let close = closest(
            without_ending(&wanted),
            &metrics,
            |metric| without_ending(&prometheus_family_name(metric, None)).to_string(),
            MOST_SUGGESTIONS,
        );
        // Which series they have is told by their points.
        let names = names_of(close.iter().map(|metric| &metric.name));
        let last_day = ReadWindow {
            start_ms: window.end_ms.saturating_sub(DAY_MS),
            end_ms: window.end_ms,
        };
        let points = self.points(&names, last_day).await?.entries;
        let mut suggestions: Vec<String> = Vec::new();
        for metric in close {
            let points = points.iter().find(|points| points.name == metric.name);
            let point_type = points.map(|points| points.point_type.as_str());
            let names = prometheus_series_names(metric, point_type);
            let alike = names
                .iter()
                .find(|name| ending_of(name) == ending_of(&wanted));
            if let Some(name) = alike.or(names.first()) {
                if !suggestions.contains(name) {
                    suggestions.push(name.clone());
                }
            }
        }
        Ok(suggestions)
    }

    /// Why `expr` answers nothing though each of its selectors picks something, `picked`. First
    /// what surely leaves nothing, then the labels it names that are not there.
    async fn reasons_beyond(
        &self,
        expr: &RichPromExpr,
        looks: &[Look<'_>],
        picked: &[Picked<'_>],
    ) -> Result<Vec<Reason>, PromEvalError> {
        let mut reasons: Vec<Reason> = Vec::new();
        if has_quantile_of_no_buckets(expr) {
            reasons.push(Reason::NoBucketLabel);
        } else {
            for look in looks {
                reasons.extend(self.short_range(look).await?);
                if !reasons.is_empty() {
                    break;
                }
            }
        }
        reasons.extend(labels_not_there(expr, picked));
        if reasons.is_empty() {
            reasons.push(Reason::NothingMatched);
        }
        reasons.truncate(MOST_REASONS);
        Ok(reasons)
    }

    /// The reason if a function that needs two samples of each range is given ranges in which the
    /// series of `look` have one. How often they have one is told from the newest of them.
    async fn short_range(&self, look: &Look<'_>) -> Result<Option<Reason>, PromEvalError> {
        let Some((function, range_ms)) = look
            .range
            .filter(|(function, _)| OF_TWO_SAMPLES.contains(function))
        else {
            return Ok(None);
        };
        let newest_ms = range_ms.saturating_mul(10).clamp(HOUR_MS, DAY_MS);
        let window = ReadWindow {
            start_ms: look
                .window
                .start_ms
                .max(look.window.end_ms.saturating_sub(newest_ms)),
            ..look.window
        };
        let samples = SampleCount::default();
        let reading = Reading::Points(&samples);
        let series = match self.source.select(look.selector, window, reading).await {
            Ok(selected) => selected.series,
            // More points than one selector may read: there are enough of them.
            Err(PromEvalError::Execution(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let test = SelectorTest::of(look.selector).map_err(PromEvalError::BadData)?;
        let Some(metric) = test.written_name().filter(|_| !series.is_empty()) else {
            return Ok(None);
        };
        let usual_gap_ms = usual_gap_ms(&series);
        // A sender is seldom on time to the second.
        if usual_gap_ms.is_some_and(|gap_ms| gap_ms < range_ms / 10 * 9) {
            return Ok(None);
        }
        Ok(Some(Reason::ShortRange {
            metric: metric.to_string(),
            function: function.to_string(),
            range: written_duration(range_ms),
            enough: usual_gap_ms.and_then(range_of_enough).map(written_duration),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quarter of an hour, asked about to its last millisecond.
    const START: &str = "2026-12-29T10:00:00.000Z";
    const END: &str = "2026-12-29T10:15:00.000Z";
    const END_MS: i64 = 1_798_539_300_000;

    fn asked(more: Value) -> Result<EmptyQuery, AnalyticsApiError> {
        let mut body = json!({ "query": "up", "startTime": START, "endTime": END });
        if let (Some(body), Some(more)) = (body.as_object_mut(), more.as_object()) {
            body.extend(more.clone());
        }
        EmptyQuery::of(&body)
    }

    #[test]
    fn a_query_is_asked_about_as_it_was_worked_out() -> Result<(), Box<dyn std::error::Error>> {
        const QUARTER_MS: i64 = 15 * MINUTE_MS;
        let over_time = (END_MS - QUARTER_MS, END_MS);
        for (more, text, query_ms) in [
            (json!({}), "up", over_time),
            (json!({ "query": "  up\n" }), "up", over_time),
            // As a table: at the end alone.
            (json!({ "isInstant": true }), "up", (END_MS, END_MS)),
            (json!({ "isInstant": false }), "up", over_time),
            // Grafana's macros, for the step that was sent or that of a chart.
            (
                json!({ "query": "rate(up[$__rate_interval])" }),
                "rate(up[60s])",
                over_time,
            ),
            (
                json!({ "query": "rate(up[$__rate_interval])", "stepInSeconds": 300 }),
                "rate(up[315s])",
                over_time,
            ),
            (
                json!({ "query": "increase(up[$__range])", "stepInSeconds": 0 }),
                "increase(up[900s])",
                over_time,
            ),
        ] {
            let query = asked(more)?;
            assert_eq!((query.text.as_str(), query.query_ms), (text, query_ms));
            assert_eq!(query.expr, parse_promql_rich(text)?);
        }
        Ok(())
    }

    #[test]
    fn what_is_no_query_of_a_time_is_refused() {
        for (more, refusal) in [
            (json!({ "query": null }), "The query is required."),
            (json!({ "query": " " }), "The query is required."),
            (json!({ "query": 5 }), "The query is required."),
            (json!({ "startTime": null }), "startTime is required."),
            (json!({ "endTime": "" }), "endTime is required."),
            (json!({ "endTime": "soon" }), "endTime is not a valid date"),
            (
                json!({ "startTime": END, "endTime": START }),
                "startTime is after endTime.",
            ),
        ] {
            let refused = asked(more.clone()).err();
            assert!(
                matches!(&refused, Some(AnalyticsApiError::BadData(told)) if told == refusal),
                "{more}: {refused:?}"
            );
        }
        // What the parser says of it is told as it is.
        let refused = asked(json!({ "query": "sum(up" })).err();
        assert!(
            matches!(&refused, Some(AnalyticsApiError::BadData(told)) if !told.is_empty()),
            "{refused:?}"
        );
    }

    /// The Dashboard's test words each reason of the same file
    /// (packages/Common/Tests/App/Dashboard/EmptyPromQLReasonCopy.test.ts), so what is told here
    /// is what is read there.
    #[test]
    fn a_reason_is_told_in_the_words_the_browser_reads() -> Result<(), serde_json::Error> {
        let text = |text: &str| text.to_string();
        let texts = |texts: &[&str]| texts.iter().map(ToString::to_string).collect::<Vec<_>>();
        let requests = || text("http_requests_total");
        let reasons = [
            Reason::UnknownMetric {
                metric: text("http_requsts_total"),
                suggestions: texts(&["http_requests_total", "http_request_size_bytes"]),
            },
            Reason::UnknownMetric {
                metric: text("up"),
                suggestions: Vec::new(),
            },
            Reason::NoData {
                metric: requests(),
                earlier_by: None,
            },
            Reason::NoData {
                metric: requests(),
                earlier_by: Some(text("1w")),
            },
            Reason::MissingLabels {
                metric: requests(),
                missing: texts(&["staus_code"]),
                labels: texts(&["status_code", "http_route", "instance", "job", "method"]),
                more_labels: 3,
            },
            Reason::MissingLabels {
                metric: requests(),
                missing: texts(&["zone", "region"]),
                labels: texts(&["job"]),
                more_labels: 0,
            },
            Reason::MissingLabels {
                metric: text("queue_size"),
                missing: texts(&["job"]),
                labels: Vec::new(),
                more_labels: 0,
            },
            Reason::NoMatch {
                metric: requests(),
                matchers: texts(&[r#"job="chekout""#, r#"method=~"GET|POST""#]),
            },
            Reason::NoBucketLabel,
            Reason::ShortRange {
                metric: requests(),
                function: text("rate"),
                range: text("1m"),
                enough: Some(text("5m")),
            },
            Reason::ShortRange {
                metric: text("backups_total"),
                function: text("increase"),
                range: text("1h"),
                enough: None,
            },
            Reason::NothingMatched,
        ];
        let told: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/empty_promql_reasons.json"
        ))?;
        assert_eq!(json!({ "reasons": reasons }), told);
        Ok(())
    }
}
