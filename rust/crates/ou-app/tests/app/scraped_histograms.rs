//! A service that Prometheus scrapes, from the remote write request that brings its histograms to
//! what is read of them: the requests an SLO counts, and a percentile, which a chart, a monitor
//! and Ask AI are told alike.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::toolbox::{PgClickHouseToolExecutor, ToolCallerContext};
use ou_app::AppServer;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::slo_metric_counting::count_metric_steps;
use ou_domain_platform::state::{SloMetricKind, SloMetricQueryConfig};
use ou_ingest::wire::ProtoWriter;
use ou_monitor::infra_scoping::{build_distribution_metric_sql, MetricRows};
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Map};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, rows_once, send, signed_in_owner,
    Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("scraped-histograms-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("scraped-histograms-", "cluster-0123456789");
const REQUESTS: &str = "http_request_duration_seconds";

fn message(write: impl FnOnce(&mut ProtoWriter)) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    write(&mut writer);
    writer.into_bytes()
}

/// An entry of a request (`TimeSeries`) of a series of the job `shop`: a sample (2) or a native
/// histogram (4).
fn entry(name: &str, labels: &[(&str, &str)], (field, holds): (u32, Vec<u8>)) -> Vec<u8> {
    message(|series| {
        for (name, value) in [("__name__", name), ("job", "shop")].iter().chain(labels) {
            let label = message(|label| {
                label.write_string_field(1, name);
                label.write_string_field(2, value);
            });
            series.write_bytes_field(1, &label);
        }
        series.write_bytes_field(field, &holds);
    })
}

fn sample(value: f64, ms: i64) -> (u32, Vec<u8>) {
    let sample = message(|sample| {
        sample.write_f64_field(1, value);
        sample.write_varint_field(2, ms as u64);
    });
    (2, sample)
}

/// What one scrape read of the histogram, without its type, which Prometheus sends in requests
/// of their own: for each status how many requests there were, and how many took half a second at
/// most.
fn scrape(ms: i64, statuses: [(&str, f64, f64); 2]) -> Vec<Vec<u8>> {
    let mut entries = Vec::new();
    for (status, all, fast) in statuses {
        let code = ("code", status);
        let part = |part: &str| format!("{REQUESTS}_{part}");
        for (bound, count) in [("0.5", fast), ("+Inf", all)] {
            let labels = [code, ("le", bound)];
            entries.push(entry(&part("bucket"), &labels, sample(count, ms)));
        }
        entries.push(entry(&part("sum"), &[code], sample(all * 0.4, ms)));
        entries.push(entry(&part("count"), &[code], sample(all, ms)));
    }
    entries
}

/// A native histogram with bounds of its own, whose first and last two buckets are empty: so many
/// checkouts took up to half a second, and so many up to one.
fn checkouts(ms: i64, [fast, slow]: [f64; 2]) -> Vec<u8> {
    let zigzag = |value: i64| ((value << 1) ^ (value >> 63)) as u64;
    let doubles = |values: &[f64]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let histogram = message(|histogram| {
        histogram.write_f64_field(2, fast + slow);
        histogram.write_f64_field(3, fast * 0.3 + slow * 0.8);
        histogram.write_varint_field(4, zigzag(-53));
        let span = message(|span| {
            span.write_varint_field(1, zigzag(1));
            span.write_varint_field(2, 2);
        });
        histogram.write_bytes_field(11, &span);
        histogram.write_bytes_field(13, &doubles(&[fast, slow]));
        histogram.write_varint_field(15, ms as u64);
        histogram.write_bytes_field(16, &doubles(&[0.1, 0.5, 1.0, 5.0]));
    });
    entry("checkout_seconds", &[], (4, histogram))
}

/// A project on a server of its own, which takes the telemetry of its services.
struct Shop {
    _services: Services,
    _database: TestClickHouseDatabase,
    _files: TempDir,
    pool: PgPool,
    clickhouse: ClickHouseClient,
    server: AppServer,
    project: Uuid,
    /// Its ingestion key, in plain text.
    key: String,
    /// What the browser of its owner sends.
    cookie: String,
}

impl Shop {
    /// `None` without the test's databases.
    async fn open() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
            return Ok(None);
        };
        let env = services.env(&[
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ]);
        let pool = services.db.connect().await?;
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let key = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey"
               ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
               VALUES (1, $1, 'Prometheus', $2, $3, 'Server', true)"#,
        )
        .bind(project)
        .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
        .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _services: services,
            _database: database,
            _files: files,
            pool,
            clickhouse,
            server,
            project,
            key,
            cookie,
        }))
    }

    /// Has Prometheus send `entries` in one request.
    async fn is_sent(&self, entries: &[Vec<u8>]) -> TestResult {
        let body = message(|request| {
            for entry in entries {
                request.write_bytes_field(1, entry);
            }
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/prometheus/api/v1/write")
            .header("authorization", format!("Bearer {}", self.key))
            .header("content-type", "application/x-protobuf")
            .body(Body::from(body))?;
        let answer = send(&self.server.router, request).await?;
        assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
        Ok(())
    }

    /// Waits until this many data points are stored.
    async fn has_stored(&self, data_points: usize) -> TestResult {
        let names = "SELECT name FROM MetricItemV3";
        rows_once(&self.clickhouse, names, data_points).await?;
        Ok(())
    }

    /// The figures a chart draws for a percentile: the pod, when it has a line for each, and the
    /// value.
    async fn on_a_chart(&self, asked: &Percentile<'_>) -> TestResult<Vec<(String, f64)>> {
        let project = self.project.to_string();
        let headers = [
            ("cookie", self.cookie.as_str()),
            ("tenantid", project.as_str()),
        ];
        let (start, end) = (asked.start.to_rfc3339(), asked.end.to_rfc3339());
        let request = json!({ "aggregateBy": {
            "aggregationType": asked.name,
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "startTimestamp": start,
            "endTimestamp": end,
            "query": {
                "name": asked.metric,
                "time": { "_type": "InBetween", "startValue": start, "endValue": end },
            },
            "groupByAttributeKeys": asked.group_by,
            "limit": 100,
            "skip": 0,
        } });
        let route = "/api/metrics/aggregate";
        let answer = post_json(&self.server.router, route, &request, &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let answer = answer.json()?;
        let rows = answer["data"].as_array().ok_or("no rows")?;
        let figures = rows.iter().map(|row| {
            let pod = row["attributes"]["pod"].as_str().unwrap_or_default();
            (pod.to_owned(), row["value"].as_f64())
        });
        in_order(figures)
    }

    /// What a monitor compares with its threshold.
    async fn to_a_monitor(&self, asked: &Percentile<'_>) -> TestResult<Vec<(String, f64)>> {
        let clauses = [
            format!("projectId = '{}'", self.project),
            format!("name = '{}'", asked.metric),
        ];
        let group_by: Vec<String> = asked.group_by.iter().map(ToString::to_string).collect();
        let rows = MetricRows {
            metric_name: asked.metric,
            conditions: &clauses,
            starts: &[asked.start],
            lasting: asked.end - asked.start,
            only_latest: false,
        };
        let (name, minute) = (Some(asked.name), Some(60));
        let sql = build_distribution_metric_sql(&rows, name, &group_by, minute, asked.end);
        let rows = rows_once(&self.clickhouse, &sql, 1).await?;
        let figures = rows.iter().map(|row| {
            let pod = row["g_0"].as_str().unwrap_or_default();
            (pod.to_owned(), row["aggVal"].as_f64())
        });
        in_order(figures)
    }

    /// What Ask AI is told by the tool it reads metrics with.
    async fn to_ask_ai(&self, asked: &Percentile<'_>) -> TestResult<Vec<(String, f64)>> {
        let caller = ToolCallerContext {
            project_id: self.project,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        };
        let arguments = Map::from_iter([
            ("metricName".to_owned(), json!(asked.metric)),
            ("aggregationType".to_owned(), json!(asked.name)),
            ("startTime".to_owned(), json!(asked.start.to_rfc3339())),
            ("endTime".to_owned(), json!(asked.end.to_rfc3339())),
            ("groupBy".to_owned(), json!(asked.group_by)),
        ]);
        let told = PgClickHouseToolExecutor::new(self.pool.clone(), None, caller)
            .execute_observability_tool(&self.project.to_string(), "query_metrics", &arguments)
            .await?;
        assert!(told.success, "{}", told.text);
        // A line has a data point, or all that is told of a series.
        let lines = told.text.lines().filter_map(|line| line.strip_prefix("- "));
        let figures = lines.map(|line| {
            let cell = |name: &str| line.split(" | ").find_map(|cell| cell.strip_prefix(name));
            let value = cell("value=").or_else(|| cell("latest="));
            let pod = cell("series=pod=").unwrap_or_default();
            (pod.to_owned(), value.and_then(|value| value.parse().ok()))
        });
        in_order(figures)
    }
}

/// A percentile of a metric, of all of it or for each value of an attribute.
struct Percentile<'a> {
    metric: &'a str,
    name: &'a str,
    group_by: &'a [&'a str],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// Figures by the name of the pod they are of.
fn in_order(
    figures: impl Iterator<Item = (String, Option<f64>)>,
) -> TestResult<Vec<(String, f64)>> {
    let mut figures = figures
        .map(|(pod, value)| Ok((pod, value.ok_or("a figure is no number")?)))
        .collect::<TestResult<Vec<(String, f64)>>>()?;
    figures.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(figures)
}

#[test]
fn an_slo_counts_the_requests_of_a_service_that_prometheus_scrapes() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(shop) = Shop::open().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let (first, second) = (now - TimeDelta::minutes(2), now - TimeDelta::minutes(1));
        let mut entries = scrape(
            first.timestamp_millis(),
            [("200", 100.0, 80.0), ("500", 10.0, 1.0)],
        );
        entries.extend(scrape(
            second.timestamp_millis(),
            [("200", 160.0, 130.0), ("500", 15.0, 1.0)],
        ));
        entries.push(checkouts(first.timestamp_millis(), [40.0, 0.0]));
        entries.push(checkouts(second.timestamp_millis(), [43.0, 7.0]));
        shop.is_sent(&entries).await?;
        shop.has_stored(entries.len()).await?;

        // 60 more requests that went well and 5 that failed came between the two scrapes.
        let service: String = sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1 AND "name" = 'shop'"#,
        )
        .bind(shop.project)
        .fetch_one(&shop.pool)
        .await?;
        let slo = SloMetricQueryConfig {
            metric_name: format!("{REQUESTS}_count"),
            kind: SloMetricKind::Counter,
            good_filter: Some("@code:200".to_string()),
            good_at_or_under: None,
            filter: None,
        };
        let range = (now - TimeDelta::minutes(10), now);
        let steps = count_metric_steps(
            &shop.clickhouse,
            &shop.project.to_string(),
            &[service],
            &slo,
            range,
            300,
        )
        .await?;
        let counted = steps.iter().fold((0.0, 0.0), |(good, total), step| {
            (good + step.1, total + step.2)
        });
        assert_eq!(counted, (60.0, 65.0));

        // Half of the checkouts between them took up to the third bound: the middle of its bucket.
        let of_checkouts = [
            format!("projectId = '{}'", shop.project),
            "name = 'checkout_seconds'".to_string(),
        ];
        let checkouts = MetricRows {
            metric_name: "checkout_seconds",
            conditions: &of_checkouts,
            starts: &[range.0],
            lasting: range.1 - range.0,
            only_latest: false,
        };
        let median = build_distribution_metric_sql(&checkouts, Some("p50"), &[], None, now);
        let read = rows_once(&shop.clickhouse, &median, 1).await?;
        assert_eq!(read[0]["aggVal"], 0.75);
        Ok(())
    })
}

/// Two pods whose requests both Prometheus and OpenTelemetry count, one bucket at a time and as
/// one histogram, and a third that had none yet. Whoever reads a percentile of either is told the
/// same time.
#[test]
fn a_percentile_is_one_on_a_chart_to_a_monitor_and_to_ask_ai() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(shop) = Shop::open().await? else {
            return Ok(());
        };
        let scraped = format!("{REQUESTS}_bucket");
        let sent_whole = "http.server.request.duration";
        let end = Utc::now();
        let minute = end.duration_trunc(TimeDelta::minutes(1))? - TimeDelta::minutes(2);
        let (mut entries, mut histograms) = (Vec::new(), Vec::new());
        // Those that took up to 0.1, 0.5, 1 and 2 seconds, and those that took longer.
        for (pod, seconds, requests) in [
            ("pod-a", 5, [70_u32, 20, 6, 3, 1]),
            ("pod-b", 12, [10, 10, 60, 17, 3]),
            ("pod-c", 19, [0, 0, 0, 0, 0]),
        ] {
            let at = minute + TimeDelta::seconds(seconds);
            let mut so_far = 0;
            for (bound, count) in ["0.1", "0.5", "1", "2", "+Inf"].into_iter().zip(requests) {
                so_far += count;
                // 900 slow requests that each pod had answered a minute before.
                let slow = if bound == "+Inf" { 900 } else { 0 };
                for (at, count) in [(at - TimeDelta::minutes(1), slow), (at, slow + so_far)] {
                    let sample = sample(f64::from(count), at.timestamp_millis());
                    entries.push(entry(&scraped, &[("pod", pod), ("le", bound)], sample));
                }
            }
            histograms.push(json!({
                "attributes": [{ "key": "pod", "value": { "stringValue": pod } }],
                "timeUnixNano": at.timestamp_nanos_opt().ok_or("no time")?.to_string(),
                "count": so_far.to_string(),
                "sum": f64::from(so_far) * 0.4,
                "explicitBounds": [0.1, 0.5, 1.0, 2.0],
                "bucketCounts": requests.map(|requests| requests.to_string()),
            }));
        }
        shop.is_sent(&entries).await?;
        let histograms_sent = histograms.len();
        let histogram = json!({ "aggregationTemporality": 1, "dataPoints": histograms });
        let metric = json!({ "name": sent_whole, "unit": "s", "histogram": histogram });
        let service = json!({ "key": "service.name", "value": { "stringValue": "shop" } });
        let sent = json!({ "resourceMetrics": [{
            "resource": { "attributes": [service] },
            "scopeMetrics": [{ "metrics": [metric] }],
        }] });
        let token = [("x-oneuptime-token", shop.key.as_str())];
        let taken = post_json(&shop.server.router, "/otlp/v1/metrics", &sent, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
        shop.has_stored(entries.len() + histograms_sent).await?;

        for (name, of_all, [of_a, of_b]) in [
            ("P50", 0.3, [0.05, 0.75]),
            ("P95", 1.5, [0.75, 1.5]),
            ("P99", 3.0, [1.5, 3.0]),
        ] {
            for metric in [scraped.as_str(), sent_whole] {
                let of_pods = vec![("pod-a".to_owned(), of_a), ("pod-b".to_owned(), of_b)];
                for (group_by, expected) in [
                    (&[][..], vec![(String::new(), of_all)]),
                    (&["pod"][..], of_pods),
                ] {
                    let asked = Percentile {
                        metric,
                        name,
                        group_by,
                        start: end - TimeDelta::minutes(5),
                        end,
                    };
                    let case = format!("{name} of {metric} by {group_by:?}");
                    let on_a_chart = shop.on_a_chart(&asked).await?;
                    assert_eq!(on_a_chart, expected, "{case}, on a chart");
                    let to_a_monitor = shop.to_a_monitor(&asked).await?;
                    assert_eq!(to_a_monitor, expected, "{case}, to a monitor");
                    let to_ask_ai = shop.to_ask_ai(&asked).await?;
                    assert_eq!(to_ask_ai, expected, "{case}, to Ask AI");
                }
            }
        }
        Ok(())
    })
}
