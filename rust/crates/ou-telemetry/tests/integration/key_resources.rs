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
    h._keys.insert_policy(
        project_id,
        TelemetryIngestionKeyPolicy {
            project_id: project_id.into(),
            ingestion_key_id: format!("key-{project_id}"),
            key_type,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![ORIGIN.into()],
            pinned_service_name: Some(service.into()),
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
    if token == "browser" {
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
