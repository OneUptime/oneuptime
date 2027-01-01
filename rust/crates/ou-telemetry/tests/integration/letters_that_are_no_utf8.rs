//! A letter that is no UTF-8 costs nothing but itself: of a line that an application writes in
//! Latin-1, or of a name that was cut in the middle of a letter. What was sent with it is stored as
//! it came, whichever signal it is of and whether it comes over HTTP or gRPC.

use crate::otlp_http_grpc::{send_h2_grpc, TestHarness};
use axum::body::Body;
use http::{Method, Request, StatusCode};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, encode_metrics_protobuf, encode_profiles_protobuf,
    encode_traces_protobuf, AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord,
    OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile,
    OtlpProfileSample, OtlpProfilesRequest, OtlpSpan, OtlpTracesRequest, ProfileFunction,
    ProfileKeyValueAndUnit, ProfileLine, ProfileLocation, ProfileStack, ProfileValueType,
    ProfilesDictionary, ResourceLogs, ResourceMetrics, ResourceProfiles, ResourceSpans, ScopeLogs,
    ScopeMetrics, ScopeProfiles, ScopeSpans,
};
use ou_telemetry::otlp_grpc::{
    encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS, GRPC_PATH_METRICS,
    GRPC_PATH_PROFILES, GRPC_PATH_TRACES,
};
use ou_telemetry::otlp_http::build_otlp_http_router;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW: u64 = 1_700_000_000_000_000_000;

/// What three records are named. The second is sent with an "é" in Latin-1 for the "~".
const NAMES: [&str; 3] = ["before", "caf~", "after"];

/// What the second one has beside its name.
fn attribute() -> KeyValue {
    KeyValue {
        key: "pla~t".into(),
        value: AnyValue::String("cr~me".into()),
    }
}

fn attributes_of(name: &str) -> Vec<KeyValue> {
    let is_the_second = name.contains('~');
    is_the_second.then(attribute).into_iter().collect()
}

fn logs() -> Vec<u8> {
    let log_records = NAMES.map(|name| OtlpLogRecord {
        time_unix_nano: NOW,
        body: Some(AnyValue::String(name.into())),
        attributes: attributes_of(name),
        ..OtlpLogRecord::default()
    });
    encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            scope_logs: vec![ScopeLogs {
                log_records: log_records.into(),
                ..ScopeLogs::default()
            }],
            ..ResourceLogs::default()
        }],
    })
}

fn traces() -> Vec<u8> {
    let spans = NAMES.map(|name| OtlpSpan {
        trace_id: "aa".repeat(16),
        span_id: format!("{:016x}", name.len()),
        name: name.into(),
        start_time_unix_nano: NOW,
        end_time_unix_nano: NOW + 1,
        attributes: attributes_of(name),
        ..OtlpSpan::default()
    });
    encode_traces_protobuf(&OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            scope_spans: vec![ScopeSpans {
                spans: spans.into(),
                ..ScopeSpans::default()
            }],
            ..ResourceSpans::default()
        }],
    })
}

fn metrics() -> Vec<u8> {
    let metrics = NAMES.map(|name| OtlpMetric {
        name: name.into(),
        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
            attributes: attributes_of(name),
            time_unix_nano: NOW,
            value: Some(NumberValue::Double(1.0)),
            ..NumberDataPoint::default()
        }]),
        ..OtlpMetric::default()
    });
    encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: metrics.into(),
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    })
}

/// A stack of three functions, and a sample that has the attribute.
fn profiles() -> Vec<u8> {
    let KeyValue { key, value } = attribute();
    let named = NAMES.map(str::to_string);
    let string_table = ["", "cpu", "ns"].map(str::to_string);
    let string_table = string_table.into_iter().chain(named).chain([key]);
    let functions = [3, 4, 5].map(|name| ProfileFunction {
        name_strindex: name,
        ..ProfileFunction::default()
    });
    let locations = [0, 1, 2].map(|function_index| ProfileLocation {
        lines: vec![ProfileLine {
            function_index,
            line: 1,
            column: 0,
        }],
        ..ProfileLocation::default()
    });
    let of_the_sample = ProfileKeyValueAndUnit {
        key_strindex: 6,
        value: Some(value),
        unit_strindex: 0,
    };
    let profile = OtlpProfile {
        sample_type: Some(ProfileValueType {
            type_strindex: 1,
            unit_strindex: 2,
        }),
        samples: vec![OtlpProfileSample {
            attribute_indices: vec![1],
            values: vec![100],
            timestamps_unix_nano: vec![NOW],
            ..OtlpProfileSample::default()
        }],
        time_unix_nano: NOW,
        duration_nano: 1,
        profile_id: "aa".repeat(16),
        ..OtlpProfile::default()
    };
    encode_profiles_protobuf(&OtlpProfilesRequest {
        dictionary: ProfilesDictionary {
            string_table: string_table.collect(),
            function_table: functions.into(),
            location_table: locations.into(),
            attribute_table: vec![ProfileKeyValueAndUnit::default(), of_the_sample],
            stack_table: vec![ProfileStack {
                location_indices: vec![0, 1, 2],
            }],
            ..ProfilesDictionary::default()
        },
        resource_profiles: vec![ResourceProfiles {
            scope_profiles: vec![ScopeProfiles {
                profiles: vec![profile],
                ..ScopeProfiles::default()
            }],
            ..ResourceProfiles::default()
        }],
    })
}

/// Sends `message` over gRPC, or over HTTP. Gives whether it was taken, and the rows it left.
async fn answer(
    signal: &str,
    grpc_path: &str,
    is_grpc: bool,
    message: &[u8],
) -> Result<(bool, String), Box<dyn std::error::Error>> {
    let harness = TestHarness::new()?;
    let service = Arc::clone(&harness.service);
    let is_taken = if is_grpc {
        let server = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, service).await?;
        let key = [(HEADER_ONEUPTIME_TOKEN, "srv-token")];
        let frame = encode_grpc_frame(message, false);
        let (_, headers, trailers, _) =
            send_h2_grpc(server.local_addr, grpc_path, &key, frame).await?;
        let status = trailers.get("grpc-status").or(headers.get("grpc-status"));
        status.is_some_and(|status| status == "0")
    } else {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/otlp/v1/{signal}"))
            .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(message.to_vec()))?;
        let answer = build_otlp_http_router(service).oneshot(request).await?;
        answer.status() == StatusCode::OK
    };
    let records = harness.wal.wal().read_pending().await?;
    let rows = records.iter().map(|record| {
        let rows = String::from_utf8_lossy(&record.payload);
        format!("{}: {rows}\n", record.table)
    });
    Ok((is_taken, rows.collect()))
}

#[tokio::test]
async fn a_letter_that_is_no_utf8_costs_nothing_that_was_sent_with_it() -> TestResult {
    keep_fixed_times();
    let signals = [
        ("logs", GRPC_PATH_LOGS, logs()),
        ("traces", GRPC_PATH_TRACES, traces()),
        ("metrics", GRPC_PATH_METRICS, metrics()),
        ("profiles", GRPC_PATH_PROFILES, profiles()),
    ];
    for (signal, grpc_path, message) in signals {
        let in_latin_1 = |byte: &u8| if *byte == b'~' { 0xe9 } else { *byte };
        let sent: Vec<u8> = message.iter().map(in_latin_1).collect();
        assert!(std::str::from_utf8(&sent).is_err(), "{signal}");
        for is_grpc in [false, true] {
            let case = format!("{signal}, gRPC: {is_grpc}");
            let (is_taken, rows) = answer(signal, grpc_path, is_grpc, &sent).await?;
            assert!(is_taken, "{case}");
            for text in NAMES.into_iter().chain(["pla~t", "cr~me"]) {
                let text = format!("\"{}\"", text.replace('~', "\u{fffd}"));
                assert!(rows.contains(&text), "{case}: {text} is not in {rows}");
            }

            // Protobuf that ends in the middle is no request.
            let broken = &sent[..sent.len() - 1];
            let (is_taken, rows) = answer(signal, grpc_path, is_grpc, broken).await?;
            assert!(!is_taken && rows.is_empty(), "{case}: {rows}");
        }
    }
    Ok(())
}
