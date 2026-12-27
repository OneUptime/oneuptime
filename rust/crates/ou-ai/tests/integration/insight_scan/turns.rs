//! More services have a problem than an hourly look reads closely: they take turns, so that every
//! one has its finding (#18822, #19181).

use std::collections::BTreeSet;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use ou_cache::{AtomicCacheBackend, CacheError};

use super::*;

/// Whether each scan has its hourly and daily looks, as if the time for them had passed.
#[derive(Debug)]
pub(super) struct LooksAreDue(pub(super) bool);

#[async_trait]
impl AtomicCacheBackend for LooksAreDue {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: StdDuration,
    ) -> Result<bool, CacheError> {
        Ok(self.0)
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(false)
    }
}

/// `count` requests of an operation in the last hour, each its trace's first span.
fn requests(
    project_id: Uuid,
    service_id: Uuid,
    name: &str,
    count: i64,
    duration_ms: i64,
) -> Vec<Value> {
    let first = Utc::now() - Duration::minutes(50);
    (0..count)
        .map(|index| {
            span_row(SpanSeed {
                project_id,
                service_id,
                trace_id: &Uuid::new_v4().simple().to_string(),
                span_id: format!("root{index}"),
                parent_span_id: None,
                name,
                kind: "SPAN_KIND_SERVER",
                start: first + Duration::seconds(index * 20),
                duration_ms,
                status_code: 1,
                status_message: "",
                events: json!([]),
                attributes: json!({}),
            })
        })
        .collect()
}

/// A service whose `GET /orders` is slow; its slowest request runs the same query 40 times.
fn slow_orders(project_id: Uuid, service_id: Uuid, duration_ms: i64) -> Vec<Value> {
    let mut spans = requests(project_id, service_id, "GET /orders", 80, duration_ms);
    let slowest = Uuid::new_v4().simple().to_string();
    let start = Utc::now() - Duration::minutes(20);
    let request = |span_id: String, name, kind, start, duration_ms, attributes| {
        span_row(SpanSeed {
            project_id,
            service_id,
            trace_id: &slowest,
            parent_span_id: (span_id != "slowest").then_some("slowest"),
            span_id,
            name,
            kind,
            start,
            duration_ms,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes,
        })
    };
    spans.push(request(
        "slowest".to_string(),
        "GET /orders",
        "SPAN_KIND_SERVER",
        start,
        duration_ms + 10,
        json!({}),
    ));
    for index in 0..40 {
        spans.push(request(
            format!("query{index}"),
            "SELECT orders",
            "SPAN_KIND_CLIENT",
            start + Duration::milliseconds(100 + index * 45),
            40,
            json!({
                "db.system": "postgresql",
                "db.statement": format!("SELECT * FROM orders WHERE id = {index}"),
            }),
        ));
    }
    spans
}

/// The project's findings of slow operations, by fingerprint.
async fn slow_operations(pool: &PgPool, project_id: Uuid) -> Result<BTreeSet<String>, sqlx::Error> {
    let found: Vec<String> = sqlx::query_scalar(
        r#"SELECT fingerprint FROM "AIInsight"
            WHERE "projectId" = $1 AND "insightType" = 'TraceSlowOperation'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
}

/// Ten slow services, and three hosts that are slower than any of them: every service has its
/// finding after four looks of three services. The slowest has a finding already, so it comes
/// after those that have none; the hosts take no service's place.
#[tokio::test]
async fn ten_slow_services_have_their_finding_after_four_looks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_lane_project(&pool, true, false).await?;
    let mut services = Vec::new();
    let mut spans = Vec::new();
    for index in 0..10 {
        let service = seed_service(&pool, project_id, &format!("service-{index}")).await?;
        spans.extend(slow_orders(project_id, service, 2200 - index * 20));
        services.push(service);
    }
    for _ in 0..3 {
        spans.extend(slow_orders(project_id, Uuid::new_v4(), 3000));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "telemetryServiceId", "firstSeenAt",
               "lastSeenAt")
           VALUES (1, $1, 'TraceSlowOperation', 'ActionRequired', 'High', 'known', 'Known',
               'Known.', $2, now() - interval '1 day', now() - interval '1 hour')"#,
    )
    .bind(project_id)
    .bind(services[0])
    .execute(&pool)
    .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse),
        products(&pool, ""),
        Some(Arc::new(LocalCacheBackend::new(100)) as Arc<dyn CacheBackend>),
    )
    .with_look_claims(Arc::new(LooksAreDue(true)));
    // The services in the order of their turns.
    let turns = services[1..].iter().chain(&services[..1]);
    let of_service = |id: &Uuid| format!("trace-slow:{id}:GET /orders");
    for found_after in [3, 6, 9, 10] {
        scanner.scan_all_projects(&never_out_of_time).await;
        let mut expected: BTreeSet<String> =
            turns.clone().take(found_after).map(of_service).collect();
        expected.insert("known".to_string());
        assert_eq!(slow_operations(&pool, project_id).await?, expected);
    }
    Ok(())
}

/// Five services send traces and no metrics, and a look files three of them: the next one goes on
/// with the others. What two hundred hosts send, each more than any service, takes no place of a
/// service's metric.
#[tokio::test]
async fn the_look_at_metrics_comes_to_every_service_in_its_turn() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let hour = hour_of_metrics().await?;
    let project_id = seed_lane_project(&pool, false, false).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableMetricInsights" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let shop = seed_service(&pool, project_id, "shop").await?;
    let mut services = Vec::new();
    let mut spans = Vec::new();
    for index in 0..5 {
        let service_id = seed_service(&pool, project_id, &format!("worker-{index}")).await?;
        services.push(service_id);
        for span in 0..1050 - index * 10 {
            spans.push(span_row(SpanSeed {
                project_id,
                service_id,
                trace_id: &Uuid::new_v4().simple().to_string(),
                span_id: format!("root{span}"),
                parent_span_id: None,
                name: "run job",
                kind: "SPAN_KIND_INTERNAL",
                start: hour + Duration::seconds(60 + span * 3),
                duration_ms: 20,
                status_code: 1,
                status_message: "",
                events: json!([]),
                attributes: json!({}),
            }));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    for (entity, name, attributes, points) in [
        (
            "concat('host-', toString(number % 201))".to_string(),
            "system.cpu.time",
            "map('cpu', toString(number % 8))",
            201 * 1_300,
        ),
        (
            format!("'{shop}'"),
            "cart.items",
            "map('user.id', toString(100000 + number))",
            1_200,
        ),
    ] {
        clickhouse
            .execute(&format!(
                "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
                 retentionDate, name, metricPointType, attributes, value, time, timeUnixNano) \
                 SELECT toString(generateUUIDv4()), now(), '{project_id}', {entity}, \
                 toDateTime('2099-01-01 00:00:00'), '{name}', 'Gauge', {attributes}, 1, \
                 toDateTime64({} + number % 3000, 9, 'UTC') AS at, \
                 toUnixTimestamp64Nano(at) FROM numbers({points})",
                hour.timestamp()
            ))
            .await?;
    }

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse),
        products(&pool, ""),
        Some(Arc::new(LocalCacheBackend::new(100)) as Arc<dyn CacheBackend>),
    )
    .with_look_claims(Arc::new(LooksAreDue(true)));
    for found_after in [3, 5] {
        scanner.scan_all_projects(&never_out_of_time).await;
        let found: Vec<String> =
            sqlx::query_scalar(r#"SELECT fingerprint FROM "AIInsight" WHERE "projectId" = $1"#)
                .bind(project_id)
                .fetch_all(&pool)
                .await?;
        let found: BTreeSet<String> = found.into_iter().collect();
        let mut expected: BTreeSet<String> = services[..found_after]
            .iter()
            .map(|id| format!("metric-missing-metrics:{id}"))
            .collect();
        expected.insert(format!(
            "metric-high-cardinality:{shop}:attribute:cart.items"
        ));
        assert_eq!(found, expected);
    }
    Ok(())
}

/// Reports that hardly ever run, each slower than the checkout everybody waits for: too few to
/// say anything about, they leave the slow operations' places to those that ran often enough.
#[tokio::test]
async fn rare_slow_reports_do_not_hide_a_slow_checkout() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_lane_project(&pool, true, false).await?;
    let shop = seed_service(&pool, project_id, "shop").await?;
    let mut spans = slow_orders(project_id, shop, 2000);
    for name in [
        "sales", "stock", "returns", "refunds", "taxes", "coupons", "carts", "visits", "searches",
        "reviews",
    ] {
        let report = format!("GET /reports/{name}");
        spans.extend(requests(project_id, shop, &report, 2, 20_000));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    let scanner = InsightScanner::new(pool.clone(), Some(clickhouse), products(&pool, ""), None)
        .with_look_claims(Arc::new(LooksAreDue(true)));
    scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(
        slow_operations(&pool, project_id).await?,
        BTreeSet::from([format!("trace-slow:{shop}:GET /orders")])
    );
    Ok(())
}
