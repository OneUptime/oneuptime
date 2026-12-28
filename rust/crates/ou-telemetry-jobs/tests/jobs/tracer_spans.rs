//! What the eBPF tracer of the Kubernetes agent sees of a program that keeps its jobs in BullMQ and
//! writes to ClickHouse, sent as the tracer sends it: through the whole ingest on a real PostgreSQL,
//! into a real ClickHouse as the server writes it there. The Redis commands and the HTTP requests
//! are stored as what they are, and the queue and the databases are found from them without anybody
//! adding one. What only looks like such a call is stored as it came.

use crate::common::{clickhouse_with, deps, write_unchecked, TestResult};
use crate::exception_source_billing::{authorized, ingest_service, string, WalDir};
use chrono::{Duration, Utc};
use ou_message_queues::identity::to_message_queue_identity;
use ou_telemetry::correlation::key_for_message_queue;
use ou_telemetry::otlp_codec::decode_traces_json;
use ou_telemetry_jobs::database_discovery::{
    discover_database_servers, AutoCreateBudget, DatabaseDiscoverySettings,
};
use ou_telemetry_jobs::message_queue_discovery::{
    discover_message_queues, MessageQueueDiscoverySettings, QueueAutoCreateBudget,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
const HASH: &str = "d898c9a1b24ab7ed9510995fa28eb5874d0cf10e";
const INTERNAL: u8 = 1;
const SERVER: u8 = 2;
const CLIENT: u8 = 3;

/// What the statement is in the address of a ClickHouse client's request.
const INSERT: &str = "query_id=1472fec1-bab2-4dbf-b613-b94c6d8bc0e2&async_insert=1&database=shop&query=INSERT+INTO+LogItemV3+FORMAT";

/// A span as the tracer writes one, and the name and the kind that it is stored with. `None`: it is
/// not stored.
struct Seen {
    name: String,
    kind: u8,
    parent: &'static str,
    attributes: Vec<(&'static str, String)>,
    stored: Option<(&'static str, &'static str)>,
}

/// A command that the program sent to Redis. The tracer reads the start of a long one alone.
fn redis(text: &str, name: &'static str, kind: &'static str) -> Seen {
    let command = text.split(' ').next().unwrap_or_default();
    Seen {
        name: command.to_string(),
        kind: CLIENT,
        parent: "",
        attributes: vec![
            ("server.address", "valkey.example.com".to_string()),
            ("server.port", "6379".to_string()),
            ("service.peer.name", "valkey.example.com".to_string()),
            ("db.system.name", "redis".to_string()),
            ("db.operation.name", command.to_string()),
            ("db.query.text", text.to_string()),
            ("network.peer.address", "10.96.100.12".to_string()),
            ("network.peer.port", "6379".to_string()),
        ],
        stored: Some((name, kind)),
    }
}

/// A request that the program sent over HTTP.
fn request(method: &str, address: &str, port: &str, query: &str, name: &'static str) -> Seen {
    let mut attributes = vec![
        ("server.address", address.to_string()),
        ("server.port", port.to_string()),
        ("service.peer.name", address.to_string()),
        ("http.request.method", method.to_string()),
        ("http.response.status_code", "200".to_string()),
        ("url.scheme", "http".to_string()),
        ("url.path", "/".to_string()),
        ("network.peer.port", port.to_string()),
    ];
    if !query.is_empty() {
        attributes.push(("url.full", format!("/?{query}")));
        attributes.push(("url.query", query.to_string()));
    }
    Seen {
        name: format!("{method} /"),
        kind: CLIENT,
        parent: "",
        attributes,
        stored: Some((name, "SPAN_KIND_CLIENT")),
    }
}

/// A request to the inspector of a Node.js program at port 9229.
fn to_an_inspector(kind: u8, path: &str, status: &str) -> Seen {
    Seen {
        name: format!("GET {path}"),
        kind,
        parent: "",
        attributes: vec![
            ("server.address", "worker".to_string()),
            ("server.port", "9229".to_string()),
            ("client.address", "127.0.0.1".to_string()),
            ("http.request.method", "GET".to_string()),
            ("http.response.status_code", status.to_string()),
            ("url.path", path.to_string()),
            ("url.scheme", "http".to_string()),
            ("network.peer.address", "127.0.0.1".to_string()),
        ],
        stored: None,
    }
}

fn seen() -> Vec<Seen> {
    let part_of = |parent, name: &str| Seen {
        name: name.to_string(),
        kind: INTERNAL,
        parent,
        attributes: Vec::new(),
        stored: None,
    };
    let queue = |keys: &str| -> String {
        let keys = keys.split(' ').map(|key| format!("bull:Telemetry:{key}"));
        keys.collect::<Vec<_>>().join(" ")
    };
    let client = "SPAN_KIND_CLIENT";
    vec![
        // The tracer's own agent asks the program's inspector, over one connection.
        to_an_inspector(SERVER, "/json/version", "200"),
        to_an_inspector(SERVER, "/json/list", "200"),
        to_an_inspector(SERVER, "/06aa0bc1-f07e-4016-b228-7d687ac99626", "101"),
        part_of("0000000000000001", "in queue"),
        part_of("0000000000000001", "processing"),
        // The program asks another's itself.
        Seen {
            stored: Some(("GET /json/list", client)),
            ..to_an_inspector(CLIENT, "/json/list", "200")
        },
        // A job is added, a worker asks for the next one and waits for more, and stores a result.
        redis(
            &format!(
                "evalsha {HASH} 9 {}",
                queue("wait paused meta id completed delayed")
            ),
            "publish Telemetry",
            client,
        ),
        redis(
            &format!(
                "evalsha {HASH} 11 {}",
                queue("wait active prioritized events stalled limiter delayed paused meta pc marker")
            ),
            "receive Telemetry",
            client,
        ),
        redis(
            &format!(
                "evalsha {HASH} 14 {}",
                queue("wait active prioritized events stalled limiter delayed paused meta pc completed 1042")
            ),
            "settle Telemetry",
            "SPAN_KIND_CONSUMER",
        ),
        redis(
            "bzpopmin bull:Telemetry:marker 5",
            "receive Telemetry",
            client,
        ),
        // Another script of BullMQ's, and one of the program's own.
        redis(
            &format!("evalsha {HASH} 2 {}", queue("stalled wait")),
            "evalsha",
            client,
        ),
        redis(&format!("evalsha {HASH} 1 cart:42 7"), "evalsha", client),
        request(
            "POST",
            "clickhouse.example.com",
            "8123",
            INSERT,
            "INSERT LogItemV3",
        ),
        // The health check of the same server, and a search that has a parameter of that name.
        request("GET", "clickhouse.example.com", "8123", "", "GET /"),
        request("GET", "search.example.com", "80", "query=select+a+shirt", "GET /"),
    ]
}

/// The tracer's export of `seen`, of the service `worker`.
fn export(seen: &[Seen], at: i64) -> Value {
    let spans: Vec<Value> = seen
        .iter()
        .enumerate()
        .map(|(index, span)| {
            let mut attributes: Vec<Value> = span
                .attributes
                .iter()
                .map(|(key, value)| string(key, value))
                .collect();
            attributes.push(json!({"key": "span.metrics.skip", "value": {"boolValue": true}}));
            json!({
                "traceId": TRACE,
                "spanId": format!("{:016x}", index + 1),
                "parentSpanId": span.parent,
                "name": span.name,
                "kind": span.kind,
                "startTimeUnixNano": at.to_string(),
                "endTimeUnixNano": (at + 2_000_000).to_string(),
                "attributes": attributes,
                "status": {},
            })
        })
        .collect();
    json!({"resourceSpans": [{
        "resource": {"attributes": [
            string("service.name", "worker"),
            string("telemetry.sdk.language", "nodejs"),
            string("telemetry.distro.name", "opentelemetry-ebpf-instrumentation"),
            string("telemetry.distro.version", "v0.14.0"),
        ]},
        "scopeSpans": [{"scope": {}, "spans": spans}],
    }]})
}

#[tokio::test]
async fn the_queue_and_the_databases_of_a_traced_program_are_found() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let project = Uuid::new_v4();
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ('{project}', NOW(), NOW(), 1, 'Shop', 'shop-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    let now = Utc::now();
    let at = (now - Duration::minutes(1))
        .timestamp_nanos_opt()
        .ok_or("a time")?;
    let wal = WalDir(std::env::temp_dir().join(format!("ou-tracer-spans-{}", Uuid::new_v4())));
    let service = ingest_service(&pool, &wal)?;
    let seen = seen();
    let request = decode_traces_json(export(&seen, at).to_string().as_bytes())?;
    service
        .ingest_typed_traces(&authorized(project), &request, None)
        .await?;
    service.wal_writer.flush_and_drain(&ch).await?;

    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT spanId, name, kind, attributes, attributeKeys, entityKeys FROM {}.SpanItemV3 \
             WHERE projectId = '{project}' ORDER BY spanId",
            ch.database()
        ))
        .await?;
    let stored: BTreeMap<&str, [&Value; 2]> = rows
        .iter()
        .filter_map(|row| Some((row["spanId"].as_str()?, [&row["name"], &row["kind"]])))
        .collect();
    for (index, span) in seen.iter().enumerate() {
        let expected = span.stored.map(|(name, kind)| json!([name, kind]));
        let stored = stored.get(format!("{:016x}", index + 1).as_str());
        assert_eq!(
            stored.map(|said| json!(said)),
            expected,
            "{} {:?}",
            span.name,
            span.attributes
        );
    }
    for row in &rows {
        assert!(row["attributes"]["span.metrics.skip"].is_null(), "{row}");
        let keys = row["attributeKeys"].as_array().ok_or("the names")?;
        assert!(!keys.contains(&json!("span.metrics.skip")), "{row}");
    }

    // What the reads of who uses which table go by.
    let insert = rows
        .iter()
        .find(|row| row["name"] == "INSERT LogItemV3")
        .ok_or("the insert")?;
    for (key, value) in [
        ("db.system.name", "clickhouse"),
        ("db.namespace", "shop"),
        ("db.operation.name", "INSERT"),
        ("db.collection.name", "LogItemV3"),
        ("db.query.text", "INSERT INTO LogItemV3 FORMAT"),
        ("server.address", "clickhouse.example.com"),
    ] {
        assert_eq!(insert["attributes"][key], value, "{key}");
    }

    // A queue's page finds its calls by its key.
    let identity = to_message_queue_identity("bullmq", None, "Telemetry").ok_or("the queue's")?;
    let key = key_for_message_queue(
        &project.to_string(),
        &identity.system,
        &identity.destination,
        Some(&identity.broker_scope),
    );
    let of_the_queue: Vec<Value> = rows
        .iter()
        .filter(|row| {
            let keys = row["entityKeys"].as_array();
            keys.is_some_and(|keys| keys.contains(&json!(key)))
        })
        .map(|row| json!([row["kind"], row["attributes"]["messaging.operation.type"]]))
        .collect();
    assert_eq!(
        of_the_queue,
        [
            json!(["SPAN_KIND_CLIENT", "send"]),
            json!(["SPAN_KIND_CLIENT", "receive"]),
            json!(["SPAN_KIND_CONSUMER", "settle"]),
            json!(["SPAN_KIND_CLIENT", "receive"]),
        ]
    );

    let deps = deps(&pool).with_clickhouse(ch.clone());
    let (start, end) = (now - Duration::minutes(15), now + Duration::minutes(1));
    let settings = MessageQueueDiscoverySettings {
        min_spans: 3,
        auto_create_budget: 500,
    };
    let mut budget = QueueAutoCreateBudget::default();
    discover_message_queues(&deps, &ch, project, start, end, &settings, &mut budget).await;
    let queues: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "messagingSystem", "destinationName" FROM "MessageQueue" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(queues, [("bullmq".to_string(), "Telemetry".to_string())]);

    let settings = DatabaseDiscoverySettings {
        min_calls: 1,
        auto_create_budget: 500,
    };
    let mut budget = AutoCreateBudget::default();
    discover_database_servers(&deps, &ch, project, start, end, &settings, &mut budget).await;
    let databases: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "dbSystem", "serverAddress" FROM "DatabaseServer"
           WHERE "projectId" = $1 ORDER BY "dbSystem""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let database = |system: &str, address: &str| (system.to_string(), address.to_string());
    assert_eq!(
        databases,
        [
            database("clickhouse", "clickhouse.example.com"),
            database("redis", "valkey.example.com"),
        ]
    );
    Ok(())
}
