//! OneUptime AI's `lookup_context` answers what its `type` asks of the project, as Node's
//! `LookupContextTool` did: the project's services by name with their ids, its metrics' names, or
//! the keys of a signal's attributes - the last day's, each once, a metric's own when one is named.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::{
    HttpClickHouseQueryClient, ObservabilityToolExecutor, PgClickHouseToolExecutor,
    ToolCallerContext,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

async fn project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING "_id""#,
    )
    .bind(name)
    .bind(format!(
        "{}-{}",
        name.to_lowercase(),
        Uuid::new_v4().simple()
    ))
    .fetch_one(pool)
    .await
}

async fn service(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, $2, $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// One telemetry row of `project` at `at`, with `attributes`, and `fields` of its own.
fn row(project: Uuid, at: DateTime<Utc>, attributes: Value, fields: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": Uuid::new_v4().to_string(),
        "attributes": attributes,
        "retentionDate": to_the_second(at + Duration::days(15)),
        "createdAt": to_the_second(at),
    });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    row
}

fn args(pairs: Value) -> Map<String, Value> {
    pairs.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn lookup_context_answers_what_its_type_asks_of_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (database, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "MetricItemV3",
            "MutableMetricItem",
            "SpanItemV3",
        ])
        .await?
    );
    let shop = project(&pool, "Shop").await?;
    let other = project(&pool, "Other").await?;
    let checkout = service(&pool, shop, "checkout").await?;
    let payments = service(&pool, shop, "payments").await?;
    service(&pool, other, "billing").await?;
    let gone = service(&pool, shop, "gone").await?;
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(gone)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MetricType" (version, "projectId", name) VALUES (1, $1, 'system.cpu.utilization'), (1, $1, 'cart.size'), (1, $2, 'invoices')"#,
    )
    .bind(shop)
    .bind(other)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let insert = |table: &'static str, rows: Vec<Value>| {
        let clickhouse = &clickhouse;
        async move {
            let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
            clickhouse
                .insert_json_each_row_bytes(table, lines.as_bytes())
                .await
        }
    };
    let at = |time: DateTime<Utc>| json!({ "time": precise(time) });
    insert(
        "LogItemV3",
        vec![
            row(
                shop,
                now - Duration::minutes(5),
                json!({ "http.method": "GET", "Host.name": "a", "host.name": "b", "http_method": "x" }),
                at(now - Duration::minutes(5)),
            ),
            // Not seen in the last day, and another project's.
            row(
                shop,
                now - Duration::days(2),
                json!({ "old.key": "v" }),
                at(now - Duration::days(2)),
            ),
            row(
                other,
                now - Duration::minutes(5),
                json!({ "secret.key": "v" }),
                at(now - Duration::minutes(5)),
            ),
        ],
    )
    .await?;
    let metric = |name: &str, attributes: Value| {
        let mut fields = at(now - Duration::minutes(3));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert("name".to_string(), json!(name));
        }
        row(shop, now - Duration::minutes(3), attributes, fields)
    };
    insert(
        "MetricItemV3",
        vec![
            metric("cart.size", json!({ "region": "eu" })),
            metric(
                "system.cpu.utilization",
                json!({ "state": "idle", "cpu": "0" }),
            ),
        ],
    )
    .await?;
    // A metric OneUptime records itself keeps every version of a point: its latest counts, and
    // a point deleted since counts for nothing.
    let point = |id: &str, version: u64, is_deleted: bool, attributes: Value| {
        let mut fields = at(now - Duration::minutes(2));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert(
                "name".to_string(),
                json!("oneuptime.incident.time-to-resolve"),
            );
            fields.insert("metricPointId".to_string(), json!(id));
            fields.insert("primaryEntityType".to_string(), json!("Incident"));
            fields.insert("version".to_string(), json!(version));
            fields.insert("isDeleted".to_string(), json!(is_deleted));
        }
        let mut point = row(shop, now - Duration::minutes(2), attributes, fields);
        if let Some(point) = point.as_object_mut() {
            point.insert("primaryEntityId".to_string(), json!("incident-1"));
        }
        point
    };
    insert(
        "MutableMetricItem",
        vec![
            point(
                "p1",
                1,
                false,
                json!({ "severity": "High", "was.there": "x" }),
            ),
            point("p1", 2, false, json!({ "severity": "High" })),
            point("p2", 1, false, json!({ "deleted.since": "y" })),
            point("p2", 2, true, json!({ "deleted.since": "y" })),
        ],
    )
    .await?;
    insert(
        "SpanItemV3",
        vec![row(
            shop,
            now - Duration::minutes(1),
            json!({ "db.system": "postgresql" }),
            json!({
                "startTime": precise(now - Duration::minutes(1)),
                "endTime": precise(now - Duration::minutes(1) + Duration::milliseconds(40)),
                "traceId": "t1",
                "spanId": "s1",
                "name": "SELECT",
            }),
        )],
    )
    .await?;

    let server = database.server();
    let reader = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        database.database(),
    )?;
    let executor = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::new(reader)),
        ToolCallerContext {
            project_id: shop,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            allowed_label_ids: Vec::new(),
            shared_report_of: None,
        },
    );
    let lookup = |arguments: Value| {
        let executor = &executor;
        async move {
            executor
                .execute_observability_tool(&shop.to_string(), "lookup_context", &args(arguments))
                .await
        }
    };
    let answer = |arguments: Value| {
        let lookup = &lookup;
        async move {
            let outcome = lookup(arguments).await?;
            serde_json::from_str::<Value>(&outcome.text)
                .map(|answer| (answer, outcome.row_count))
                .map_err(|error| error.to_string())
        }
    };

    // The services, by name, each with its id: the project's own, deleted ones left out.
    assert_eq!(
        answer(json!({ "type": "services" })).await?,
        (
            json!({ "services": [
                { "id": checkout.to_string(), "name": "checkout" },
                { "id": payments.to_string(), "name": "payments" },
            ] }),
            Some(2)
        )
    );
    assert_eq!(
        answer(json!({ "type": "services", "nameSearch": " PAY " })).await?,
        (
            json!({ "services": [{ "id": payments.to_string(), "name": "payments" }] }),
            Some(1)
        )
    );
    // A search is for the text itself.
    assert_eq!(
        answer(json!({ "type": "services", "nameSearch": "%" })).await?,
        (json!({ "services": [] }), Some(0))
    );

    // The metrics' names.
    assert_eq!(
        answer(json!({ "type": "metricNames" })).await?,
        (
            json!({ "metricNames": ["cart.size", "system.cpu.utilization"] }),
            Some(2)
        )
    );
    assert_eq!(
        answer(json!({ "type": "metricNames", "nameSearch": "CPU" })).await?,
        (
            json!({ "metricNames": ["system.cpu.utilization"] }),
            Some(1)
        )
    );

    // A signal's attribute keys: the logs' by default, the last day's, in localeCompare's order.
    assert_eq!(
        answer(json!({ "type": "attributeKeys" })).await?,
        (
            json!({
                "telemetryType": "Log",
                "attributeKeys": ["host.name", "Host.name", "http_method", "http.method"],
                "count": 4,
            }),
            Some(4)
        )
    );
    assert_eq!(
        answer(json!({ "type": "attributeKeys", "telemetryType": "Log", "nameSearch": "HTTP" }))
            .await?
            .0["attributeKeys"],
        json!(["http_method", "http.method"])
    );
    // One metric's keys, every metric's, and those of a metric OneUptime records itself.
    assert_eq!(
        answer(
            json!({ "type": "attributeKeys", "telemetryType": "Metric", "metricName": "cart.size" })
        )
        .await?,
        (
            json!({
                "telemetryType": "Metric",
                "metricName": "cart.size",
                "attributeKeys": ["region"],
                "count": 1,
            }),
            Some(1)
        )
    );
    assert_eq!(
        answer(json!({ "type": "attributeKeys", "telemetryType": "Metric" }))
            .await?
            .0["attributeKeys"],
        json!(["cpu", "region", "state"])
    );
    assert_eq!(
        answer(json!({
            "type": "attributeKeys",
            "telemetryType": "Metric",
            "metricName": "oneuptime.incident.time-to-resolve",
        }))
        .await?
        .0["attributeKeys"],
        json!(["severity"])
    );
    // A metric is named only for a metric's keys.
    assert_eq!(
        answer(
            json!({ "type": "attributeKeys", "telemetryType": "Trace", "metricName": "cart.size" })
        )
        .await?,
        (
            json!({ "telemetryType": "Trace", "attributeKeys": ["db.system"], "count": 1 }),
            Some(1)
        )
    );
    // A profile has no attribute keys, and a security event's are not read.
    for telemetry_type in ["Profile", "SecurityEvent"] {
        assert_eq!(
            answer(json!({ "type": "attributeKeys", "telemetryType": telemetry_type })).await?,
            (
                json!({ "telemetryType": telemetry_type, "attributeKeys": [], "count": 0 }),
                Some(0)
            )
        );
    }

    // What it does not know, it says.
    assert_eq!(
        lookup(json!({ "type": "attributeKeys", "telemetryType": "Logs" }))
            .await
            .err(),
        Some("Invalid telemetryType: Logs".to_string())
    );
    assert_eq!(
        lookup(json!({ "type": "people" })).await.err(),
        Some(
            "Invalid lookup type: people. Use one of: services, metricNames, attributeKeys."
                .to_string()
        )
    );
    assert_eq!(
        lookup(json!({})).await.err(),
        Some(
            "Invalid lookup type: undefined. Use one of: services, metricNames, attributeKeys."
                .to_string()
        )
    );
    Ok(())
}
