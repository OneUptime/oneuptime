//! A telemetry key pinned to a service files everything under that service, whichever protocol
//! the sender speaks and whatever service it names in it.

use crate::compatible_protocols::build_prom_write_request;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::{compatible, secondary};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "00000000-0000-0000-0000-000000000001";
const KEY: &str = "00000000-0000-4000-8000-0000000000aa";

/// Services named by their names: each resource is filed under `service-<name>`.
struct NamedServices;

#[async_trait]
impl TelemetryServiceStore for NamedServices {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(Some(ServiceResolution {
            service_id: format!("service-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }
}

/// The rows of the logs, spans, metrics and exceptions kept of one request to `uri`, sent with a
/// key pinned to `only-me`.
async fn kept(uri: &str, header: (&str, &str), body: Vec<u8>) -> TestResult<Vec<(String, Value)>> {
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
        encryption_secret: "pinned-key-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(NamedServices),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    });
    let (state, keys, _, _, _) = TelemetryState::in_memory();
    let mut key = TelemetryKeyPolicy::server("key-1", PROJECT, KEY);
    key.pinned_service_name = Some("only-me".to_string());
    keys.upsert_key(key);
    let state = state.with_otlp_service(otlp);
    let answer = compatible::router(state.clone())
        .merge(secondary::router(state))
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header.0, header.1)
                .body(Body::from(body))?,
        )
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

/// A path, the header its protocol sends the key in, a body and the table it is stored in.
type Sent<'a> = (&'a str, (&'a str, &'a str), Vec<u8>, &'a str);

#[tokio::test]
async fn a_pinned_key_files_every_protocol_under_its_service() -> TestResult {
    const TOKEN: (&str, &str) = ("x-oneuptime-token", KEY);
    let sentry = format!("Sentry sentry_version=7, sentry_key={KEY}");
    let sentry = ("x-sentry-auth", sentry.as_str());
    let splunk = format!("Splunk {KEY}");
    let splunk = ("authorization", splunk.as_str());
    let datadog = ("dd-api-key", KEY);
    let requests: Vec<Sent<'_>> = vec![
        (
            "/loki/api/v1/push",
            TOKEN,
            br#"{"streams":[{"stream":{"service_name":"orders","job":"orders"},"values":[["1700000000000000000","paid"]]}]}"#.to_vec(),
            "LogItemV3",
        ),
        (
            "/datadog/api/v2/logs",
            datadog,
            br#"[{"message":"paid","service":"orders","ddtags":"service:orders,env:production"}]"#.to_vec(),
            "LogItemV3",
        ),
        (
            "/datadog/v0.4/traces",
            datadog,
            br#"[[{"name":"http.request","service":"orders","trace_id":101,"span_id":202,"duration":500000,"meta":{"service.name":"orders"}}]]"#.to_vec(),
            "SpanItemV3",
        ),
        (
            "/datadog/api/v1/series",
            datadog,
            br#"{"series":[{"metric":"cpu.user","points":[[1700000000,12.5]],"tags":["service:orders"],"host":"h1"}]}"#.to_vec(),
            "MetricItemV3",
        ),
        (
            "/services/collector/event",
            splunk,
            br#"{"time":1700000000.5,"host":"web-1","source":"orders","sourcetype":"orders","event":"paid","fields":{"service.name":"orders"}}"#.to_vec(),
            "LogItemV3",
        ),
        (
            "/fluentd/v1/logs",
            TOKEN,
            br#"[{"message":"paid","service.name":"orders","service":"orders"}]"#.to_vec(),
            "LogItemV3",
        ),
        (
            "/syslog/v1/logs",
            TOKEN,
            b"<165>1 2026-03-01T12:00:00Z web-1 orders - - - paid\n".to_vec(),
            "LogItemV3",
        ),
        (
            "/sentry/api/1/envelope",
            sentry,
            concat!(
                "{\"event_id\":\"aa11bb22cc33dd44ee55ff6677889900\"}\n",
                "{\"type\":\"event\"}\n",
                "{\"event_id\":\"bb11bb22cc33dd44ee55ff6677889900\",\"level\":\"error\",",
                "\"server_name\":\"orders\",\"tags\":{\"service\":\"orders\",\"service.name\":\"orders\"},",
                "\"exception\":{\"values\":[{\"type\":\"PaymentError\",\"value\":\"Card declined\"}]}}\n",
            )
            .as_bytes()
            .to_vec(),
            "ExceptionItemV3",
        ),
        (
            "/prometheus/api/v1/write",
            TOKEN,
            build_prom_write_request("service_requests_total", 42.5, 1_700_000_000_000),
            "MetricItemV3",
        ),
    ];
    for (uri, header, body, table) in requests {
        let rows = kept(uri, header, body).await?;
        assert!(
            rows.iter().any(|(of, _)| of == table),
            "{uri}: no row of {table}"
        );
        for (table, row) in rows {
            let said = format!("{uri}, {table}: {row}");
            // An exception holds its event's own attributes, and none of its resource's.
            let name = (table != "ExceptionItemV3").then_some("only-me");
            assert_eq!(
                row["attributes"]["resource.service.name"].as_str(),
                name,
                "{said}"
            );
            assert_eq!(row["primaryEntityId"], "service-only-me", "{said}");
        }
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
        let rows = kept(uri, header, body).await?;
        let span = rows.iter().find(|(table, _)| table == "SpanItemV3");
        let (_, span) = span.ok_or(format!("{uri}: no span"))?;
        let event = &span["events"][0];
        assert_eq!(event["time"], "2026-12-23T14:02:56.500Z", "{uri}: {event}");
        assert_eq!(event["timeUnixNano"], "1798034576500000000", "{uri}: {event}");
    }
    Ok(())
}
