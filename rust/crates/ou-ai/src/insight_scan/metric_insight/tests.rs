use super::evidence_and_text::*;
use super::*;
use chrono::{TimeZone, Utc};
use serde_json::json;
use std::collections::HashSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SERVICE_A: &str = "11111111-1111-4111-8111-111111111111";
const SERVICE_B: &str = "22222222-2222-4222-8222-222222222222";
const SERVICE_C: &str = "33333333-3333-4333-8333-333333333333";
const SERVICE_F: &str = "abcdef00-1111-4111-8111-111111111111";
const HOST: &str = "99999999-9999-4999-8999-999999999999";
const WINDOW_START: &str = "2026-10-24T09:00:00.000Z";
const WINDOW_END: &str = "2026-10-24T10:00:00.000Z";
const SECONDS_BOUNDS: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

fn uuid(index: usize) -> String {
    format!("6f1c2d3e-4a5b-4c6d-8e7f-{index:012x}")
}

fn ids(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

fn volume(name: &str, service: &str, points: f64) -> MetricVolumeReading {
    MetricVolumeReading {
        metric_name: name.to_string(),
        service_id: service.to_string(),
        data_point_count: points,
    }
}

fn attribute(key: &str, values: f64, sample: &[String]) -> MetricAttributeReading {
    MetricAttributeReading {
        key: key.to_string(),
        value_count: values,
        sample_values: sample.to_vec(),
    }
}

/// An hour of request durations recorded in seconds into the SDKs' default buckets: 1,900
/// of its 2,000 values in (0, 5].
fn histogram() -> MetricShapeReading {
    let mut bucket_counts = vec![0.0; 16];
    bucket_counts[1] = 1900.0;
    bucket_counts[2] = 100.0;
    MetricShapeReading {
        point_type: "Histogram".to_string(),
        temporality: "Delta".to_string(),
        bounds: OTEL_DEFAULT_HISTOGRAM_BOUNDS.to_vec(),
        bucket_counts,
        count_sum: 2000.0,
        count_max: 40.0,
        min_value: Some(0.012),
        max_value: Some(4.8),
        data_point_count: 60.0,
        overflow_data_point_count: 0.0,
    }
}

fn evidence(kind: MetricInsightKind) -> MetricInsightEvidence {
    MetricInsightEvidence {
        service_id: SERVICE_A.to_string(),
        kind: Some(kind),
        window_start_time: WINDOW_START.to_string(),
        window_end_time: WINDOW_END.to_string(),
        ..MetricInsightEvidence::default()
    }
}

fn attribute_evidence() -> MetricInsightEvidence {
    MetricInsightEvidence {
        shape: Some(MetricCardinalityShape::Attribute),
        metric_name: Some("http.server.request.count".to_string()),
        unit: Some("{request}".to_string()),
        data_point_count: Some(48_000.0),
        attribute_key: Some("user.id".to_string()),
        attribute_value_count: Some(12_000.0),
        value_shape: Some(MetricValueShape::Uuid),
        other_attributes: Some(vec![MetricAttributeEvidence {
            key: "session.id".to_string(),
            value_count: 4000.0,
        }]),
        has_overflow: Some(false),
        ..evidence(MetricInsightKind::HighCardinality)
    }
}

fn name_evidence() -> MetricInsightEvidence {
    MetricInsightEvidence {
        shape: Some(MetricCardinalityShape::Name),
        name_pattern: Some("job.{id}.duration".to_string()),
        name_count: Some(1234.0),
        data_point_count: Some(56_000.0),
        ..evidence(MetricInsightKind::HighCardinality)
    }
}

fn histogram_evidence() -> MetricInsightEvidence {
    MetricInsightEvidence {
        metric_name: Some("http.server.duration".to_string()),
        unit: Some("s".to_string()),
        data_point_count: Some(2400.0),
        bucket_problem: Some(MetricBucketProblem::BelowSmallestBucket),
        bucket_share: Some(95.0),
        value_count: Some(2000.0),
        bound_count: Some(15.0),
        smallest_bound: Some(5.0),
        largest_bound: Some(10_000.0),
        has_default_bounds: Some(true),
        min_value: Some(0.012),
        max_value: Some(4.8),
        ..evidence(MetricInsightKind::HistogramBuckets)
    }
}

fn missing_evidence() -> MetricInsightEvidence {
    MetricInsightEvidence {
        span_count: Some(4200.0),
        failed_span_count: Some(12.0),
        top_operations: Some(vec![
            MetricTopOperation {
                name: "GET /orders".to_string(),
                span_count: 2000.0,
            },
            MetricTopOperation {
                name: "POST /checkout".to_string(),
                span_count: 900.0,
            },
        ]),
        sdk_language: Some("nodejs".to_string()),
        ..evidence(MetricInsightKind::MissingMetrics)
    }
}

fn request_evidence() -> MetricInsightEvidence {
    MetricInsightEvidence {
        span_count: Some(4200.0),
        failed_span_count: Some(12.0),
        served_protocols: Some(vec![
            MetricServedProtocol::Messaging,
            MetricServedProtocol::Http,
        ]),
        sent_metric_names: Some(vec![
            "queue.depth".to_string(),
            "job.{id}.duration".to_string(),
        ]),
        sent_metric_count: Some(7.0),
        top_operations: Some(vec![MetricTopOperation {
            name: "POST /orders".to_string(),
            span_count: 2000.0,
        }]),
        ..evidence(MetricInsightKind::MissingRequestMetrics)
    }
}

fn lines(evidence: &MetricInsightEvidence, service_name: &str) -> Vec<String> {
    build_metric_insight_detail(service_name, evidence)
        .split('\n')
        .map(str::to_string)
        .collect()
}

#[test]
fn a_look_reads_the_whole_clock_hour_before_the_one_it_runs_in() -> TestResult {
    let window = metric_insight_window(
        Utc.with_ymd_and_hms(2026, 10, 24, 10, 5, 0)
            .single()
            .ok_or("no such time")?,
    );
    assert_eq!(window.start_iso(), WINDOW_START);
    assert_eq!(window.end_iso(), WINDOW_END);
    let on_the_hour = metric_insight_window(
        Utc.with_ymd_and_hms(2026, 10, 24, 10, 0, 0)
            .single()
            .ok_or("no such time")?,
    );
    assert_eq!(on_the_hour.end_iso(), WINDOW_END);
    assert_eq!(
        MetricInsightKind::MissingRequestMetrics.insight_type(),
        "MetricMissingRequestMetrics"
    );
    Ok(())
}

#[test]
fn the_code_s_attributes_are_not_the_resource_s_the_scope_s_or_oneuptime_s() {
    for key in ["user.id", "http.route", "Resource_thing"] {
        assert!(is_code_set_metric_attribute(key), "{key}");
    }
    for key in [
        "resource.service.instance.id",
        "Scope.version",
        "oneuptime.telemetry.service.id",
        "otel.metric.overflow",
        " ",
    ] {
        assert!(!is_code_set_metric_attribute(key), "{key}");
    }
}

#[test]
fn metric_names_collapse_their_ids_leftmost_first() {
    assert_eq!(
        metric_name_pattern("job.8812.duration"),
        "job.{id}.duration"
    );
    assert_eq!(
        metric_name_pattern("Job.8812.Duration"),
        "job.{id}.duration"
    );
    assert_eq!(
        metric_name_pattern("tenant.6f1c2d3e-4a5b-4c6d-8e7f-001122334455.requests"),
        "tenant.{id}.requests"
    );
    assert_eq!(
        metric_name_pattern("cache.0123456789abcdef.hits"),
        "cache.{id}.hits"
    );
    assert_eq!(
        metric_name_pattern("orders_2026_10_24_total"),
        "orders_{id}_{id}_{id}_total"
    );
    for name in [
        "http2.server.requests",
        "api.v2.latency",
        "deadbeef.count",
        "s3.put.bytes",
        "http.server.request.duration",
    ] {
        assert_eq!(metric_name_pattern(name), name);
        assert!(!has_metric_name_id(&metric_name_pattern(name)));
    }
    assert!(has_metric_name_id("job.{id}.duration"));
    assert!(!has_metric_name_id(""));
    assert_eq!(
        metric_name_pattern("a.00000000-0000-4000-8000-000000000000.b"),
        "a.{id}.b"
    );
    // Fifteen hex characters are not a hex id, but the numbers in them are.
    assert_eq!(metric_name_pattern("x.0123456789abcde.y"), "x.{id}abcde.y");
    // A pattern holds no id, and reads the same read again.
    for name in ["1a2b3c4d5e6f7a8b9c", "{id}12", "--0011--ff", "/9/99/999"] {
        let pattern = metric_name_pattern(name);
        assert_eq!(metric_name_pattern(&pattern), pattern, "{name}");
    }
    // The worst text of its kind is read in time with its length.
    let long = "1a".repeat(200_000);
    assert_eq!(metric_name_pattern(&long), "{id}");
}

#[test]
fn what_an_attribute_s_values_look_like() {
    let shapes = [
        ("42", MetricValueShape::Number),
        ("-3.5", MetricValueShape::Number),
        (uuid(7).as_str(), MetricValueShape::Uuid),
        (uuid(7).to_uppercase().as_str(), MetricValueShape::Uuid),
        ("0123456789abcdef", MetricValueShape::HexId),
        ("4bf92f3577b34da6a3ce929d0e0e4736", MetricValueShape::HexId),
        ("2026-10-24T09:00:00Z", MetricValueShape::Timestamp),
        ("2026-10-24 09:00", MetricValueShape::Timestamp),
        ("ada@example.com", MetricValueShape::Email),
        (" ada@example.com ", MetricValueShape::Email),
        ("/orders/8812", MetricValueShape::UrlWithIds),
        (
            "https://shop.example.com/orders/8812/items",
            MetricValueShape::UrlWithIds,
        ),
        (
            format!("/orders/{}", uuid(3)).as_str(),
            MetricValueShape::UrlWithIds,
        ),
        ("/orders", MetricValueShape::Text),
        ("/v2/orders", MetricValueShape::Text),
        ("checkout", MetricValueShape::Text),
        ("ada@localhost", MetricValueShape::Text),
        ("a@@example.com", MetricValueShape::Text),
        ("@example.com", MetricValueShape::Text),
        ("ada lovelace@example.com", MetricValueShape::Text),
    ]
    .map(|(value, shape)| (value.to_string(), shape));
    for (value, shape) in shapes {
        assert_eq!(metric_value_shape(&value), shape, "{value}");
    }
    // A value is cut before it is read.
    let digits = "1".repeat(METRIC_INSIGHT_MAX_VALUE_LENGTH);
    assert_eq!(
        metric_value_shape(&format!("{digits}x")),
        MetricValueShape::Number
    );
    assert_eq!(
        metric_value_shape(&format!("{}x", &digits[1..])),
        MetricValueShape::Text
    );

    let texts = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_string())
            .collect::<Vec<_>>()
    };
    let mut uuids: Vec<String> = (0..7).map(uuid).collect();
    uuids.extend(texts(&["a", "b", "c"]));
    assert_eq!(dominant_metric_value_shape(&uuids), MetricValueShape::Uuid);
    assert_eq!(
        dominant_metric_value_shape(&texts(&["1", "2", "3", "4", "5", "6", "a", "b", "c", "d"])),
        MetricValueShape::Number
    );
    assert_eq!(
        dominant_metric_value_shape(&texts(&["1", "2", "3", "4", "5", "a", "b", "c", "d", "e"])),
        MetricValueShape::Mixed
    );
    assert_eq!(dominant_metric_value_shape(&[]), MetricValueShape::Mixed);
    assert_eq!(
        dominant_metric_value_shape(&texts(&["", "  "])),
        MetricValueShape::Mixed
    );
    // Only the first hundred values are read.
    let mut sample: Vec<String> = (0..METRIC_INSIGHT_VALUE_SAMPLE_SIZE)
        .map(|index| format!("plan-{}", char::from(b'a' + (index % 26) as u8)))
        .collect();
    sample.extend((0..1000).map(uuid));
    assert_eq!(dominant_metric_value_shape(&sample), MetricValueShape::Text);
    assert_eq!(
        METRIC_VALUE_SHAPES.map(|shape| describe_metric_value_shape(Some(shape))),
        [
            "numbers, such as IDs",
            "UUIDs",
            "hex IDs",
            "URLs or paths with IDs in them",
            "email addresses",
            "timestamps",
            "free text",
            "a mix of kinds",
        ]
    );
    assert_eq!(describe_metric_value_shape(None), "a mix of kinds");
}

#[test]
fn a_look_reads_the_project_s_own_busiest_metrics_and_exploded_names() {
    let picked = pick_metrics_to_read(
        &[
            volume(
                "http.server.request.count",
                &SERVICE_F.to_uppercase(),
                5000.0,
            ),
            volume("http.server.duration", SERVICE_A, 9000.0),
            volume("queue.depth", SERVICE_B, 999.0),
            volume("system.cpu.utilization", HOST, 100_000.0),
            volume("orders.created", SERVICE_C, 20_000.0),
            volume("", SERVICE_A, 30_000.0),
            volume("broken", SERVICE_A, f64::NAN),
            volume("orders.amount", SERVICE_B, 1000.0),
        ],
        &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
        &ids(&[SERVICE_C]),
    );
    assert_eq!(
        picked,
        [
            volume("http.server.duration", SERVICE_A, 9000.0),
            volume("http.server.request.count", SERVICE_F, 5000.0),
            volume("orders.amount", SERVICE_B, 1000.0),
        ]
    );
    // All of them, as they take turns: ties by name and then by service.
    let mut readings: Vec<MetricVolumeReading> = (0..12)
        .rev()
        .map(|index| volume(&format!("metric.{index:02}"), SERVICE_A, 2000.0))
        .collect();
    readings.push(volume("metric.00", SERVICE_B, 2000.0));
    let picked = pick_metrics_to_read(&readings, &ids(&[SERVICE_A, SERVICE_B]), &HashSet::new());
    let named: Vec<String> = picked
        .iter()
        .map(|reading| format!("{} {}", reading.metric_name, &reading.service_id[..1]))
        .collect();
    assert_eq!(
        named,
        [
            "metric.00 1",
            "metric.00 2",
            "metric.01 1",
            "metric.02 1",
            "metric.03 1",
            "metric.04 1",
            "metric.05 1",
            "metric.06 1",
            "metric.07 1",
            "metric.08 1",
            "metric.09 1",
            "metric.10 1",
            "metric.11 1",
        ]
    );

    let pattern = |service: &str, name_pattern: &str, names: f64| MetricNamePatternReading {
        service_id: service.to_string(),
        name_pattern: name_pattern.to_string(),
        name_count: names,
        data_point_count: 6000.0,
    };
    let picked = pick_exploded_name_patterns(
        &[
            pattern(SERVICE_A, "job.{id}.duration", 50.0),
            pattern(&SERVICE_F.to_uppercase(), "tenant.{id}.requests", 400.0),
            pattern(SERVICE_A, "job.duration", 600.0),
            pattern(SERVICE_B, "cache.{id}.hits", 49.0),
            pattern(SERVICE_C, "kept.{id}.out", 900.0),
            pattern(HOST, "disk.{id}.used", 900.0),
            pattern(SERVICE_A, "nan.{id}", f64::NAN),
        ],
        &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
        &ids(&[SERVICE_C]),
    );
    assert_eq!(
        picked,
        [
            pattern(SERVICE_F, "tenant.{id}.requests", 400.0),
            pattern(SERVICE_A, "job.{id}.duration", 50.0),
        ]
    );
}

#[test]
fn the_code_s_attribute_with_the_most_values_past_the_gate_makes_it_high_cardinality() -> TestResult
{
    let uuids: Vec<String> = (0..100).map(uuid).collect();
    let reading = read_high_cardinality_attributes(&[
        attribute("resource.service.instance.id", 50_000.0, &uuids),
        attribute("scope.version", 3000.0, &[]),
        attribute("oneuptime.telemetry.service.id", 9000.0, &[]),
        attribute(OTEL_METRIC_OVERFLOW_ATTRIBUTE, 2000.0, &[]),
        attribute("http.route", 40.0, &["/orders/:id".to_string()]),
        attribute("session.id", 4000.0, &[]),
        attribute("user.id", 12_000.0, &uuids),
        attribute("cart.id", 1200.0, &[]),
        attribute("request.path", 1000.0, &[]),
        attribute("trace.id", 999.0, &[]),
        attribute("order.id", 1100.0, &[]),
    ])
    .ok_or("no reading")?;
    assert_eq!(
        reading.attribute,
        MetricAttributeEvidence {
            key: "user.id".to_string(),
            value_count: 12_000.0
        }
    );
    assert_eq!(reading.value_shape, MetricValueShape::Uuid);
    let others: Vec<(&str, f64)> = reading
        .other_attributes
        .iter()
        .map(|attribute| (attribute.key.as_str(), attribute.value_count))
        .collect();
    assert_eq!(
        others,
        [
            ("session.id", 4000.0),
            ("cart.id", 1200.0),
            ("order.id", 1100.0)
        ]
    );
    assert_eq!(
        read_high_cardinality_attributes(&[
            attribute("resource.service.instance.id", 50_000.0, &[]),
            attribute("trace.id", 999.0, &[]),
            attribute("broken", f64::NAN, &[]),
        ]),
        None
    );
    let emails = ["ada@example.com".to_string(), "bob@example.com".to_string()];
    let tied = read_high_cardinality_attributes(&[
        attribute("b.key", 2000.0, &emails),
        attribute("a.key", 2000.0, &emails),
    ])
    .ok_or("no reading")?;
    assert_eq!(tied.attribute.key, "a.key");
    assert_eq!(tied.value_shape, MetricValueShape::Email);
    Ok(())
}

#[test]
fn a_histogram_s_buckets_fit_its_values_or_not() -> TestResult {
    let with = |change: &dyn Fn(&mut MetricShapeReading)| {
        let mut reading = histogram();
        change(&mut reading);
        reading
    };
    assert_eq!(histogram_value_count(&histogram()), 2000.0);
    let cumulative = with(&|reading| {
        reading.temporality = "Cumulative".to_string();
        reading.count_sum = 90_000.0;
        reading.count_max = 1500.0;
    });
    assert_eq!(histogram_value_count(&cumulative), 1500.0);
    assert_eq!(
        histogram_value_count(&with(&|reading| reading.count_sum = -5.0)),
        0.0
    );
    assert_eq!(
        histogram_value_count(&with(&|reading| reading.count_sum = f64::NAN)),
        0.0
    );

    assert_eq!(
        read_histogram_buckets(&histogram()),
        Some(MetricHistogramBucketsReading {
            problem: MetricBucketProblem::BelowSmallestBucket,
            share: 95.0,
            value_count: 2000.0,
            bound_count: 15,
            smallest_bound: Some(5.0),
            largest_bound: Some(10_000.0),
            has_default_bounds: true,
        })
    );
    let mut counts = vec![0.0; 15];
    counts[0] = 1900.0;
    counts[1] = 100.0;
    let seconds = with(&|reading| {
        reading.bounds = SECONDS_BOUNDS.to_vec();
        reading.bucket_counts = counts.clone();
    });
    let reading = read_histogram_buckets(&seconds).ok_or("no reading")?;
    assert_eq!(reading.smallest_bound, Some(0.005));
    assert_eq!(reading.bound_count, 14);
    assert!(!reading.has_default_bounds);
    let mut above = vec![0.0; 15];
    above[13] = 100.0;
    above[14] = 1900.0;
    let milliseconds = with(&|reading| {
        reading.bounds = SECONDS_BOUNDS.to_vec();
        reading.bucket_counts = above.clone();
    });
    let reading = read_histogram_buckets(&milliseconds).ok_or("no reading")?;
    assert_eq!(reading.problem, MetricBucketProblem::AboveLargestBucket);
    assert_eq!((reading.share, reading.largest_bound), (95.0, Some(10.0)));
    assert_eq!(
        read_histogram_buckets(&with(&|reading| {
            reading.bounds = Vec::new();
            reading.bucket_counts = vec![2000.0];
        })),
        Some(MetricHistogramBucketsReading {
            problem: MetricBucketProblem::NoBuckets,
            share: 100.0,
            value_count: 2000.0,
            bound_count: 0,
            smallest_bound: None,
            largest_bound: None,
            has_default_bounds: false,
        })
    );
    let shares = |smallest: f64, next: f64| {
        let mut counts = vec![0.0; 16];
        counts[1] = smallest;
        counts[2] = next;
        read_histogram_buckets(&with(&|reading| {
            reading.bucket_counts = counts.clone();
            reading.count_sum = 1000.0;
        }))
    };
    assert_eq!(
        shares(900.0, 100.0).map(|reading| reading.share),
        Some(90.0)
    );
    assert_eq!(shares(899.0, 101.0), None);
    // Values of zero are read as zero, whatever bucket they fall in.
    let mut zeros = vec![0.0; 16];
    zeros[0] = 1900.0;
    zeros[1] = 50.0;
    zeros[2] = 50.0;
    assert_eq!(
        read_histogram_buckets(&with(&|reading| reading.bucket_counts = zeros.clone())),
        None
    );
    // Not fewer than 1,000 values, nor another kind of metric.
    assert_eq!(
        read_histogram_buckets(&with(&|reading| reading.count_sum = 999.0)),
        None
    );
    for point_type in ["Sum", "Gauge", "ExponentialHistogram", "Summary"] {
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.point_type = point_type.to_string())),
            None
        );
    }
    // Not when its points do not hold together.
    assert_eq!(
        read_histogram_buckets(&with(&|reading| {
            reading.bounds = vec![5.0, 1.0, 10.0];
            reading.bucket_counts = vec![1900.0, 50.0, 50.0, 0.0];
        })),
        None
    );
    assert_eq!(
        read_histogram_buckets(&with(&|reading| {
            reading.bucket_counts.pop();
        })),
        None
    );
    assert_eq!(
        read_histogram_buckets(&with(&|reading| reading.bucket_counts[2] = -100.0)),
        None
    );
    assert_eq!(
        read_histogram_buckets(&with(&|reading| reading.bucket_counts = vec![0.0; 16])),
        None
    );
    assert_eq!(
        read_histogram_buckets(&with(&|reading| reading.bounds[0] = f64::NAN)),
        None
    );

    let busier = with(&|reading| reading.data_point_count = 60.0);
    let readings = [
        with(&|reading| {
            reading.point_type = "Sum".to_string();
            reading.data_point_count = 900.0;
        }),
        with(&|reading| reading.data_point_count = 40.0),
        busier.clone(),
    ];
    assert_eq!(pick_histogram_reading(&readings), Some(&busier));
    assert_eq!(
        pick_histogram_reading(&[with(&|reading| reading.point_type = "Gauge".to_string())]),
        None
    );
    assert!(has_metric_overflow(&[
        histogram(),
        with(&|reading| reading.overflow_data_point_count = 3.0)
    ]));
    assert!(!has_metric_overflow(&[histogram()]));
    assert!(!has_metric_overflow(&[with(&|reading| reading
        .overflow_data_point_count =
        f64::NAN)]));
    Ok(())
}

#[test]
fn busy_services_with_no_metrics_or_none_for_their_requests() {
    let traffic = |service: &str, spans: f64| MetricServiceTraffic {
        service_id: service.to_string(),
        span_count: spans,
        failed_span_count: 12.0,
    };
    let picked = pick_services_missing_metrics(
        &[
            traffic(SERVICE_A, 4200.0),
            traffic(&SERVICE_F.to_uppercase(), 9000.0),
            traffic(SERVICE_B, 999.0),
            traffic(SERVICE_C, 50_000.0),
            traffic(HOST, 90_000.0),
        ],
        &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
        &ids(&[SERVICE_A]),
        &ids(&[SERVICE_C]),
    );
    assert_eq!(picked, [traffic(SERVICE_F, 9000.0)]);

    let candidates = pick_services_missing_request_metrics(
        &[
            traffic(SERVICE_A, 4200.0),
            traffic(SERVICE_B, 5000.0),
            traffic(SERVICE_F, 3000.0),
        ],
        &ids(&[SERVICE_A, SERVICE_B, SERVICE_F]),
        &[
            volume("job.8812.duration", SERVICE_A, 10.0),
            volume("job.9123.duration", SERVICE_A, 20.0),
            volume("queue.depth", SERVICE_A, 500.0),
            // A request metric, by its Prometheus name: SERVICE_B records its requests.
            volume("http_server_request_duration_seconds", SERVICE_B, 900.0),
            volume("queue.depth", SERVICE_B, 900.0),
        ],
        &HashSet::new(),
    );
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].traffic.service_id, SERVICE_A);
    assert_eq!(
        candidates[0].metric_names,
        ["queue.depth", "job.{id}.duration"]
    );
    assert_eq!(candidates[0].metric_count, 3);
    for name in [
        "http.server.request.duration",
        "HTTP.Server.Duration",
        "rpc.server.duration",
        "grpc_server_handled_total",
        "messaging.process.duration",
        "traces.span.metrics.calls",
        "traces_span_metrics_duration_bucket",
        "traces_spanmetrics_calls_total",
    ] {
        assert!(is_request_metric_name(name), "{name}");
    }
    for name in ["http.client.duration", "queue.depth", ""] {
        assert!(!is_request_metric_name(name), "{name}");
    }

    let served = MetricServedSpansReading {
        sampled_span_count: 1000.0,
        http_server_span_count: 100.0,
        rpc_server_span_count: 99.0,
        messaging_consumer_span_count: 400.0,
    };
    let protocols = read_served_protocols(Some(&served));
    assert_eq!(
        protocols,
        [MetricServedProtocol::Http, MetricServedProtocol::Messaging]
    );
    assert!(read_served_protocols(None).is_empty());
    assert_eq!(
        missing_request_metric_names(&protocols),
        ["http.server.request.duration", "messaging.process.duration"]
    );
    assert_eq!(
        describe_served_protocols(&protocols),
        "HTTP requests and messages"
    );
    assert_eq!(
        describe_served_protocols(&METRIC_INSIGHT_SERVED_PROTOCOLS),
        "HTTP requests, RPC calls and messages"
    );
    assert_eq!(describe_served_protocols(&[]), "requests");
}

#[test]
fn a_finding_s_identity_is_its_kind_its_service_and_its_metric() {
    let upper = SERVICE_A.to_uppercase();
    assert_eq!(
        metric_insight_fingerprint(
            MetricInsightKind::HighCardinality,
            &upper,
            Some(MetricCardinalityShape::Attribute),
            Some(" HTTP.Server.Request.Count "),
            None
        ),
        format!("metric-high-cardinality:{SERVICE_A}:attribute:http.server.request.count")
    );
    assert_eq!(
        metric_insight_fingerprint(
            MetricInsightKind::HighCardinality,
            SERVICE_A,
            Some(MetricCardinalityShape::Name),
            None,
            Some("job.{id}.duration")
        ),
        format!("metric-high-cardinality:{SERVICE_A}:name:job.{{id}}.duration")
    );
    assert_eq!(
        metric_insight_fingerprint(
            MetricInsightKind::HistogramBuckets,
            SERVICE_A,
            None,
            Some("http.server.duration"),
            None
        ),
        format!("metric-histogram-buckets:{SERVICE_A}:http.server.duration")
    );
    assert_eq!(
        metric_insight_fingerprint(
            MetricInsightKind::MissingMetrics,
            SERVICE_A,
            None,
            Some("x"),
            None
        ),
        format!("metric-missing-metrics:{SERVICE_A}")
    );
    assert_eq!(
        metric_insight_fingerprint(
            MetricInsightKind::MissingRequestMetrics,
            SERVICE_A,
            None,
            None,
            None
        ),
        format!("metric-missing-request-metrics:{SERVICE_A}")
    );
}

#[test]
fn findings_say_numbers_as_node_said_them() {
    assert_eq!(format_metric_percent(98.4), "98%");
    assert_eq!(format_metric_percent(100.0), "100%");
    assert_eq!(format_metric_percent(97.5), "98%");
    assert_eq!(format_metric_percent(5.44), "5.4%");
    assert_eq!(format_metric_percent(0.75), "0.8%");
    assert_eq!(format_metric_percent(f64::NAN), "0%");
    assert_eq!(format_metric_number(10_000.0), "10,000");
    assert_eq!(format_metric_number(-2500.0), "-2,500");
    assert_eq!(format_metric_number(2.5), "2.5");
    assert_eq!(format_metric_number(7.125), "7.13");
    assert_eq!(format_metric_number(0.005), "0.005");
    assert_eq!(format_metric_number(0.0021345), "0.00213");
    assert_eq!(format_metric_number(0.0), "0");
    assert_eq!(format_metric_number(f64::NAN), "0");
    assert_eq!(format_metric_number(f64::INFINITY), "0");
    assert_eq!(describe_telemetry_sdk_language("nodejs"), "Node.js");
    assert_eq!(describe_telemetry_sdk_language(" Python "), "Python");
    assert_eq!(describe_telemetry_sdk_language("dotnet"), ".NET");
    assert_eq!(describe_telemetry_sdk_language("cpp"), "C++");
    assert_eq!(describe_telemetry_sdk_language("webjs"), "Browser JS");
    assert_eq!(describe_telemetry_sdk_language("cobol"), "cobol");
    assert_eq!(describe_telemetry_sdk_language(""), "");
}

#[test]
fn what_a_finding_is_called_and_how_severe_it_is() {
    let titled = |evidence: &MetricInsightEvidence| metric_insight_title(evidence, "checkout");
    assert_eq!(
        titled(&attribute_evidence()),
        "http.server.request.count in checkout records 12,000 different user.id values an hour"
    );
    assert_eq!(
        titled(&name_evidence()),
        "checkout sends 1,234 metrics named like job.{id}.duration"
    );
    assert_eq!(
        titled(&histogram_evidence()),
        "http.server.duration in checkout puts 95% of its values in its smallest bucket"
    );
    assert_eq!(
        titled(&MetricInsightEvidence {
            bucket_problem: Some(MetricBucketProblem::AboveLargestBucket),
            bucket_share: Some(97.5),
            ..histogram_evidence()
        }),
        "http.server.duration in checkout puts 98% of its values above its largest bucket"
    );
    assert_eq!(
        titled(&MetricInsightEvidence {
            bucket_problem: Some(MetricBucketProblem::NoBuckets),
            ..histogram_evidence()
        }),
        "http.server.duration in checkout is a histogram with no buckets"
    );
    assert_eq!(
        titled(&missing_evidence()),
        "checkout sends traces but no metrics"
    );
    assert_eq!(
        titled(&request_evidence()),
        "checkout sends no metrics for the HTTP requests and messages it handles"
    );
    assert_eq!(
        metric_insight_title(&attribute_evidence(), ""),
        "http.server.request.count records 12,000 different user.id values an hour"
    );
    assert_eq!(
        metric_insight_title(&name_evidence(), ""),
        "A service sends 1,234 metrics named like job.{id}.duration"
    );
    assert_eq!(
        metric_insight_title(&missing_evidence(), ""),
        "A service sends traces but no metrics"
    );

    let names = |count: f64| MetricInsightEvidence {
        name_count: Some(count),
        ..name_evidence()
    };
    assert_eq!(metric_insight_severity(&names(499.0)), "Medium");
    assert_eq!(metric_insight_severity(&names(500.0)), "High");
    let values = |count: f64, overflow: bool| MetricInsightEvidence {
        attribute_value_count: Some(count),
        has_overflow: Some(overflow),
        ..attribute_evidence()
    };
    assert_eq!(metric_insight_severity(&values(9999.0, false)), "Medium");
    assert_eq!(metric_insight_severity(&values(10_000.0, false)), "High");
    assert_eq!(metric_insight_severity(&values(1000.0, true)), "High");
    assert_eq!(metric_insight_severity(&histogram_evidence()), "Medium");
    assert_eq!(metric_insight_severity(&missing_evidence()), "Low");
    assert_eq!(metric_insight_severity(&request_evidence()), "Low");
}

#[test]
fn what_the_problem_is_in_sentences() {
    assert_eq!(
        describe_metric_problem(&attribute_evidence()),
        "Over the last hour its attribute user.id took 12,000 different values, which look like UUIDs. Every value makes a series of its own, so the metric costs more to store and its charts and monitors slow down."
    );
    assert!(describe_metric_problem(&MetricInsightEvidence {
        has_overflow: Some(true),
        ..attribute_evidence()
    })
    .contains(" The SDK already folds its new series into one overflow series (otel.metric.overflow), so its numbers are wrong as well as costly."));
    assert_eq!(
        describe_metric_problem(&name_evidence()),
        "Over the last hour it sent 1,234 metrics whose names differ only by an ID, all named like job.{id}.duration (56,000 data points together). Each ID makes a metric of its own."
    );
    assert_eq!(
        describe_metric_problem(&histogram_evidence()),
        "Over the last hour 95% of its values were at or below 5, its smallest bucket's bound, so its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were. The values it recorded ranged from 0.012 to 4.8. Its buckets are the OpenTelemetry SDKs' default ones, made for milliseconds."
    );
    assert_eq!(
        describe_metric_problem(&MetricInsightEvidence {
            bucket_problem: Some(MetricBucketProblem::AboveLargestBucket),
            largest_bound: Some(10.0),
            has_default_bounds: Some(false),
            min_value: None,
            ..histogram_evidence()
        }),
        "Over the last hour 95% of its values were above 10, its largest bucket's bound, so its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were."
    );
    assert_eq!(
        describe_metric_problem(&MetricInsightEvidence {
            bucket_problem: Some(MetricBucketProblem::NoBuckets),
            bucket_share: Some(100.0),
            bound_count: Some(0.0),
            has_default_bounds: Some(false),
            ..histogram_evidence()
        }),
        "It has no bucket bounds, so every value it recorded over the last hour went into one bucket and its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were. The values it recorded ranged from 0.012 to 4.8."
    );
    assert_eq!(
        describe_metric_problem(&missing_evidence()),
        "It sent 4,200 spans over the last hour and has never sent a metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span. Its busiest operations: GET /orders (2,000), POST /checkout (900)."
    );
    assert!(!describe_metric_problem(&MetricInsightEvidence {
        top_operations: Some(Vec::new()),
        ..missing_evidence()
    })
    .contains("busiest"));
    assert_eq!(
        describe_metric_problem(&request_evidence()),
        "It sent 4,200 spans over the last hour, and 7 metrics of its own, but has never sent a request metric for the HTTP requests and messages it handles: none of the ones OpenTelemetry's semantic conventions name (http.server.request.duration, messaging.process.duration), nor span metrics recorded from its traces. So nothing charts or alerts on its request rate, errors or latency over time without reading every span. Its busiest requests: POST /orders (2,000)."
    );
}

#[test]
fn the_evidence_a_person_reads_on_the_finding() {
    assert_eq!(
        lines(&attribute_evidence(), "checkout"),
        [
            "**High-cardinality metric in checkout**",
            "",
            "- Metric: `http.server.request.count`",
            "- Unit: `{request}`",
            "- In the last hour: 48,000 data points",
            "- Attribute: `user.id`, 12,000 different values",
            "- Its values look like: UUIDs",
            "- Also with many values: `session.id` (4,000)",
            "- Every value makes a series of its own: it costs more to store, and its charts and monitors slow down",
        ]
    );
    assert!(lines(
        &MetricInsightEvidence {
            has_overflow: Some(true),
            other_attributes: Some(Vec::new()),
            ..attribute_evidence()
        },
        "checkout"
    )
    .contains(&"- The SDK already folds new series into one overflow series (`otel.metric.overflow`): its numbers are wrong".to_string()));
    assert_eq!(
        lines(&name_evidence(), "checkout"),
        [
            "**Metric names with IDs in checkout**",
            "",
            "- Names like: `job.{id}.duration`",
            "- In the last hour: 1,234 such names, 56,000 data points",
            "- An ID in a metric's name makes a new metric for each value",
        ]
    );
    assert_eq!(
        lines(&histogram_evidence(), "checkout"),
        [
            "**Histogram buckets that do not fit in checkout**",
            "",
            "- Metric: `http.server.duration`",
            "- Unit: `s`",
            "- In the last hour: 2,400 data points",
            "- 95% of its values were at or below 5, its smallest bucket's bound",
            "- Values recorded: from 0.012 to 4.8",
            "- Buckets: 15 bounds, from 5 to 10,000 - the OpenTelemetry SDKs' default ones, made for milliseconds",
            "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
        ]
    );
    assert_eq!(
        lines(
            &MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::NoBuckets),
                bucket_share: Some(100.0),
                bound_count: Some(0.0),
                smallest_bound: None,
                largest_bound: None,
                has_default_bounds: Some(false),
                min_value: None,
                max_value: None,
                unit: None,
                ..histogram_evidence()
            },
            "checkout"
        ),
        [
            "**Histogram buckets that do not fit in checkout**",
            "",
            "- Metric: `http.server.duration`",
            "- In the last hour: 2,400 data points",
            "- It records every value into one bucket: it has no bucket bounds at all",
            "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
        ]
    );
    let bounds = |count: f64, smallest: f64, largest: f64| {
        lines(
            &MetricInsightEvidence {
                bound_count: Some(count),
                smallest_bound: Some(smallest),
                largest_bound: Some(largest),
                has_default_bounds: Some(false),
                ..histogram_evidence()
            },
            "checkout",
        )
    };
    assert!(bounds(1.0, 5.0, 5.0).contains(&"- Buckets: 1 bound, up to 5".to_string()));
    assert!(bounds(2.0, 0.5, 0.5).contains(&"- Buckets: 2 bounds, up to 0.5".to_string()));
    assert!(
        bounds(14.0, 0.005, 10.0).contains(&"- Buckets: 14 bounds, from 0.005 to 10".to_string())
    );
    assert_eq!(
        lines(&missing_evidence(), "checkout"),
        [
            "**Missing metrics in checkout**",
            "",
            "- In the last hour: 4,200 spans, 12 failed",
            "- No metric has ever arrived from this service",
            "- Busiest operations: `GET /orders` (2,000), `POST /checkout` (900)",
            "- Telemetry SDK: Node.js",
            "- Without metrics, nothing charts or alerts on its request rate, errors or latency over time",
        ]
    );
    assert_eq!(
        lines(&request_evidence(), "checkout"),
        [
            "**Missing request metrics in checkout**",
            "",
            "- In the last hour: 4,200 spans, 12 failed",
            "- It handles: HTTP requests and messages",
            "- Metrics it sent in the last hour: 7, such as `queue.depth`, `job.{id}.duration`",
            "- Request metrics it has never sent: `http.server.request.duration`, `messaging.process.duration`",
            "- Busiest requests: `POST /orders` (2,000)",
            "- Without request metrics, nothing charts or alerts on its request rate, errors or latency over time",
        ]
    );
    // Whatever the service sent cannot start emphasis.
    assert!(lines(
        &MetricInsightEvidence {
            sdk_language: Some("my_sdk*".to_string()),
            ..missing_evidence()
        },
        "checkout"
    )
    .contains(&"- Telemetry SDK: my_sdk\\*".to_string()));
    let detail = lines(
        &MetricInsightEvidence {
            metric_name: Some("a`b*c".to_string()),
            attribute_key: Some("x_y".to_string()),
            ..attribute_evidence()
        },
        "check*out <b>",
    );
    assert_eq!(
        detail[0],
        "**High-cardinality metric in check\\*out \\<b>**"
    );
    assert!(
        detail.contains(&"- Metric: `` a`b*c ``".to_string()),
        "{detail:?}"
    );
    assert!(detail.contains(&"- Attribute: `x_y`, 12,000 different values".to_string()));
}

#[test]
fn what_oneuptime_asks_the_ai_and_what_the_task_is_given() {
    let titled = |evidence: &MetricInsightEvidence, service: &str| {
        metric_fix_request_title(evidence, service)
    };
    assert_eq!(
        titled(&attribute_evidence(), "checkout"),
        "Stop recording user.id on http.server.request.count in checkout"
    );
    assert_eq!(
        titled(&name_evidence(), "checkout"),
        "Take the IDs out of checkout's metric names like job.{id}.duration"
    );
    assert_eq!(
        titled(&histogram_evidence(), "checkout"),
        "Fix the buckets of http.server.duration in checkout"
    );
    assert_eq!(
        titled(&missing_evidence(), "checkout"),
        "Add metrics to checkout"
    );
    assert_eq!(
        titled(&request_evidence(), "checkout"),
        "Add request metrics to checkout"
    );
    assert_eq!(
        titled(
            &MetricInsightEvidence {
                metric_name: None,
                ..histogram_evidence()
            },
            ""
        ),
        "Fix the buckets of this metric"
    );
    assert_eq!(
        titled(&missing_evidence(), ""),
        "Add metrics to this service"
    );

    let message: Vec<String> =
        build_metric_fix_request_message(&attribute_evidence(), "checkout", true)
            .split('\n')
            .map(str::to_string)
            .collect();
    assert_eq!(
        message,
        [
            "Stop recording user.id on http.server.request.count in checkout".to_string(),
            String::new(),
            format!(
                "OneUptime found this in the service's metrics on its own. {}",
                describe_metric_problem(&attribute_evidence())
            ),
            String::new(),
            "Find where the code records this metric and stop putting user.id on it: drop it, or record a value with a few possible values in its place (a tier, a type or a region rather than an ID). If the value helps when debugging, put it on the span or the log line instead, where one value per request costs nothing. Keep the metric's name and its other attributes as they are, and update the tests that check its attributes. If this metric is recorded by a library, an agent or a collector configured outside this repository, say where and change nothing.".to_string(),
        ]
    );
    let asked = build_metric_fix_request_message(&attribute_evidence(), "checkout", false);
    assert!(!asked.contains("on its own"));
    assert!(!asked.contains("change nothing"));
    assert_eq!(
        asked.split('\n').nth(2),
        Some(describe_metric_problem(&attribute_evidence()).as_str())
    );
    let ask = |shape: MetricValueShape| {
        build_metric_fix_request_message(
            &MetricInsightEvidence {
                value_shape: Some(shape),
                ..attribute_evidence()
            },
            "checkout",
            false,
        )
    };
    assert!(ask(MetricValueShape::UrlWithIds).contains(
        "stop putting user.id on it: record the route template (http.route) instead of the URL."
    ));
    assert!(ask(MetricValueShape::Timestamp).contains(
        "stop putting user.id on it: drop it, since every data point already has its time."
    ));
    for shape in [MetricValueShape::Text, MetricValueShape::Mixed] {
        assert!(ask(shape).contains("drop it, or bucket it into a few possible values."));
    }
    let below = build_metric_fix_request_message(&histogram_evidence(), "checkout", false);
    assert!(below.contains("the OpenTelemetry semantic conventions' boundaries (0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10)"));
    assert!(below.contains("so the metric's unit, its values and its buckets agree"));
    let none = build_metric_fix_request_message(
        &MetricInsightEvidence {
            bucket_problem: Some(MetricBucketProblem::NoBuckets),
            ..histogram_evidence()
        },
        "checkout",
        false,
    );
    assert!(none.contains("give it explicit bucket boundaries"));
    assert!(!none.contains("semantic conventions' boundaries"));
    let missing = build_metric_fix_request_message(&missing_evidence(), "checkout", true);
    assert!(missing.contains("Set up the OpenTelemetry metrics SDK in this service and export its metrics to OneUptime the way its traces are exported now (the same endpoint, headers and service.name)."));
    assert!(missing.contains("If this service's metrics are recorded somewhere other than this repository, or reach OneUptime another way, say where and change nothing."));
    let requests = build_metric_fix_request_message(&request_evidence(), "checkout", true);
    assert!(requests.contains("recorded for every request: http.server.request.duration for its HTTP requests (with http.request.method, http.route and http.response.status_code) and messaging.process.duration for its messages (with messaging.system, messaging.destination.name and messaging.operation.name)."), "{requests}");
    assert!(requests.contains("a collector's span metrics, an agent, a proxy in front of it"));

    let note = |evidence: &MetricInsightEvidence| {
        build_metric_fix_evidence_note(evidence)
            .split('\n')
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let window = format!("Window: {WINDOW_START} to {WINDOW_END}");
    assert_eq!(
        note(&MetricInsightEvidence {
            has_overflow: Some(true),
            ..attribute_evidence()
        }),
        [
            "Metric: http.server.request.count",
            "Unit: {request}",
            &window,
            "Data points in the window: 48,000",
            "Attribute: user.id, 12,000 different values, which look like UUIDs",
            "Also many values: session.id (4,000)",
            "The SDK folds new series into its overflow series (otel.metric.overflow).",
        ]
    );
    assert_eq!(
        note(&name_evidence()),
        [
            window.as_str(),
            "Data points in the window: 56,000",
            "Names like: job.{id}.duration (1,234 names; {id} stands for the part that changes)",
        ]
    );
    assert_eq!(
        note(&histogram_evidence()),
        [
            "Metric: http.server.duration",
            "Unit: s",
            &window,
            "Data points in the window: 2,400",
            "95% of its values were at or below 5, its smallest bucket's bound",
            "Values recorded: from 0.012 to 4.8",
            "Buckets: 15 bounds, from 5 to 10,000 (the OpenTelemetry SDKs' default buckets)",
        ]
    );
    assert_eq!(
        note(&missing_evidence()),
        [
            window.as_str(),
            "Spans in the window: 4,200",
            "Failed spans: 12",
            "Busy operation: GET /orders (2,000 spans)",
            "Busy operation: POST /checkout (900 spans)",
            "Telemetry SDK language: nodejs",
        ]
    );
    assert_eq!(
        note(&request_evidence()),
        [
            window.as_str(),
            "Spans in the window: 4,200",
            "Failed spans: 12",
            "It handles: HTTP requests and messages",
            "Metrics it sent in the window: 7 (queue.depth, job.{id}.duration)",
            "Request metrics it never sent: http.server.request.duration, messaging.process.duration",
            "Busy request: POST /orders (2,000 spans)",
        ]
    );
}

#[test]
fn the_evidence_reads_back_as_it_was_kept() {
    for evidence in [
        attribute_evidence(),
        name_evidence(),
        histogram_evidence(),
        missing_evidence(),
        request_evidence(),
    ] {
        assert_eq!(
            MetricInsightEvidence::from_json(&evidence.to_json()),
            Some(evidence)
        );
    }
    assert_eq!(
        MetricInsightEvidence::from_json(&json!({ "kind": "Drift", "serviceId": SERVICE_A })),
        None
    );
    assert_eq!(
        MetricInsightEvidence::from_json(&json!({ "kind": "MissingMetrics" })),
        None
    );
    let kept = request_evidence().to_json();
    assert_eq!(kept["servedProtocols"], json!(["Messaging", "Http"]));
    assert_eq!(kept["windowStartTime"], json!(WINDOW_START));
    // Read back in their order.
    assert_eq!(
        request_evidence().served_protocols(),
        [MetricServedProtocol::Http, MetricServedProtocol::Messaging]
    );
}
