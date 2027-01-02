//! What an ingestion key makes of the resources sent with it (Node's `PinServiceName` and
//! `PinRumClientResource`): a key pinned to a service files everything under it whatever the
//! sender wrote, in every signal, encoding and protocol, and a public key says nothing about a
//! host, a cluster or a database.

use super::otlp_http_grpc::{send_h2_grpc, TestHarness};
use axum::body::Body;
use http::{Method, Request, StatusCode};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::{
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::correlation::{key_for_database_endpoint, key_for_message_queue};
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_codec::{
    decode_logs_json, decode_metrics_json, decode_profiles_json, decode_traces_json,
    encode_logs_protobuf, encode_metrics_protobuf, encode_profiles_protobuf,
    encode_traces_protobuf,
};
use ou_telemetry::otlp_grpc::{
    encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS, GRPC_PATH_METRICS,
    GRPC_PATH_PROFILES, GRPC_PATH_TRACES,
};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::wal_writer::WalBatchWriter;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://shop.example.com";
/// The service the senders of these tests claim to be, which no row may name.
const CLAIMED: &str = "orders";

/// A key of `project_id` that pins what it sends to `service`.
pub(super) fn pin(
    h: &TestHarness,
    project_id: &str,
    key_type: TelemetryIngestionKeyType,
    service: &str,
) {
    add_key(h, project_id, key_type, Some(service));
}

fn add_key(
    h: &TestHarness,
    project_id: &str,
    key_type: TelemetryIngestionKeyType,
    pinned_to: Option<&str>,
) {
    h._keys.insert_policy(
        project_id,
        TelemetryIngestionKeyPolicy {
            project_id: project_id.into(),
            ingestion_key_id: format!("key-{project_id}"),
            key_type,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![ORIGIN.into()],
            pinned_service_name: pinned_to.map(Into::into),
            requests_per_minute_limit: None,
        },
    );
}

pub(super) fn text(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// One request of each signal from `resource`, as OTLP/JSON writes it: a log of an error, a span
/// that recorded an exception, a metric and a profile.
pub(super) fn requests(resource: Option<&Value>) -> [(&'static str, &'static str, Value); 4] {
    keep_fixed_times();
    let batch = |scopes: &str, records: Value| {
        let mut batch = json!({ scopes: [records] });
        if let Some(resource) = resource {
            batch["resource"] = json!({ "attributes": resource });
        }
        batch
    };
    let exception = [
        text("exception.type", "PaymentError"),
        text("exception.message", "Card declined"),
        text(
            "exception.stacktrace",
            "PaymentError: Card declined\n    at pay (/app/pay.js:1:1)",
        ),
    ];
    let log = json!({
        "timeUnixNano": "1700000000000000000", "severityNumber": 17,
        "body": { "stringValue": "Card declined" }, "attributes": exception
    });
    let span = json!({
        "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "POST /pay", "kind": 2,
        "startTimeUnixNano": "1700000000000000000", "endTimeUnixNano": "1700000001000000000",
        "status": { "code": 2 },
        "events": [{
            "timeUnixNano": "1700000000500000000", "name": "exception", "attributes": exception
        }]
    });
    let metric = json!({
        "name": "payments", "unit": "1",
        "gauge": { "dataPoints": [{ "timeUnixNano": "1700000000000000000", "asDouble": 1.0 }] }
    });
    let profile = json!({
        "sampleType": { "typeStrindex": 1, "unitStrindex": 2 }, "profileId": "ab".repeat(16),
        "timeUnixNano": "1700000000000000000", "durationNano": "5", "samples": []
    });
    [
        (
            "/otlp/v1/logs",
            GRPC_PATH_LOGS,
            json!({ "resourceLogs": [batch("scopeLogs", json!({ "logRecords": [log] }))] }),
        ),
        (
            "/otlp/v1/traces",
            GRPC_PATH_TRACES,
            json!({ "resourceSpans": [batch("scopeSpans", json!({ "spans": [span] }))] }),
        ),
        (
            "/otlp/v1/metrics",
            GRPC_PATH_METRICS,
            json!({ "resourceMetrics": [batch("scopeMetrics", json!({ "metrics": [metric] }))] }),
        ),
        (
            "/otlp/v1/profiles",
            GRPC_PATH_PROFILES,
            json!({
                "dictionary": { "stringTable": ["", "cpu", "ns"] },
                "resourceProfiles": [batch("scopeProfiles", json!({ "profiles": [profile] }))]
            }),
        ),
    ]
}

/// `body` of the signal at `path`, in protobuf.
pub(super) fn as_protobuf(path: &str, body: &[u8]) -> TestResult<Vec<u8>> {
    Ok(match path {
        "/otlp/v1/logs" => encode_logs_protobuf(&decode_logs_json(body)?),
        "/otlp/v1/traces" => encode_traces_protobuf(&decode_traces_json(body)?),
        "/otlp/v1/metrics" => encode_metrics_protobuf(&decode_metrics_json(body)?),
        _ => encode_profiles_protobuf(&decode_profiles_json(body)?),
    })
}

/// Whether a Browser or Mobile key may send to `path`: profiles are a server's.
fn takes_a_public_key(path: &str) -> bool {
    path != "/otlp/v1/profiles"
}

pub(super) async fn post(
    h: &TestHarness,
    token: &str,
    path: &str,
    kind: &str,
    body: Vec<u8>,
) -> TestResult {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HEADER_ONEUPTIME_TOKEN, token)
        .header("content-type", kind);
    if token.starts_with("browser") {
        // A browser names the page it sends from; an app that did would be refused.
        request = request.header("origin", ORIGIN);
    }
    let answer = build_otlp_http_router(Arc::clone(&h.service))
        .oneshot(request.body(Body::from(body))?)
        .await?;
    assert_eq!(answer.status(), StatusCode::OK, "{token} {path} {kind}");
    Ok(())
}

/// Every row stored of `project`, with its table.
pub(super) async fn rows(h: &TestHarness, project: &str) -> TestResult<Vec<(String, Value)>> {
    rows_in(&h.wal, project).await
}

/// Every row `wal` holds of `project`, with its table.
pub(super) async fn rows_in(
    wal: &WalBatchWriter,
    project: &str,
) -> TestResult<Vec<(String, Value)>> {
    wal.flush_all_to_wal().await?;
    let mut rows = Vec::new();
    for record in wal.wal().read_pending().await? {
        for line in record.payload.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let row: Value = serde_json::from_slice(line)?;
            if row["projectId"] == project {
                rows.push((record.table.to_string(), row));
            }
        }
    }
    Ok(rows)
}

const EXCEPTIONS: &str = "ExceptionItemV3";
const PROFILES: &str = "ProfileItemV3";
/// Every table that holds a row of the four signals, and what is taken out of them.
const TABLES: [&str; 5] = [
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    PROFILES,
    EXCEPTIONS,
];

/// Whatever a sender says of its service, everywhere and in every encoding, what is sent with a
/// key pinned to a service is stored as that service's, or as that application's when the key is
/// a browser's.
#[tokio::test]
async fn what_a_pinned_key_sends_is_its_services_whatever_the_sender_says() -> TestResult {
    let resources = [
        ("once", Some(json!([text("service.name", CLAIMED)]))),
        (
            "twice",
            Some(json!([
                text("service.name", CLAIMED),
                text("host.name", "web-1"),
                text("service.name", "orders-2"),
            ])),
        ),
        (
            "in another case, with spaces",
            Some(json!([
                text("Service.Name", CLAIMED),
                text(" service.name ", CLAIMED),
                text("SERVICE.NAME\u{feff}", CLAIMED),
            ])),
        ),
        (
            "as another type",
            Some(json!([
                { "key": "service.name", "value": { "arrayValue": { "values": [
                    { "stringValue": CLAIMED }
                ] } } },
                { "key": "service.name", "value": { "intValue": "7" } },
            ])),
        ),
        ("not at all", Some(json!([text("host.name", "web-1")]))),
        ("no resource", None),
    ];
    for (named, resource) in resources {
        let h = TestHarness::new()?;
        pin(&h, "server", TelemetryIngestionKeyType::Server, " only-me ");
        pin(&h, "browser", TelemetryIngestionKeyType::Browser, "front");
        pin(&h, "grpc", TelemetryIngestionKeyType::Server, "only-me");
        let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
        for (path, grpc_path, body) in requests(resource.as_ref()) {
            let body = serde_json::to_vec(&body)?;
            let protobuf = as_protobuf(path, &body)?;
            for token in ["server", "browser"] {
                if token == "browser" && !takes_a_public_key(path) {
                    continue;
                }
                post(&h, token, path, "application/json", body.clone()).await?;
                post(&h, token, path, "application/x-protobuf", protobuf.clone()).await?;
            }
            let (status, headers, trailers, _) = send_h2_grpc(
                grpc.local_addr,
                grpc_path,
                &[(HEADER_ONEUPTIME_TOKEN, "grpc")],
                encode_grpc_frame(&protobuf, false),
            )
            .await?;
            let grpc_status = trailers.get("grpc-status").or(headers.get("grpc-status"));
            assert_eq!(status, StatusCode::OK);
            assert_eq!(grpc_status.map(|status| status.as_bytes()), Some(&b"0"[..]));
        }
        for (project, service, filed_under) in [
            ("server", "only-me", "service-only-me"),
            ("browser", "front", "application-front"),
            ("grpc", "only-me", "service-only-me"),
        ] {
            let rows = rows(&h, project).await?;
            for table in TABLES {
                assert_eq!(
                    rows.iter().any(|(of, _)| of == table),
                    project != "browser" || table != PROFILES,
                    "{named}, {project}: rows of {table}"
                );
            }
            for (table, row) in rows {
                let said = format!("{named}, {project}, {table}: {row}");
                assert!(!said.contains(CLAIMED), "{said}");
                assert!(!said.contains("SERVICE.NAME"), "{said}");
                assert!(!said.contains("Service.Name"), "{said}");
                if TABLES.contains(&table.as_str()) {
                    // An exception holds its event's own attributes, and none of its resource's.
                    let name = (table != EXCEPTIONS).then_some(service);
                    assert_eq!(
                        row["attributes"]["resource.service.name"].as_str(),
                        name,
                        "{said}"
                    );
                    assert_eq!(row["primaryEntityId"], filed_under, "{said}");
                }
            }
        }
    }
    Ok(())
}

/// A Browser or Mobile key stands where anybody can copy it: what is sent with it is a page's or
/// an app's, and says nothing about a host, a cluster, a cloud resource or a database.
#[tokio::test]
async fn a_public_key_says_nothing_of_a_host_a_cluster_or_a_database() -> TestResult {
    let h = TestHarness::new()?;
    for (project, key_type) in [
        ("browser", TelemetryIngestionKeyType::Browser),
        ("mobile", TelemetryIngestionKeyType::Mobile),
        ("server", TelemetryIngestionKeyType::Server),
    ] {
        pin(&h, project, key_type, "shop");
        let infrastructure = [
            "host.name",
            "k8s.cluster.name",
            "cloud.resource_id",
            "container.id",
            "oneuptime.database.server.id",
            "oneuptime.rum.client.kind",
        ];
        let mut resource: Vec<Value> = infrastructure
            .iter()
            .map(|key| text(key, "production-1"))
            .collect();
        let of_itself = [
            "service.version",
            "deployment.environment.name",
            "session.id",
            "enduser.id",
            "oneuptime.label.team",
        ];
        resource.extend(of_itself.iter().map(|key| text(key, "of-itself")));
        let of_a_page = ["browser.language"];
        resource.extend(of_a_page.iter().map(|key| text(key, "of-a-page")));
        let of_an_app = ["device.model.name", "os.name", "app.build_id"];
        resource.extend(of_an_app.iter().map(|key| text(key, "of-an-app")));
        let is_public = project != "server";
        for (path, _, body) in requests(Some(&Value::Array(resource))) {
            if is_public && !takes_a_public_key(path) {
                continue;
            }
            let body = serde_json::to_vec(&body)?;
            post(&h, project, path, "application/json", body).await?;
        }

        let rows = rows(&h, project).await?;
        let mut tables = BTreeSet::new();
        for (table, row) in rows.iter().filter(|(of, _)| TABLES.contains(&of.as_str())) {
            tables.insert(table.as_str());
            let said = format!("{project}, {table}: {row}");
            if table == EXCEPTIONS {
                // An exception holds its event's own attributes, and none of its resource's.
                assert!(!said.contains("production-1"), "{said}");
                continue;
            }
            let attribute = |key: &str| row["attributes"][format!("resource.{key}")].as_str();
            for key in of_itself {
                assert_eq!(attribute(key), Some("of-itself"), "{key} of {said}");
            }
            for key in infrastructure {
                let kept = if is_public && key == "oneuptime.rum.client.kind" {
                    Some(project)
                } else {
                    (!is_public).then_some("production-1")
                };
                assert_eq!(attribute(key), kept, "{key} of {said}");
            }
            let page = (project != "mobile").then_some("of-a-page");
            assert_eq!(attribute(of_a_page[0]), page, "{said}");
            let app = (project != "browser").then_some("of-an-app");
            for key in of_an_app {
                assert_eq!(attribute(key), app, "{key} of {said}");
            }
        }
        let expected: BTreeSet<&str> = TABLES
            .into_iter()
            .filter(|table| !is_public || *table != PROFILES)
            .collect();
        assert_eq!(tables, expected, "{project}");
    }
    Ok(())
}

fn map_of(key: &str, entries: &[Value]) -> Value {
    json!({ "key": key, "value": { "kvlistValue": { "values": entries } } })
}

/// One request of each signal a public key may send, from `resource`, whose records have these
/// `attributes` of their own: a log of an error, a span that recorded an exception and is linked
/// to another, and a metric of each kind.
fn requests_of_records(
    resource: &[Value],
    span_kind: u8,
    metric: &str,
    attributes: &[Value],
) -> [(&'static str, Value); 3] {
    keep_fixed_times();
    let at = "1700000000000000000";
    let resource = json!({ "attributes": resource });
    let exception = [
        text("exception.type", "PaymentError"),
        text("exception.message", "Card declined"),
    ];
    let of_exception = [&exception[..], attributes].concat();
    let log = json!({
        "timeUnixNano": at, "severityNumber": 17, "body": { "stringValue": "Card declined" },
        "attributes": of_exception
    });
    let span = json!({
        "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "POST /pay",
        "kind": span_kind, "startTimeUnixNano": at, "endTimeUnixNano": "1700000001000000000",
        "status": { "code": 2 }, "attributes": attributes,
        "events": [{ "timeUnixNano": at, "name": "exception", "attributes": of_exception }],
        "links": [{
            "traceId": "bb".repeat(16), "spanId": "22".repeat(8), "attributes": attributes
        }]
    });
    let metrics = [
        ("gauge", json!({ "asDouble": 1.0 })),
        ("sum", json!({ "asDouble": 1.0 })),
        (
            "histogram",
            json!({ "count": "1", "sum": 1.0, "bucketCounts": ["1"], "explicitBounds": [] }),
        ),
        (
            "exponentialHistogram",
            json!({
                "count": "1", "sum": 1.0, "scale": 0, "zeroCount": "0",
                "positive": { "offset": 0, "bucketCounts": ["1"] }
            }),
        ),
        (
            "summary",
            json!({ "count": "1", "sum": 1.0, "quantileValues": [] }),
        ),
    ]
    .map(|(kind, mut point)| {
        point["timeUnixNano"] = json!(at);
        point["attributes"] = json!(attributes);
        json!({
            "name": metric,
            kind: { "dataPoints": [point], "aggregationTemporality": 2, "isMonotonic": true }
        })
    });
    [
        (
            "/otlp/v1/logs",
            json!({ "resourceLogs": [
                { "resource": resource, "scopeLogs": [{ "logRecords": [log] }] }
            ] }),
        ),
        (
            "/otlp/v1/traces",
            json!({ "resourceSpans": [
                { "resource": resource, "scopeSpans": [{ "spans": [span] }] }
            ] }),
        ),
        (
            "/otlp/v1/metrics",
            json!({ "resourceMetrics": [
                { "resource": resource, "scopeMetrics": [{ "metrics": metrics }] }
            ] }),
        ),
    ]
}

/// How many rows of each table are stored of [`requests_of_records`].
const OF_RECORDS: [(&str, usize); 4] = [
    ("LogItemV3", 1),
    ("SpanItemV3", 1),
    ("MetricItemV3", 5),
    (EXCEPTIONS, 2),
];

/// The rows of `project` that [`requests_of_records`] are stored as: sent once in JSON and once in
/// protobuf.
async fn rows_of_records(
    h: &TestHarness,
    project: &str,
    requests: [(&str, Value); 3],
) -> TestResult<Vec<(String, Value)>> {
    for (path, body) in requests {
        let body = serde_json::to_vec(&body)?;
        let protobuf = as_protobuf(path, &body)?;
        post(h, project, path, "application/json", body).await?;
        post(h, project, path, "application/x-protobuf", protobuf).await?;
    }
    let mut stored = rows(h, project).await?;
    stored.retain(|(table, _)| TABLES.contains(&table.as_str()));
    for (table, rows) in OF_RECORDS {
        let of_table = stored.iter().filter(|(of, _)| of == table);
        assert_eq!(of_table.count(), 2 * rows, "{project}: rows of {table}");
    }
    Ok(stored)
}

/// A record's own attributes are stored beside its resource's. None of them stands for what the
/// resource may not say.
#[tokio::test]
async fn no_record_says_what_its_resource_may_not() -> TestResult {
    let h = TestHarness::new()?;
    add_key(&h, "browser", TelemetryIngestionKeyType::Browser, None);
    pin(
        &h,
        "browser-pinned",
        TelemetryIngestionKeyType::Browser,
        "shop",
    );
    pin(&h, "mobile", TelemetryIngestionKeyType::Mobile, "shop");
    pin(&h, "pinned", TelemetryIngestionKeyType::Server, "shop");
    add_key(&h, "server", TelemetryIngestionKeyType::Server, None);

    let of_a_resource = [
        text("resource.host.name", "production-1"),
        text(" Resource.K8S.Cluster.Name ", "production-1"),
        text("resource.project_id", "production-1"),
        text("resource.service_name", "production-1"),
        text("resource.oneuptime.rum.client.kind", "production-1"),
        text("oneuptime.host.id", "production-1"),
        map_of(
            "resource",
            &[
                text("container.id", "production-1"),
                map_of("cloud", &[text("resource_id", "production-1")]),
            ],
        ),
        map_of("resource.k8s", &[text("pod.name", "production-1")]),
        map_of(
            "oneuptime",
            &[map_of("kubernetes", &[text("cluster.id", "production-1")])],
        ),
    ];
    let of_its_service = [
        text("resource.service.name", CLAIMED),
        text("Resource.Service.Name", CLAIMED),
        map_of("resource", &[map_of("service", &[text("name", CLAIMED)])]),
    ];
    // What pages and apps say of what they fetch, of themselves, and of whom they call.
    let kept = [
        "resource.url",
        "resource.type",
        "resource.name",
        "resource.id",
        "resource.render_blocking_status",
        "resource.service.version",
        "resources.host.name",
        "host.name",
        "server.address",
        "oneuptime.label.team",
    ];
    let mut attributes = [&of_a_resource[..], &of_its_service].concat();
    attributes.extend(kept.map(|key| text(key, "as-sent")));
    attributes.push(map_of("resource", &[text("method", "as-sent")]));
    let kept = kept.into_iter().chain(["resource.method"]);

    for project in ["browser", "browser-pinned", "mobile", "pinned", "server"] {
        let is_public = !matches!(project, "pinned" | "server");
        let is_pinned = !matches!(project, "browser" | "server");
        let resource = [text("service.name", "shop")];
        let requests = requests_of_records(&resource, 3, "payments", &attributes);
        for (table, row) in rows_of_records(&h, project, requests).await? {
            if row["attributes"]["exception.source"] == "log" {
                // It holds none of its log's attributes.
                continue;
            }
            let said = format!("{project}, {table}: {row}");
            assert_eq!(said.contains("production-1"), !is_public, "{said}");
            assert_eq!(said.contains(CLAIMED), !is_pinned, "{said}");
            let mut places = vec![&row["attributes"]];
            if table == "SpanItemV3" {
                places.push(&row["events"][0]["attributes"]);
                places.push(&row["links"][0]["attributes"]);
            }
            for place in places {
                for key in kept.clone() {
                    assert_eq!(place[key], "as-sent", "{key} of {said}");
                }
            }
            if table != EXCEPTIONS && is_pinned {
                assert_eq!(row["attributes"]["resource.service.name"], "shop", "{said}");
            }
        }
    }
    Ok(())
}

/// The attributes of a request's profiles and of their samples are in one table.
#[tokio::test]
async fn no_profile_names_another_service_than_its_keys() -> TestResult {
    let h = TestHarness::new()?;
    pin(&h, "pinned", TelemetryIngestionKeyType::Server, "shop");
    add_key(&h, "server", TelemetryIngestionKeyType::Server, None);
    keep_fixed_times();
    let body = json!({
        "dictionary": {
            "stringTable": ["", "cpu", "ns", "resource.service.name", "region"],
            "attributeTable": [
                { "keyStrindex": 3, "value": { "stringValue": CLAIMED } },
                { "keyStrindex": 4, "value": { "stringValue": "north" } }
            ],
            "stackTable": [{ "locationIndices": [0] }],
            "locationTable": [{ "address": "4096" }]
        },
        "resourceProfiles": [{
            "resource": { "attributes": [text("service.name", "shop")] },
            "scopeProfiles": [{ "profiles": [{
                "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                "profileId": "ab".repeat(16), "timeUnixNano": "1700000000000000000",
                "durationNano": "5", "attributeIndices": [0, 1],
                "samples": [{ "stackIndex": 0, "values": ["1"], "attributeIndices": [0, 1] }]
            }] }]
        }]
    });
    let body = serde_json::to_vec(&body)?;
    let protobuf = as_protobuf("/otlp/v1/profiles", &body)?;
    for project in ["pinned", "server"] {
        for (kind, body) in [
            ("application/json", &body),
            ("application/x-protobuf", &protobuf),
        ] {
            post(&h, project, "/otlp/v1/profiles", kind, body.clone()).await?;
        }
        let stored = rows(&h, project).await?;
        for table in [PROFILES, "ProfileSampleItemV3"] {
            let of_table = stored.iter().filter(|(of, _)| of == table);
            let said: Vec<String> = of_table.map(|(_, row)| row.to_string()).collect();
            assert_eq!(said.len(), 2, "{project}: rows of {table}");
            for said in said {
                assert!(said.contains("north"), "{project}, {table}: {said}");
                let names_another = said.contains(CLAIMED);
                assert_eq!(names_another, project == "server", "{project}: {said}");
            }
        }
    }
    Ok(())
}

/// A page or an app calls no database and no queue itself, so no page of either lists its rows.
#[tokio::test]
async fn a_public_key_s_rows_are_of_no_database_and_no_queue() -> TestResult {
    let h = TestHarness::new()?;
    add_key(&h, "browser", TelemetryIngestionKeyType::Browser, None);
    add_key(&h, "mobile", TelemetryIngestionKeyType::Mobile, None);
    add_key(&h, "server", TelemetryIngestionKeyType::Server, None);
    let database_call = [
        text("db.system.name", "postgresql"),
        text("server.address", "orders-db.internal"),
    ];
    let message = [
        text("messaging.system", "kafka"),
        text("messaging.destination.name", "orders"),
    ];
    for project in ["browser", "mobile", "server"] {
        let of_database =
            key_for_database_endpoint(project, "orders-db.internal", Some(5432), None);
        let of_queue = key_for_message_queue(project, "kafka", "orders", None);
        // A page that names no service is a page all the same.
        for resource in [&[][..], &[text("service.name", "shop")]] {
            for (span_kind, metric, attributes, key) in [
                (
                    3,
                    "db.client.operation.duration",
                    &database_call,
                    &of_database,
                ),
                (
                    4,
                    "messaging.client.operation.duration",
                    &message,
                    &of_queue,
                ),
            ] {
                let h = &h;
                let already = rows(h, project).await?.len();
                let requests = requests_of_records(resource, span_kind, metric, attributes);
                for (path, body) in requests {
                    let body = serde_json::to_vec(&body)?;
                    post(h, project, path, "application/json", body).await?;
                }
                let mut calls = 0;
                for (table, row) in rows(h, project).await?.into_iter().skip(already) {
                    if !matches!(table.as_str(), "SpanItemV3" | "MetricItemV3") {
                        continue;
                    }
                    calls += 1;
                    let keys = row["entityKeys"].as_array().ok_or("a row has keys")?;
                    let is_named = keys.iter().any(|named| named == key);
                    assert_eq!(is_named, project == "server", "{project}, {table}: {row}");
                }
                assert_eq!(calls, 6, "{project}");
            }
        }
    }
    Ok(())
}
