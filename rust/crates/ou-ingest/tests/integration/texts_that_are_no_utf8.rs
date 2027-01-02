//! A letter that is no UTF-8 costs nothing but itself, whichever protocol it comes by: an
//! application that writes in Latin-1, or a name that was cut in the middle of a letter, is no
//! reason to lose what was sent with it. (OpenTelemetry's requests are looked at in
//! `ou-telemetry`.)

use crate::otlp_service::Pipeline;
use crate::shared_texts::{TestResult, JSON, KEY, KEY_ID, PROJECT, PROTOBUF};
use axum::body::Body;
use axum::http::{Method, Request};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_ingest::auth::{
    CloudStreamConnection, MemoryIngestBuffer, OidcClaims, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::secondary::{MqttBroker, MqttPacket};
use ou_ingest::wire::{hmac_sha1_hex, ProtoWriter};
use ou_ingest::{compatible, secondary};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use std::io::Write as _;
use tokio::io::AsyncWriteExt as _;
use tower::ServiceExt;

/// What three records are named. The second is sent with an "é" in Latin-1 for the "~".
const NAMES: [&str; 3] = ["espresso", "caf~", "crema"];

const NOW: u64 = 1_766_500_000;

/// The tables that anything of this is stored in.
const TABLES: [&str; 8] = [
    "LogItemV3",
    "MetricItemV3",
    "SpanItemV3",
    "ExceptionItemV3",
    "ProfileItemV3",
    "ProfileStackV1",
    "SecurityEventItemV1",
    "ChangeEventV1",
];

/// Three records as one way in is sent them: in one request, or each in its own where a request
/// holds only one.
struct Way {
    uri: &'static str,
    content_type: &'static str,
    requests: Vec<Vec<u8>>,
}

fn way(uri: &'static str, content_type: &'static str, body: impl Into<Vec<u8>>) -> Way {
    Way {
        uri,
        content_type,
        requests: vec![in_latin_1(body)],
    }
}

fn in_latin_1(text: impl Into<Vec<u8>>) -> Vec<u8> {
    let in_latin_1 = |byte| if byte == b'~' { 0xe9 } else { byte };
    text.into().into_iter().map(in_latin_1).collect()
}

/// One line for each name.
fn lines(line: impl Fn(&str) -> String) -> String {
    NAMES.map(|name| line(name) + "\n").concat()
}

/// The protobuf message whose fields `write` writes.
fn message(write: impl FnOnce(&mut ProtoWriter)) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    write(&mut writer);
    writer.into_bytes()
}

fn prometheus() -> [Way; 2] {
    let sample = message(|sample| {
        sample.write_f64_field(1, 1.0);
        sample.write_varint_field(2, NOW * 1_000);
    });
    let version_1 = message(|request| {
        for name in NAMES {
            let series = message(|series| {
                for (label, value) in [("__name__", "up"), ("path", name)] {
                    let label = message(|pair| {
                        pair.write_string_field(1, label);
                        pair.write_string_field(2, value);
                    });
                    series.write_bytes_field(1, &label);
                }
                series.write_bytes_field(2, &sample);
            });
            request.write_bytes_field(1, &series);
        }
    });
    let version_2 = message(|request| {
        for symbol in ["", "__name__", "up", "path"].iter().chain(&NAMES) {
            request.write_string_field(4, symbol);
        }
        for name in 4..=6 {
            let series = message(|series| {
                for symbol in [1, 2, 3, name] {
                    series.write_varint_field(1, symbol);
                }
                series.write_bytes_field(2, &sample);
            });
            request.write_bytes_field(5, &series);
        }
    });
    let uri = "/prometheus/api/v1/write";
    let of_version_2 = "application/x-protobuf;proto=io.prometheus.write.v2.Request";
    [
        way(uri, PROTOBUF, version_1),
        way(uri, of_version_2, version_2),
    ]
}

fn loki() -> [Way; 2] {
    let entries = NAMES.map(|name| json!([format!("{NOW}000000000"), name]));
    let push = json!({ "streams": [{ "stream": { "app": "shop" }, "values": entries }] });
    let stream = message(|stream| {
        stream.write_string_field(1, "{app=\"shop\"}");
        for name in NAMES {
            stream.write_bytes_field(2, &message(|entry| entry.write_string_field(2, name)));
        }
    });
    let uri = "/loki/api/v1/push";
    [
        way(uri, JSON, push.to_string()),
        way(
            uri,
            PROTOBUF,
            message(|push| push.write_bytes_field(1, &stream)),
        ),
    ]
}

fn datadog_metrics() -> [Way; 4] {
    let series = NAMES.map(|name| {
        json!({ "metric": "orders", "tags": [format!("path:{name}")], "points": [[NOW, 1]] })
    });
    let checks = NAMES
        .map(|name| json!({ "check": "door", "status": 0, "timestamp": NOW, "message": name }));
    // The metric's name, its tag and its points are fields of these numbers.
    let protobuf = |[metric, tag, points]: [u32; 3], point: Vec<u8>| {
        message(|payload| {
            for name in NAMES {
                let series = message(|series| {
                    series.write_string_field(metric, "orders");
                    series.write_string_field(tag, &format!("path:{name}"));
                    series.write_bytes_field(points, &point);
                });
                payload.write_bytes_field(1, &series);
            }
        })
    };
    let one = message(|point| {
        point.write_f64_field(1, 1.0);
        point.write_varint_field(2, NOW);
    });
    let sketch = message(|sketch| {
        sketch.write_varint_field(1, NOW);
        sketch.write_varint_field(2, 1);
    });
    [
        way(
            "/datadog/api/v1/series",
            JSON,
            json!({ "series": series }).to_string(),
        ),
        way("/datadog/api/v2/series", PROTOBUF, protobuf([2, 3, 4], one)),
        way(
            "/datadog/api/beta/sketches",
            PROTOBUF,
            protobuf([1, 4, 7], sketch),
        ),
        way("/datadog/api/v1/check_run", JSON, json!(checks).to_string()),
    ]
}

fn datadog_logs_and_traces() -> [Way; 4] {
    let logs = NAMES.map(|name| json!({ "service": "shop", "message": name }));
    let spans = NAMES.map(|name| {
        json!({
            "service": "shop", "name": "http.request", "resource": name,
            "trace_id": 7, "span_id": name.len(), "start": 7, "duration": 1
        })
    });
    // A tracer's texts and one trace, whose spans name their texts by number.
    let mut by_number = vec![0x92, 0x96];
    for text in ["", "shop", "checkout"].iter().chain(&NAMES) {
        by_number.push(0xa0 | text.len() as u8);
        by_number.extend(text.as_bytes());
    }
    by_number.extend([0x91, 0x93]);
    for name in 3..=5 {
        // The service, the name, the resource, the ids, the times, no error, no fields, no type.
        by_number.extend([0x9c, 1, 2, name, 7, name, 0, 0, 1, 0, 0x80, 0x80, 0]);
    }
    let of_the_agent = message(|payload| {
        let chunk = message(|chunk| {
            for name in NAMES {
                let span = message(|span| {
                    span.write_string_field(1, "shop");
                    span.write_string_field(3, name);
                    span.write_varint_field(4, 7);
                    span.write_varint_field(5, name.len() as u64);
                });
                chunk.write_bytes_field(3, &span);
            }
        });
        payload.write_bytes_field(6, &chunk);
    });
    [
        way("/datadog/api/v2/logs", JSON, json!(logs).to_string()),
        way("/datadog/v0.3/traces", JSON, json!([spans]).to_string()),
        way("/datadog/v0.5/traces", "application/msgpack", by_number),
        way(
            "/datadog/api/v0.2/traces",
            PROTOBUF,
            message(|agent| agent.write_bytes_field(5, &of_the_agent)),
        ),
    ]
}

fn splunk_and_sentry() -> [Way; 5] {
    let measured = |name: &str| {
        let fields = json!({ "metric_name:orders": 1, "path": name });
        json!({ "event": "metric", "fields": fields }).to_string()
    };
    let items = NAMES.map(|name| json!({ "body": name, "level": "info" }));
    let envelope = format!(
        "{{}}\n{{\"type\":\"log\"}}\n{}\n",
        json!({ "items": items })
    );
    let crashes = NAMES.map(|name| {
        let error = json!({ "type": "Error", "value": name });
        in_latin_1(json!({ "exception": { "values": [error] } }).to_string())
    });
    [
        way(
            "/services/collector",
            JSON,
            NAMES
                .map(|name| json!({ "event": name }).to_string())
                .concat(),
        ),
        way("/services/collector", JSON, NAMES.map(measured).concat()),
        way(
            "/services/collector/raw",
            "text/plain",
            lines(str::to_string),
        ),
        way(
            "/sentry/api/1/envelope/",
            "application/x-sentry-envelope",
            envelope,
        ),
        Way {
            requests: crashes.into(),
            ..way("/sentry/api/1/store/", JSON, "")
        },
    ]
}

fn log_shippers() -> [Way; 7] {
    let record = |name: &str| json!({ "message": name }).to_string();
    let records = format!("[{}]", NAMES.map(record).join(","));
    let syslog = |name: &str| format!("<14>1 2026-01-01T00:00:00Z web-1 shop - - - {name}");
    let messages = json!({ "messages": NAMES.map(syslog) }).to_string();
    let ndjson = "application/x-ndjson";
    [
        way("/fluentd/v1/logs", JSON, records.as_str()),
        way("/fluentd/v1/logs", ndjson, lines(record)),
        way("/fluentd/v1/logs", "text/plain", lines(str::to_string)),
        way("/syslog/v1/logs", JSON, messages),
        way("/syslog/v1/logs", "text/plain", lines(syslog)),
        way("/vercel/v1/logs", JSON, records),
        way("/vercel/v1/logs", ndjson, lines(record)),
    ]
}

/// A delivery of AWS that holds one record, which is packed.
fn delivery(uri: &'static str, record: impl Into<Vec<u8>>) -> std::io::Result<Way> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(&in_latin_1(record))?;
    let record = json!({ "data": BASE64_STD.encode(packed.finish()?) });
    let delivery = json!({ "requestId": "delivery-1", "timestamp": NOW, "records": [record] });
    Ok(way(uri, JSON, delivery.to_string()))
}

/// What two clouds deliver, whose records are packed each for itself: a log entry a request, and
/// of the other one three log lines as CloudWatch writes them and without anything around them,
/// and three metrics in both of its forms, as lines of JSON and as exports, each after its length.
fn clouds() -> std::io::Result<[Way; 5]> {
    let pushes = NAMES.map(|name| {
        let entry = json!({ "logName": "projects/acme/logs/orders", "textPayload": name });
        let data = BASE64_STD.encode(in_latin_1(entry.to_string()));
        let push = json!({ "message": { "messageId": name.len().to_string(), "data": data } });
        push.to_string().into_bytes()
    });
    let mut exports = Vec::new();
    for name in NAMES {
        // Each of these holds the next: the export, the resource, the scope, the metric.
        let point = message(|point| {
            // Its time, a number of a fixed length.
            point.write_f64_field(3, f64::from_bits(NOW * 1_000_000_000));
            point.write_f64_field(4, 1.0);
        });
        let gauge = message(|gauge| gauge.write_bytes_field(1, &point));
        let metric = message(|metric| {
            metric.write_string_field(1, name);
            metric.write_bytes_field(5, &gauge);
        });
        let export = [2, 2, 1].iter().fold(metric, |held, number| {
            message(|holds| holds.write_bytes_field(*number, &held))
        });
        exports.push(export.len() as u8);
        exports.extend(export);
    }
    let events = NAMES.map(
        |name| json!({ "id": name.len().to_string(), "timestamp": NOW * 1_000, "message": name }),
    );
    let document = json!({
        "messageType": "DATA_MESSAGE", "owner": "123456789012", "logGroup": "/shop/orders",
        "logStream": "web-1", "subscriptionFilters": ["OneUptime"], "logEvents": events
    });
    let updates = lines(|name| {
        json!({
            "metric_stream_name": "OneUptime", "account_id": "123456789012",
            "region": "us-east-1", "namespace": "Shop", "metric_name": "Orders",
            "dimensions": { "Item": name }, "timestamp": NOW * 1_000, "unit": "Count",
            "value": { "max": 1.0, "min": 1.0, "sum": 1.0, "count": 1.0 }
        })
        .to_string()
    });
    let (logs, metrics) = ("/aws-firehose/v1/logs", "/aws-firehose/v1/metrics");
    Ok([
        Way {
            requests: pushes.into(),
            ..way("/gcp-pubsub/v1/logs", JSON, "")
        },
        delivery(logs, document.to_string())?,
        delivery(logs, lines(str::to_string))?,
        delivery(metrics, updates)?,
        delivery(metrics, exports)?,
    ])
}

fn pyroscope() -> [Way; 4] {
    let stacks = "main;pay 1";
    let series = NAMES.map(|name| {
        let labels = json!([{ "name": "service_name", "value": name }]);
        json!({ "labels": labels, "samples": [{ "rawProfile": BASE64_STD.encode(stacks) }] })
    });
    let push = message(|push| {
        for name in NAMES {
            let label = message(|label| {
                label.write_string_field(1, "service_name");
                label.write_string_field(2, name);
            });
            let sample = message(|sample| sample.write_string_field(1, stacks));
            let series = message(|series| {
                series.write_bytes_field(1, &label);
                series.write_bytes_field(2, &sample);
            });
            push.write_bytes_field(1, &series);
        }
    });
    // Three functions, each in a place of its own and with a sample that was taken there.
    let pprof = message(|profile| {
        for id in 1..=3 {
            let sample = message(|sample| {
                sample.write_varint_field(1, id);
                sample.write_varint_field(2, 1);
            });
            let line = message(|line| line.write_varint_field(1, id));
            let place = message(|place| {
                place.write_varint_field(1, id);
                place.write_bytes_field(4, &line);
            });
            let function = message(|function| {
                function.write_varint_field(1, id);
                function.write_varint_field(2, id);
            });
            profile.write_bytes_field(2, &sample);
            profile.write_bytes_field(4, &place);
            profile.write_bytes_field(5, &function);
        }
        for text in [""].iter().chain(&NAMES) {
            profile.write_string_field(6, text);
        }
    });
    let uri = "/pyroscope/push.v1.PusherService/Push";
    [
        way(uri, JSON, json!({ "series": series }).to_string()),
        way(uri, "application/proto", push),
        way(
            "/pyroscope/ingest?name=shop",
            "application/octet-stream",
            pprof,
        ),
        way(
            "/pyroscope/ingest?name=shop&format=folded",
            "text/plain",
            lines(|name| format!("main;{name} 1")),
        ),
    ]
}

/// Changes and security events, the latter as JSON and as the lines of a device.
fn events() -> [Way; 3] {
    let changes = NAMES.map(|name| json!({ "title": name }));
    let signs = NAMES.map(|name| json!({ "class_uid": 3002, "category_uid": 3, "message": name }));
    let line = |name: &str| format!("CEF:0|Acme|Door|1|7|{name}|3|");
    let uri = "/security-events/v1/ingest";
    [
        way("/change-events/v1/ingest", JSON, json!(changes).to_string()),
        way(uri, JSON, json!(signs).to_string()),
        way(uri, "text/plain", lines(line)),
    ]
}

/// Says of each name that no row has it alone, without the other two.
fn missing(stored: &MemoryIngestBuffer) -> Vec<String> {
    let rows: Vec<String> = TABLES
        .iter()
        .flat_map(|table| stored.rows_for_table(table))
        .map(|row: Value| row.to_string())
        .collect();
    let names = NAMES.map(|name| name.replace('~', "\u{fffd}"));
    let mut missing = names.to_vec();
    missing.retain(|name| {
        let of_it_alone = |row: &String| {
            let held: Vec<&String> = names.iter().filter(|name| row.contains(*name)).collect();
            held == [name]
        };
        !rows.iter().any(of_it_alone)
    });
    missing
}

#[tokio::test]
async fn a_letter_that_is_no_utf8_costs_nothing_that_was_sent_with_it() -> TestResult {
    keep_fixed_times();
    let mut ways = Vec::new();
    ways.extend(prometheus());
    ways.extend(loki());
    ways.extend(datadog_metrics());
    ways.extend(datadog_logs_and_traces());
    ways.extend(splunk_and_sentry());
    ways.extend(log_shippers());
    ways.extend(clouds()?);
    ways.extend(pyroscope());
    ways.extend(events());

    // Every way that has it wrong is named.
    let mut wrong = Vec::new();
    for way in ways {
        let (mut state, keys, stored, _, google) = TelemetryState::in_memory();
        // Security events are filed under a service.
        let pipeline = Pipeline::in_memory()?;
        let needs_a_service = way.uri.starts_with("/security-events/");
        state.otlp_service = needs_a_service.then_some(pipeline.service);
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
        for body in way.requests {
            let request = Request::builder()
                .method(Method::POST)
                .uri(way.uri)
                .header("x-oneuptime-token", KEY)
                .header("x-amz-firehose-access-key", KEY)
                .header("authorization", "Bearer a-push")
                .header("x-vercel-signature", hmac_sha1_hex(KEY.as_bytes(), &body))
                .header("content-type", way.content_type)
                .body(Body::from(body))?;
            let answer = router.clone().oneshot(request).await?;
            let status = answer.status();
            if !status.is_success() {
                let text = answer.into_body().collect().await?.to_bytes();
                let text = String::from_utf8_lossy(&text).into_owned();
                wrong.push(format!(
                    "{} as {}: {status} {text}",
                    way.uri, way.content_type
                ));
            }
        }
        let missing = missing(&stored);
        if !missing.is_empty() {
            wrong.push(format!(
                "{} as {}: {missing:?} not stored",
                way.uri, way.content_type
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The name of a client, a topic and what is sent to it: the connection goes on, and the devices
/// after that one are heard too.
#[tokio::test]
async fn an_mqtt_client_is_heard_whatever_its_letters_are() -> TestResult {
    let (_, keys, stored, _, _) = TelemetryState::in_memory();
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, PROJECT, KEY));
    let broker = MqttBroker::new(keys, stored.clone(), 8);
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let connect = MqttPacket::Connect {
        client_id: "caf~".to_string(),
        username: None,
        password: Some(KEY.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    };
    let mut sent = connect.encode();
    for name in NAMES {
        let reading = json!({ "temperature": 21, "attributes": { "room": name } });
        let publish = MqttPacket::Publish {
            topic: format!("oneuptime/shop/{name}/telemetry"),
            qos: 0,
            packet_id: None,
            payload: reading.to_string().into_bytes(),
        };
        sent.extend(publish.encode());
    }
    sent.extend(MqttPacket::Disconnect.encode());
    client.write_all(&in_latin_1(sent)).await?;
    broker.handle_stream(server).await?;
    assert_eq!(missing(&stored), Vec::<String>::new());
    let rows = json!(stored.rows_for_table("MetricItemV3")).to_string();
    for text in ["\"device.id\":\"caf\u{fffd}\"", "\"room\":\"caf\u{fffd}\""] {
        assert!(rows.contains(text), "{text} is not in {rows}");
    }
    Ok(())
}
