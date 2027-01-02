//! A text that a request writes once and many of its records share, sent by OTLP. Each record is
//! stored with a copy of it, so a request is counted before its rows are made and refused when it
//! would be stored as more than the limit, over HTTP and over gRPC.

use crate::otlp_http_grpc::{send_h2_grpc, TestHarness};
use axum::body::Body;
use flate2::write::GzEncoder;
use flate2::Compression;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_db_ch::IngestBuffer as _;
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, encode_metrics_protobuf, encode_profiles_protobuf,
    encode_traces_protobuf, AnyValue, KeyValue, NumberDataPoint, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile, OtlpProfileSample,
    OtlpProfilesRequest, OtlpResource, OtlpSpan, OtlpSpanEvent, OtlpTracesRequest, ProfileFunction,
    ProfileLine, ProfileLocation, ProfileStack, ProfilesDictionary, ResourceLogs, ResourceMetrics,
    ResourceProfiles, ResourceSpans, ScopeLogs, ScopeMetrics, ScopeProfiles, ScopeSpans,
};
use ou_telemetry::otlp_grpc::{
    encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS, GRPC_PATH_METRICS,
    GRPC_PATH_PROFILES, GRPC_PATH_TRACES, GRPC_STATUS_INVALID_ARGUMENT, GRPC_STATUS_OK,
};
use ou_telemetry::otlp_http::build_otlp_http_router;
use std::io::Write as _;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const TOKEN: (&str, &str) = (HEADER_ONEUPTIME_TOKEN, "srv-token");

/// `records` logs, spans and points of one resource that has `text`, as many samples of a stack
/// whose function has it for its name, as many fields of a map of that name, as many exceptions of
/// a span of that name, and as many points of a metric it describes: the path each is sent to over
/// HTTP and over gRPC, and the request.
pub(crate) fn requests(text: &str, records: usize) -> [(&'static str, &'static str, Vec<u8>); 7] {
    let resource = Some(OtlpResource {
        attributes: vec![KeyValue {
            key: "path".into(),
            value: AnyValue::String(text.into()),
        }],
        ..OtlpResource::default()
    });
    let fields = (0..records).map(|name| KeyValue {
        key: name.to_string(),
        value: AnyValue::Int(1),
    });
    let nested = OtlpLogRecord {
        attributes: vec![KeyValue {
            key: text.into(),
            value: AnyValue::KvList(fields.collect()),
        }],
        ..OtlpLogRecord::default()
    };
    let nested = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            scope_logs: vec![ScopeLogs {
                log_records: vec![nested],
                ..ScopeLogs::default()
            }],
            ..ResourceLogs::default()
        }],
    };
    let logs = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: resource.clone(),
            scope_logs: vec![ScopeLogs {
                log_records: vec![OtlpLogRecord::default(); records],
                ..ScopeLogs::default()
            }],
            ..ResourceLogs::default()
        }],
    };
    let traces = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: resource.clone(),
            scope_spans: vec![ScopeSpans {
                spans: vec![OtlpSpan::default(); records],
                ..ScopeSpans::default()
            }],
            ..ResourceSpans::default()
        }],
    };
    let failed = OtlpSpan {
        name: text.into(),
        events: vec![
            OtlpSpanEvent {
                name: "exception".into(),
                ..OtlpSpanEvent::default()
            };
            records
        ],
        ..OtlpSpan::default()
    };
    let failed = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            scope_spans: vec![ScopeSpans {
                spans: vec![failed],
                ..ScopeSpans::default()
            }],
            ..ResourceSpans::default()
        }],
    };
    let metrics = |resource, description: &str| OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource,
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![OtlpMetric {
                    name: "orders".into(),
                    description: description.into(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint::default(); records]),
                    ..OtlpMetric::default()
                }],
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    };
    let profiles = OtlpProfilesRequest {
        dictionary: ProfilesDictionary {
            string_table: vec![String::new(), text.into()],
            function_table: vec![ProfileFunction {
                name_strindex: 1,
                ..ProfileFunction::default()
            }],
            location_table: vec![ProfileLocation {
                lines: vec![ProfileLine::default()],
                ..ProfileLocation::default()
            }],
            stack_table: vec![ProfileStack {
                location_indices: vec![0],
            }],
            ..ProfilesDictionary::default()
        },
        resource_profiles: vec![ResourceProfiles {
            scope_profiles: vec![ScopeProfiles {
                profiles: vec![OtlpProfile {
                    samples: vec![
                        OtlpProfileSample {
                            values: vec![1],
                            ..OtlpProfileSample::default()
                        };
                        records
                    ],
                    ..OtlpProfile::default()
                }],
                ..ScopeProfiles::default()
            }],
            ..ResourceProfiles::default()
        }],
    };
    [
        ("logs", GRPC_PATH_LOGS, encode_logs_protobuf(&logs)),
        ("logs", GRPC_PATH_LOGS, encode_logs_protobuf(&nested)),
        ("traces", GRPC_PATH_TRACES, encode_traces_protobuf(&traces)),
        ("traces", GRPC_PATH_TRACES, encode_traces_protobuf(&failed)),
        (
            "metrics",
            GRPC_PATH_METRICS,
            encode_metrics_protobuf(&metrics(resource, "")),
        ),
        (
            "metrics",
            GRPC_PATH_METRICS,
            encode_metrics_protobuf(&metrics(None, text)),
        ),
        (
            "profiles",
            GRPC_PATH_PROFILES,
            encode_profiles_protobuf(&profiles),
        ),
    ]
}

/// A record is held whole, with copies of it, until its row is stored. Its texts are no longer
/// than the body they came in. But a row names each field of a map by the whole path to it.
#[tokio::test]
async fn a_record_that_comes_to_more_than_a_body_may_is_refused() -> TestResult {
    let harness = TestHarness::new()?;
    let http = build_otlp_http_router(Arc::clone(&harness.service));
    for (fields, status) in [(3, StatusCode::OK), (70, StatusCode::PAYLOAD_TOO_LARGE)] {
        let fields = (0..fields).map(|name| KeyValue {
            key: name.to_string(),
            value: AnyValue::Int(1),
        });
        let attributes = vec![KeyValue {
            key: "x".repeat(512 * 1024),
            value: AnyValue::KvList(fields.collect()),
        }];
        let logs = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                scope_logs: vec![ScopeLogs {
                    log_records: vec![OtlpLogRecord {
                        attributes: attributes.clone(),
                        ..OtlpLogRecord::default()
                    }],
                    ..ScopeLogs::default()
                }],
                ..ResourceLogs::default()
            }],
        };
        let traces = OtlpTracesRequest {
            resource_spans: vec![ResourceSpans {
                scope_spans: vec![ScopeSpans {
                    spans: vec![OtlpSpan {
                        attributes: attributes.clone(),
                        ..OtlpSpan::default()
                    }],
                    ..ScopeSpans::default()
                }],
                ..ResourceSpans::default()
            }],
        };
        let metrics = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                scope_metrics: vec![ScopeMetrics {
                    metrics: vec![OtlpMetric {
                        name: "orders".into(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes,
                            ..NumberDataPoint::default()
                        }]),
                        ..OtlpMetric::default()
                    }],
                    ..ScopeMetrics::default()
                }],
                ..ResourceMetrics::default()
            }],
        };
        for (signal, body) in [
            ("logs", encode_logs_protobuf(&logs)),
            ("traces", encode_traces_protobuf(&traces)),
            ("metrics", encode_metrics_protobuf(&metrics)),
        ] {
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/otlp/v1/{signal}"))
                .header(TOKEN.0, TOKEN.1)
                .header("content-type", "application/x-protobuf")
                .body(Body::from(body))?;
            let answer = http.clone().oneshot(request).await?;
            assert_eq!(answer.status(), status, "{signal}");
            if status != StatusCode::OK {
                let answer = answer.into_body().collect().await?.to_bytes();
                let answer = String::from_utf8_lossy(&answer);
                assert!(answer.contains("more than 64 MB"), "{signal}: {answer}");
            }
        }
    }
    Ok(())
}

fn gzipped(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(body)?;
    packed.finish()
}

#[tokio::test]
async fn a_long_text_that_many_records_share_is_held_to_a_limit() -> TestResult {
    let harness = TestHarness::new()?;
    let http = build_otlp_http_router(Arc::clone(&harness.service));
    let server =
        spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&harness.service)).await?;
    let text = "x".repeat(1024 * 1024);
    // Of the whole request, or of its only record.
    let refusal = " unpacked, more than is accepted at once. Send ";

    // Three copies are nothing, 600 are 600 MB.
    for (records, status, grpc_status, said) in [
        (3, StatusCode::OK, GRPC_STATUS_OK, ""),
        (
            600,
            StatusCode::PAYLOAD_TOO_LARGE,
            GRPC_STATUS_INVALID_ARGUMENT,
            refusal,
        ),
    ] {
        for (signal, grpc_path, body) in requests(&text, records) {
            let before = harness.wal.wal().read_pending().await?.len();
            let packed = gzipped(&body)?;
            assert!(packed.len() < 10_000, "{signal}: {} bytes", packed.len());
            let answer = http
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(format!("/otlp/v1/{signal}"))
                        .header(TOKEN.0, TOKEN.1)
                        .header("content-type", "application/x-protobuf")
                        .header("content-encoding", "gzip")
                        .body(Body::from(packed.clone()))?,
                )
                .await?;
            assert_eq!(answer.status(), status, "{signal}, {records} records");
            let answer = answer.into_body().collect().await?.to_bytes();
            let answer = String::from_utf8_lossy(&answer);
            assert!(answer.contains(said), "{signal}, {records}: {answer}");

            let (_, headers, trailers, _) = send_h2_grpc(
                server.local_addr,
                grpc_path,
                &[TOKEN, ("grpc-encoding", "gzip")],
                encode_grpc_frame(&packed, true),
            )
            .await?;
            let sent = trailers
                .get("grpc-status")
                .or_else(|| headers.get("grpc-status"))
                .and_then(|status| status.to_str().ok());
            let expected = grpc_status.to_string();
            assert_eq!(
                sent,
                Some(expected.as_str()),
                "{signal}, {records} over gRPC"
            );

            let stored = harness.wal.wal().read_pending().await?.len() - before;
            assert_eq!(stored > 0, records == 3, "{signal}, {records}: {stored}");
        }
    }
    server.shutdown().await;
    Ok(())
}
