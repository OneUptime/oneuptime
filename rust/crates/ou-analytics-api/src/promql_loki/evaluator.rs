//! PromQL for the server itself: what a Metrics monitor written in PromQL evaluates (Node's
//! `PromQLMetricMonitor.ts`). It is the engine of the Prometheus API, so a monitor judges what
//! the same expression shows on the PromQL page and in Grafana.

use std::str::FromStr;
use std::time::Duration;

use ou_db_ch::ClickHouseClient;
use sqlx::PgPool;
use uuid::Uuid;

use super::label_origins::LabelOrigins;
use super::metric_sql::{MetricSource, MetricStore};
use super::{
    build_prom_range_timestamps, parse_promql_rich, work_out, EvalSeries, Evaluation,
    PromEvalError, RichPromExpr, SeriesBySelector, StoredMetricsCache, TelemetryServiceFilter,
};
use crate::kept_lists::KeptLists;

/// How long it may take to find when an expression did not return its series. What it answers is
/// known by then, and waits for this.
const MAX_TIME_TO_FIND: Duration = Duration::from_secs(5);

/// Evaluates PromQL over the metrics of any project, for nobody in particular.
#[derive(Debug, Clone)]
pub struct PromqlEvaluator {
    client: ClickHouseClient,
    pool: PgPool,
    catalogues: StoredMetricsCache,
    lists: KeptLists,
}

/// An expression that answers a number, or one for each of its series, at any time.
#[derive(Debug, Clone)]
pub struct PromqlExpression(RichPromExpr);

/// Why a text is no [`PromqlExpression`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromqlProblem {
    /// In the parser's words.
    DoesNotParse(String),
    /// It answers all points of a while, as `requests[5m]` does.
    RangeVector,
    /// It answers a text.
    Text,
}

impl FromStr for PromqlExpression {
    type Err = PromqlProblem;

    fn from_str(written: &str) -> Result<Self, Self::Err> {
        match parse_promql_rich(written).map_err(PromqlProblem::DoesNotParse)? {
            RichPromExpr::MatrixSelector { .. } | RichPromExpr::Subquery { .. } => {
                Err(PromqlProblem::RangeVector)
            }
            RichPromExpr::String(_) => Err(PromqlProblem::Text),
            expression => Ok(Self(expression)),
        }
    }
}

/// When an expression is evaluated: every `step_ms` from the first time to the last, both in
/// milliseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromqlTimes {
    pub start_ms: i64,
    pub end_ms: i64,
    pub step_ms: i64,
}

/// What an expression answers.
#[derive(Debug)]
pub struct PromqlAnswer {
    /// By their labels.
    pub series: Vec<EvalSeries>,
    /// For each of the series, the times at which the expression did not return it although the
    /// data was there that it is worked out from: a comparison in it did not hold, for example. In
    /// milliseconds since 1970.
    pub not_returned: Vec<Vec<i64>>,
    /// What the labels of the series it was read from are made of.
    pub origins: LabelOrigins,
}

impl PromqlEvaluator {
    pub fn new(client: ClickHouseClient, pool: PgPool) -> Self {
        Self {
            client,
            pool,
            catalogues: StoredMetricsCache::default(),
            lists: KeptLists::default(),
        }
    }

    /// Evaluates `expression` over the metrics of a project: those of `services`, or all when it
    /// names none.
    pub async fn evaluate(
        &self,
        project_id: Uuid,
        services: &[String],
        expression: &PromqlExpression,
        times: PromqlTimes,
    ) -> Result<PromqlAnswer, PromEvalError> {
        let evaluated_at = build_prom_range_timestamps(times.start_ms, times.end_ms, times.step_ms)
            .map_err(|why| PromEvalError::BadData(why.to_string()))?;
        let project_id = project_id.to_string();
        let service_filter = TelemetryServiceFilter {
            service_ids: (!services.is_empty()).then(|| services.to_vec()),
            excluded_service_ids: None,
        };
        let origins = LabelOrigins::default();
        let source = MetricSource {
            store: MetricStore {
                client: &self.client,
                pool: Some(&self.pool),
                catalogues: &self.catalogues,
                lists: &self.lists,
            },
            project_id: &project_id,
            service_filter: &service_filter,
            origins: Some(&origins),
        };
        let query_ms = (times.start_ms, times.end_ms);
        let read = SeriesBySelector::read(source, &expression.0, query_ms).await?;
        let expression = expression.0.clone();
        let (series, not_returned) = work_out(move |time| {
            let series = Evaluation::of(&expression, &read, query_ms, time).over(&evaluated_at)?;
            let time = time.at_most(MAX_TIME_TO_FIND);
            let found = Evaluation::of(&expression, &read, query_ms, &time)
                .not_returned(&series, &evaluated_at);
            let not_returned = found.unwrap_or_else(|error| {
                // What the expression answers stands, and is judged as if its data had been
                // missing.
                tracing::warn!(
                    project = %project_id,
                    %error,
                    "when a PromQL expression did not return its series could not be found"
                );
                vec![Vec::new(); series.len()]
            });
            Ok((series, not_returned))
        })
        .await?;
        Ok(PromqlAnswer {
            series,
            not_returned,
            origins,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_compares_numbers_only() {
        for (written, problem) in [
            ("up", None),
            ("sum(rate(http_requests_total[5m])) > 5", None),
            ("max_over_time(rate(errors_total[5m])[1h:1m])", None),
            ("-(1 + 2)", None),
            ("requests[5m]", Some(PromqlProblem::RangeVector)),
            ("(requests[5m])", Some(PromqlProblem::RangeVector)),
            (
                "rate(requests[5m])[1h:1m]",
                Some(PromqlProblem::RangeVector),
            ),
            ("\"up\"", Some(PromqlProblem::Text)),
        ] {
            let found = written.parse::<PromqlExpression>().err();
            assert_eq!(found, problem, "{written}");
        }
        let unfinished = "sum(rate(requests[5m])".parse::<PromqlExpression>();
        assert!(matches!(unfinished, Err(PromqlProblem::DoesNotParse(why)) if !why.is_empty()));
    }
}
