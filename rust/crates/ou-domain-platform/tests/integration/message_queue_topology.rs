//! The queues topology (`POST /api/telemetry/message-queues/topology`) over a PostgreSQL and a
//! ClickHouse database of the test's own: each live queue's flows are the spans that carry
//! the `message.queue` key ingest stamps on them, so the topology keys a queue as ingest
//! does - from the identity its stored identifier holds (#15306).
use crate::common;
use crate::common::{member_headers, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_telemetry::correlation::MessagingEntityKeys;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

const TOPOLOGY: &str = "/api/telemetry/message-queues/topology";

/// The platform's router over `pool`, reading spans from `clickhouse`.
fn platform_over(pool: &PgPool, clickhouse: &TestClickHouseDatabase) -> (Router, Arc<TwinStore>) {
    let mut ch = ClickHouseConfig::new(clickhouse.server().base_url.clone());
    ch.database = clickhouse.database().to_string();
    ch.username = clickhouse.server().username.clone();
    ch.password = clickhouse.server().password.clone();
    let config = PlatformConfig::default().with_clickhouse(ch);
    let store = TwinStore::over(pool.clone(), &config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    (common::router(Arc::new(state)), store)
}

/// A messaging span of `service`, as the ingest stores it: the queue keys ingest worked out
/// from its attributes (`MessagingEntityKeys`) in its entity keys.
fn messaging_span(
    project: &str,
    service: &str,
    kind: &str,
    attributes: &[(&str, &str)],
    at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Value {
    let attributes: BTreeMap<String, String> = attributes
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    let entity_keys: Vec<String> = MessagingEntityKeys::new(project)
        .span_key(&attributes, Some(kind))
        .into_iter()
        .collect();
    let end = at + Duration::milliseconds(12);
    let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "startTime": format_clickhouse_datetime64(at),
        "endTime": format_clickhouse_datetime64(end),
        "startTimeUnixNano": nanos(at),
        "endTimeUnixNano": nanos(end),
        "durationUnixNano": 12_000_000,
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
        "parentSpanId": null,
        "sessionId": "",
        "kind": kind,
        "statusCode": 0,
        "hasException": false,
        "isRootSpan": true,
        "attributes": attributes,
        "attributeKeys": attributes.keys().collect::<Vec<_>>(),
        "entityKeys": entity_keys,
        "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
        "createdAt": format_clickhouse_datetime(now),
    })
}

async fn insert_spans(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let mut ndjson = String::new();
    for row in rows {
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3Local", ndjson.as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_queue_whose_destination_javascript_lowercases_is_drawn_with_its_flows() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let checkout = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": checkout, "projectId": project, "name": "Checkout" }),
        )
        .await?;
    let fulfilment = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": fulfilment, "projectId": project, "name": "Fulfilment" }),
        )
        .await?;
    // As discovery stores it: the canonical identity in the identifier, the destination as
    // the broker reported it in its column.
    let queue = Uuid::new_v4().to_string();
    store
        .seed_row(
            "MessageQueue",
            json!({
                "_id": queue,
                "projectId": project,
                "name": "Pedidos-Ñ",
                "queueIdentifier": "rabbitmq||pedidos-ñ",
                "messagingSystem": "rabbitmq",
                "destinationName": "Pedidos-Ñ",
                "discoverySource": "telemetry",
                "isArchived": false,
            }),
        )
        .await?;

    let now = Utc::now();
    let at = now - Duration::minutes(10);
    let destination = [
        ("messaging.system", "rabbitmq"),
        ("messaging.destination.name", "Pedidos-Ñ"),
    ];
    let mut published: Vec<(&str, &str)> = destination.to_vec();
    published.push(("messaging.operation.type", "publish"));
    let mut processed: Vec<(&str, &str)> = destination.to_vec();
    processed.push(("messaging.operation.type", "process"));
    let rows = [
        messaging_span(
            &project,
            &checkout,
            "SPAN_KIND_PRODUCER",
            &published,
            at,
            now,
        ),
        messaging_span(
            &project,
            &checkout,
            "SPAN_KIND_PRODUCER",
            &published,
            at,
            now,
        ),
        messaging_span(
            &project,
            &fulfilment,
            "SPAN_KIND_CONSUMER",
            &processed,
            at,
            now,
        ),
    ];
    for row in &rows {
        assert_eq!(
            row["entityKeys"].as_array().map(Vec::len),
            Some(1),
            "ingest keys the span to its queue: {row}"
        );
    }
    insert_spans(&ch, &rows).await?;

    let user = Uuid::new_v4().to_string();
    let headers = member_headers(
        &user,
        &project,
        "ReadAllOperationalResources, ReadTelemetryServiceTraces, ReadService, ReadMessageQueue",
    );
    let response = send_json(
        &router,
        Method::POST,
        TOPOLOGY,
        &headers,
        &json!({ "startTime": (now - Duration::hours(1)).to_rfc3339(), "endTime": now.to_rfc3339() }),
    )
    .await?;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.text());
    let body = response.json()?;
    assert_eq!(body["queues"][0]["id"], json!(queue), "{body}");
    assert_eq!(body["queues"][0]["published"], json!(2), "{body}");
    assert_eq!(body["queues"][0]["consumed"], json!(1), "{body}");
    let flows: Vec<(String, String, Value)> = body["flows"]
        .as_array()
        .map(|flows| {
            flows
                .iter()
                .map(|flow| {
                    (
                        flow["serviceId"].as_str().unwrap_or_default().to_string(),
                        flow["direction"].as_str().unwrap_or_default().to_string(),
                        flow["messages"].clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    assert!(
        flows.contains(&(checkout.clone(), "publish".to_string(), json!(2))),
        "{body}"
    );
    assert!(
        flows.contains(&(fulfilment.clone(), "consume".to_string(), json!(1))),
        "{body}"
    );
    Ok(())
}
