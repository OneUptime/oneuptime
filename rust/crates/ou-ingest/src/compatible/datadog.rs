use super::*;

mod logs;
mod metrics;
mod tags;
mod trace_payloads;
mod traces;

use metrics::SeriesFormat;
use trace_payloads::{Chunk, TracePayload, TracerPayload};

// ============================================================================
// 4. Datadog Compatible Endpoints
// ============================================================================

pub(super) fn extract_datadog_token(
    headers: &HeaderMap,
    allow_tracer_auth: bool,
) -> Option<String> {
    let schemes = if allow_tracer_auth {
        DATADOG_TRACER_KEY_SCHEMES
    } else {
        DATADOG_KEY_SCHEMES
    };
    compatible_key(headers, schemes)
}

pub(super) async fn datadog_root_logs(
    state: State<TelemetryState>,
    headers: HeaderMap,
    query: Query<Vec<(String, String)>>,
    body: Bytes,
) -> Result<Response, Response> {
    // `/api/v2/logs` at root ONLY handles requests carrying `DD-API-KEY`.
    if header_str(&headers, "dd-api-key")
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    datadog_logs(state, headers, query, body).await
}

/// The key's policy and the body, decompressed, of a request whose `signal` may be stored.
async fn read_request(
    state: &TelemetryState,
    headers: &HeaderMap,
    body: &Bytes,
    signal: IngestSignal,
    allow_tracer_auth: bool,
) -> Result<(TelemetryKeyPolicy, Vec<u8>), Response> {
    if state.shedding.is_ingestion_disabled() {
        return Err(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(headers, allow_tracer_auth);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    let policy = pinned_by_header(policy, headers);
    check_project_signal_shed_429(&state.shedding, &policy, signal)?;
    let decoded = read_body_http(headers, body, LARGE_BODY_LIMIT, false).await?;
    Ok((policy, decoded))
}

pub(super) async fn datadog_logs(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
    body: Bytes,
) -> Result<Response, Response> {
    let (policy, decoded) =
        read_request(&state, &headers, &body, IngestSignal::Logs, false).await?;
    let named_service = service_name_header(&headers);
    let read = || {
        let service = named_service.as_deref();
        let logs = logs::logs_to_otlp(&decoded, &query, service, Utc::now())?;
        Ok((!logs.resource_logs.is_empty()).then_some(logs))
    };
    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        out_of_the_way(decoded.len(), read),
        decoded.len() as u64,
        OverBudget::Dropped,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

/// Stores the metrics that `read` makes of a request's body.
async fn store_metrics(
    state: &TelemetryState,
    headers: &HeaderMap,
    body: &Bytes,
    read: impl FnOnce(&[u8]) -> Result<OtlpMetricsRequest, Response>,
) -> Result<(), Response> {
    let (policy, decoded) =
        read_request(state, headers, body, IngestSignal::Metrics, false).await?;
    let read = || {
        let metrics = read(&decoded)?;
        Ok((!metrics.resource_metrics.is_empty()).then_some(metrics))
    };
    ingest_otlp_metrics(
        state,
        &policy,
        headers,
        out_of_the_way(decoded.len(), read),
        decoded.len() as u64,
        OverBudget::Dropped,
    )
    .await?;
    Ok(())
}

pub(super) async fn datadog_series_v1(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_metrics(&state, &headers, &body, |body| {
        metrics::series_to_otlp(body, SeriesFormat::V1, Utc::now())
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

pub(super) async fn datadog_series_v2(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let is_protobuf = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("protobuf");
    let format = if is_protobuf {
        SeriesFormat::V2Protobuf
    } else {
        SeriesFormat::V2
    };
    store_metrics(&state, &headers, &body, |body| {
        metrics::series_to_otlp(body, format, Utc::now())
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "errors": [] }))).into_response())
}

/// The Agent's distribution metrics, a protobuf `SketchPayload`.
pub(super) async fn datadog_sketches(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_metrics(&state, &headers, &body, |body| {
        metrics::sketches_to_otlp(body, Utc::now())
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

pub(super) async fn datadog_check_run(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_metrics(&state, &headers, &body, |body| {
        metrics::checks_to_otlp(body, Utc::now())
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

/// A Datadog failure as Node answers one: `{"errors": [message]}`.
fn datadog_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "errors": [message] }))).into_response()
}

fn json_body(body: &[u8]) -> Result<Value, Response> {
    read_json(body, &mut Unpacked::default())
        .map_err(too_large)?
        .ok_or_else(|| datadog_error(StatusCode::BAD_REQUEST, "The body is not valid JSON."))
}

/// The refusal of what comes to too much: the Agent drops it.
fn too_large(err: UnpackedTooLarge) -> Response {
    datadog_error(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string())
}

/// The refusal of a body that cannot be read as the protobuf message `name`.
fn unreadable(err: WireCodecError, name: &str) -> Response {
    match err {
        WireCodecError::UnpackedTooLarge(err) => too_large(err),
        _ => datadog_error(
            StatusCode::BAD_REQUEST,
            &format!("The body is not a Datadog {name} protobuf."),
        ),
    }
}

/// The Agent's key check: `{ valid: true }` behind the ingest guard, whose
/// refusals are its own. The Agent puts its key in the query here (`?api_key=`),
/// and nowhere else.
pub(super) async fn datadog_validate(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false).or_else(|| {
        let (_, key) = query.iter().find(|(name, _)| name == "api_key")?;
        usable_key(key).map(|key| normalize_key(&key))
    });
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "valid": true }))).into_response())
}

pub(super) async fn datadog_accept_metadata(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

pub(super) async fn datadog_accept_stats(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Which traces route a request came in on: what it may authenticate with, what its body is and
/// how it is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TracesRoute {
    /// `/api/v0.2/traces`, the Agent's: `DD-API-KEY` only.
    Agent,
    /// `/v0.3/traces`, a tracer's: answered with "OK\n".
    TracerV03,
    /// `/v0.4/traces` and `/v0.5/traces`: answered with the sampling rates by service, none.
    TracerV04,
    TracerV05,
}

impl TracesRoute {
    /// The traces of a body, or the answer to one that is none.
    fn read(self, headers: &HeaderMap, body: &[u8]) -> Result<TracePayload, Response> {
        let chunks = match self {
            Self::Agent => {
                return trace_payloads::read_agent_payload(body)
                    .map_err(|err| unreadable(err, "AgentPayload"));
            }
            Self::TracerV03 | Self::TracerV04 => {
                let content_type = header_str(headers, "content-type").unwrap_or("");
                // No list of traces in MessagePack starts with this byte.
                let is_json = content_type.to_ascii_lowercase().contains("json")
                    || body.first() == Some(&b'[');
                trace_payloads::read_tracer_traces(body, is_json)?
            }
            Self::TracerV05 => trace_payloads::read_v05_traces(body)?,
        };
        Ok(tracer_traces(headers, chunks))
    }

    /// Node's answer to a batch taken (DatadogIngestService).
    fn taken(self) -> Response {
        match self {
            Self::Agent => (StatusCode::ACCEPTED, Json(json!({}))).into_response(),
            Self::TracerV03 => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "OK\n",
            )
                .into_response(),
            Self::TracerV04 | Self::TracerV05 => {
                (StatusCode::OK, Json(json!({ "rate_by_service": {} }))).into_response()
            }
        }
    }
}

/// The traces of a tracer that sends them without an Agent, which says in its headers what it is.
fn tracer_traces(headers: &HeaderMap, chunks: Vec<Chunk>) -> TracePayload {
    let said = |name: &str| js::trim(header_str(headers, name).unwrap_or("")).to_string();
    TracePayload {
        tracers: vec![TracerPayload {
            language: said("datadog-meta-lang"),
            language_version: said("datadog-meta-lang-version"),
            tracer_version: said("datadog-meta-tracer-version"),
            container_id: said("datadog-container-id"),
            chunks,
            ..TracerPayload::default()
        }],
        ..TracePayload::default()
    }
}

pub(super) async fn datadog_agent_traces(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_traces(state, headers, body, TracesRoute::Agent).await
}

pub(super) async fn datadog_tracer_traces_v03(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_traces(state, headers, body, TracesRoute::TracerV03).await
}

pub(super) async fn datadog_tracer_traces_v04(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_traces(state, headers, body, TracesRoute::TracerV04).await
}

pub(super) async fn datadog_tracer_traces_v05(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    store_traces(state, headers, body, TracesRoute::TracerV05).await
}

async fn store_traces(
    state: TelemetryState,
    headers: HeaderMap,
    body: Bytes,
    route: TracesRoute,
) -> Result<Response, Response> {
    let is_tracer = route != TracesRoute::Agent;
    let (policy, decoded) =
        read_request(&state, &headers, &body, IngestSignal::Traces, is_tracer).await?;
    let read = || {
        let payload = route.read(&headers, &decoded)?;
        let traces = traces::traces_to_otlp(payload, Utc::now()).map_err(too_large)?;
        Ok((!traces.resource_spans.is_empty()).then_some(traces))
    };
    ingest_otlp_traces(
        &state,
        &policy,
        &headers,
        out_of_the_way(decoded.len(), read),
        decoded.len() as u64,
        OverBudget::Dropped,
    )
    .await?;
    Ok(route.taken())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::KeyType;
    use crate::node_fixtures::{self, TestResult};
    use crate::wire::ProtoWriter;
    use axum::http::HeaderValue;
    use std::time::{Duration, Instant};

    /// Requests to Datadog's intake, and what the last Node server's own code made of them.
    const NODE: &str = include_str!("../../tests/fixtures/node_datadog_intake.json");
    /// Traces of its Agent and its tracers, the same way, but for two numbers past 2^53 in JSON:
    /// Node read a negative one as 0 and rounded the other, and the fixture has the numbers
    /// themselves.
    const NODE_TRACES: &str = include_str!("../../tests/fixtures/node_datadog_traces.json");

    #[tokio::test]
    async fn logs_and_metrics_are_stored_as_node_stored_them() -> TestResult {
        let now = node_fixtures::now();
        for case in node_fixtures::cases(NODE)? {
            let name = &case["name"];
            let body = node_fixtures::body_of(&case)?;
            let is_json = case["isJson"] == json!(true);
            let (logs, metrics) = match case["kind"].as_str().ok_or("a kind")? {
                "datadog-logs" => {
                    let query = node_fixtures::query_of(&case);
                    let named = case["serviceName"].as_str();
                    (
                        logs::logs_to_otlp(&body, &query, named, now),
                        Ok(Default::default()),
                    )
                }
                kind => {
                    let metrics = match kind {
                        "datadog-series-v1" => {
                            metrics::series_to_otlp(&body, SeriesFormat::V1, now)
                        }
                        "datadog-series-v2" if is_json => {
                            metrics::series_to_otlp(&body, SeriesFormat::V2, now)
                        }
                        "datadog-series-v2" => {
                            metrics::series_to_otlp(&body, SeriesFormat::V2Protobuf, now)
                        }
                        "datadog-sketches" => metrics::sketches_to_otlp(&body, now),
                        "datadog-check-runs" => metrics::checks_to_otlp(&body, now),
                        other => return Err(other.into()),
                    };
                    (Ok(Default::default()), metrics)
                }
            };
            match (logs, metrics) {
                (Ok(logs), Ok(metrics)) => {
                    assert_eq!(case["refused"], Value::Null, "{name}");
                    let node = &case["node"];
                    node_fixtures::assert_same_logs(&case, &node["logs"], &logs)?;
                    node_fixtures::assert_same_metrics(&case, &node["metrics"], &metrics)?;
                }
                (Err(refusal), _) | (_, Err(refusal)) => assert_refused(&case, refusal).await?,
            }
        }
        Ok(())
    }

    async fn assert_refused(case: &Value, refusal: Response) -> TestResult {
        let (name, refused) = (&case["name"], &case["refused"]);
        let (status, body) = node_fixtures::refusal(refusal).await?;
        assert_eq!(json!(status), refused[0], "{name}");
        assert_eq!(body, json!({ "errors": [refused[1]] }), "{name}");
        Ok(())
    }

    #[tokio::test]
    async fn traces_are_stored_as_node_stored_them() -> TestResult {
        for case in node_fixtures::cases(NODE_TRACES)? {
            let route = match case["protocol"].as_str() {
                None => TracesRoute::Agent,
                Some("v0.3") => TracesRoute::TracerV03,
                Some("v0.4") => TracesRoute::TracerV04,
                Some("v0.5") => TracesRoute::TracerV05,
                Some(other) => return Err(other.into()),
            };
            let tracer = &case["tracer"];
            let is_json = case["isJson"] == json!(true);
            let mut headers = HeaderMap::new();
            for (name, value) in [
                (
                    "content-type",
                    json!(if is_json { "application/json" } else { "" }),
                ),
                ("datadog-meta-lang", tracer["language"].clone()),
                (
                    "datadog-meta-lang-version",
                    tracer["languageVersion"].clone(),
                ),
                (
                    "datadog-meta-tracer-version",
                    tracer["tracerVersion"].clone(),
                ),
                ("datadog-container-id", tracer["containerId"].clone()),
            ] {
                let value = value.as_str().unwrap_or("").parse()?;
                headers.insert(name, value);
            }
            match route.read(&headers, &node_fixtures::body_of(&case)?) {
                Ok(payload) => {
                    assert_eq!(case["refused"], Value::Null, "{}", case["name"]);
                    let ours = traces::traces_to_otlp(payload, node_fixtures::now())?;
                    node_fixtures::assert_same_traces(&case, &case["node"]["traces"], &ours)?;
                }
                Err(refusal) => assert_refused(&case, refusal).await?,
            }
        }
        Ok(())
    }

    /// The protobuf message with one field, `number`.
    fn message_of(number: u32, value: &[u8]) -> Vec<u8> {
        let mut message = ProtoWriter::new();
        message.write_bytes_field(number, value);
        message.into_bytes()
    }

    #[test]
    fn a_list_in_a_list_is_a_part_of_an_attributes_json() -> TestResult {
        let word = r#"a "word""#;
        let mut lists = json!([word]);
        let mut in_json = json!({ "type": 0, "string_value": word });
        let mut in_protobuf = message_of(2, word.as_bytes());
        for level in 0..20 {
            if level > 0 {
                lists = json!([lists]);
            }
            in_json = json!({ "type": 4, "array_value": { "values": [in_json] } });
            let mut list = ProtoWriter::new();
            list.write_varint_field(1, 4);
            list.write_bytes_field(6, &message_of(1, &in_protobuf));
            in_protobuf = list.into_bytes();
        }
        let event = json!({ "name": "paid", "attributes": { "lists": in_json } });
        let traces = json!([[{ "name": "pay", "span_events": [event] }]]);
        let mut attribute = ProtoWriter::new();
        attribute.write_string_field(1, "lists");
        attribute.write_bytes_field(2, &in_protobuf);
        // An event of a span of a chunk of a tracer.
        let agent = [3, 15, 3, 6, 5]
            .into_iter()
            .fold(attribute.into_bytes(), |inner, number| {
                message_of(number, &inner)
            });
        let lists = lists.to_string();
        for (route, body) in [
            (TracesRoute::TracerV04, traces.to_string().into_bytes()),
            (TracesRoute::Agent, agent),
        ] {
            let payload = route
                .read(&HeaderMap::new(), &body)
                .map_err(|_| "it is refused")?;
            let event = payload
                .tracers
                .first()
                .and_then(|tracer| tracer.chunks.first()?.spans.first()?.events.first())
                .ok_or("an event")?;
            let attribute = event.attributes.first().ok_or("an attribute")?;
            let AnyValue::String(text) = &attribute.value else {
                return Err("a text".into());
            };
            assert!(*text == lists, "{route:?}: {} bytes", text.len());
        }
        Ok(())
    }

    #[test]
    fn tags_are_read_in_a_time_that_grows_with_their_number() -> TestResult {
        let numbers: Vec<String> = (0..300_000).map(|number| number.to_string()).collect();
        let keyed = numbers.iter().map(|number| format!("team:{number}"));
        let tags: Vec<String> = keyed.chain(numbers.iter().cloned()).collect();
        let sent = [&tags[..], &tags[..]].concat().join(",");
        let body = json!([{ "message": "paid", "ddtags": sent }]).to_string();
        let started = Instant::now();
        let read = logs::logs_to_otlp(body.as_bytes(), &[], None, Utc::now())
            .map_err(|refusal| refusal.status().to_string())?;
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        let log = &read.resource_logs[0].scope_logs[0].log_records[0];
        let all = AnyValue::String(numbers.join(","));
        for key in ["team", "datadog.tags"] {
            let said = log.attributes.iter().find(|said| said.key == key);
            assert!(said.is_some_and(|said| said.value == all), "{key}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn datadog_logs_and_helpers_cover_timestamps_trace_ids_and_extra_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, keys, buffer, _, _) = TelemetryState::in_memory();
        keys.upsert_key(TelemetryKeyPolicy {
            id: "k-dd".to_string(),
            project_id: "p-dd".to_string(),
            secret_key: "dd-secret".to_string(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: vec![],
            requests_per_minute_limit: None,
            vercel_webhook_secret: None,
        });
        let logs = json!([
            {
                "message": "order failed",
                "status": "unknown-level",
                "timestamp": "2026-05-01T12:00:00Z",
                "service": "checkout",
                "hostname": "web-1",
                "ddtags": "env:prod,tier:api",
                "ddsource": "nodejs",
                "dd": {
                    "trace_id": "0123456789abcdef0123456789abcdef",
                    "span_id": "0123456789abcdef"
                },
                "http_status": 502,
                "region": "us-east-1",
                "ignored_null": null
            },
            {
                "message": "second entry",
                "date": 1_700_000_000_000i64,
                "service": "checkout"
            }
        ]);
        let mut headers = HeaderMap::new();
        headers.insert("dd-api-key", HeaderValue::from_static("dd-secret"));
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let resp = datadog_logs(
            State(state),
            headers,
            Query(Vec::new()),
            Bytes::from(logs.to_string()),
        )
        .await
        .map_err(|_| "datadog_logs failed")?;
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let rows = buffer.rows_for_table("LogItemV3");
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .any(|r| r.get("traceId") == Some(&json!("0123456789abcdef0123456789abcdef"))));
        Ok(())
    }
}
