//! What both versions of the service did in the gate's window (`CanaryEvaluationService.ts`): the
//! reads of their spans, exceptions and metrics, and the metrics the scorecard weighs. Reading
//! both in the same window leaves out what neither release did, such as the hour of the day or
//! another service's outage.

use super::analyzer::{Metric, Samples};
use super::payload::GateRequest;
use super::statistics::Rate;
use crate::slo::RELEASE_CHECK_MAX_VERSION_LENGTH;
use crate::slo_feed::js_round;
use crate::slo_metric_counting::SLO_RELEASE_CHECK_VERSION_ATTRIBUTE;
use chrono::{DateTime, Utc};
use futures::future::try_join_all;
use ou_config::js::{number_to_string, parse_float, utf16_len, value_to_string};
use ou_db_ch::statement::ParamOptions;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings,
    Statement, TimeoutOverflowMode, METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
use serde_json::Value;
use uuid::Uuid;

/// How long each of a gate's reads may take (`CANARY_QUERY_TIME_LIMIT_SECONDS`).
pub(super) const READ_TIME_LIMIT_SECONDS: u32 = 30;
/// The narrowest and widest bucket a request may ask for (`MIN_…`, `MAX_CANARY_BUCKET_SIZE_SECONDS`).
const BUCKET_SECONDS: std::ops::RangeInclusive<f64> = 5.0..=3600.0;
/// The widest bucket the gate picks itself (`MAX_DEFAULT_BUCKET_SIZE_SECONDS`).
const WIDEST_PICKED_BUCKET_SECONDS: f64 = 300.0;
/// About how many buckets a window is cut into (`TARGET_CANARY_BUCKETS`).
const TARGET_BUCKETS: f64 = 30.0;
/// The longest name of the attribute that holds the version (`MAX_CANARY_ATTRIBUTE_KEY_LENGTH`).
const LONGEST_ATTRIBUTE_KEY: usize = 200;
/// The status code of a span that failed (OTel's `STATUS_CODE_ERROR`).
const FAILED_SPAN_STATUS: i32 = 2;

/// How full a service's machines are, weighed when a request asks for it
/// (`DEFAULT_SATURATION_METRIC_SPECS`).
struct SaturationMetric {
    id: &'static str,
    name: &'static str,
    /// The metric's name in the telemetry.
    metric_name: &'static str,
    unit: &'static str,
}

const SATURATION_METRICS: [SaturationMetric; 2] = [
    SaturationMetric {
        id: "cpu_utilization",
        name: "CPU Utilization",
        metric_name: "process.cpu.utilization",
        unit: "ratio",
    },
    SaturationMetric {
        id: "memory_usage",
        name: "Memory Usage",
        metric_name: "process.memory.usage",
        unit: "bytes",
    },
];

/// Two versions of a service, and the window they are compared in (`CanaryCohortTelemetryQuery`).
#[derive(Debug, Clone)]
pub(super) struct Comparison {
    pub(super) project_id: Uuid,
    /// The service's own id, as its telemetry names it.
    pub(super) service_id: Uuid,
    pub(super) baseline_version: String,
    pub(super) canary_version: String,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    version_attribute: String,
    pub(super) bucket_seconds: f64,
    includes_saturation: bool,
}

/// The reads a comparison makes, all at once.
pub(super) struct Reads {
    pub(super) spans: Statement,
    pub(super) exceptions: Statement,
    /// One for each of [`SATURATION_METRICS`], none unless the request asks for them.
    pub(super) saturation: Vec<Statement>,
}

/// How each of the reads runs: one that takes too long is an error, never part of an answer.
pub(super) fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// What a comparison's reads answered, as ClickHouse gives its rows.
#[derive(Debug, Clone, Default)]
pub(super) struct Telemetry {
    pub(super) spans: Vec<Value>,
    pub(super) exceptions: Vec<Value>,
    pub(super) saturation: Vec<Vec<Value>>,
}

fn is_attribute_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= LONGEST_ATTRIBUTE_KEY
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
}

/// How wide a window's buckets are (`resolveBucketSizeInSeconds`), or why they cannot be as wide
/// as asked.
fn bucket_seconds_of(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    asked: Option<f64>,
) -> Result<f64, String> {
    if let Some(asked) = asked {
        return if BUCKET_SECONDS.contains(&asked) {
            Ok(asked)
        } else {
            Err(format!(
                "Send bucketSizeInSeconds as a whole number from {} to {}.",
                BUCKET_SECONDS.start(),
                BUCKET_SECONDS.end()
            ))
        };
    }
    let window_seconds = ((end - start).num_milliseconds() as f64 / 1000.0).max(1.0);
    Ok(js_round(window_seconds / TARGET_BUCKETS)
        .clamp(*BUCKET_SECONDS.start(), WIDEST_PICKED_BUCKET_SECONDS))
}

impl Comparison {
    /// The comparison `request` asks for (`validateRequest`), or why it cannot be made.
    pub(super) fn of(
        request: &GateRequest,
        project_id: Uuid,
        service_id: Uuid,
    ) -> Result<Self, String> {
        let is_too_long = |version: &str| utf16_len(version) > RELEASE_CHECK_MAX_VERSION_LENGTH;
        for (version, whose, field) in [
            (&request.baseline_version, "baseline", "baselineVersion"),
            (&request.canary_version, "canary", "canaryVersion"),
        ] {
            if is_too_long(version) {
                return Err(format!(
                    "Send the {whose}'s version as {field}, at most {RELEASE_CHECK_MAX_VERSION_LENGTH} characters long."
                ));
            }
        }
        let version_attribute = request
            .version_attribute
            .as_deref()
            .unwrap_or(SLO_RELEASE_CHECK_VERSION_ATTRIBUTE);
        if !is_attribute_key(version_attribute) {
            return Err(format!(
                "Send versionAttributeKey as an attribute key of at most {LONGEST_ATTRIBUTE_KEY} letters, digits, dots, underscores, colons, slashes and hyphens."
            ));
        }
        Ok(Self {
            project_id,
            service_id,
            baseline_version: request.baseline_version.clone(),
            canary_version: request.canary_version.clone(),
            start: request.start,
            end: request.end,
            version_attribute: version_attribute.to_string(),
            bucket_seconds: bucket_seconds_of(request.start, request.end, request.bucket_seconds)?,
            includes_saturation: request.includes_saturation,
        })
    }

    /// `attributes[<the version's attribute>]`.
    fn push_version(&self, statement: &mut Statement) {
        statement.push_sql("attributes[");
        statement.push_text_param(&self.version_attribute, ParamOptions::plain());
        statement.push_sql("]");
    }

    /// `IN (<the two versions>)`.
    fn push_in_versions(&self, statement: &mut Statement) {
        let versions = [self.baseline_version.clone(), self.canary_version.clone()];
        statement.push_sql(" IN (");
        statement.push_text_array_param(&versions, ParamOptions::plain());
        statement.push_sql(")");
    }

    /// The bucket `time` falls in, as the second it starts.
    fn push_bucket(&self, statement: &mut Statement, time: &str) {
        let width = number_to_string(self.bucket_seconds);
        statement.push_sql(&format!("intDiv(toUnixTimestamp({time}), "));
        statement.push_param(ChParamType::Int32, width.clone());
        statement.push_sql(") * ");
        statement.push_param(ChParamType::Int32, width);
    }

    /// The table, the project, the service and `more` of its rows, in the window and not past
    /// their retention.
    fn push_rows(&self, statement: &mut Statement, from: (&str, &str), time: &str, more: &str) {
        let (database, table) = from;
        statement.push_sql(" FROM ");
        statement.push_identifier(database);
        statement.push_sql(".");
        statement.push_identifier(table);
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id.to_string());
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, self.service_id.to_string());
        if !more.is_empty() {
            statement.push_sql(" AND name = ");
            statement.push_text_param(more, ParamOptions::plain());
        }
        statement.push_sql(&format!(" AND {time} >= "));
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.start),
        );
        statement.push_sql(&format!(" AND {time} < "));
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.end),
        );
    }

    /// Each version's requests, and their latency, by bucket (`buildSpanCohortStatement`): the
    /// spans a service was entered by, and those of them that failed.
    fn spans_statement(&self, database: &str) -> Statement {
        let mut statement = Statement::from_sql("SELECT ");
        self.push_version(&mut statement);
        statement.push_sql(" AS cohortVersion, ");
        self.push_bucket(&mut statement, "startTime");
        statement.push_sql(" AS bucketEpoch, count() AS spanCount, countIf(statusCode = ");
        statement.push_param(ChParamType::Int32, FAILED_SPAN_STATUS.to_string());
        statement.push_sql(
            ") AS errorSpanCount, \
             quantile(0.50)(toFloat64(durationUnixNano) / 1000000.0) AS p50Ms, \
             quantile(0.95)(toFloat64(durationUnixNano) / 1000000.0) AS p95Ms, \
             quantile(0.99)(toFloat64(durationUnixNano) / 1000000.0) AS p99Ms",
        );
        self.push_rows(&mut statement, (database, "SpanItemV3"), "startTime", "");
        statement.push_sql(" AND isEntrySpan = 1 AND retentionDate >= now() AND ");
        self.push_version(&mut statement);
        self.push_in_versions(&mut statement);
        statement.push_sql(" GROUP BY cohortVersion, bucketEpoch ORDER BY bucketEpoch ASC");
        statement
    }

    /// Each version's exceptions (`buildExceptionCohortStatement`), each counted once however
    /// often its report came in. The release an exception names is its version, before the
    /// attribute, unless the request reads the version from an attribute of its own.
    fn exceptions_statement(&self, database: &str) -> Statement {
        let reads_release = self.version_attribute == SLO_RELEASE_CHECK_VERSION_ATTRIBUTE;
        let mut statement = Statement::from_sql("SELECT ");
        if reads_release {
            statement.push_sql("if(ifNull(release, '') != '', ifNull(release, ''), ");
            self.push_version(&mut statement);
            statement.push_sql(")");
        } else {
            self.push_version(&mut statement);
        }
        statement.push_sql(" AS cohortVersion, count() AS exceptionCount");
        self.push_rows(&mut statement, (database, "ExceptionItemV3"), "time", "");
        statement.push_sql(" AND retentionDate >= now() AND ");
        if reads_release {
            statement.push_sql("(ifNull(release, '')");
            self.push_in_versions(&mut statement);
            statement.push_sql(" OR ");
        }
        self.push_version(&mut statement);
        self.push_in_versions(&mut statement);
        if reads_release {
            statement.push_sql(")");
        }
        statement.push_sql(" AND duplicateOf = '' GROUP BY cohortVersion");
        statement
    }

    /// Each version's mean of a metric by bucket (`buildMetricCohortStatement`): of its values, or
    /// of the means of its histograms. A point that says it has no value is left out.
    fn metric_statement(&self, database: &str, metric_name: &str) -> Statement {
        let mut statement = Statement::from_sql("SELECT ");
        self.push_version(&mut statement);
        statement.push_sql(" AS cohortVersion, ");
        self.push_bucket(&mut statement, "time");
        statement.push_sql(
            " AS bucketEpoch, avg(if(isNotNull(value), toFloat64(value), \
             if(ifNull(count, 0) > 0, toFloat64(ifNull(sum, 0)) / toFloat64(ifNull(count, 1)), NULL))) \
             AS metricPointValue",
        );
        self.push_rows(
            &mut statement,
            (database, "MetricItemV3"),
            "time",
            metric_name,
        );
        statement.push_sql(" AND retentionDate >= now() AND ");
        self.push_version(&mut statement);
        self.push_in_versions(&mut statement);
        statement.push_sql(&format!(
            " AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL} \
             GROUP BY cohortVersion, bucketEpoch ORDER BY bucketEpoch ASC"
        ));
        statement
    }

    /// The reads of both versions' telemetry in `database`.
    pub(super) fn reads(&self, database: &str) -> Reads {
        Reads {
            spans: self.spans_statement(database),
            exceptions: self.exceptions_statement(database),
            saturation: SATURATION_METRICS
                .iter()
                .filter(|_| self.includes_saturation)
                .map(|metric| self.metric_statement(database, metric.metric_name))
                .collect(),
        }
    }

    /// Reads both versions' telemetry.
    pub(super) async fn read(
        &self,
        clickhouse: &ClickHouseClient,
    ) -> Result<Telemetry, ClickHouseError> {
        let reads = self.reads(clickhouse.database());
        let settings = read_settings();
        let rows_of = |statement| clickhouse.query_statement_json_values(statement, &settings);
        let (spans, exceptions, saturation) = tokio::try_join!(
            rows_of(&reads.spans),
            rows_of(&reads.exceptions),
            try_join_all(reads.saturation.iter().map(rows_of)),
        )?;
        Ok(Telemetry {
            spans,
            exceptions,
            saturation,
        })
    }

    /// The metrics the scorecard weighs, of what the reads answered (`evaluate`).
    pub(super) fn metrics(&self, telemetry: &Telemetry) -> Vec<Metric> {
        let [baseline, canary] = self.requests(&telemetry.spans);
        let [baseline_exceptions, canary_exceptions] = self.exceptions(&telemetry.exceptions);
        let rate = |id, name, weight, baseline, canary| Metric {
            id,
            name,
            weight,
            is_critical: true,
            samples: Samples::Rates { baseline, canary },
        };
        let mut metrics = vec![
            rate(
                "error_rate",
                "Error Rate",
                30.0,
                baseline.failed,
                canary.failed,
            ),
            rate(
                "exception_rate",
                "Exception Rate",
                20.0,
                Rate {
                    events: baseline_exceptions,
                    total: baseline.failed.total,
                },
                Rate {
                    events: canary_exceptions,
                    total: canary.failed.total,
                },
            ),
        ];
        let latencies = [
            ("latency_p50", "Latency p50", 10.0, 2.0),
            ("latency_p95", "Latency p95", 15.0, 5.0),
            ("latency_p99", "Latency p99", 25.0, 10.0),
        ];
        for (((id, name, weight, least_shift), baseline), canary) in latencies
            .into_iter()
            .zip(baseline.latencies)
            .zip(canary.latencies)
        {
            metrics.push(Metric {
                id,
                name,
                weight,
                is_critical: false,
                samples: Samples::Series {
                    baseline,
                    canary,
                    unit: "ms",
                    least_relative_shift: 0.05,
                    least_shift,
                },
            });
        }
        for (metric, rows) in SATURATION_METRICS.iter().zip(&telemetry.saturation) {
            let [baseline, canary] = self.points(rows);
            metrics.push(Metric {
                id: metric.id,
                name: metric.name,
                weight: 10.0,
                is_critical: false,
                samples: Samples::Series {
                    baseline,
                    canary,
                    unit: metric.unit,
                    least_relative_shift: 0.1,
                    least_shift: 0.0,
                },
            });
        }
        metrics
    }

    /// Which of the two versions a row is of: 0 for the baseline, 1 for the canary.
    fn cohort(&self, row: &Value) -> Option<usize> {
        let version = row
            .get("cohortVersion")
            .filter(|version| !version.is_null())
            .map(value_to_string)
            .unwrap_or_default();
        if version == self.baseline_version {
            Some(0)
        } else if version == self.canary_version {
            Some(1)
        } else {
            None
        }
    }

    /// Each version's requests (`readSpanCohortTelemetry`).
    fn requests(&self, rows: &[Value]) -> [Requests; 2] {
        let mut requests = [Requests::default(), Requests::default()];
        for row in rows {
            let Some(of_version) = self.cohort(row).and_then(|at| requests.get_mut(at)) else {
                continue;
            };
            let spans = count(row.get("spanCount"));
            of_version.failed.total += spans;
            of_version.failed.events += count(row.get("errorSpanCount")).min(spans);
            if spans > 0.0 {
                for (latencies, name) in of_version
                    .latencies
                    .iter_mut()
                    .zip(["p50Ms", "p95Ms", "p99Ms"])
                {
                    latencies.extend(number(row.get(name)));
                }
            }
        }
        requests
    }

    /// How many exceptions each version raised (`readExceptionCohortTelemetry`).
    fn exceptions(&self, rows: &[Value]) -> [f64; 2] {
        let mut exceptions = [0.0; 2];
        for row in rows {
            if let Some(of_version) = self.cohort(row).and_then(|at| exceptions.get_mut(at)) {
                *of_version += count(row.get("exceptionCount"));
            }
        }
        exceptions
    }

    /// Each version's points of a metric (`readMetricCohortTelemetry`).
    fn points(&self, rows: &[Value]) -> [Vec<f64>; 2] {
        let mut points = [Vec::new(), Vec::new()];
        for row in rows {
            if let Some(of_version) = self.cohort(row).and_then(|at| points.get_mut(at)) {
                of_version.extend(number(row.get("metricPointValue")));
            }
        }
        points
    }
}

/// A version's requests in the window.
#[derive(Debug, Default)]
struct Requests {
    /// How many there were, and how many failed.
    failed: Rate,
    /// Their median, 95th and 99th percentile latency by bucket, in milliseconds.
    latencies: [Vec<f64>; 3],
}

/// A number of a row, which ClickHouse writes as a text when it is a large integer
/// (`toFiniteNumberOrNull`).
fn number(value: Option<&Value>) -> Option<f64> {
    let value = value.filter(|value| !value.is_null())?;
    value
        .as_f64()
        .or_else(|| Some(parse_float(&value_to_string(value))))
        .filter(|number| number.is_finite())
}

/// A count of a row: whole, and never below 0 (`toNonNegativeCount`).
fn count(value: Option<&Value>) -> f64 {
    number(value)
        .filter(|number| *number > 0.0)
        .map_or(0.0, js_round)
}
