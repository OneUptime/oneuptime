//! Which service a request of another protocol is filed under, by the telemetry service the server
//! runs with: the one its key is pinned to, whatever the request says; else the one its
//! `x-oneuptime-service-name` header names, whatever its records say; else the one they name.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary::{
    MqttBroker, MqttPacket, MQTT_CONNACK_ACCEPTED, MQTT_CONNACK_BAD_CREDENTIALS,
};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::wire::{hmac_sha256_hex, ProtoWriter};
use ou_ingest::{compatible, secondary};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::{
    InMemoryScrubRuleStore, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
};
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "00000000-0000-0000-0000-000000000001";
const KEY: &str = "00000000-0000-4000-8000-0000000000aa";

/// Services made by the first request that names them: each has the id `service-<name>`.
struct NamedServices;

#[async_trait]
impl TelemetryServiceStore for NamedServices {
    async fn find_service(
        &self,
        _project_id: &str,
        _service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(None)
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Ok(ServiceResolution {
            service_id: format!("service-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        })
    }
}

/// The service a request's key is pinned to, and the text of its header that names one.
type Named<'a> = (Option<&'a str>, Option<&'a str>);

const PINNED: Named<'static> = (Some("only-me"), None);

/// The rows of the logs, spans, metrics and exceptions kept of one request to `uri`, in a project
/// that has no service yet and hides what `rules` find in its logs.
async fn kept(
    uri: &str,
    key: (&str, &str),
    body: Vec<u8>,
    (pinned, named): Named<'_>,
    rules: Vec<ScrubRule>,
) -> TestResult<Vec<(String, Value)>> {
    keep_fixed_times();
    let scrub_rules = InMemoryScrubRuleStore::new();
    scrub_rules.set_log_rules(PROJECT, rules);
    let dir = tempfile::tempdir()?;
    let log = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path()),
    ))?);
    let otlp = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(scrub_rules),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: Arc::clone(&log),
        encryption_secret: "pinned-key-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(NamedServices),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    });
    let (state, keys, _, _, _) = TelemetryState::in_memory();
    let mut policy = TelemetryKeyPolicy::server("key-1", PROJECT, KEY);
    policy.pinned_service_name = pinned.map(str::to_string);
    keys.upsert_key(policy);
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(key.0, key.1);
    if let Some(name) = named {
        request = request.header("x-oneuptime-service-name", name);
    }
    let state = state.with_otlp_service(otlp);
    let answer = compatible::router(state.clone())
        .merge(secondary::router(state))
        .oneshot(request.body(Body::from(body))?)
        .await?;
    assert!(answer.status().is_success(), "{uri}: {}", answer.status());

    log.flush_all_to_wal().await?;
    let mut rows = Vec::new();
    for record in log.wal().read_pending().await? {
        if !record.table.ends_with("ItemV3") {
            continue;
        }
        for line in record.payload.split(|byte| *byte == b'\n') {
            if !line.is_empty() {
                rows.push((record.table.to_string(), serde_json::from_slice(line)?));
            }
        }
    }
    Ok(rows)
}

/// A request whose records name the service `orders`.
struct Sent {
    uri: &'static str,
    /// The header its protocol sends the key in.
    key: (&'static str, String),
    body: Vec<u8>,
    /// The table that what it holds is stored in.
    table: &'static str,
    /// The service it is filed under when neither its key nor its header names one.
    service: &'static str,
}

/// A counter of the job `orders`, by Prometheus remote write.
fn remote_write() -> Vec<u8> {
    let mut series = ProtoWriter::new();
    for (name, value) in [("__name__", "orders_total"), ("job", "orders")] {
        let mut label = ProtoWriter::new();
        label.write_string_field(1, name);
        label.write_string_field(2, value);
        series.write_bytes_field(1, &label.into_bytes());
    }
    let mut sample = ProtoWriter::new();
    sample.write_f64_field(1, 42.5);
    sample.write_varint_field(2, 1_700_000_000_000);
    series.write_bytes_field(2, &sample.into_bytes());
    let mut request = ProtoWriter::new();
    request.write_bytes_field(1, &series.into_bytes());
    request.into_bytes()
}

/// One request to each endpoint whose guide says that the header names the service.
fn requests() -> Vec<Sent> {
    const EVENT: &str = r#"{"event_id":"bb11bb22cc33dd44ee55ff6677889900","level":"error","server_name":"orders","tags":{"service":"orders","service.name":"orders"},"exception":{"values":[{"type":"PaymentError","value":"Card declined"}]}}"#;
    let token = ("x-oneuptime-token", KEY.to_string());
    let datadog = ("dd-api-key", KEY.to_string());
    let splunk = ("authorization", format!("Splunk {KEY}"));
    let sentry = (
        "x-sentry-auth",
        format!("Sentry sentry_version=7, sentry_key={KEY}"),
    );
    let envelope = format!(
        "{{\"event_id\":\"aa11bb22cc33dd44ee55ff6677889900\"}}\n{{\"type\":\"event\"}}\n{EVENT}\n"
    );
    vec![
        Sent {
            uri: "/loki/api/v1/push",
            key: token.clone(),
            body: br#"{"streams":[{"stream":{"service_name":"orders","job":"orders"},"values":[["1700000000000000000","paid"]]}]}"#.to_vec(),
            table: "LogItemV3",
            service: "orders",
        },
        Sent {
            uri: "/datadog/api/v2/logs",
            key: datadog.clone(),
            body: br#"[{"message":"paid","service":"orders","ddtags":"service:orders,env:production"}]"#.to_vec(),
            table: "LogItemV3",
            service: "orders",
        },
        Sent {
            uri: "/datadog/v0.4/traces",
            key: datadog.clone(),
            body: br#"[[{"name":"http.request","service":"orders","trace_id":101,"span_id":202,"duration":500000,"meta":{"service.name":"orders"}}]]"#.to_vec(),
            table: "SpanItemV3",
            service: "orders",
        },
        Sent {
            uri: "/datadog/api/v1/series",
            key: datadog,
            body: br#"{"series":[{"metric":"cpu.user","points":[[1700000000,12.5]],"tags":["service:orders"],"host":"h1"}]}"#.to_vec(),
            table: "MetricItemV3",
            service: "orders",
        },
        Sent {
            uri: "/services/collector/event",
            key: splunk,
            body: br#"{"time":1700000000.5,"host":"web-1","source":"orders","sourcetype":"orders","event":"paid","fields":{"service.name":"orders"}}"#.to_vec(),
            table: "LogItemV3",
            service: "orders",
        },
        // The fields of a record of Fluentd's name no service.
        Sent {
            uri: "/fluentd/v1/logs",
            key: token.clone(),
            body: br#"[{"message":"paid","service.name":"orders","service":"orders"}]"#.to_vec(),
            table: "LogItemV3",
            service: "Fluentd",
        },
        Sent {
            uri: "/syslog/v1/logs",
            key: token.clone(),
            body: b"<165>1 2026-03-01T12:00:00Z web-1 orders - - - paid\n".to_vec(),
            table: "LogItemV3",
            service: "orders",
        },
        Sent {
            uri: "/sentry/api/1/envelope",
            key: sentry.clone(),
            body: envelope.into_bytes(),
            table: "ExceptionItemV3",
            service: "orders",
        },
        Sent {
            uri: "/sentry/api/1/store",
            key: sentry,
            body: EVENT.as_bytes().to_vec(),
            table: "ExceptionItemV3",
            service: "orders",
        },
        Sent {
            uri: "/prometheus/api/v1/write",
            key: token,
            body: remote_write(),
            table: "MetricItemV3",
            service: "orders",
        },
    ]
}

/// That everything kept of `sent` is filed under `service`, and some of it in its table.
async fn assert_filed_under(sent: &Sent, named: Named<'_>, service: &str) -> TestResult {
    let key = (sent.key.0, sent.key.1.as_str());
    let rows = kept(sent.uri, key, sent.body.clone(), named, Vec::new()).await?;
    let request = format!("{} with {named:?}", sent.uri);
    assert!(
        rows.iter().any(|(table, _)| table == sent.table),
        "{request}: no row of {}",
        sent.table
    );
    for (table, row) in rows {
        let said = format!("{request}, {table}: {row}");
        // An exception holds its event's own attributes, and none of its resource's.
        let name = (table != "ExceptionItemV3").then_some(service);
        assert_eq!(
            row["attributes"]["resource.service.name"].as_str(),
            name,
            "{said}"
        );
        assert_eq!(
            row["primaryEntityId"],
            format!("service-{service}"),
            "{said}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_pinned_key_files_every_protocol_under_its_service() -> TestResult {
    for sent in requests() {
        assert_filed_under(&sent, PINNED, "only-me").await?;
        assert_filed_under(&sent, (PINNED.0, Some("checkout")), "only-me").await?;
    }
    Ok(())
}

/// The service is made by the first request that names it.
#[tokio::test]
async fn everything_in_a_request_is_filed_under_the_service_its_header_names() -> TestResult {
    for sent in requests() {
        assert_filed_under(&sent, (None, Some(" checkout ")), "checkout").await?;
        assert_filed_under(&sent, (None, None), sent.service).await?;
        assert_filed_under(&sent, (None, Some("  ")), sent.service).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_scrub_rule_of_one_service_hides_what_it_finds_in_that_services_fluentd_logs(
) -> TestResult {
    let rule = ScrubRule {
        id: "rule-1".to_string(),
        name: "Secrets".to_string(),
        pattern_type: ScrubPatternType::SensitiveKeys,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: Some("service-checkout".to_string()),
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 1,
    };
    for (named, password) in [
        (Some("checkout"), "[REDACTED]"),
        (Some("billing"), "s3cret"),
        (None, "s3cret"),
    ] {
        let record = br#"{"message":"signed in","password":"s3cret"}"#.to_vec();
        let key = ("x-oneuptime-token", KEY);
        let rows = kept(
            "/fluentd/v1/logs",
            key,
            record,
            (None, named),
            vec![rule.clone()],
        )
        .await?;
        let (_, log) = rows.first().ok_or("no log")?;
        assert_eq!(log["body"], "signed in", "{named:?}: {log}");
        assert_eq!(
            log["attributes"]["fluentd.password"], password,
            "{named:?}: {log}"
        );
    }
    Ok(())
}

/// The exception an error of another protocol becomes says when it happened as OTLP's do: in UTC.
#[tokio::test]
async fn an_event_made_of_another_protocol_says_its_time_in_utc() -> TestResult {
    let sentry = format!("Sentry sentry_version=7, sentry_key={KEY}");
    for (uri, header, body) in [
        (
            "/datadog/v0.4/traces",
            ("dd-api-key", KEY),
            // It failed at its end.
            br#"[[{"name":"pay","service":"orders","trace_id":101,"span_id":202,"start":1798034576499500000,"duration":500000,"error":1,"meta":{"error.type":"PaymentError","error.message":"Card declined"}}]]"#.to_vec(),
        ),
        (
            "/sentry/api/1/envelope",
            ("x-sentry-auth", sentry.as_str()),
            concat!(
                "{\"event_id\":\"aa11bb22cc33dd44ee55ff6677889900\"}\n",
                "{\"type\":\"event\"}\n",
                "{\"event_id\":\"bb11bb22cc33dd44ee55ff6677889900\",\"timestamp\":1798034576.5,",
                "\"exception\":{\"values\":[{\"type\":\"PaymentError\",\"value\":\"Card declined\"}]}}\n",
            )
            .as_bytes()
            .to_vec(),
        ),
    ] {
        let rows = kept(uri, header, body, PINNED, Vec::new()).await?;
        let span = rows.iter().find(|(table, _)| table == "SpanItemV3");
        let (_, span) = span.ok_or(format!("{uri}: no span"))?;
        let event = &span["events"][0];
        assert_eq!(event["time"], "2026-12-23T14:02:56.500Z", "{uri}: {event}");
        assert_eq!(event["timeUnixNano"], "1798034576500000000", "{uri}: {event}");
    }
    Ok(())
}

async fn send_status_and_json(
    app: &axum::Router,
    request: Request<Body>,
) -> TestResult<(StatusCode, Value)> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, body))
}

#[tokio::test]
async fn a_pinned_server_key_is_refused_on_project_wide_ingest_endpoints() -> TestResult {
    const PINNED_ID: &str = "11111111-1111-4111-8111-111111111111";
    const PINNED_SECRET: &str = "22222222-2222-4222-8222-222222222222";
    const UNPINNED_ID: &str = "33333333-3333-4333-8333-333333333333";
    const UNPINNED_SECRET: &str = "44444444-4444-4444-8444-444444444444";

    let (state, keys, buffer, _, _) = TelemetryState::in_memory();
    let mut pinned = TelemetryKeyPolicy::server(PINNED_ID, PROJECT, PINNED_SECRET);
    pinned.pinned_service_name = Some("web-staging".to_string());
    keys.upsert_key(pinned);
    keys.upsert_key(TelemetryKeyPolicy::server(
        UNPINNED_ID,
        PROJECT,
        UNPINNED_SECRET,
    ));
    let app = secondary::router(state.clone());

    let fivetran_body = br#"{"event":"sync_end","connector_id":"conn-1"}"#;
    let fivetran_pinned_sig = hmac_sha256_hex(PINNED_SECRET.as_bytes(), fivetran_body);
    let fivetran_unpinned_sig = hmac_sha256_hex(UNPINNED_SECRET.as_bytes(), fivetran_body);

    type HeaderList<'a> = Vec<(&'a str, String)>;
    type PinnedRequestCase<'a> = (String, HeaderList<'a>, Vec<u8>);
    let cases: Vec<PinnedRequestCase<'_>> = vec![
        (
            "/security-events/v1/ingest".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"title":"Alert"}"#.to_vec(),
        ),
        (
            "/security-events/v1/ingest?connection=conn-1".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"title":"Pushed Alert"}"#.to_vec(),
        ),
        (
            "/kubernetes-cost/ingest".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"clusterName":"prod","allocations":[]}"#.to_vec(),
        ),
        (
            "/openlineage/api/v1/lineage".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"job":{"namespace":"ns","name":"job"}}"#.to_vec(),
        ),
        (
            "/dbt/v1/artifacts".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"manifest":{"nodes":{}}}"#.to_vec(),
        ),
        (
            format!("/fivetran/v1/webhook/{PINNED_ID}"),
            vec![("x-fivetran-signature-256", fivetran_pinned_sig)],
            fivetran_body.to_vec(),
        ),
        (
            format!("/airbyte/v1/webhook/{PINNED_SECRET}"),
            vec![],
            br#"{"connectionId":"conn-1"}"#.to_vec(),
        ),
        (
            "/android-agent/v1/log-sessions".to_string(),
            vec![("x-oneuptime-token", PINNED_SECRET.to_string())],
            br#"{"hostName":"pixel-9","sessions":[]}"#.to_vec(),
        ),
    ];

    for (uri, headers, body) in cases {
        let mut req = Request::builder().method(Method::POST).uri(&uri);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let (status, json) = send_status_and_json(&app, req.body(Body::from(body))?).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{uri}: expected 422, got {status} {json}"
        );
        let msg = json["message"].as_str().unwrap_or("");
        assert!(
            msg.contains("pinned to a single service"),
            "{uri}: unexpected refusal {json}"
        );
    }
    for table in [
        "SecurityEventItemV1",
        "KubernetesCostAllocationV1",
        "MetricItemV3",
    ] {
        assert!(buffer.rows_for_table(table).is_empty(), "{table}");
    }
    assert!(state.side_effects.lock().is_empty());

    // Unpinned server keys remain accepted on those endpoints.
    let (fivetran_status, _) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/fivetran/v1/webhook/{UNPINNED_ID}"))
            .header("x-fivetran-signature-256", fivetran_unpinned_sig)
            .body(Body::from(fivetran_body.to_vec()))?,
    )
    .await?;
    assert_eq!(fivetran_status, StatusCode::OK);

    let (airbyte_status, _) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/airbyte/v1/webhook/{UNPINNED_SECRET}"))
            .body(Body::from(br#"{"connectionId":"conn-1"}"#.to_vec()))?,
    )
    .await?;
    assert_eq!(airbyte_status, StatusCode::OK);

    // MQTT rejects a service-pinned server key and admits an unpinned server key.
    let broker = Arc::new(MqttBroker::new(keys, buffer, 8));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let accept = Arc::clone(&broker);
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((stream, _)) = listener.accept().await {
                let b = Arc::clone(&accept);
                tokio::spawn(async move {
                    let _ = b.handle_stream(stream).await;
                });
            }
        }
    });
    for (secret, expected) in [
        (PINNED_SECRET, MQTT_CONNACK_BAD_CREDENTIALS),
        (UNPINNED_SECRET, MQTT_CONNACK_ACCEPTED),
    ] {
        let mut stream = TcpStream::connect(addr).await?;
        let pkt = MqttPacket::Connect {
            client_id: "device".to_string(),
            username: None,
            password: Some(secret.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        };
        stream.write_all(&pkt.encode()).await?;
        let mut ack = [0u8; 4];
        stream.read_exact(&mut ack).await?;
        match MqttPacket::decode(&ack)?.0 {
            MqttPacket::ConnAck { return_code, .. } => assert_eq!(return_code, expected),
            other => return Err(format!("expected CONNACK, got {other:?}").into()),
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn source_map_upload_enforces_pinned_service_name() -> TestResult {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    let mut pinned = TelemetryKeyPolicy::server("k-pin", PROJECT, "pin-sm-key");
    pinned.pinned_service_name = Some("web-staging".to_string());
    keys.upsert_key(pinned);
    keys.upsert_key(TelemetryKeyPolicy::server(
        "k-srv",
        PROJECT,
        "unpinned-sm-key",
    ));

    let state = SourceMapState::new(keys);
    let app = source_maps::router(state.clone());

    let map_json = json!({
        "version": 3,
        "file": "app.js",
        "sources": ["src/app.ts"],
        "sourcesContent": ["console.log(1);"],
        "names": [],
        "mappings": "AAAA"
    })
    .to_string();
    let multipart = |service_name: &str| {
        format!(
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\n{service_name}\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"files\"; filename=\"app.js.map\"\r\n\r\n{map_json}\r\n--b1--\r\n"
        )
    };

    // Pinned key attempting to upload for a different service -> 422, nothing stored.
    let (status, body) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .header("x-oneuptime-token", "pin-sm-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(multipart("billing-prod")))?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("pinned to service web-staging"),
        "unexpected body: {body}"
    );

    // Pinned key uploading for its pinned service (case-insensitive) -> 200 OK under canonical name.
    let (status, body) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .header("x-oneuptime-token", "pin-sm-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(multipart("WEB-STAGING")))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "unexpected refusal: {body}");
    assert_eq!(body["serviceName"], "web-staging");
    let svc_id = body["serviceId"].as_str().ok_or("missing serviceId")?;
    let bundles = state.load_release_bundles(PROJECT, svc_id, "1.0.0").await?;
    assert_eq!(bundles.len(), 1);

    // Unpinned server key can still upload for any service.
    let (status, body) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .header("x-oneuptime-token", "unpinned-sm-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(multipart("billing-prod")))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "unexpected refusal: {body}");
    assert_eq!(body["serviceName"], "billing-prod");
    Ok(())
}

#[tokio::test]
async fn change_events_with_pinned_key_always_file_under_pinned_service() -> TestResult {
    let dir = tempfile::tempdir()?;
    let log = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path()),
    ))?);
    let otlp = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: Arc::clone(&log),
        encryption_secret: "pinned-change-events-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(NamedServices),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    });
    let (state, keys, buffer, _, _) = TelemetryState::in_memory();
    let mut pinned = TelemetryKeyPolicy::server("k-pin", PROJECT, KEY);
    pinned.pinned_service_name = Some("only-me".to_string());
    keys.upsert_key(pinned);
    let app = secondary::router(state.with_otlp_service(otlp));

    // Caller tries to target "billing-prod" via body and header, plus a serviceless event.
    let payload = json!({
        "events": [
            { "title": "Deploy A", "serviceName": "billing-prod" },
            { "title": "Deploy B" }
        ]
    })
    .to_string();
    let (status, _) = send_status_and_json(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/change-events/v1/ingest")
            .header("x-oneuptime-token", KEY)
            .header("x-oneuptime-service-name", "billing-prod")
            .body(Body::from(payload))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = buffer.rows_for_table("ChangeEventV1");
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["primaryEntityId"], "service-only-me");
        assert_eq!(row["primaryEntityType"], "OpenTelemetry");
    }
    Ok(())
}
