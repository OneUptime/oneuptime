//! A service that Prometheus scrapes, from the remote write request that brings its histograms to
//! what is read of them: the requests an SLO counts, and a percentile.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{TimeDelta, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_domain_platform::slo_metric_counting::count_metric_steps;
use ou_domain_platform::state::{SloMetricKind, SloMetricQueryConfig};
use ou_ingest::wire::ProtoWriter;
use ou_monitor::infra_scoping::build_distribution_metric_sql;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, rows_once, send, Services, TestResult,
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

/// A native histogram with bounds of its own, whose first and last two buckets are empty: 3
/// checkouts took up to half a second and 7 up to one.
fn checkouts(ms: i64) -> Vec<u8> {
    let zigzag = |value: i64| ((value << 1) ^ (value >> 63)) as u64;
    let doubles = |values: &[f64]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let histogram = message(|histogram| {
        histogram.write_f64_field(2, 10.0);
        histogram.write_f64_field(3, 6.5);
        histogram.write_varint_field(4, zigzag(-53));
        let span = message(|span| {
            span.write_varint_field(1, zigzag(1));
            span.write_varint_field(2, 2);
        });
        histogram.write_bytes_field(11, &span);
        histogram.write_bytes_field(13, &doubles(&[3.0, 7.0]));
        histogram.write_varint_field(15, ms as u64);
        histogram.write_bytes_field(16, &doubles(&[0.1, 0.5, 1.0, 5.0]));
    });
    entry("checkout_seconds", &[], (4, histogram))
}

/// A project with an ingestion key; the key in plain text.
async fn project(pool: &PgPool) -> TestResult<(Uuid, String)> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{}", project.simple()))
    .execute(pool)
    .await?;
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES (1, $1, 'Prometheus', $2, $3, 'Server', true)"#,
    )
    .bind(project)
    .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
    .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
    .execute(pool)
    .await?;
    Ok((project, key))
}

#[test]
fn an_slo_counts_the_requests_of_a_service_that_prometheus_scrapes() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
            return Ok(());
        };
        let settings = [
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ];
        let pool = services.db.connect().await?;
        let (project, key) = project(&pool).await?;
        let files = image()?;
        let server = compose(&services.env(&settings), files.path(), Vec::new()).await?;
        mounted(&server).await?;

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
        entries.push(checkouts(second.timestamp_millis()));
        let stored = entries.len();
        let body = message(|request| {
            for entry in &entries {
                request.write_bytes_field(1, entry);
            }
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/prometheus/api/v1/write")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/x-protobuf")
            .body(Body::from(body))?;
        let answer = send(&server.router, request).await?;
        assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
        rows_once(&clickhouse, "SELECT name FROM MetricItemV3", stored).await?;

        // 60 more requests that went well and 5 that failed came between the two scrapes.
        let service: String = sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1 AND "name" = 'shop'"#,
        )
        .bind(project)
        .fetch_one(&pool)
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
            &clickhouse,
            &project.to_string(),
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

        // Half of the checkouts took up to the third bound: the middle of its bucket.
        let of_checkouts = [
            format!("projectId = '{project}'"),
            "name = 'checkout_seconds'".to_string(),
        ];
        let median = build_distribution_metric_sql(
            "checkout_seconds",
            &of_checkouts,
            Some("p50"),
            &[],
            None,
            now,
        );
        let read = rows_once(&clickhouse, &median, 1).await?;
        assert_eq!(read[0]["aggVal"], 0.75);
        Ok(())
    })
}
