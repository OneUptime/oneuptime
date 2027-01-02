//! What a metric is stored as, whichever way it comes in: a counter, a gauge and a distribution
//! are charted and counted differently. This goes over every protocol that carries metrics beside
//! OpenTelemetry's own and Prometheus' (`prometheus_remote_write.rs`), and holds each to the types
//! that OneUptime has always given them.

use crate::shared_texts::{TestResult, JSON, KEY, KEY_ID, PROJECT, PROTOBUF};
use axum::body::Body;
use axum::http::{Method, Request};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use http_body_util::BodyExt;
use ou_ingest::auth::{
    CloudStreamConnection, MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::secondary::{MqttBroker, MqttPacket};
use ou_ingest::wire::ProtoWriter;
use ou_ingest::{compatible, secondary};
use ou_telemetry::aws_stream_stack::{
    CLOUD_STREAM_METRICS_ATTRIBUTE, CLOUD_STREAM_TEMPLATE_ATTRIBUTE,
};
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_codec::{
    encode_metrics_protobuf, HistogramDataPoint, NumberDataPoint, NumberValue, OtlpMetric,
    OtlpMetricData, OtlpMetricsRequest, ResourceMetrics, ScopeMetrics,
};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tower::ServiceExt;

const NOW: u64 = 1_766_500_000;

/// A series of Datadog's: its name, its type in version 1 and in version 2, and what it is stored
/// as. A rate is per second already, and a count is what came since the one before.
const DATADOG_SERIES: [(&str, &str, u64, &str); 4] = [
    ("door.open", "", 0, "Gauge"),
    ("page.views", "count", 1, "Sum Delta"),
    ("page.views.per_second", "rate", 2, "Gauge"),
    ("queue.length", "gauge", 3, "Gauge"),
];

/// A request, and the metrics that are stored of it, each with its type.
struct Way {
    uri: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    stored: Vec<(String, &'static str)>,
}

fn way(
    uri: &'static str,
    content_type: &'static str,
    body: impl Into<Vec<u8>>,
    stored: &[(&str, &'static str)],
) -> Way {
    Way {
        uri,
        content_type,
        body: body.into(),
        stored: stored
            .iter()
            .map(|(name, kind)| (name.to_string(), *kind))
            .collect(),
    }
}

/// The protobuf message whose fields `write` writes.
fn message(write: impl FnOnce(&mut ProtoWriter)) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    write(&mut writer);
    writer.into_bytes()
}

fn datadog() -> [Way; 5] {
    let version_1 = DATADOG_SERIES.map(|(name, kind, _, _)| {
        json!({ "metric": name, "type": kind, "interval": 10, "points": [[NOW, 5]] })
    });
    let version_2 = DATADOG_SERIES.map(|(name, _, kind, _)| {
        let point = json!({ "timestamp": NOW, "value": 5 });
        json!({ "metric": name, "type": kind, "interval": 10, "points": [point] })
    });
    let protobuf = message(|payload| {
        for (name, _, kind, _) in DATADOG_SERIES {
            let point = message(|point| {
                point.write_f64_field(1, 5.0);
                point.write_varint_field(2, NOW);
            });
            let series = message(|series| {
                series.write_string_field(2, name);
                series.write_bytes_field(4, &point);
                series.write_varint_field(5, kind);
                series.write_varint_field(8, 10);
            });
            payload.write_bytes_field(1, &series);
        }
    });
    let sketches = message(|payload| {
        let point = message(|point| {
            point.write_varint_field(1, NOW);
            point.write_varint_field(2, 4);
            for (field, value) in [(3, 1.0), (4, 9.0), (6, 20.0)] {
                point.write_f64_field(field, value);
            }
        });
        let sketch = message(|sketch| {
            sketch.write_string_field(1, "page.load");
            sketch.write_bytes_field(7, &point);
        });
        payload.write_bytes_field(1, &sketch);
    });
    let check = json!({ "check": "door.closed", "status": 2, "timestamp": NOW });
    let stored = DATADOG_SERIES.map(|(name, _, _, stored)| (name, stored));
    [
        way(
            "/datadog/api/v1/series",
            JSON,
            json!({ "series": version_1 }).to_string(),
            &stored,
        ),
        way(
            "/datadog/api/v2/series",
            JSON,
            json!({ "series": version_2 }).to_string(),
            &stored,
        ),
        way("/datadog/api/v2/series", PROTOBUF, protobuf, &stored),
        way(
            "/datadog/api/beta/sketches",
            PROTOBUF,
            sketches,
            &[("page.load", "Summary")],
        ),
        way(
            "/datadog/api/v1/check_run",
            JSON,
            check.to_string(),
            &[("door.closed", "Gauge")],
        ),
    ]
}

/// Splunk's metric events name no type.
fn splunk() -> Way {
    let fields = json!({ "metric_name:cpu.usage": 0.5, "metric_name:page.views_total": 5 });
    let event = json!({ "event": "metric", "time": NOW, "fields": fields });
    let stored = [("cpu.usage", "Gauge"), ("page.views_total", "Gauge")];
    way("/services/collector", JSON, event.to_string(), &stored)
}

/// CloudWatch's metric streams, in both forms that AWS writes: a metric that the connection reads
/// too is stored as the read stores it, any other as the summary it is, and what is no summary as
/// it was sent.
fn cloudwatch() -> Way {
    let update = |namespace: &str, name: &str, dimensions: Value| {
        json!({
            "metric_stream_name": "OneUptime", "account_id": "123456789012",
            "region": "us-east-1", "namespace": namespace, "metric_name": name,
            "dimensions": dimensions, "timestamp": NOW * 1_000, "unit": "Percent",
            "value": { "max": 9.0, "min": 1.0, "sum": 20.0, "count": 4.0 }
        })
        .to_string()
    };
    let cpu = update(
        "AWS/EC2",
        "CPUUtilization",
        json!({ "InstanceId": "i-0123456789abcdef0" }),
    );
    let concurrency = update(
        "AWS/Lambda",
        "ProvisionedConcurrentExecutions",
        json!({ "FunctionName": "checkout" }),
    );
    let point = || NumberDataPoint {
        time_unix_nano: NOW * 1_000_000_000,
        value: Some(NumberValue::Double(5.0)),
        ..NumberDataPoint::default()
    };
    let sum = |aggregation_temporality, is_monotonic| OtlpMetricData::Sum {
        data_points: vec![point()],
        aggregation_temporality,
        is_monotonic,
    };
    let of_opentelemetry = [
        ("cache.size", OtlpMetricData::Gauge(vec![point()])),
        ("page.views", sum(2, true)),
        ("orders.new", sum(1, true)),
        ("orders.open", sum(2, false)),
        (
            "page.load",
            OtlpMetricData::Histogram {
                data_points: vec![HistogramDataPoint {
                    time_unix_nano: NOW * 1_000_000_000,
                    count: 4,
                    sum: Some(20.0),
                    bucket_counts: vec![1, 3],
                    explicit_bounds: vec![5.0],
                    ..HistogramDataPoint::default()
                }],
                aggregation_temporality: 2,
            },
        ),
    ];
    let metrics = of_opentelemetry.map(|(name, data)| OtlpMetric {
        name: name.to_string(),
        data,
        ..OtlpMetric::default()
    });
    let export = encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: metrics.into(),
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    });
    let mut exports = message(|length| length.write_raw_varint(export.len() as u64));
    exports.extend(export);
    let records = [[cpu, concurrency].join("\n").into_bytes(), exports]
        .map(|record| json!({ "data": BASE64_STD.encode(record) }));
    let delivery = json!({ "requestId": "delivery-1", "timestamp": NOW, "records": records });
    way(
        "/aws-firehose/v1/metrics",
        JSON,
        delivery.to_string(),
        &[
            ("amazonaws.com/AWS/EC2/CPUUtilization", "Gauge"),
            (
                "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
                "Summary",
            ),
            ("cache.size", "Gauge"),
            ("orders.new", "Sum Delta, only up"),
            ("orders.open", "Sum Cumulative"),
            ("page.load", "Histogram Cumulative"),
            ("page.views", "Sum Cumulative, only up"),
        ],
    )
}

/// The metrics that are stored, each with its type in words.
fn stored_types(stored: &MemoryIngestBuffer) -> Vec<(String, String)> {
    let mut types: Vec<(String, String)> = stored
        .rows_for_table("MetricItemV3")
        .iter()
        .map(|point| {
            let text = |field: &str| point[field].as_str().unwrap_or_default();
            let words = [text("metricPointType"), text("aggregationTemporality")].join(" ");
            let only_up = if point["isMonotonic"] == true {
                ", only up"
            } else {
                ""
            };
            (
                text("name").to_string(),
                format!("{}{only_up}", words.trim_end()),
            )
        })
        .collect();
    types.sort();
    types
}

#[tokio::test]
async fn a_metric_has_the_type_its_sender_gives_it_whichever_way_it_comes() -> TestResult {
    keep_fixed_times();
    let mut ways = Vec::from(datadog());
    ways.extend([splunk(), cloudwatch()]);
    let attributes = json!({ "commonAttributes": {
        CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "2",
        CLOUD_STREAM_METRICS_ATTRIBUTE: "all",
    } });
    // Every way that has it wrong is named.
    let mut wrong = Vec::new();
    for way in ways {
        let (state, keys, stored, _, _) = TelemetryState::in_memory();
        keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, PROJECT, KEY));
        keys.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", PROJECT, KEY));
        let router = compatible::router(state.clone()).merge(secondary::router(state));
        let request = Request::builder()
            .method(Method::POST)
            .uri(way.uri)
            .header("x-oneuptime-token", KEY)
            .header("x-amz-firehose-access-key", KEY)
            .header("x-amz-firehose-common-attributes", attributes.to_string())
            .header("content-type", way.content_type)
            .body(Body::from(way.body))?;
        let answer = router.oneshot(request).await?;
        let status = answer.status();
        let text = answer.into_body().collect().await?.to_bytes();
        let expected: Vec<(String, String)> = way
            .stored
            .into_iter()
            .map(|(name, kind)| (name, kind.to_string()))
            .collect();
        let read = stored_types(&stored);
        if !status.is_success() || read != expected {
            wrong.push(format!(
                "{} as {}: {status} {} {read:?}",
                way.uri,
                way.content_type,
                String::from_utf8_lossy(&text)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A device's readings name no type, whatever they are called.
#[tokio::test]
async fn a_reading_over_mqtt_is_a_gauge() -> TestResult {
    let (_, keys, stored, _, _) = TelemetryState::in_memory();
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, PROJECT, KEY));
    let broker = MqttBroker::new(keys, stored.clone(), 8);
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let connect = MqttPacket::Connect {
        client_id: "greenhouse".to_string(),
        username: None,
        password: Some(KEY.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    };
    let publish = MqttPacket::Publish {
        topic: "oneuptime/greenhouse/probe-1/telemetry".to_string(),
        qos: 0,
        packet_id: None,
        payload: json!({ "drops_total": 5, "temperature": 21.5 })
            .to_string()
            .into_bytes(),
    };
    for packet in [connect, publish, MqttPacket::Disconnect] {
        client.write_all(&packet.encode()).await?;
    }
    broker.handle_stream(server).await?;
    // The readings, and that the device is up.
    let gauge = |name: &str| (name.to_string(), "Gauge".to_string());
    assert_eq!(
        stored_types(&stored),
        ["drops_total", "iot_device_up", "temperature"].map(gauge)
    );
    Ok(())
}
