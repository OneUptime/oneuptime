//! A text that a request writes once and many of its records share. Each record is stored with a
//! copy of it, so a request is counted before its rows are made and refused when it would be stored
//! as more than the limit, whichever protocol it comes by.

use crate::otlp_service::Pipeline;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use http_body_util::BodyExt;
use ou_db_ch::IngestBuffer as _;
use ou_ingest::auth::{
    CloudStreamConnection, MemoryIngestBuffer, OidcClaims, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::wire::{hmac_sha1_hex, hmac_sha256_hex, ProtoWriter};
use ou_ingest::{compatible, secondary};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tower::ServiceExt;

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const KEY: &str = "00000000-0000-4000-8000-0000000000aa";
pub(crate) const KEY_ID: &str = "00000000-0000-4000-8000-0000000000bb";
pub(crate) const PROJECT: &str = "00000000-0000-4000-8000-0000000000cc";
pub(crate) const SECURITY_EVENTS: &str = "SecurityEventItemV1";
const NOW_MS: u64 = 1_766_500_000_000;
pub(crate) const PROTOBUF: &str = "application/x-protobuf";
pub(crate) const JSON: &str = "application/json";

/// A request of one of the protocols.
pub(crate) struct Sent {
    pub(crate) uri: String,
    pub(crate) content_type: &'static str,
    pub(crate) body: Vec<u8>,
    /// The table its records are stored in.
    table: &'static str,
}

pub(crate) fn sent(
    uri: &str,
    content_type: &'static str,
    body: Vec<u8>,
    table: &'static str,
) -> Sent {
    Sent {
        uri: uri.to_string(),
        content_type,
        body,
        table,
    }
}

/// The protobuf message whose fields `write` writes.
fn message(write: impl FnOnce(&mut ProtoWriter)) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    write(&mut writer);
    writer.into_bytes()
}

fn prometheus(text: &str, records: usize) -> [Sent; 2] {
    let sample = message(|sample| {
        sample.write_f64_field(1, 1.0);
        sample.write_varint_field(2, NOW_MS);
    });
    let series = message(|series| {
        for symbol in 1..=4 {
            series.write_varint_field(1, symbol);
        }
        series.write_bytes_field(2, &sample);
    });
    let version_2 = message(|request| {
        for symbol in ["", "__name__", "up", "path", text] {
            request.write_string_field(4, symbol);
        }
        for _ in 0..records {
            request.write_bytes_field(5, &series);
        }
    });
    let version_1 = message(|request| {
        let series = message(|series| {
            for (name, value) in [("__name__", "up"), ("path", text)] {
                let label = message(|label| {
                    label.write_string_field(1, name);
                    label.write_string_field(2, value);
                });
                series.write_bytes_field(1, &label);
            }
            for _ in 0..records {
                series.write_bytes_field(2, &sample);
            }
        });
        request.write_bytes_field(1, &series);
    });
    let uri = "/prometheus/api/v1/write";
    let content_type = "application/x-protobuf;proto=io.prometheus.write.v2.Request";
    [
        sent(uri, content_type, version_2, "MetricItemV3"),
        sent(uri, PROTOBUF, version_1, "MetricItemV3"),
    ]
}

fn loki(text: &str, records: usize) -> [Sent; 2] {
    let entries: Vec<Value> = (0..records)
        .map(|_| json!(["1766500000000000000", "paid"]))
        .collect();
    let push =
        json!({ "streams": [{ "stream": { "app": "shop", "path": text }, "values": entries }] });
    let stream = message(|stream| {
        stream.write_string_field(1, &format!("{{app=\"shop\", path=\"{text}\"}}"));
        for _ in 0..records {
            stream.write_bytes_field(2, &message(|entry| entry.write_string_field(2, "paid")));
        }
    });
    let proto = message(|push| push.write_bytes_field(1, &stream));
    let uri = "/loki/api/v1/push";
    [
        sent(uri, JSON, push.to_string().into_bytes(), "LogItemV3"),
        sent(uri, PROTOBUF, proto, "LogItemV3"),
    ]
}

/// A tracer's texts and one trace (v0.5): its spans name their texts by number.
fn datadog_tracer(text: &str, records: usize) -> Sent {
    let mut body = vec![0x92, 0x94];
    for text in ["", "shop", "checkout", text] {
        body.push(0xdb);
        body.extend((text.len() as u32).to_be_bytes());
        body.extend(text.as_bytes());
    }
    body.extend([0x91, 0xdd]);
    body.extend((records as u32).to_be_bytes());
    for _ in 0..records {
        // The service, the name, the resource, the ids, the times, no error, no fields, no type.
        body.extend([0x9c, 1, 2, 3, 7, 7, 0, 0, 1, 0, 0x80, 0x80, 0]);
    }
    let uri = "/datadog/v0.5/traces";
    sent(uri, "application/msgpack", body, "SpanItemV3")
}

/// The Agent's payloads: one whose spans name their texts by number, and one whose spans have
/// the Agent's environment.
fn datadog_agent(text: &str, records: usize) -> [Sent; 2] {
    let by_number = message(|payload| {
        for text in ["", "shop", "checkout", text] {
            payload.write_string_field(1, text);
        }
        let span = message(|span| {
            for field in 1..=3 {
                span.write_varint_field(field, u64::from(field));
            }
            // Its id, a number of a fixed length.
            span.write_f64_field(4, f64::from_bits(7));
        });
        let chunk = message(|chunk| {
            chunk.write_bytes_field(6, &[7; 16]);
            (0..records).for_each(|_| chunk.write_bytes_field(4, &span));
        });
        payload.write_bytes_field(11, &chunk);
    });
    let of_the_agent = message(|payload| {
        let span = message(|span| {
            span.write_string_field(1, "shop");
            span.write_varint_field(4, 7);
            span.write_varint_field(5, 7);
        });
        let chunk = message(|chunk| (0..records).for_each(|_| chunk.write_bytes_field(3, &span)));
        payload.write_bytes_field(6, &chunk);
    });
    let uri = "/datadog/api/v0.2/traces";
    [
        sent(
            uri,
            PROTOBUF,
            message(|agent| agent.write_bytes_field(11, &by_number)),
            "SpanItemV3",
        ),
        sent(
            uri,
            PROTOBUF,
            message(|agent| {
                agent.write_string_field(2, text);
                agent.write_bytes_field(5, &of_the_agent);
            }),
            "SpanItemV3",
        ),
    ]
}

fn datadog_metrics(text: &str, records: usize) -> [Sent; 3] {
    let tag = format!("path:{text}");
    let points: Vec<Value> = (0..records).map(|_| json!([1_766_500_000, 1])).collect();
    let json = json!({ "series": [{ "metric": "orders", "tags": [tag], "points": points }] });
    let series = message(|series| {
        series.write_string_field(2, "orders");
        series.write_string_field(3, &tag);
        for _ in 0..records {
            series.write_bytes_field(4, &message(|point| point.write_f64_field(1, 1.0)));
        }
    });
    let sketch = message(|sketch| {
        sketch.write_string_field(1, "orders");
        sketch.write_string_field(4, &tag);
        for _ in 0..records {
            sketch.write_bytes_field(7, &message(|sketch| sketch.write_varint_field(2, 1)));
        }
    });
    [
        sent(
            "/datadog/api/v1/series",
            JSON,
            json.to_string().into_bytes(),
            "MetricItemV3",
        ),
        sent(
            "/datadog/api/v2/series",
            PROTOBUF,
            message(|payload| payload.write_bytes_field(1, &series)),
            "MetricItemV3",
        ),
        sent(
            "/datadog/api/beta/sketches",
            PROTOBUF,
            message(|payload| payload.write_bytes_field(1, &sketch)),
            "MetricItemV3",
        ),
    ]
}

/// An event with many measurements, and many events that have what the request's query names,
/// which can be some kilobytes long.
fn splunk(text: &str, records: usize) -> [Sent; 3] {
    let mut fields = Map::from_iter([("path".to_string(), json!(text))]);
    fields.extend((0..records).map(|name| (format!("metric_name:orders.{name}"), json!(1))));
    let measured = json!({ "event": "metric", "fields": fields });
    let source = &text[..8 * 1024];
    let events = records * text.len() / source.len();
    [
        sent(
            "/services/collector",
            JSON,
            measured.to_string().into_bytes(),
            "MetricItemV3",
        ),
        sent(
            &format!("/services/collector?source={source}"),
            JSON,
            r#"{"event":"paid"}"#.repeat(events).into_bytes(),
            "LogItemV3",
        ),
        sent(
            &format!("/services/collector/raw?source={source}"),
            "text/plain",
            "paid\n".repeat(events).into_bytes(),
            "LogItemV3",
        ),
    ]
}

fn sentry(text: &str, records: usize) -> Sent {
    let item = "{\"type\":\"log\"}\n{\"items\":[{\"body\":\"paid\",\"level\":\"info\"}]}\n";
    let header = json!({ "trace": { "release": format!("shop@{text}") } });
    let envelope = format!("{header}\n{}", item.repeat(records));
    sent(
        "/sentry/api/1/envelope/",
        "application/x-sentry-envelope",
        envelope.into_bytes(),
        "LogItemV3",
    )
}

fn cloudwatch(text: &str, records: usize) -> Sent {
    let event = json!({ "id": "1", "timestamp": NOW_MS, "message": "paid" });
    let document = json!({
        "messageType": "DATA_MESSAGE",
        "owner": "123456789012",
        "logGroup": text,
        "logStream": "shop",
        "logEvents": vec![event; records],
    });
    let record = json!({ "data": BASE64_STD.encode(document.to_string()) });
    let delivery = json!({ "requestId": "delivery-1", "records": [record] });
    let body = delivery.to_string().into_bytes();
    sent("/aws-firehose/v1/logs", JSON, body, "LogItemV3")
}

/// Profiles of one series, which have its labels, as JSON and as protobuf, and a profile whose
/// samples have a label's text.
fn pyroscope(text: &str, records: usize) -> [Sent; 3] {
    let folded = "main;pay 1";
    let sample = json!({ "rawProfile": BASE64_STD.encode(folded) });
    let labels = [("service_name", "shop"), ("path", text)];
    let json_labels = labels.map(|(name, value)| json!({ "name": name, "value": value }));
    let push = json!({
        "series": [{ "labels": json_labels, "samples": vec![sample; records] }]
    });
    let series = message(|series| {
        for (name, value) in labels {
            let label = message(|label| {
                label.write_string_field(1, name);
                label.write_string_field(2, value);
            });
            series.write_bytes_field(1, &label);
        }
        for _ in 0..records {
            series.write_bytes_field(2, &message(|sample| sample.write_string_field(1, folded)));
        }
    });
    let pprof = message(|profile| {
        let sample = message(|sample| {
            sample.write_varint_field(2, 1);
            let label = message(|label| {
                label.write_varint_field(1, 1);
                label.write_varint_field(2, 2);
            });
            sample.write_bytes_field(3, &label);
        });
        for _ in 0..records {
            profile.write_bytes_field(2, &sample);
        }
        for text in ["", "path", text] {
            profile.write_string_field(6, text);
        }
    });
    let uri = "/pyroscope/push.v1.PusherService/Push";
    [
        sent(uri, JSON, push.to_string().into_bytes(), "ProfileItemV3"),
        sent(
            uri,
            "application/proto",
            message(|push| push.write_bytes_field(1, &series)),
            "ProfileItemV3",
        ),
        sent(
            "/pyroscope/ingest?name=shop",
            "application/octet-stream",
            pprof,
            "ProfileItemV3",
        ),
    ]
}

/// A record with a field `name` that has `count` fields of its own, each of which is stored with
/// the whole path to it.
fn nested(name: &str, count: usize) -> Value {
    let fields: Map<String, Value> = (0..count)
        .map(|name| (name.to_string(), json!(1)))
        .collect();
    json!({ "message": "paid", name: fields })
}

fn fluentd(text: &str, records: usize) -> Sent {
    let body = nested(text, records).to_string().into_bytes();
    sent("/fluentd/v1/logs", JSON, body, "LogItemV3")
}

/// Such a record as a log of Datadog's, as an event of Splunk's and as what a Sentry error has
/// beside its message.
fn nested_records(text: &str, records: usize) -> [Sent; 3] {
    let record = nested(text, records);
    let event = json!({ "message": "paid", "level": "info", "extra": record });
    [
        sent(
            "/datadog/api/v2/logs",
            JSON,
            record.to_string().into_bytes(),
            "LogItemV3",
        ),
        sent(
            "/services/collector",
            JSON,
            json!({ "event": record }).to_string().into_bytes(),
            "LogItemV3",
        ),
        sent(
            "/sentry/api/1/store/",
            JSON,
            event.to_string().into_bytes(),
            "LogItemV3",
        ),
    ]
}

/// A log of a Google Cloud project, whose message is at most 512 KB long.
fn google_cloud(text: &str, records: usize) -> Sent {
    let name = &text[..200 * 1024];
    let payload = nested(name, records * text.len() / name.len());
    let entry = json!({ "logName": "projects/acme/logs/orders", "jsonPayload": payload });
    let data = BASE64_STD.encode(entry.to_string());
    let push = json!({ "message": { "messageId": "1", "data": data } });
    let body = push.to_string().into_bytes();
    sent("/gcp-pubsub/v1/logs", JSON, body, "LogItemV3")
}

fn requests(text: &str, records: usize) -> Vec<Sent> {
    let mut requests = Vec::new();
    requests.extend(prometheus(text, records));
    requests.extend(loki(text, records));
    requests.push(datadog_tracer(text, records));
    requests.extend(datadog_agent(text, records));
    requests.extend(datadog_metrics(text, records));
    requests.extend(splunk(text, records));
    requests.push(sentry(text, records));
    requests.push(cloudwatch(text, records));
    requests.extend(pyroscope(text, records));
    requests.push(fluentd(text, records));
    requests.push(google_cloud(text, records));
    requests.extend(nested_records(text, records));
    requests
}

/// The answer to a request that is sent twice, as a cloud sends one again that was refused, and
/// how many rows of it were stored.
pub(crate) async fn answer(
    request: Sent,
) -> Result<(StatusCode, String, usize), Box<dyn std::error::Error>> {
    // Security events are filed under a service, and Sentry's records get their copies where they
    // are stored.
    let is_stored = request.table == SECURITY_EVENTS || request.uri.starts_with("/sentry/");
    let answered = answer_of(request, is_stored).await?;
    let rows = answered.rows().await?;
    Ok((answered.status, answered.text, rows))
}

/// What a server answered a request, and what it keeps of it.
pub(crate) struct Answered {
    pub(crate) status: StatusCode,
    pub(crate) text: String,
    table: &'static str,
    kept: Arc<MemoryIngestBuffer>,
    pipeline: Pipeline,
}

impl Answered {
    /// How many rows it stored. To count them, it reads each.
    pub(crate) async fn rows(&self) -> Result<usize, Box<dyn std::error::Error>> {
        let logged = self
            .pipeline
            .service
            .wal_writer
            .wal()
            .read_pending()
            .await?;
        Ok(self.kept.rows_for_table(self.table).len() + logged.len())
    }
}

/// The answer of a server that stores the request as it does in production if `is_stored`, or
/// else keeps its rows as they are read.
pub(crate) async fn answer_of(
    request: Sent,
    is_stored: bool,
) -> Result<Answered, Box<dyn std::error::Error>> {
    keep_fixed_times();
    let (mut state, keys, kept, _, google) = TelemetryState::in_memory();
    let pipeline = Pipeline::in_memory()?;
    state.otlp_service = is_stored.then(|| Arc::clone(&pipeline.service));
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, PROJECT, KEY));
    keys.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", PROJECT, KEY));
    let pusher = "push@acme.iam.gserviceaccount.com";
    keys.upsert_cloud_stream(CloudStreamConnection::gcp("gcp-1", PROJECT, "key", pusher));
    let claims = OidcClaims {
        audience: "key".to_string(),
        email: pusher.to_string(),
    };
    google.register_token("a-push", claims);
    let router = compatible::router(state.clone()).merge(secondary::router(state));
    let body = Bytes::from(request.body);
    let signature = match request.uri.split('/').nth(1) {
        Some("vercel") => hmac_sha1_hex(KEY.as_bytes(), &body),
        Some("fivetran") => hmac_sha256_hex(KEY.as_bytes(), &body),
        _ => String::new(),
    };
    let send = || {
        Request::builder()
            .method(Method::POST)
            .uri(&request.uri)
            .header("x-oneuptime-token", KEY)
            .header("x-amz-firehose-access-key", KEY)
            .header("authorization", "Bearer a-push")
            .header("x-vercel-signature", &signature)
            .header("x-fivetran-signature-256", &signature)
            .header("content-type", request.content_type)
            .body(Body::from(body.clone()))
            .map(|request| router.clone().oneshot(request))
    };
    send()?.await?;
    let answer = send()?.await?;
    let status = answer.status();
    let text = answer.into_body().collect().await?.to_bytes();
    Ok(Answered {
        status,
        text: String::from_utf8_lossy(&text).into_owned(),
        table: request.table,
        kept,
        pipeline,
    })
}

#[tokio::test]
async fn a_long_text_that_many_records_share_is_held_to_a_limit() -> TestResult {
    let text = "x".repeat(1024 * 1024);
    // Three copies are nothing.
    for request in requests(&text, 3) {
        let uri = request.uri[..request.uri.len().min(60)].to_string();
        let (status, answer, rows) = answer(request).await?;
        assert!(status.is_success(), "{uri}: {status} {answer}");
        assert!(rows > 0, "{uri}: nothing is stored");
    }
    // Six hundred are 600 MB.
    for request in requests(&text, 600) {
        let uri = request.uri[..request.uri.len().min(60)].to_string();
        let (status, answer, rows) = answer(request).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{uri}: {answer}");
        let said = " MB once its records are unpacked, more than is accepted at once";
        assert!(answer.contains(said), "{uri}: {answer}");
        assert_eq!(rows, 0, "{uri}: a part is stored");
    }
    Ok(())
}
