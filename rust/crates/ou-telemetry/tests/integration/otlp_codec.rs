use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use ou_db_ch::ClickHouseBaseline;
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_codec::{
    compute_is_entry_span, decode_logs_json, decode_logs_protobuf, decode_metrics_json,
    decode_metrics_protobuf, decode_profiles_json, decode_profiles_protobuf, decode_traces_json,
    decode_traces_protobuf, encode_logs_protobuf, encode_metrics_protobuf,
    encode_profiles_protobuf, encode_traces_protobuf, extract_exemplar_ids, extract_session_id,
    flatten_attributes, log_record_to_row, metric_to_rows, normalize_severity_text,
    profile_to_rows, span_kind_to_str, span_to_row, temporality_to_str, AnyValue, CodecError,
    ExponentialBuckets, ExponentialHistogramDataPoint, HistogramDataPoint, InstrumentationScope,
    KeyValue, LogItemV3, NumberDataPoint, NumberValue, OtlpExemplar, OtlpLogRecord,
    OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile,
    OtlpProfileSample, OtlpProfilesRequest, OtlpResource, OtlpSpan, OtlpSpanEvent, OtlpSpanLink,
    OtlpTracesRequest, ProfileFunction, ProfileKeyValueAndUnit, ProfileLine, ProfileLink,
    ProfileLocation, ProfileMapping, ProfileStack, ProfileValueType, ProfilesDictionary,
    ProtoReader, ProtoWriter, QuantileValue, ResourceLogs, ResourceMetrics, ResourceProfiles,
    ResourceSpans, RowMaterializeContext, ScalarEntityKeys, ScopeLogs, ScopeMetrics, ScopeProfiles,
    ScopeSpans, SentAs, SummaryDataPoint, FLAG_NO_RECORDED_VALUE,
};
use serde_json::json;
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_ctx() -> RowMaterializeContext {
    RowMaterializeContext {
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: "service".to_string(),
        entity_keys: vec!["ek-service".to_string()],
        scalar_entity_keys: ScalarEntityKeys {
            service_entity_key: "ek-service".to_string(),
            host_entity_key: "ek-host".to_string(),
            k8s_pod_entity_key: "ek-pod".to_string(),
            k8s_node_entity_key: "ek-node".to_string(),
            k8s_cluster_entity_key: "ek-cluster".to_string(),
            container_entity_key: "ek-container".to_string(),
        },
        resource_stamps: BTreeMap::new(),
        retention_days: 30,
        now: Utc::now(),
    }
}

#[test]
fn a_stale_summary_of_many_quantiles_is_stored_in_a_time_in_line_with_their_number() {
    let quantiles: Vec<f64> = (0..500_000).map(f64::from).collect();
    let of_a_quantile = |quantile: &f64| QuantileValue {
        quantile: *quantile,
        value: f64::NAN,
    };
    let point = SummaryDataPoint {
        attributes: vec![],
        start_time_unix_nano: 10,
        time_unix_nano: 20,
        count: 1,
        sum: 1.0,
        quantile_values: quantiles.iter().map(of_a_quantile).collect(),
        flags: FLAG_NO_RECORDED_VALUE,
    };
    let metric = OtlpMetric {
        name: "latency".to_string(),
        description: String::new(),
        unit: String::new(),
        data: OtlpMetricData::Summary(vec![point]),
    };
    let rows = metric_to_rows(&metric, None, None, &sample_ctx());
    assert!(rows[0].summary_quantiles == quantiles);
}

/// A span is filed under the recording that its trace state names, whatever `session.id` it has
/// itself, and an exception recorded on it too: what an erasure of the recording takes. Without a
/// recording it is filed under its own. The attribute stays as it was sent.
#[test]
fn a_span_is_filed_under_the_recording_that_its_trace_state_names() {
    let recording = "aabbccddeeff00112233445566778899";
    let member = format!("oneuptime=sid:{recording}");
    for (trace_state, own, filed_under) in [
        (member.as_str(), Some("conversation-42"), recording),
        (member.as_str(), Some(recording), recording),
        (member.as_str(), None, recording),
        ("vendor=abc", Some("conversation-42"), "conversation-42"),
        (
            "oneuptime=sid:none",
            Some("conversation-42"),
            "conversation-42",
        ),
        ("vendor=abc", None, ""),
    ] {
        let text = |key: &str, value: &str| KeyValue {
            key: key.to_string(),
            value: AnyValue::String(value.to_string()),
        };
        let span = OtlpSpan {
            trace_id: "ab".repeat(16),
            span_id: "cd".repeat(8),
            trace_state: trace_state.to_string(),
            attributes: own.map(|own| text("session.id", own)).into_iter().collect(),
            events: vec![OtlpSpanEvent {
                name: "exception".to_string(),
                attributes: vec![text("exception.type", "TimeoutError")],
                ..OtlpSpanEvent::default()
            }],
            ..OtlpSpan::default()
        };
        let row = span_to_row(&span, None, None, &sample_ctx());
        let case = format!("{trace_state} {own:?}");
        assert_eq!(row.session_id, filed_under, "{case}");
        let kept = row.attributes.get("session.id").map(String::as_str);
        assert_eq!(kept, own, "{case}");
        let exceptions = extract_exceptions_from_span(&row, None, "key", Utc::now(), 15);
        let filed: Vec<&str> = exceptions.iter().map(|e| e.session_id.as_str()).collect();
        assert_eq!(filed, [filed_under], "{case}");
    }
}

/// A row names every column of its table but one: ClickHouse works out the keys of its attributes
/// (#12622).
#[test]
fn a_row_names_each_column_of_its_table_but_the_keys_of_its_attributes() -> TestResult {
    let ctx = sample_ctx();
    let log = log_record_to_row(&OtlpLogRecord::default(), None, None, &ctx);
    let span = OtlpSpan {
        events: vec![OtlpSpanEvent {
            name: "exception".to_string(),
            attributes: vec![KeyValue {
                key: "exception.type".to_string(),
                value: AnyValue::String("TimeoutError".to_string()),
            }],
            ..OtlpSpanEvent::default()
        }],
        ..OtlpSpan::default()
    };
    let span = span_to_row(&span, None, None, &ctx);
    let exceptions = extract_exceptions_from_span(&span, None, "key", Utc::now(), 15);
    let metrics = decode_metrics_json(
        br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"load","gauge":{"dataPoints":[{"asDouble":1}]}}]}]}]}"#,
    )?;
    let gauge = &metrics.resource_metrics[0].scope_metrics[0].metrics[0];
    let profile = OtlpProfile {
        samples: vec![OtlpProfileSample::default()],
        ..OtlpProfile::default()
    };
    let dictionary = ProfilesDictionary::default();
    let (profile, samples, _) = profile_to_rows(&profile, &dictionary, None, None, &ctx);
    for (table, row) in [
        ("LogItemV3", serde_json::to_value(&log)?),
        ("SpanItemV3", serde_json::to_value(&span)?),
        ("ExceptionItemV3", serde_json::to_value(&exceptions[0])?),
        (
            "MetricItemV3",
            serde_json::to_value(&metric_to_rows(gauge, None, None, &ctx)[0])?,
        ),
        ("ProfileItemV3", serde_json::to_value(&profile)?),
        ("ProfileSampleItemV3", serde_json::to_value(&samples[0])?),
    ] {
        let stored = ClickHouseBaseline::embedded()?.find_object(table);
        let columns = stored.ok_or(table)?.columns().iter().map(String::as_str);
        let mut columns: BTreeSet<&str> = columns.collect();
        columns.remove("attributeKeys");
        let named = row.as_object().ok_or(table)?.keys().map(String::as_str);
        assert_eq!(named.collect::<BTreeSet<_>>(), columns, "{table}");
    }
    Ok(())
}

/// Half of an emoji, which is what a text cut in the middle of one ends with, is JSON to
/// JavaScript (#17019), in whatever signal it is sent.
#[test]
fn a_text_cut_in_an_emoji_is_read_as_javascript_reads_it() -> TestResult {
    let resource =
        r#"{"resource":{"attributes":[{"key":"note","value":{"stringValue":"cut \ud83d"}}]}}"#;
    let body = |signal: &str| format!(r#"{{"{signal}":[{resource}]}}"#);
    let note = |resource: Option<&OtlpResource>| {
        resource
            .and_then(|resource| resource.attributes.first())
            .map(|note| note.value.clone())
    };
    let read = Some(AnyValue::String("cut \u{fffd}".to_string()));
    let logs = decode_logs_json(body("resourceLogs").as_bytes())?;
    assert_eq!(note(logs.resource_logs[0].resource.as_ref()), read);
    let metrics = decode_metrics_json(body("resourceMetrics").as_bytes())?;
    assert_eq!(note(metrics.resource_metrics[0].resource.as_ref()), read);
    let traces = decode_traces_json(body("resourceSpans").as_bytes())?;
    assert_eq!(note(traces.resource_spans[0].resource.as_ref()), read);
    let profiles = decode_profiles_json(body("resourceProfiles").as_bytes())?;
    assert_eq!(note(profiles.resource_profiles[0].resource.as_ref()), read);
    Ok(())
}

#[test]
fn proto_writer_reader_primitives_and_errors() -> TestResult {
    let mut w = ProtoWriter::new();
    w.write_varint(1, 300);
    w.write_sint32(2, -42);
    w.write_fixed32(3, 0x1234_5678);
    w.write_fixed64(4, 0x0102_0304_0506_0708);
    w.write_sfixed64(5, -999_999);
    w.write_double(6, 3.25);
    w.write_string(7, "hello");
    w.write_bytes(8, &[1, 2, 3]);
    let bytes = w.into_bytes();

    let mut r = ProtoReader::new(&bytes);
    let mut seen = 0usize;
    while let Some((f, wt)) = r.next_tag()? {
        match (f, wt) {
            (1, 0) => assert_eq!(r.read_varint()?, 300),
            (2, 0) => assert_eq!(r.read_sint32()?, -42),
            (3, 5) => assert_eq!(r.read_fixed32()?, 0x1234_5678),
            (4, 1) => assert_eq!(r.read_fixed64()?, 0x0102_0304_0506_0708),
            (5, 1) => assert_eq!(r.read_sfixed64()?, -999_999),
            (6, 1) => assert!((r.read_double()? - 3.25).abs() < 1e-12),
            (7, 2) => assert_eq!(r.read_string()?, "hello"),
            (8, 2) => assert_eq!(r.read_bytes()?, &[1, 2, 3]),
            _ => r.skip_field(wt)?,
        }
        seen += 1;
    }
    assert_eq!(seen, 8);
    assert!(r.is_empty());

    // Error paths: truncated varint, truncated fixed32/64, unknown wire type
    assert!(ProtoReader::new(&[0x80]).read_varint().is_err());
    assert!(ProtoReader::new(&[1, 2]).read_fixed32().is_err());
    assert!(ProtoReader::new(&[1, 2, 3]).read_fixed64().is_err());
    assert!(ProtoReader::new(&[]).skip_field(7).is_err());
    assert!(ProtoReader::new(&[0x05, 0x01]).read_bytes().is_err());

    Ok(())
}

#[test]
fn logs_protobuf_json_roundtrip_and_row_materialization() -> TestResult {
    let req = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![
                    KeyValue {
                        key: "service.name".to_string(),
                        value: AnyValue::String("checkout".to_string()),
                    },
                    KeyValue {
                        key: "nested".to_string(),
                        value: AnyValue::KvList(vec![KeyValue {
                            key: "flag".to_string(),
                            value: AnyValue::Bool(true),
                        }]),
                    },
                    KeyValue {
                        key: "tags".to_string(),
                        value: AnyValue::Array(vec![
                            AnyValue::Int(7),
                            AnyValue::Double(1.5),
                            AnyValue::Bytes(vec![0xaa, 0xbb]),
                            AnyValue::Empty,
                        ]),
                    },
                ],
                dropped_attributes_count: 1,
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "logger".to_string(),
                    version: "1.0".to_string(),
                    attributes: vec![],
                    dropped_attributes_count: 0,
                }),
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: 1_700_000_000_000_000_000,
                    observed_time_unix_nano: 1_700_000_000_100_000_000,
                    severity_number: 17,
                    severity_text: String::new(),
                    body: Some(AnyValue::String("Order created".to_string())),
                    attributes: vec![KeyValue {
                        key: "session.id".to_string(),
                        value: AnyValue::String("sess-123".to_string()),
                    }],
                    dropped_attributes_count: 2,
                    flags: 1,
                    trace_id: "0102030405060708090a0b0c0d0e0f10".to_string(),
                    span_id: "1112131415161718".to_string(),
                    event_name: "order.created".to_string(),
                }],
                schema_url: "https://opentelemetry.io/schemas/1.21.0".to_string(),
            }],
            schema_url: String::new(),
        }],
    };

    let pb = encode_logs_protobuf(&req);
    let dec = decode_logs_protobuf(&pb)?;
    assert_eq!(dec.resource_logs.len(), 1);
    let rec = &dec.resource_logs[0].scope_logs[0].log_records[0];
    assert_eq!(rec.trace_id, "0102030405060708090a0b0c0d0e0f10");
    assert_eq!(rec.span_id, "1112131415161718");

    // Materialize to LogItemV3 & verify exact ClickHouse JSONEachRow column names
    let ctx = sample_ctx();
    let res_flat = flatten_attributes(
        dec.resource_logs[0].resource.as_ref(),
        dec.resource_logs[0].scope_logs[0].scope.as_ref(),
        &rec.attributes,
    );
    assert_eq!(
        res_flat.get("resource.service.name").map(String::as_str),
        Some("checkout")
    );
    let row = log_record_to_row(
        rec,
        dec.resource_logs[0].resource.as_ref(),
        dec.resource_logs[0].scope_logs[0].scope.as_ref(),
        &ctx,
    );
    assert_eq!(row.severity_text, "Error");
    assert_eq!(row.severity_number, 17);
    assert_eq!(row.session_id, "sess-123");
    let ch_json: serde_json::Value = serde_json::to_value(&row)?;
    for col in [
        "_id",
        "createdAt",
        "projectId",
        "primaryEntityId",
        "time",
        "timeUnixNano",
        "severityText",
        "severityNumber",
        "attributes",
        "entityKeys",
        "serviceEntityKey",
        "hostEntityKey",
        "k8sPodEntityKey",
        "k8sNodeEntityKey",
        "k8sClusterEntityKey",
        "containerEntityKey",
        "traceId",
        "spanId",
        "sessionId",
        "body",
        "retentionDate",
    ] {
        assert!(ch_json.get(col).is_some(), "missing LogItemV3 col {col}");
    }

    // OTLP/JSON decoder (camelCase + snake_case + stringified uint64 + base64 IDs)
    let json_payload = json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [{"key": "service.name", "value": {"stringValue": "web"}}]
            },
            "scopeLogs": [{
                "scope": {"name": "s", "version": "2"},
                "logRecords": [{
                    "timeUnixNano": "1700000000000000000",
                    "severityNumber": "SEVERITY_NUMBER_WARN",
                    "body": {"stringValue": "watch out"},
                    "traceId": "AQIDBAUGBwgJCgsMDQ4PEA==",
                    "spanId": "1112131415161718"
                }]
            }]
        }]
    });
    let j_dec = decode_logs_json(&serde_json::to_vec(&json_payload)?)?;
    assert_eq!(
        j_dec.resource_logs[0].scope_logs[0].log_records[0].severity_number,
        13
    );
    assert_eq!(
        j_dec.resource_logs[0].scope_logs[0].log_records[0].trace_id,
        "0102030405060708090a0b0c0d0e0f10"
    );

    // Helper coverage: canonical OneUptime severity normalization & session extraction (#14439)
    assert_eq!(
        normalize_severity_text("fatal", 0),
        ("Fatal".to_string(), 21)
    );
    assert_eq!(
        normalize_severity_text("warn", 0),
        ("Warning".to_string(), 13)
    );
    assert_eq!(
        normalize_severity_text("debug", 0),
        ("Debug".to_string(), 5)
    );
    assert_eq!(
        normalize_severity_text("trace", 0),
        ("Trace".to_string(), 1)
    );
    assert_eq!(
        normalize_severity_text("", 9),
        ("Information".to_string(), 9)
    );
    assert_eq!(
        normalize_severity_text("", 0),
        ("Unspecified".to_string(), 0)
    );
    assert_eq!(
        normalize_severity_text("NOTICE", 0),
        ("Information".to_string(), 10)
    );
    assert_eq!(
        normalize_severity_text("ERROR+4", 0),
        ("Fatal".to_string(), 21)
    );
    assert_eq!(
        normalize_severity_text("SEVERE", 0),
        ("Error".to_string(), 17)
    );
    assert_eq!(
        normalize_severity_text("VERBOSE", 0),
        ("Debug".to_string(), 5)
    );
    assert_eq!(
        extract_session_id(&BTreeMap::from([(
            "rum.session.id".to_string(),
            "rum-9".to_string()
        )])),
        "rum-9"
    );

    Ok(())
}

#[test]
fn traces_protobuf_json_roundtrip_and_row_materialization() -> TestResult {
    let req = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".to_string(),
                    value: AnyValue::String("api".to_string()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ScopeSpans {
                scope: Some(InstrumentationScope {
                    name: "otel-http".to_string(),
                    version: "0.9".to_string(),
                    attributes: vec![],
                    dropped_attributes_count: 0,
                }),
                spans: vec![OtlpSpan {
                    trace_id: "aa".repeat(16),
                    span_id: "bb".repeat(8),
                    trace_state: "vendor=1".to_string(),
                    parent_span_id: String::new(),
                    flags: 1,
                    name: "POST /v1/chat".to_string(),
                    kind: 2, // SERVER
                    start_time_unix_nano: 1_700_000_000_000_000_000,
                    end_time_unix_nano: 1_700_000_000_250_000_000,
                    attributes: vec![KeyValue {
                        key: "http.method".to_string(),
                        value: AnyValue::String("POST".to_string()),
                    }],
                    dropped_attributes_count: 0,
                    events: vec![OtlpSpanEvent {
                        time_unix_nano: 1_700_000_000_100_000_000,
                        name: "exception".to_string(),
                        attributes: vec![KeyValue {
                            key: "exception.type".to_string(),
                            value: AnyValue::String("TimeoutError".to_string()),
                        }],
                        dropped_attributes_count: 0,
                    }],
                    links: vec![OtlpSpanLink {
                        trace_id: "cc".repeat(16),
                        span_id: "dd".repeat(8),
                        trace_state: String::new(),
                        attributes: vec![KeyValue {
                            key: "link.reason".to_string(),
                            value: AnyValue::String("retry".to_string()),
                        }],
                        dropped_attributes_count: 0,
                        flags: 0,
                    }],
                    status_code: 2,
                    status_message: "timed out".to_string(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };

    let pb = encode_traces_protobuf(&req);
    let dec = decode_traces_protobuf(&pb)?;
    let span = &dec.resource_spans[0].scope_spans[0].spans[0];
    let ctx = sample_ctx();
    let row = span_to_row(span, None, None, &ctx);
    assert!(row.is_root_span);
    assert!(row.is_entry_span);
    assert!(row.has_exception);
    assert_eq!(row.duration_unix_nano, 250_000_000);
    assert_eq!(row.kind.as_deref(), Some("SPAN_KIND_SERVER"));

    // Verify all SpanItemV3 + 17 LLM column names in JSONEachRow
    let ch_json: serde_json::Value = serde_json::to_value(&row)?;
    for col in [
        "traceId",
        "spanId",
        "isRootSpan",
        "isEntrySpan",
        "hasException",
        "isLlmSpan",
        "llmSystem",
        "llmOperation",
        "llmRequestModel",
        "llmResponseModel",
        "llmAgentName",
        "llmToolName",
        "llmInputTokens",
        "llmOutputTokens",
        "llmTotalTokens",
        "llmCost",
        "llmConversationId",
        "llmUserId",
        "llmUserEmail",
        "llmTeam",
        "llmCallKind",
        "llmIssues",
        "llmUserMessagePreview",
    ] {
        assert!(ch_json.get(col).is_some(), "missing SpanItemV3 col {col}");
    }

    // OTLP/JSON traces decoder
    let json_tr = json!({
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [{
                    "traceId": "aa".repeat(16),
                    "spanId": "bb".repeat(8),
                    "name": "op",
                    "kind": "SPAN_KIND_CONSUMER",
                    "startTimeUnixNano": "100",
                    "endTimeUnixNano": "300",
                    "status": {"code": "STATUS_CODE_ERROR", "message": "bad"}
                }]
            }]
        }]
    });
    let j_dec = decode_traces_json(&serde_json::to_vec(&json_tr)?)?;
    assert_eq!(j_dec.resource_spans[0].scope_spans[0].spans[0].kind, 5);
    assert_eq!(
        j_dec.resource_spans[0].scope_spans[0].spans[0].status_code,
        2
    );

    // Span kind & entry span helpers
    for k in 0..=6 {
        assert!(!span_kind_to_str(k).is_empty());
    }
    assert!(compute_is_entry_span(true, Some("SPAN_KIND_INTERNAL")));
    assert!(compute_is_entry_span(false, Some("SPAN_KIND_SERVER")));
    assert!(compute_is_entry_span(false, Some("SPAN_KIND_CONSUMER")));
    assert!(!compute_is_entry_span(false, Some("SPAN_KIND_CLIENT")));

    Ok(())
}

#[test]
fn metrics_all_point_types_stale_markers_exemplars_protobuf_and_json() -> TestResult {
    let exemplar = OtlpExemplar {
        filtered_attributes: vec![],
        time_unix_nano: 100,
        value: Some(NumberValue::Double(42.0)),
        span_id: "11".repeat(8),
        trace_id: "22".repeat(16),
    };
    let req = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![
                    // 1. Gauge (normal + FLAG_NO_RECORDED_VALUE stale marker!)
                    OtlpMetric {
                        name: "cpu.usage".to_string(),
                        description: "cpu".to_string(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Gauge(vec![
                            NumberDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 10,
                                time_unix_nano: 20,
                                value: Some(NumberValue::Double(0.75)),
                                exemplars: vec![exemplar.clone()],
                                flags: 0,
                            },
                            NumberDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 20,
                                time_unix_nano: 30,
                                value: Some(NumberValue::Double(99.0)),
                                exemplars: vec![],
                                flags: FLAG_NO_RECORDED_VALUE,
                            },
                        ]),
                    },
                    // 2. Sum
                    OtlpMetric {
                        name: "http.requests".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 10,
                                time_unix_nano: 20,
                                value: Some(NumberValue::Int(12)),
                                exemplars: vec![],
                                flags: 0,
                            }],
                            aggregation_temporality: 2,
                            is_monotonic: true,
                        },
                    },
                    // 3. Histogram (normal + stale marker retains explicit_bounds!)
                    OtlpMetric {
                        name: "http.duration".to_string(),
                        description: String::new(),
                        unit: "ms".to_string(),
                        data: OtlpMetricData::Histogram {
                            data_points: vec![
                                HistogramDataPoint {
                                    attributes: vec![],
                                    start_time_unix_nano: 10,
                                    time_unix_nano: 20,
                                    count: 5,
                                    sum: Some(125.0),
                                    bucket_counts: vec![1, 3, 1],
                                    explicit_bounds: vec![10.0, 50.0],
                                    exemplars: vec![exemplar.clone()],
                                    flags: 0,
                                    min: Some(5.0),
                                    max: Some(60.0),
                                },
                                HistogramDataPoint {
                                    attributes: vec![],
                                    start_time_unix_nano: 20,
                                    time_unix_nano: 30,
                                    count: 5,
                                    sum: Some(125.0),
                                    bucket_counts: vec![1, 3, 1],
                                    explicit_bounds: vec![10.0, 50.0],
                                    exemplars: vec![],
                                    flags: FLAG_NO_RECORDED_VALUE,
                                    min: Some(5.0),
                                    max: Some(60.0),
                                },
                            ],
                            aggregation_temporality: 1,
                        },
                    },
                    // 4. ExponentialHistogram
                    OtlpMetric {
                        name: "rpc.latency".to_string(),
                        description: String::new(),
                        unit: "ms".to_string(),
                        data: OtlpMetricData::ExponentialHistogram {
                            data_points: vec![ExponentialHistogramDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 10,
                                time_unix_nano: 20,
                                count: 4,
                                sum: Some(20.0),
                                scale: 2,
                                zero_count: 1,
                                positive: ExponentialBuckets {
                                    offset: 1,
                                    bucket_counts: vec![2, 1],
                                },
                                negative: ExponentialBuckets {
                                    offset: -1,
                                    bucket_counts: vec![0],
                                },
                                flags: 0,
                                exemplars: vec![],
                                min: Some(1.0),
                                max: Some(9.0),
                                zero_threshold: 0.001,
                            }],
                            aggregation_temporality: 2,
                        },
                    },
                    // 5. Summary (normal + stale marker retains quantiles!)
                    OtlpMetric {
                        name: "gc.pause".to_string(),
                        description: String::new(),
                        unit: "s".to_string(),
                        data: OtlpMetricData::Summary(vec![
                            SummaryDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 10,
                                time_unix_nano: 20,
                                count: 10,
                                sum: 1.5,
                                quantile_values: vec![
                                    QuantileValue {
                                        quantile: 0.5,
                                        value: 0.1,
                                    },
                                    QuantileValue {
                                        quantile: 0.99,
                                        value: 0.5,
                                    },
                                ],
                                flags: 0,
                            },
                            SummaryDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 20,
                                time_unix_nano: 30,
                                count: 10,
                                sum: 1.5,
                                quantile_values: vec![QuantileValue {
                                    quantile: 0.5,
                                    value: 0.1,
                                }],
                                flags: FLAG_NO_RECORDED_VALUE,
                            },
                        ]),
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };

    let pb = encode_metrics_protobuf(&req);
    let dec = decode_metrics_protobuf(&pb)?;
    let ctx = sample_ctx();
    let mut rows = Vec::new();
    for m in &dec.resource_metrics[0].scope_metrics[0].metrics {
        rows.extend(metric_to_rows(m, None, None, &ctx));
    }
    assert_eq!(rows.len(), 8);

    // Gauge normal has value & exemplar trace/span IDs
    assert_eq!(rows[0].value, Some(0.75));
    assert_eq!(
        rows[0].trace_id.as_deref(),
        Some("22222222222222222222222222222222")
    );
    // Gauge stale marker nulls value!
    assert_eq!(rows[1].value, None);
    // Histogram normal & stale marker (retains explicit_bounds, nulls count/sum/buckets)
    assert_eq!(rows[3].count, Some(5));
    assert_eq!(rows[4].count, None);
    assert_eq!(rows[4].sum, None);
    assert!(rows[4].bucket_counts.is_empty());
    assert_eq!(rows[4].explicit_bounds, vec![10.0, 50.0]);
    // ExponentialHistogram
    assert_eq!(rows[5].scale, Some(2));
    assert_eq!(rows[5].positive_offset, Some(1));
    assert_eq!(rows[5].negative_offset, Some(-1));
    // Summary normal & stale marker (retains summary_quantiles, clears values)
    assert_eq!(rows[6].summary_quantiles, vec![0.5, 0.99]);
    assert_eq!(rows[6].summary_values, vec![0.1, 0.5]);
    assert_eq!(rows[7].count, None);
    assert_eq!(rows[7].summary_quantiles, vec![0.5]);
    assert!(rows[7].summary_values.is_empty());

    // JSON metrics decoder covering all point types
    let json_m = json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [
                    {
                        "name": "g1",
                        "gauge": { "dataPoints": [{ "timeUnixNano": "10", "asInt": "5" }] }
                    },
                    {
                        "name": "s1",
                        "sum": {
                            "aggregationTemporality": "AGGREGATION_TEMPORALITY_CUMULATIVE",
                            "isMonotonic": true,
                            "dataPoints": [{ "timeUnixNano": "10", "asDouble": 2.5 }]
                        }
                    },
                    {
                        "name": "h1",
                        "histogram": {
                            "aggregationTemporality": 1,
                            "dataPoints": [{
                                "timeUnixNano": "10",
                                "count": "3",
                                "sum": 9.0,
                                "bucketCounts": ["1", "2"],
                                "explicitBounds": [5.0]
                            }]
                        }
                    },
                    {
                        "name": "eh1",
                        "exponentialHistogram": {
                            "aggregationTemporality": 2,
                            "dataPoints": [{
                                "timeUnixNano": "10",
                                "count": "2",
                                "scale": 1,
                                "zeroCount": "1",
                                "positive": { "offset": 0, "bucketCounts": ["1"] },
                                "negative": { "offset": 0, "bucketCounts": [] }
                            }]
                        }
                    },
                    {
                        "name": "sum1",
                        "summary": {
                            "dataPoints": [{
                                "timeUnixNano": "10",
                                "count": "1",
                                "sum": 1.0,
                                "quantileValues": [{ "quantile": 0.5, "value": 0.5 }]
                            }]
                        }
                    }
                ]
            }]
        }]
    });
    let j_dec = decode_metrics_json(&serde_json::to_vec(&json_m)?)?;
    assert_eq!(j_dec.resource_metrics[0].scope_metrics[0].metrics.len(), 5);
    assert_eq!(temporality_to_str(1).as_deref(), Some("Delta"));
    assert_eq!(temporality_to_str(2).as_deref(), Some("Cumulative"));
    assert_eq!(temporality_to_str(0), None);
    assert_eq!(extract_exemplar_ids(&[]), (None, None));

    Ok(())
}

#[test]
fn profiles_protobuf_json_roundtrip_and_stack_dedup() -> TestResult {
    let req = OtlpProfilesRequest {
        dictionary: ProfilesDictionary {
            string_table: vec![
                String::new(),        // 0
                "cpu".to_string(),    // 1
                "nanoseconds".into(), // 2
                "samples".into(),     // 3
                "count".into(),       // 4
                "main".into(),        // 5
                "src/main.rs".into(), // 6
                "thread".into(),      // 7
                "/bin/app".into(),    // 8
            ],
            mapping_table: vec![ProfileMapping {
                memory_start: 0x1000,
                memory_limit: 0x2000,
                file_offset: 0,
                filename_strindex: 8,
                attribute_indices: vec![],
            }],
            function_table: vec![ProfileFunction {
                name_strindex: 5,
                system_name_strindex: 5,
                filename_strindex: 6,
                start_line: 10,
            }],
            location_table: vec![ProfileLocation {
                mapping_index: 0,
                address: 0x1234,
                lines: vec![ProfileLine {
                    function_index: 0,
                    line: 42,
                    column: 1,
                }],
                attribute_indices: vec![],
            }],
            link_table: vec![ProfileLink {
                trace_id: "aa".repeat(16),
                span_id: "bb".repeat(8),
            }],
            attribute_table: vec![ProfileKeyValueAndUnit {
                key_strindex: 7,
                value: Some(AnyValue::String("worker-1".to_string())),
                unit_strindex: 0,
            }],
            stack_table: vec![ProfileStack {
                location_indices: vec![0],
            }],
        },
        resource_profiles: vec![ResourceProfiles {
            resource: None,
            scope_profiles: vec![ScopeProfiles {
                scope: None,
                profiles: vec![OtlpProfile {
                    sample_type: Some(ProfileValueType {
                        type_strindex: 1,
                        unit_strindex: 2,
                    }),
                    samples: vec![
                        OtlpProfileSample {
                            stack_index: 0,
                            attribute_indices: vec![0],
                            link_index: 0,
                            values: vec![1000],
                            timestamps_unix_nano: vec![1_700_000_000_000_000_000],
                        },
                        // Same stack_index deduplicates into 1 ProfileStackV1 row!
                        OtlpProfileSample {
                            stack_index: 0,
                            attribute_indices: vec![0],
                            link_index: 0,
                            values: vec![2000],
                            timestamps_unix_nano: vec![1_700_000_000_500_000_000],
                        },
                    ],
                    time_unix_nano: 1_700_000_000_000_000_000,
                    duration_nano: 1_000_000_000,
                    period_type: Some(ProfileValueType {
                        type_strindex: 3,
                        unit_strindex: 4,
                    }),
                    period: 10_000_000,
                    profile_id: "ff".repeat(16),
                    dropped_attributes_count: 0,
                    original_payload_format: "pprof".to_string(),
                    attribute_indices: vec![0],
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };

    let pb = encode_profiles_protobuf(&req);
    let dec = decode_profiles_protobuf(&pb)?;
    let ctx = sample_ctx();
    let (prof, samples, stacks) = profile_to_rows(
        &dec.resource_profiles[0].scope_profiles[0].profiles[0],
        &dec.dictionary,
        None,
        None,
        &ctx,
    );
    assert_eq!(prof.profile_type, "cpu");
    assert_eq!(prof.unit, "nanoseconds");
    assert_eq!(prof.sample_count, 2);
    assert_eq!(samples.len(), 2);
    assert_eq!(stacks.len(), 1);
    assert!(samples[0].stacktrace[0].contains("main"));

    // OTLP/JSON profiles decoder
    let json_p = json!({
        "dictionary": {
            "stringTable": ["", "cpu", "ns", "fnA", "a.rs"],
            "functionTable": [{ "nameStrindex": 3, "filenameStrindex": 4 }],
            "locationTable": [{ "line": [{ "functionIndex": 0, "line": 7 }] }],
            "stackTable": [{ "locationIndices": [0] }]
        },
        "resourceProfiles": [{
            "scopeProfiles": [{
                "profiles": [{
                    "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                    "profileId": "11".repeat(16),
                    "timeUnixNano": "100",
                    "durationNano": "50",
                    "sample": [{ "stackIndex": 0, "value": ["500"] }]
                }]
            }]
        }]
    });
    let jp = decode_profiles_json(&serde_json::to_vec(&json_p)?)?;
    assert_eq!(
        jp.resource_profiles[0].scope_profiles[0].profiles[0]
            .samples
            .len(),
        1
    );

    Ok(())
}

#[test]
fn otlp_codec_comprehensive_json_protobuf_anyvalue_stale_and_error_paths() -> TestResult {
    // 1. AnyValue to_json_value & to_attr_string across all variants
    let vals = [
        AnyValue::Empty,
        AnyValue::String("hi".into()),
        AnyValue::Bool(false),
        AnyValue::Int(-7),
        AnyValue::Double(2.5),
        AnyValue::Bytes(vec![0xde, 0xad]),
        AnyValue::Array(vec![AnyValue::String("x".into()), AnyValue::Int(1)]),
        AnyValue::KvList(vec![KeyValue {
            key: "k".into(),
            value: AnyValue::Bool(true),
        }]),
    ];
    for v in &vals {
        let _ = v.to_json_value();
        let _ = v.to_attr_string();
    }

    // 2. ProtoReader skip_field for all valid wire types (0, 1, 2, 5) + invalid UTF-8 + varint overflow
    let mut w = ProtoWriter::new();
    w.write_varint(99, 1);
    w.write_fixed64(98, 2);
    w.write_bytes(97, &[1, 2]);
    w.write_fixed32(96, 3);
    let unknown_bytes = w.into_bytes();
    let mut r = ProtoReader::new(&unknown_bytes);
    while let Some((_f, wt)) = r.next_tag()? {
        r.skip_field(wt)?;
    }
    assert!(r.is_empty());

    let mut bad_utf8 = ProtoWriter::new();
    bad_utf8.write_bytes(1, &[0xff, 0xfe]);
    let b = bad_utf8.into_bytes();
    let mut br = ProtoReader::new(&b);
    let _ = br.next_tag()?;
    assert_eq!(br.read_string()?, "\u{fffd}\u{fffd}");

    let overflow_varint = [0x80u8; 11];
    assert!(ProtoReader::new(&overflow_varint).read_varint().is_err());

    // 3. Unknown fields skipped cleanly in all 4 protobuf decoders
    assert!(decode_logs_protobuf(&unknown_bytes)?
        .resource_logs
        .is_empty());
    assert!(decode_traces_protobuf(&unknown_bytes)?
        .resource_spans
        .is_empty());
    assert!(decode_metrics_protobuf(&unknown_bytes)?
        .resource_metrics
        .is_empty());
    assert!(decode_profiles_protobuf(&unknown_bytes)?
        .resource_profiles
        .is_empty());

    // 4. Full JSON decode of Logs with all AnyValue types + scope attributes + observedTime fallback
    let logs_json = json!({
        "resourceLogs": [{
            "schemaUrl": "https://schema",
            "resource": {
                "droppedAttributesCount": 1,
                "attributes": [
                    { "key": "s", "value": { "stringValue": "v" } },
                    { "key": "b", "value": { "boolValue": true } },
                    { "key": "i", "value": { "intValue": "42" } },
                    { "key": "d", "value": { "doubleValue": 3.5 } },
                    { "key": "by", "value": { "bytesValue": "AQID" } },
                    { "key": "arr", "value": { "arrayValue": { "values": [{ "intValue": 9 }] } } },
                    { "key": "kv", "value": { "kvlistValue": { "values": [{ "key": "a", "value": { "stringValue": "b" } }] } } }
                ]
            },
            "scopeLogs": [{
                "schemaUrl": "https://scope",
                "scope": {
                    "name": "sc",
                    "version": "1.2",
                    "attributes": [{ "key": "sc.k", "value": { "stringValue": "sc.v" } }]
                },
                "logRecords": [
                    {
                        "observedTimeUnixNano": "1700000000000000000",
                        "severityNumber": "SEVERITY_NUMBER_ERROR",
                        "body": { "kvlistValue": { "values": [{ "key": "m", "value": { "stringValue": "ok" } }] } },
                        "attributes": [{ "key": "k", "value": { "stringValue": "v" } }],
                        "eventName": "ev.test"
                    },
                    {
                        "severityNumber": "SEVERITY_NUMBER_FATAL",
                        "body": { "stringValue": "no-ts" }
                    },
                    {
                        "severityNumber": "SEVERITY_NUMBER_DEBUG"
                    },
                    {
                        "severityNumber": "SEVERITY_NUMBER_TRACE"
                    },
                    {
                        "severityNumber": "SEVERITY_NUMBER_INFO"
                    }
                ]
            }]
        }]
    });
    let dec_l = decode_logs_json(&serde_json::to_vec(&logs_json)?)?;
    assert_eq!(dec_l.resource_logs[0].scope_logs[0].log_records.len(), 5);
    let ctx = sample_ctx();
    for rec in &dec_l.resource_logs[0].scope_logs[0].log_records {
        let _ = log_record_to_row(
            rec,
            dec_l.resource_logs[0].resource.as_ref(),
            dec_l.resource_logs[0].scope_logs[0].scope.as_ref(),
            &ctx,
        );
    }
    // Invalid JSON returns error for all 4 decoders
    assert!(decode_logs_json(b"not-json").is_err());
    assert!(decode_traces_json(b"not-json").is_err());
    assert!(decode_metrics_json(b"not-json").is_err());
    assert!(decode_profiles_json(b"not-json").is_err());

    // 5. Full JSON decode of Traces with events, links, all span kinds & status codes
    let traces_json = json!({
        "resourceSpans": [{
            "schemaUrl": "s",
            "resource": { "attributes": [{ "key": "service.name", "value": { "stringValue": "svc" } }] },
            "scopeSpans": [{
                "scope": { "name": "tr" },
                "spans": [
                    {
                        "traceId": "aa".repeat(16),
                        "spanId": "bb".repeat(8),
                        "parentSpanId": "cc".repeat(8),
                        "name": "ev-span",
                        "kind": "SPAN_KIND_CLIENT",
                        "startTimeUnixNano": "10",
                        "endTimeUnixNano": "50",
                        "attributes": [{ "key": "k", "value": { "stringValue": "v" } }],
                        "events": [{
                            "timeUnixNano": "25",
                            "name": "exception",
                            "attributes": [{ "key": "exception.type", "value": { "stringValue": "E" } }]
                        }],
                        "links": [{
                            "traceId": "dd".repeat(16),
                            "spanId": "ee".repeat(8),
                            "traceState": "ts=1",
                            "attributes": [{ "key": "lk", "value": { "stringValue": "lv" } }]
                        }],
                        "status": { "code": "STATUS_CODE_OK", "message": "ok" }
                    },
                    { "traceId": "11".repeat(16), "spanId": "22".repeat(8), "kind": "SPAN_KIND_INTERNAL", "status": { "code": "STATUS_CODE_UNSET" } },
                    { "traceId": "11".repeat(16), "spanId": "33".repeat(8), "kind": "SPAN_KIND_SERVER" },
                    { "traceId": "11".repeat(16), "spanId": "44".repeat(8), "kind": "SPAN_KIND_PRODUCER" }
                ]
            }]
        }]
    });
    let dec_t = decode_traces_json(&serde_json::to_vec(&traces_json)?)?;
    assert_eq!(dec_t.resource_spans[0].scope_spans[0].spans.len(), 4);
    for sp in &dec_t.resource_spans[0].scope_spans[0].spans {
        let _ = span_to_row(
            sp,
            dec_t.resource_spans[0].resource.as_ref(),
            dec_t.resource_spans[0].scope_spans[0].scope.as_ref(),
            &ctx,
        );
    }

    // 6. Metrics: Empty data, stale markers on Sum & ExponentialHistogram, JSON exemplars with int/double
    let stale_metrics = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![
                    OtlpMetric {
                        name: "empty.m".into(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Empty,
                    },
                    OtlpMetric {
                        name: "stale.sum".into(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 0,
                                time_unix_nano: 100,
                                value: Some(NumberValue::Int(10)),
                                exemplars: vec![OtlpExemplar {
                                    filtered_attributes: vec![KeyValue {
                                        key: "ex".into(),
                                        value: AnyValue::Int(1),
                                    }],
                                    time_unix_nano: 100,
                                    value: Some(NumberValue::Int(7)),
                                    span_id: String::new(),
                                    trace_id: "aa".repeat(16),
                                }],
                                flags: FLAG_NO_RECORDED_VALUE,
                            }],
                            aggregation_temporality: 1,
                            is_monotonic: false,
                        },
                    },
                    OtlpMetric {
                        name: "stale.eh".into(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::ExponentialHistogram {
                            data_points: vec![ExponentialHistogramDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 0,
                                time_unix_nano: 100,
                                count: 3,
                                sum: Some(5.0),
                                scale: 1,
                                zero_count: 1,
                                positive: ExponentialBuckets {
                                    offset: 0,
                                    bucket_counts: vec![1, 1],
                                },
                                negative: ExponentialBuckets {
                                    offset: 0,
                                    bucket_counts: vec![],
                                },
                                flags: FLAG_NO_RECORDED_VALUE,
                                exemplars: vec![],
                                min: Some(1.0),
                                max: Some(2.0),
                                zero_threshold: 0.0,
                            }],
                            aggregation_temporality: 2,
                        },
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let pb_sm = encode_metrics_protobuf(&stale_metrics);
    let dec_sm = decode_metrics_protobuf(&pb_sm)?;
    for m in &dec_sm.resource_metrics[0].scope_metrics[0].metrics {
        let rows = metric_to_rows(m, None, None, &ctx);
        for r in &rows {
            assert_eq!(r.value, None);
            assert_eq!(r.count, None);
        }
    }

    let json_ex = json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [{
                    "name": "ex.metric",
                    "gauge": {
                        "dataPoints": [{
                            "timeUnixNano": "10",
                            "asDouble": 1.0,
                            "exemplars": [{
                                "timeUnixNano": "10",
                                "asInt": "9",
                                "traceId": "aa".repeat(16),
                                "spanId": "bb".repeat(8),
                                "filteredAttributes": [{ "key": "fk", "value": { "stringValue": "fv" } }]
                            }]
                        }]
                    }
                }]
            }]
        }]
    });
    let dec_ex = decode_metrics_json(&serde_json::to_vec(&json_ex)?)?;
    assert_eq!(dec_ex.resource_metrics[0].scope_metrics[0].metrics.len(), 1);

    // 7. Profiles JSON with full dictionary (mappingTable, linkTable, attributeTable, periodType, address-only location)
    let prof_json = json!({
        "dictionary": {
            "stringTable": ["", "alloc", "bytes", "samples", "count", "/usr/bin/svc", "k", "u"],
            "mappingTable": [{
                "memoryStart": "4096",
                "memoryLimit": "8192",
                "fileOffset": "0",
                "filenameStrindex": 5,
                "attributeIndices": [0]
            }],
            "locationTable": [{
                "mappingIndex": 0,
                "address": "4200",
                "lines": [],
                "attributeIndices": [0]
            }],
            "stackTable": [{ "locationIndices": [0] }],
            "linkTable": [
                { "traceId": "", "spanId": "" },
                { "traceId": "aa".repeat(16), "spanId": "bb".repeat(8) }
            ],
            "attributeTable": [{ "keyStrindex": 6, "value": { "stringValue": "v" }, "unitStrindex": 7 }]
        },
        "resourceProfiles": [{
            "scopeProfiles": [{
                "profiles": [{
                    "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                    "periodType": { "typeStrindex": 3, "unitStrindex": 4 },
                    "period": "100",
                    "profileId": "cc".repeat(16),
                    "timeUnixNano": "1000",
                    "durationNano": "500",
                    "attributeIndices": [0],
                    "samples": [{
                        "stackIndex": 0,
                        "attributeIndices": [0],
                        "linkIndex": 1,
                        "values": ["256"],
                        "timestampsUnixNano": ["1000"]
                    }]
                }]
            }]
        }]
    });
    let dec_pj = decode_profiles_json(&serde_json::to_vec(&prof_json)?)?;
    let (pr, samps, stacks) = profile_to_rows(
        &dec_pj.resource_profiles[0].scope_profiles[0].profiles[0],
        &dec_pj.dictionary,
        None,
        None,
        &ctx,
    );
    assert_eq!(pr.profile_type, "alloc");
    assert_eq!(samps.len(), 1);
    assert_eq!(stacks.len(), 1);
    // Address-only location produces `0x...` frame string
    assert!(samps[0].stacktrace[0].contains("0x"));

    // Severity text helpers across remaining levels (canonical OneUptime words)
    assert_eq!(normalize_severity_text("", 1), ("Trace".to_string(), 1));
    assert_eq!(normalize_severity_text("", 5), ("Debug".to_string(), 5));
    assert_eq!(normalize_severity_text("", 13), ("Warning".to_string(), 13));
    assert_eq!(normalize_severity_text("", 21), ("Fatal".to_string(), 21));
    assert_eq!(
        normalize_severity_text("INFO", 0),
        ("Information".to_string(), 9)
    );
    assert_eq!(
        normalize_severity_text("ERROR", 0),
        ("Error".to_string(), 17)
    );
    assert_eq!(
        normalize_severity_text("CUSTOM", 0),
        ("Unspecified".to_string(), 0)
    );

    Ok(())
}

#[test]
fn otlp_codec_packed_protobuf_minimal_roundtrips_and_json_primitives() -> TestResult {
    // 1. Minimal/empty protobuf roundtrips exercise every "empty field skipped" branch in encoders
    let empty_l = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource::default()),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope::default()),
                log_records: vec![OtlpLogRecord::default()],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    assert_eq!(
        decode_logs_protobuf(&encode_logs_protobuf(&empty_l))?
            .resource_logs
            .len(),
        1
    );

    let empty_t = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: None,
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    events: vec![OtlpSpanEvent::default()],
                    links: vec![OtlpSpanLink::default()],
                    ..OtlpSpan::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    assert_eq!(
        decode_traces_protobuf(&encode_traces_protobuf(&empty_t))?
            .resource_spans
            .len(),
        1
    );

    let empty_m = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![
                    OtlpMetric {
                        name: String::new(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            exemplars: vec![OtlpExemplar::default()],
                            ..NumberDataPoint::default()
                        }]),
                    },
                    OtlpMetric {
                        name: String::new(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Histogram {
                            data_points: vec![HistogramDataPoint::default()],
                            aggregation_temporality: 0,
                        },
                    },
                    OtlpMetric {
                        name: String::new(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::ExponentialHistogram {
                            data_points: vec![ExponentialHistogramDataPoint::default()],
                            aggregation_temporality: 0,
                        },
                    },
                    OtlpMetric {
                        name: String::new(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Summary(vec![SummaryDataPoint::default()]),
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    assert_eq!(
        decode_metrics_protobuf(&encode_metrics_protobuf(&empty_m))?
            .resource_metrics
            .len(),
        1
    );

    let empty_p = OtlpProfilesRequest {
        resource_profiles: vec![ResourceProfiles {
            resource: None,
            scope_profiles: vec![ScopeProfiles {
                scope: None,
                profiles: vec![OtlpProfile {
                    samples: vec![OtlpProfileSample::default()],
                    ..OtlpProfile::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
        dictionary: ProfilesDictionary {
            mapping_table: vec![ProfileMapping {
                memory_start: 1,
                memory_limit: 2,
                file_offset: 3,
                filename_strindex: 0,
                attribute_indices: vec![0],
            }],
            location_table: vec![ProfileLocation {
                mapping_index: 0,
                address: 0x100,
                lines: vec![ProfileLine {
                    function_index: 0,
                    line: 1,
                    column: 0,
                }],
                attribute_indices: vec![0],
            }],
            function_table: vec![ProfileFunction {
                name_strindex: 1,
                system_name_strindex: 0,
                filename_strindex: 0, // empty filename exercises branch!
                start_line: 0,
            }],
            link_table: vec![ProfileLink::default()],
            string_table: vec![String::new(), "only_fn".into()],
            attribute_table: vec![ProfileKeyValueAndUnit::default()],
            stack_table: vec![ProfileStack {
                location_indices: vec![0],
            }],
        },
    };
    let ep_bytes = encode_profiles_protobuf(&empty_p);
    let ep_dec = decode_profiles_protobuf(&ep_bytes)?;
    assert_eq!(ep_dec.dictionary.mapping_table.len(), 1);
    let ctx = sample_ctx();
    let (_, samps, _) = profile_to_rows(
        &ep_dec.resource_profiles[0].scope_profiles[0].profiles[0],
        &ep_dec.dictionary,
        None,
        None,
        &ctx,
    );
    assert_eq!(samps.len(), 1);
    assert_eq!(samps[0].stacktrace[0], "only_fn");

    // 2. Hand-crafted packed protobuf fields for Histogram (bucket_counts + explicit_bounds),
    //    ExponentialHistogram (buckets), ProfileStack/Location/Mapping/Sample (packed i32/i64/u64)
    let mut hdp = ProtoWriter::new();
    let mut packed_u64 = Vec::new();
    // 2 fixed64 values (count 3, count 7)
    packed_u64.extend_from_slice(&3u64.to_le_bytes());
    packed_u64.extend_from_slice(&7u64.to_le_bytes());
    hdp.write_bytes(6, &packed_u64); // packed bucket_counts
    let mut packed_f64 = Vec::new();
    packed_f64.extend_from_slice(&1.5f64.to_le_bytes());
    hdp.write_bytes(7, &packed_f64); // packed explicit_bounds
    hdp.write_varint(99, 1); // unknown field skipped

    let mut hist = ProtoWriter::new();
    hist.write_bytes(1, &hdp.into_bytes());
    hist.write_varint(2, 1);
    hist.write_varint(99, 1);
    let mut met = ProtoWriter::new();
    met.write_string(1, "packed.hist");
    met.write_bytes(9, &hist.into_bytes());
    met.write_varint(99, 1);
    let mut sm = ProtoWriter::new();
    sm.write_bytes(2, &met.into_bytes());
    sm.write_varint(99, 1);
    let mut rm = ProtoWriter::new();
    rm.write_bytes(2, &sm.into_bytes());
    rm.write_varint(99, 1);
    let mut req_m = ProtoWriter::new();
    req_m.write_bytes(1, &rm.into_bytes());
    let dec_packed_m = decode_metrics_protobuf(&req_m.into_bytes())?;
    assert_eq!(
        dec_packed_m.resource_metrics[0].scope_metrics[0]
            .metrics
            .len(),
        1
    );

    // Packed ProfileStack + ProfileSample + ProfileMapping + ProfileLocation with unknown fields
    let mut p_stack = ProtoWriter::new();
    p_stack.write_bytes(1, &[0, 1]); // packed varint i32s: [0, 1]
    p_stack.write_varint(99, 1);
    let mut p_map = ProtoWriter::new();
    p_map.write_varint(1, 10);
    p_map.write_varint(2, 20);
    p_map.write_varint(3, 0);
    p_map.write_varint(4, 0);
    p_map.write_bytes(5, &[0]); // packed attribute_indices
    p_map.write_varint(99, 1);
    let mut p_loc = ProtoWriter::new();
    p_loc.write_varint(1, 0);
    p_loc.write_varint(2, 0x20);
    p_loc.write_bytes(4, &[0]); // packed attribute_indices
    p_loc.write_varint(99, 1);
    let mut p_samp = ProtoWriter::new();
    p_samp.write_varint(1, 0);
    p_samp.write_bytes(2, &[0]); // packed attribute_indices
    p_samp.write_varint(3, 0); // link_index
    p_samp.write_bytes(4, &[5, 6]); // packed values (varint i64)
    let mut ts_pack = Vec::new();
    ts_pack.extend_from_slice(&100u64.to_le_bytes());
    p_samp.write_bytes(5, &ts_pack); // packed timestamps_unix_nano (fixed64)
    p_samp.write_varint(99, 1);
    let mut p_prof = ProtoWriter::new();
    p_prof.write_bytes(2, &p_samp.into_bytes());
    p_prof.write_bytes(11, &[0]); // packed attribute_indices
    p_prof.write_varint(99, 1);
    let mut p_sp = ProtoWriter::new();
    p_sp.write_bytes(2, &p_prof.into_bytes());
    p_sp.write_varint(99, 1);
    let mut p_rp = ProtoWriter::new();
    p_rp.write_bytes(2, &p_sp.into_bytes());
    p_rp.write_varint(99, 1);
    let mut p_dict = ProtoWriter::new();
    p_dict.write_bytes(1, &p_map.into_bytes());
    p_dict.write_bytes(2, &p_loc.into_bytes());
    p_dict.write_bytes(7, &p_stack.into_bytes());
    p_dict.write_varint(99, 1);
    let mut p_req = ProtoWriter::new();
    p_req.write_bytes(1, &p_rp.into_bytes());
    p_req.write_bytes(2, &p_dict.into_bytes());
    let dec_packed_p = decode_profiles_protobuf(&p_req.into_bytes())?;
    assert_eq!(
        dec_packed_p.dictionary.stack_table[0].location_indices,
        vec![0, 1]
    );
    assert_eq!(
        dec_packed_p.resource_profiles[0].scope_profiles[0].profiles[0].samples[0].values,
        vec![5, 6]
    );

    // 3. JSON primitives (bare string/bool/int/float/null AnyValue + all-zero traceId + non-hex ID)
    let prim_json = json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [
                    { "key": "s", "value": "bare-str" },
                    { "key": "b", "value": false },
                    { "key": "i", "value": 12 },
                    { "key": "f", "value": 1.25 },
                    { "key": "n", "value": null },
                    { "key": "empty_obj", "value": {} }
                ]
            },
            "scopeLogs": [{
                "logRecords": [{
                    "traceId": "00000000000000000000000000000000",
                    "spanId": "not!base64!or!hex",
                    "severityNumber": 0
                }]
            }]
        }]
    });
    let dec_prim = decode_logs_json(&serde_json::to_vec(&prim_json)?)?;
    assert_eq!(
        dec_prim.resource_logs[0].scope_logs[0].log_records[0].trace_id,
        "00000000000000000000000000000000"
    );
    assert_eq!(
        dec_prim.resource_logs[0].scope_logs[0].log_records[0].span_id,
        "not!base64!or!hex"
    );

    Ok(())
}

#[test]
fn otlp_codec_all_protobuf_decoders_optional_fields_and_json_edge_cases() -> TestResult {
    // 1. Exercise EVERY optional protobuf field in Span, SpanEvent, SpanLink, Log, Metric, Profile
    let mut span_pb = ProtoWriter::new();
    span_pb.write_bytes(1, &[0xaa; 16]);
    span_pb.write_bytes(2, &[0xbb; 8]);
    span_pb.write_string(3, "ts=1");
    span_pb.write_bytes(4, &[0xcc; 8]); // parent_span_id
    span_pb.write_string(5, "op");
    span_pb.write_varint(6, 2);
    span_pb.write_fixed64(7, 10);
    span_pb.write_fixed64(8, 20);
    span_pb.write_varint(10, 3); // dropped_attributes_count
                                 // SpanEvent with dropped_attributes_count + unknown field
    let mut ev = ProtoWriter::new();
    ev.write_fixed64(1, 15);
    ev.write_string(2, "ev");
    ev.write_varint(4, 2);
    ev.write_varint(99, 1);
    span_pb.write_bytes(11, &ev.into_bytes());
    // SpanLink with trace_state, dropped_attributes_count, flags, unknown field
    let mut lk = ProtoWriter::new();
    lk.write_bytes(1, &[0x11; 16]);
    lk.write_bytes(2, &[0x22; 8]);
    lk.write_string(3, "lts=1");
    lk.write_varint(5, 1);
    lk.write_fixed32(6, 7);
    lk.write_varint(99, 1);
    span_pb.write_bytes(13, &lk.into_bytes());
    // Status with unknown field
    let mut st = ProtoWriter::new();
    st.write_string(2, "msg");
    st.write_varint(3, 1);
    st.write_varint(99, 1);
    span_pb.write_bytes(15, &st.into_bytes());
    span_pb.write_fixed32(16, 1);
    span_pb.write_varint(99, 1);

    let mut ss = ProtoWriter::new();
    ss.write_bytes(2, &span_pb.into_bytes());
    ss.write_string(3, "scope-schema");
    ss.write_varint(99, 1);
    let mut rs = ProtoWriter::new();
    rs.write_bytes(2, &ss.into_bytes());
    rs.write_string(3, "res-schema");
    rs.write_varint(99, 1);
    let mut tr = ProtoWriter::new();
    tr.write_bytes(1, &rs.into_bytes());
    let dec_tr = decode_traces_protobuf(&tr.into_bytes())?;
    assert_eq!(dec_tr.resource_spans[0].schema_url, "res-schema");
    assert_eq!(
        dec_tr.resource_spans[0].scope_spans[0].schema_url,
        "scope-schema"
    );
    assert_eq!(
        dec_tr.resource_spans[0].scope_spans[0].spans[0].dropped_attributes_count,
        3
    );
    assert_eq!(
        dec_tr.resource_spans[0].scope_spans[0].spans[0].links[0].flags,
        7
    );

    // 2. Log with resource/scope schema_url + unknown fields + InstrumentationScope dropped_attributes_count
    let mut sc_pb = ProtoWriter::new();
    sc_pb.write_string(1, "sc");
    sc_pb.write_string(2, "1");
    sc_pb.write_varint(4, 2); // dropped_attributes_count
    sc_pb.write_varint(99, 1);
    let mut lr_pb = ProtoWriter::new();
    lr_pb.write_varint(99, 1);
    let mut sl_pb = ProtoWriter::new();
    sl_pb.write_bytes(1, &sc_pb.into_bytes());
    sl_pb.write_bytes(2, &lr_pb.into_bytes());
    sl_pb.write_string(3, "sl-schema");
    sl_pb.write_varint(99, 1);
    let mut rl_pb = ProtoWriter::new();
    rl_pb.write_bytes(2, &sl_pb.into_bytes());
    rl_pb.write_string(3, "rl-schema");
    rl_pb.write_varint(99, 1);
    let mut l_req = ProtoWriter::new();
    l_req.write_bytes(1, &rl_pb.into_bytes());
    let dec_l = decode_logs_protobuf(&l_req.into_bytes())?;
    assert_eq!(dec_l.resource_logs[0].schema_url, "rl-schema");

    // 3. Metrics protobuf: packed ExponentialBuckets, ExponentialHistogram attributes/exemplars/zero_threshold,
    //    Summary attributes/unknown fields, Histogram attributes, Gauge/Sum unknown fields
    let mut exp_b = ProtoWriter::new();
    exp_b.write_sint32(1, 2);
    exp_b.write_bytes(2, &[1, 2, 3]); // packed varint bucket_counts!
    exp_b.write_varint(99, 1);

    let mut kv_pb = ProtoWriter::new();
    kv_pb.write_string(1, "k");
    let mut av_pb = ProtoWriter::new();
    av_pb.write_varint(99, 1); // unknown field in AnyValue
    kv_pb.write_bytes(2, &av_pb.into_bytes());
    kv_pb.write_varint(99, 1);
    let kv_bytes = kv_pb.into_bytes();

    let mut ex_pb = ProtoWriter::new();
    ex_pb.write_fixed64(2, 10);
    ex_pb.write_sfixed64(6, 42);
    ex_pb.write_varint(99, 1);
    let ex_bytes = ex_pb.into_bytes();

    let mut eh_dp = ProtoWriter::new();
    eh_dp.write_bytes(1, &kv_bytes);
    eh_dp.write_bytes(8, &exp_b.into_bytes());
    eh_dp.write_bytes(11, &ex_bytes);
    eh_dp.write_double(14, 0.01);
    eh_dp.write_varint(99, 1);
    let mut eh = ProtoWriter::new();
    eh.write_bytes(1, &eh_dp.into_bytes());
    eh.write_varint(2, 1);
    eh.write_varint(99, 1);

    let mut sum_dp = ProtoWriter::new();
    let mut qv_pb = ProtoWriter::new();
    qv_pb.write_double(1, 0.5);
    qv_pb.write_double(2, 1.0);
    qv_pb.write_varint(99, 1);
    sum_dp.write_bytes(6, &qv_pb.into_bytes());
    sum_dp.write_bytes(7, &kv_bytes);
    sum_dp.write_varint(99, 1);
    let mut summ = ProtoWriter::new();
    summ.write_bytes(1, &sum_dp.into_bytes());
    summ.write_varint(99, 1);

    let mut h_dp = ProtoWriter::new();
    h_dp.write_bytes(9, &kv_bytes);
    let mut h_m = ProtoWriter::new();
    h_m.write_bytes(1, &h_dp.into_bytes());

    let mut num_dp = ProtoWriter::new();
    num_dp.write_bytes(7, &kv_bytes);
    num_dp.write_varint(99, 1);
    let num_dp_bytes = num_dp.into_bytes();
    let mut g_m = ProtoWriter::new();
    g_m.write_bytes(1, &num_dp_bytes);
    g_m.write_varint(99, 1);

    let mut s_m = ProtoWriter::new();
    s_m.write_bytes(1, &num_dp_bytes);
    s_m.write_varint(99, 1);

    let mut sm_pb = ProtoWriter::new();
    for (field, bytes) in [
        (5, g_m.into_bytes()),
        (7, s_m.into_bytes()),
        (9, h_m.into_bytes()),
        (10, eh.into_bytes()),
        (11, summ.into_bytes()),
    ] {
        let mut m = ProtoWriter::new();
        m.write_string(1, "m");
        m.write_bytes(field, &bytes);
        sm_pb.write_bytes(2, &m.into_bytes());
    }
    sm_pb.write_string(3, "sm-schema");
    let mut rm_pb = ProtoWriter::new();
    rm_pb.write_bytes(2, &sm_pb.into_bytes());
    rm_pb.write_string(3, "rm-schema");
    let mut m_req = ProtoWriter::new();
    m_req.write_bytes(1, &rm_pb.into_bytes());
    let dec_m = decode_metrics_protobuf(&m_req.into_bytes())?;
    assert_eq!(dec_m.resource_metrics[0].scope_metrics[0].metrics.len(), 5);

    // 4. JSON decoders: non-object root, non-object elements in arrays, stringified enum fallbacks
    assert!(decode_logs_json(b"[]").is_err());
    assert!(decode_traces_json(b"[]").is_err());
    assert!(decode_metrics_json(b"[]").is_err());
    assert!(decode_profiles_json(b"[]").is_err());

    let weird_logs = json!({
        "resourceLogs": [123, {
            "scopeLogs": [456, {
                "logRecords": [789, {
                    "severityNumber": "17",
                    "severityText": "",
                    "timeUnixNano": 100
                }]
            }]
        }]
    });
    assert_eq!(
        decode_logs_json(&serde_json::to_vec(&weird_logs)?)?
            .resource_logs
            .len(),
        1
    );

    let weird_traces = json!({
        "resourceSpans": [123, {
            "scopeSpans": [456, {
                "spans": [789, {
                    "kind": "2",
                    "status": { "code": "1" },
                    "events": [{ "name": "e", "timeUnixNano": 5 }],
                    "links": [{ "traceId": "aa".repeat(16) }]
                }]
            }]
        }]
    });
    assert_eq!(
        decode_traces_json(&serde_json::to_vec(&weird_traces)?)?
            .resource_spans
            .len(),
        1
    );

    let weird_metrics = json!({
        "resourceMetrics": [123, {
            "scopeMetrics": [456, {
                "metrics": [789, {
                    "name": "d",
                    "sum": {
                        "aggregationTemporality": "AGGREGATION_TEMPORALITY_DELTA",
                        "dataPoints": [{ "timeUnixNano": 10, "asDouble": "3.5" }]
                    }
                }, {
                    "name": "u",
                    "sum": {
                        "aggregationTemporality": "2",
                        "dataPoints": [{ "timeUnixNano": 10, "asInt": 5 }]
                    }
                }]
            }]
        }]
    });
    assert_eq!(
        decode_metrics_json(&serde_json::to_vec(&weird_metrics)?)?
            .resource_metrics
            .len(),
        1
    );

    let weird_profs = json!({
        "resourceProfiles": [123, {
            "scopeProfiles": [456, {
                "profiles": [789, {
                    "samples": [{ "stackIndex": 0, "values": [1] }]
                }]
            }]
        }]
    });
    assert_eq!(
        decode_profiles_json(&serde_json::to_vec(&weird_profs)?)?
            .resource_profiles
            .len(),
        1
    );

    // Invalid wire type in packed profile stack returns error
    let mut bad_stack = ProtoWriter::new();
    bad_stack.write_fixed32(1, 42); // wt 5 invalid for repeated i32
    let mut bad_dict = ProtoWriter::new();
    bad_dict.write_bytes(7, &bad_stack.into_bytes());
    let mut bad_preq = ProtoWriter::new();
    bad_preq.write_bytes(2, &bad_dict.into_bytes());
    assert!(decode_profiles_protobuf(&bad_preq.into_bytes()).is_err());

    Ok(())
}

#[test]
fn otlp_codec_profile_protobuf_unknown_fields_and_missing_function_fallback() -> TestResult {
    // 1. Profile protobuf with unknown fields inside Function, Link, KVUnit, ResourceProfiles, ScopeProfiles, ValueType, Profile, Line
    let mut ln = ProtoWriter::new();
    ln.write_varint(1, 99); // out-of-bounds function_index -> falls back to 0x{:x} address!
    ln.write_varint(2, 10);
    ln.write_varint(3, 1);
    ln.write_varint(99, 1);
    let mut loc = ProtoWriter::new();
    loc.write_varint(2, 0xdead);
    loc.write_bytes(3, &ln.into_bytes());
    let mut fn_pb = ProtoWriter::new();
    fn_pb.write_varint(1, 0);
    fn_pb.write_varint(99, 1);
    let mut lk_pb = ProtoWriter::new();
    lk_pb.write_bytes(1, &[0x11; 16]);
    lk_pb.write_bytes(2, &[0x22; 8]);
    lk_pb.write_varint(99, 1);
    let mut kv_pb = ProtoWriter::new();
    kv_pb.write_varint(1, 0);
    kv_pb.write_varint(99, 1);
    let mut st_pb = ProtoWriter::new();
    st_pb.write_varint(1, 0);
    let mut dict_pb = ProtoWriter::new();
    dict_pb.write_bytes(2, &loc.into_bytes());
    dict_pb.write_bytes(3, &fn_pb.into_bytes());
    dict_pb.write_bytes(4, &lk_pb.into_bytes());
    dict_pb.write_bytes(6, &kv_pb.into_bytes());
    dict_pb.write_bytes(7, &st_pb.into_bytes());

    let mut vt_pb = ProtoWriter::new();
    vt_pb.write_varint(1, 0);
    vt_pb.write_varint(99, 1);
    let mut samp_pb = ProtoWriter::new();
    samp_pb.write_varint(1, 0);
    samp_pb.write_varint(2, 0);
    let mut prof_pb = ProtoWriter::new();
    prof_pb.write_bytes(1, &vt_pb.into_bytes());
    prof_pb.write_bytes(2, &samp_pb.into_bytes());
    prof_pb.write_varint(8, 2); // dropped_attributes_count
    prof_pb.write_varint(11, 0); // attribute_indices
    let mut sc_pb = ProtoWriter::new();
    sc_pb.write_string(1, "p-scope");
    let mut sp_pb = ProtoWriter::new();
    sp_pb.write_bytes(1, &sc_pb.into_bytes());
    sp_pb.write_bytes(2, &prof_pb.into_bytes());
    sp_pb.write_string(3, "sp-schema");
    let mut rp_pb = ProtoWriter::new();
    rp_pb.write_bytes(2, &sp_pb.into_bytes());
    rp_pb.write_string(3, "rp-schema");
    let mut req_pb = ProtoWriter::new();
    req_pb.write_bytes(1, &rp_pb.into_bytes());
    req_pb.write_bytes(2, &dict_pb.into_bytes());

    let dec = decode_profiles_protobuf(&req_pb.into_bytes())?;
    assert_eq!(dec.resource_profiles[0].schema_url, "rp-schema");
    assert_eq!(
        dec.resource_profiles[0].scope_profiles[0].schema_url,
        "sp-schema"
    );
    assert_eq!(
        dec.resource_profiles[0].scope_profiles[0].profiles[0].dropped_attributes_count,
        2
    );
    let ctx = sample_ctx();
    let (_, samps, _) = profile_to_rows(
        &dec.resource_profiles[0].scope_profiles[0].profiles[0],
        &dec.dictionary,
        None,
        None,
        &ctx,
    );
    assert_eq!(samps[0].stacktrace[0], "<unknown>");

    // 2. Unknown fields inside OtlpResource, AnyValue::Array, AnyValue::KvList, KeyValue
    let mut arr_pb = ProtoWriter::new();
    arr_pb.write_varint(99, 1);
    let mut kvl_pb = ProtoWriter::new();
    kvl_pb.write_varint(99, 1);
    let mut av1 = ProtoWriter::new();
    av1.write_bytes(5, &arr_pb.into_bytes());
    let mut av2 = ProtoWriter::new();
    av2.write_bytes(6, &kvl_pb.into_bytes());
    let mut kv1 = ProtoWriter::new();
    kv1.write_string(1, "a");
    kv1.write_bytes(2, &av1.into_bytes());
    let mut kv2 = ProtoWriter::new();
    kv2.write_string(1, "b");
    kv2.write_bytes(2, &av2.into_bytes());
    let mut res_pb = ProtoWriter::new();
    res_pb.write_bytes(1, &kv1.into_bytes());
    res_pb.write_bytes(1, &kv2.into_bytes());
    res_pb.write_varint(99, 1);
    let mut rl_pb = ProtoWriter::new();
    rl_pb.write_bytes(1, &res_pb.into_bytes());
    let mut lreq = ProtoWriter::new();
    lreq.write_bytes(1, &rl_pb.into_bytes());
    assert_eq!(
        decode_logs_protobuf(&lreq.into_bytes())?
            .resource_logs
            .len(),
        1
    );

    // 3. encode_logs_protobuf with scope attributes + encode_traces_protobuf with parent_span_id +
    //    encode_metrics_protobuf with negative_offset & sum=None & Exemplar Int +
    //    encode_profiles_protobuf with scope & link_index > 0
    let rich_l = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: None,
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "s".into(),
                    version: "1".into(),
                    attributes: vec![KeyValue {
                        key: "sk".into(),
                        value: AnyValue::String("sv".into()),
                    }],
                    dropped_attributes_count: 0,
                }),
                log_records: vec![OtlpLogRecord::default()],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    assert_eq!(
        decode_logs_protobuf(&encode_logs_protobuf(&rich_l))?
            .resource_logs
            .len(),
        1
    );

    let rich_t = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: None,
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    parent_span_id: "cc".repeat(8),
                    status_code: 0,
                    status_message: "only-msg".into(),
                    ..OtlpSpan::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let dec_rt = decode_traces_protobuf(&encode_traces_protobuf(&rich_t))?;
    assert_eq!(
        dec_rt.resource_spans[0].scope_spans[0].spans[0].parent_span_id,
        "cc".repeat(8)
    );

    // OtlpResource + InstrumentationScope + Exemplar trace_id without span_id + extract_session_id
    let ex_no_span = [OtlpExemplar {
        filtered_attributes: vec![],
        time_unix_nano: 1,
        value: None,
        span_id: String::new(),
        trace_id: "aa".repeat(16),
    }];
    assert_eq!(
        extract_exemplar_ids(&ex_no_span),
        (Some("aa".repeat(16)), None)
    );
    assert_eq!(extract_session_id(&BTreeMap::new()), "");

    // Zero tag wire error in ProtoReader
    assert!(ProtoReader::new(&[0x00]).next_tag().is_err());

    Ok(())
}

#[test]
fn otlp_codec_empty_json_objects_and_metric_profile_optional_branches() -> TestResult {
    // 1. Empty JSON objects exercise absent-array paths in all 4 JSON decoders
    assert!(decode_logs_json(b"{}")?.resource_logs.is_empty());
    assert!(decode_traces_json(b"{}")?.resource_spans.is_empty());
    assert!(decode_metrics_json(b"{}")?.resource_metrics.is_empty());
    assert!(decode_profiles_json(b"{}")?.resource_profiles.is_empty());

    // Partial nested objects (empty scope/record arrays)
    let partial_l = json!({"resourceLogs": [{"scopeLogs": [{}]}]});
    assert_eq!(
        decode_logs_json(&serde_json::to_vec(&partial_l)?)?
            .resource_logs
            .len(),
        1
    );
    let partial_t = json!({"resourceSpans": [{"scopeSpans": [{"spans": [{"kind": null, "status": {"code": null}}]}]}]});
    assert_eq!(
        decode_traces_json(&serde_json::to_vec(&partial_t)?)?
            .resource_spans
            .len(),
        1
    );
    let partial_m =
        json!({"resourceMetrics": [{"scopeMetrics": [{"metrics": [{"name": "no-data"}]}]}]});
    let dm = decode_metrics_json(&serde_json::to_vec(&partial_m)?)?;
    assert_eq!(
        dm.resource_metrics[0].scope_metrics[0].metrics[0].data,
        OtlpMetricData::Empty
    );
    let partial_p = json!({"resourceProfiles": [{"scopeProfiles": [{}]}]});
    assert_eq!(
        decode_profiles_json(&serde_json::to_vec(&partial_p)?)?
            .resource_profiles
            .len(),
        1
    );

    // 2. encode_metrics_protobuf with OtlpMetricData::Empty + encode_profiles_protobuf with scope & link_index > 0
    let _ = encode_metrics_protobuf(&dm);
    let prof_req = OtlpProfilesRequest {
        resource_profiles: vec![ResourceProfiles {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("p".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_profiles: vec![ScopeProfiles {
                scope: Some(InstrumentationScope {
                    name: "sc".into(),
                    version: "1".into(),
                    attributes: vec![],
                    dropped_attributes_count: 0,
                }),
                profiles: vec![OtlpProfile {
                    samples: vec![OtlpProfileSample {
                        stack_index: 0,
                        attribute_indices: vec![0],
                        link_index: 1,
                        values: vec![1],
                        timestamps_unix_nano: vec![],
                    }],
                    attribute_indices: vec![0],
                    ..OtlpProfile::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
        dictionary: ProfilesDictionary {
            string_table: vec![String::new()], // index 0 is empty key string!
            attribute_table: vec![ProfileKeyValueAndUnit {
                key_strindex: 0,
                value: None,
                unit_strindex: 0,
            }],
            link_table: vec![
                ProfileLink::default(),
                ProfileLink {
                    trace_id: "aa".repeat(16),
                    span_id: "bb".repeat(8),
                },
            ],
            ..ProfilesDictionary::default()
        },
    };
    let pb = encode_profiles_protobuf(&prof_req);
    let dec = decode_profiles_protobuf(&pb)?;
    let ctx = sample_ctx();
    let (p_row, _, _) = profile_to_rows(
        &dec.resource_profiles[0].scope_profiles[0].profiles[0],
        &dec.dictionary,
        dec.resource_profiles[0].resource.as_ref(),
        dec.resource_profiles[0].scope_profiles[0].scope.as_ref(),
        &ctx,
    );
    assert_eq!(
        p_row.trace_id.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );

    Ok(())
}

#[test]
fn ids_read_as_nodes_convert_otlp_id_to_hex_reads_them() -> TestResult {
    // Text.convertOtlpIdToHex, run in Node on each: a 16- or 32-character
    // hex id is lowercased (zeros too), other base64 is decoded, and any
    // other text is kept as it came.
    for (wire, stored) in [
        ("", ""),
        ("0000000000000000", "0000000000000000"),
        ("ABCDEF0123456789", "abcdef0123456789"),
        ("AAAAAAAAAAA=", "0000000000000000"),
        ("Q0RFRg==", "43444546"),
        ("AB==", "00"),
        ("abcdef12", "69b71d79fd76"),
        ("NotHex", "NotHex"),
        (" 0123456789abcdef", " 0123456789abcdef"),
    ] {
        let body = json!({
            "resourceSpans": [{
                "scopeSpans": [{
                    "spans": [{ "traceId": wire, "spanId": "0102030405060708", "name": "op" }]
                }]
            }]
        });
        let decoded = decode_traces_json(&serde_json::to_vec(&body)?)?;
        assert_eq!(
            decoded.resource_spans[0].scope_spans[0].spans[0].trace_id, stored,
            "{wire:?}"
        );
    }

    // Off the protobuf wire an all-zero parent id is zeros, as protobufjs'
    // base64 of it becomes in Node, so the span is no root there either.
    let mut span_pb = ProtoWriter::new();
    span_pb.write_bytes(1, &[0xaa; 16]);
    span_pb.write_bytes(2, &[0xbb; 8]);
    span_pb.write_bytes(4, &[0; 8]);
    span_pb.write_string(5, "op");
    let mut scope_spans = ProtoWriter::new();
    scope_spans.write_bytes(2, &span_pb.into_bytes());
    let mut resource_spans = ProtoWriter::new();
    resource_spans.write_bytes(2, &scope_spans.into_bytes());
    let mut request = ProtoWriter::new();
    request.write_bytes(1, &resource_spans.into_bytes());
    let decoded = decode_traces_protobuf(&request.into_bytes())?;
    let span = &decoded.resource_spans[0].scope_spans[0].spans[0];
    assert_eq!(span.parent_span_id, "0000000000000000");
    let row = span_to_row(span, None, None, &sample_ctx());
    assert!(!row.is_root_span);
    Ok(())
}

/// The texts of `rows` that a table is ordered by, or is found by: the names and the ids.
fn key_texts_of_rows_with(text: &str) -> Vec<(&'static str, String)> {
    let ctx = sample_ctx();
    let id = |of: &'static str, id: Option<String>| (of, id.unwrap_or_default());
    let log = OtlpLogRecord {
        trace_id: text.to_string(),
        span_id: text.to_string(),
        ..OtlpLogRecord::default()
    };
    let log = log_record_to_row(&log, None, None, &ctx);
    let span = OtlpSpan {
        trace_id: text.to_string(),
        span_id: text.to_string(),
        parent_span_id: text.to_string(),
        links: vec![OtlpSpanLink {
            trace_id: text.to_string(),
            span_id: text.to_string(),
            ..OtlpSpanLink::default()
        }],
        ..OtlpSpan::default()
    };
    let span = span_to_row(&span, None, None, &ctx);
    let of_link = |key: &str| span.links[0][key].as_str().map(str::to_string);
    let mut texts = vec![
        id("a log's trace", log.trace_id),
        id("a log's span", log.span_id),
        id("a linked trace", of_link("traceId")),
        id("a linked span", of_link("spanId")),
        id("a span's trace", Some(span.trace_id)),
        id("a span", Some(span.span_id)),
        id("a span's parent", span.parent_span_id),
    ];
    let exemplars = vec![OtlpExemplar {
        trace_id: text.to_string(),
        span_id: text.to_string(),
        ..OtlpExemplar::default()
    }];
    let point = NumberDataPoint {
        exemplars: exemplars.clone(),
        ..NumberDataPoint::default()
    };
    let of_every_kind = [
        OtlpMetricData::Gauge(vec![point.clone()]),
        OtlpMetricData::Sum {
            data_points: vec![point],
            aggregation_temporality: 2,
            is_monotonic: true,
        },
        OtlpMetricData::Histogram {
            data_points: vec![HistogramDataPoint {
                exemplars: exemplars.clone(),
                ..HistogramDataPoint::default()
            }],
            aggregation_temporality: 2,
        },
        OtlpMetricData::ExponentialHistogram {
            data_points: vec![ExponentialHistogramDataPoint {
                exemplars,
                ..ExponentialHistogramDataPoint::default()
            }],
            aggregation_temporality: 2,
        },
        OtlpMetricData::Summary(vec![SummaryDataPoint::default()]),
    ];
    for data in of_every_kind {
        let metric = OtlpMetric {
            name: text.to_string(),
            data,
            ..OtlpMetric::default()
        };
        for row in metric_to_rows(&metric, None, None, &ctx) {
            texts.push(id("a metric's name", Some(row.name)));
            // A summary has no exemplars.
            if let (Some(trace), Some(span)) = (row.trace_id, row.span_id) {
                texts.push(id("a point's trace", Some(trace)));
                texts.push(id("a point's span", Some(span)));
            }
        }
    }
    let dict = ProfilesDictionary {
        string_table: vec![String::new(), text.to_string(), "trace_id".to_string()],
        link_table: vec![
            ProfileLink::default(),
            ProfileLink {
                trace_id: text.to_string(),
                span_id: text.to_string(),
            },
        ],
        attribute_table: vec![ProfileKeyValueAndUnit {
            key_strindex: 2,
            value: Some(AnyValue::String(text.to_string())),
            ..ProfileKeyValueAndUnit::default()
        }],
        ..ProfilesDictionary::default()
    };
    let of_a_type = |profile: OtlpProfile| OtlpProfile {
        profile_id: text.to_string(),
        sample_type: Some(ProfileValueType {
            type_strindex: 1,
            ..ProfileValueType::default()
        }),
        ..profile
    };
    let linked = of_a_type(OtlpProfile {
        samples: vec![OtlpProfileSample {
            link_index: 1,
            ..OtlpProfileSample::default()
        }],
        ..OtlpProfile::default()
    });
    let labelled = of_a_type(OtlpProfile {
        samples: vec![OtlpProfileSample {
            attribute_indices: vec![0],
            ..OtlpProfileSample::default()
        }],
        ..OtlpProfile::default()
    });
    for profile in [linked, labelled] {
        let (row, samples, _) = profile_to_rows(&profile, &dict, None, None, &ctx);
        texts.extend([
            id("a profile", Some(row.profile_id)),
            id("a profile's type", Some(row.profile_type)),
            id("a profile's trace", row.trace_id),
        ]);
        for sample in samples {
            texts.extend([
                id("a sample's profile", Some(sample.profile_id)),
                id("a sample's type", Some(sample.profile_type)),
                id("a sample's trace", sample.trace_id),
            ]);
        }
    }
    texts
}

/// ClickHouse keeps the texts of a table's key as they are, in the memory of all who read it. So
/// no sender says how long they are. A name or an id of up to 512 characters stays as it was sent.
#[test]
fn a_name_and_an_id_are_stored_up_to_512_characters_long() {
    let long = "é".repeat(512);
    for sent in [
        "a".repeat(512),
        long.clone(),
        format!("{long}!"),
        long.repeat(200),
    ] {
        let stored = key_texts_of_rows_with(&sent);
        assert_eq!(stored.len(), 7 + 5 + 4 * 2 + 2 * 6, "{stored:?}");
        let expected: String = sent.chars().take(512).collect();
        for (of, text) in stored {
            assert!(
                text == expected,
                "{of}: {} of {} characters",
                text.chars().count(),
                sent.chars().count()
            );
        }
    }
}

#[test]
fn encoders_write_what_decoders_read_back_for_the_rarer_fields() -> TestResult {
    let kv = |k: &str| KeyValue {
        key: k.to_string(),
        value: AnyValue::String(format!("{k}-v")),
    };
    let exemplar = OtlpExemplar {
        time_unix_nano: 7,
        value: Some(NumberValue::Int(3)),
        ..Default::default()
    };

    // A span status code with no message.
    let traces = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            scope_spans: vec![ScopeSpans {
                spans: vec![OtlpSpan {
                    name: "s".to_string(),
                    status_code: 2,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    assert_eq!(
        decode_traces_protobuf(&encode_traces_protobuf(&traces))?,
        traces
    );

    // A scope, data-point attributes of every point type, a sum with no
    // temporality, and exponential-histogram exemplars.
    let metric = |name: &str, data: OtlpMetricData| OtlpMetric {
        name: name.to_string(),
        data,
        ..Default::default()
    };
    let metrics = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "meter".to_string(),
                    ..Default::default()
                }),
                metrics: vec![
                    metric(
                        "gauge",
                        OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![kv("g")],
                            value: Some(NumberValue::Double(1.5)),
                            ..Default::default()
                        }]),
                    ),
                    metric(
                        "sum",
                        OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                value: Some(NumberValue::Int(4)),
                                ..Default::default()
                            }],
                            aggregation_temporality: 0,
                            is_monotonic: false,
                        },
                    ),
                    metric(
                        "histogram",
                        OtlpMetricData::Histogram {
                            data_points: vec![HistogramDataPoint {
                                attributes: vec![kv("h")],
                                count: 1,
                                ..Default::default()
                            }],
                            aggregation_temporality: 2,
                        },
                    ),
                    metric(
                        "exponential",
                        OtlpMetricData::ExponentialHistogram {
                            data_points: vec![ExponentialHistogramDataPoint {
                                attributes: vec![kv("e")],
                                count: 1,
                                exemplars: vec![exemplar],
                                ..Default::default()
                            }],
                            aggregation_temporality: 1,
                        },
                    ),
                    metric(
                        "summary",
                        OtlpMetricData::Summary(vec![SummaryDataPoint {
                            attributes: vec![kv("s")],
                            count: 1,
                            ..Default::default()
                        }]),
                    ),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    assert_eq!(
        decode_metrics_protobuf(&encode_metrics_protobuf(&metrics))?,
        metrics
    );

    // A mapping at address zero, and a request with no dictionary at all.
    let profiles = OtlpProfilesRequest {
        dictionary: ProfilesDictionary {
            mapping_table: vec![ProfileMapping {
                file_offset: 16,
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        decode_profiles_protobuf(&encode_profiles_protobuf(&profiles))?,
        profiles
    );
    let bare = OtlpProfilesRequest::default();
    assert!(encode_profiles_protobuf(&bare).is_empty());
    Ok(())
}

#[test]
fn json_decoders_skip_what_they_cannot_read_and_fill_defaults() -> TestResult {
    // Entries without the list below them, and an attribute that is no
    // key-value object.
    let logs = decode_logs_json(
        br#"{"resourceLogs":[{},{"scopeLogs":[{"logRecords":[{"attributes":[1,{"key":"k","value":{"stringValue":"v"}}]}]}]}]}"#,
    )?;
    assert!(logs.resource_logs[0].scope_logs.is_empty());
    let attributes = &logs.resource_logs[1].scope_logs[0].log_records[0].attributes;
    assert_eq!(
        attributes,
        &vec![KeyValue {
            key: "k".to_string(),
            value: AnyValue::String("v".to_string()),
        }]
    );

    let traces = decode_traces_json(
        br#"{"resourceSpans":[{},{"scopeSpans":[{},{"spans":[{"status":{"code":2}}]}]}]}"#,
    )?;
    assert!(traces.resource_spans[0].scope_spans.is_empty());
    assert!(traces.resource_spans[1].scope_spans[0].spans.is_empty());
    assert_eq!(
        traces.resource_spans[1].scope_spans[1].spans[0].status_code,
        2
    );

    // A sum with no temporality reads as unspecified; exemplars read
    // asDouble, and an asInt past int64 or with a fraction as a double.
    let metrics = decode_metrics_json(
        br#"{"resourceMetrics":[{},{"scopeMetrics":[{},{"metrics":[{"name":"m","sum":{"dataPoints":[{"asInt":"5","exemplars":[{"asDouble":1.5},{"asInt":18446744073709551615},{"asInt":1.5}]}]}}]}]}]}"#,
    )?;
    assert!(metrics.resource_metrics[0].scope_metrics.is_empty());
    assert!(metrics.resource_metrics[1].scope_metrics[0]
        .metrics
        .is_empty());
    let OtlpMetricData::Sum {
        data_points,
        aggregation_temporality,
        ..
    } = &metrics.resource_metrics[1].scope_metrics[1].metrics[0].data
    else {
        return Err("expected a sum".into());
    };
    assert_eq!(*aggregation_temporality, 0);
    let values: Vec<Option<NumberValue>> =
        data_points[0].exemplars.iter().map(|e| e.value).collect();
    assert_eq!(
        values,
        [
            Some(NumberValue::Double(1.5)),
            Some(NumberValue::Double(18_446_744_073_709_551_615.0)),
            Some(NumberValue::Double(1.5))
        ]
    );

    let profiles = decode_profiles_json(br#"{"dictionary":{},"resourceProfiles":[{}]}"#)?;
    assert!(profiles.dictionary.string_table.is_empty());
    assert!(profiles.resource_profiles[0].scope_profiles.is_empty());

    // A scope with a version and no name; a blank session id; an exemplar
    // with no trace id before one with a trace id but no span id.
    let scope = InstrumentationScope {
        version: "1.2".to_string(),
        ..Default::default()
    };
    let flat = flatten_attributes(None, Some(&scope), &[]);
    assert_eq!(flat.get("scope.version").map(String::as_str), Some("1.2"));
    assert!(!flat.contains_key("scope.name"));
    let session: BTreeMap<String, String> = [
        ("session.id".to_string(), "  ".to_string()),
        ("resource.session.id".to_string(), " s-1 ".to_string()),
    ]
    .into_iter()
    .collect();
    assert_eq!(extract_session_id(&session), "s-1");
    let exemplars = [
        OtlpExemplar::default(),
        OtlpExemplar {
            trace_id: "ab".repeat(16),
            ..Default::default()
        },
    ];
    assert_eq!(
        extract_exemplar_ids(&exemplars),
        (Some("ab".repeat(16)), None)
    );
    Ok(())
}

#[test]
fn a_profile_that_names_no_type_is_no_cpu_time() {
    let dict = ProfilesDictionary {
        string_table: vec![String::new()],
        ..Default::default()
    };
    for sample_type in [None, Some(ProfileValueType::default())] {
        let profile = OtlpProfile {
            sample_type,
            ..Default::default()
        };
        let (row, _, _) = profile_to_rows(&profile, &dict, None, None, &sample_ctx());
        assert_eq!([row.profile_type, row.unit], ["unknown", "unknown"]);
    }
}

#[test]
fn profile_rows_skip_indexes_past_the_dictionary() {
    let dict = ProfilesDictionary {
        string_table: vec![String::new(), "key".to_string()],
        stack_table: vec![ProfileStack {
            location_indices: vec![99],
        }],
        ..Default::default()
    };
    let prof = OtlpProfile {
        attribute_indices: vec![99],
        samples: vec![OtlpProfileSample {
            stack_index: 0,
            attribute_indices: vec![99],
            values: vec![1],
            ..Default::default()
        }],
        ..Default::default()
    };
    let (row, samples, _) = profile_to_rows(&prof, &dict, None, None, &sample_ctx());
    assert!(row.attributes.is_empty());
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].stacktrace, vec!["<unknown>".to_string()]);
    assert_eq!(samples[0].frame_types, vec!["unknown".to_string()]);
    assert!(samples[0].labels.is_empty());
}

fn push_varint(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let low = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

fn varint_len(value: usize) -> usize {
    let mut len = 1;
    let mut rest = value >> 7;
    while rest > 0 {
        len += 1;
        rest >>= 7;
    }
    len
}

/// A length-delimited protobuf field `tag` holding `payload`.
fn length_delimited(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    push_varint(payload.len(), &mut out);
    out.extend_from_slice(payload);
    out
}

/// An `AnyValue` holding `levels` arrays, each inside the last, around a string.
/// Written from the outside in, so a deep one costs no more than its bytes.
fn nested_arrays(levels: usize) -> Vec<u8> {
    const LEAF: [u8; 3] = [0x0a, 0x01, b'x'];
    let mut value_lens = vec![LEAF.len()];
    let mut array_lens = Vec::with_capacity(levels);
    for level in 0..levels {
        let inner = value_lens[level];
        let array = 1 + varint_len(inner) + inner;
        array_lens.push(array);
        value_lens.push(1 + varint_len(array) + array);
    }
    let mut out = Vec::with_capacity(value_lens[levels]);
    for level in (0..levels).rev() {
        out.push(0x2a);
        push_varint(array_lens[level], &mut out);
        out.push(0x0a);
        push_varint(value_lens[level], &mut out);
    }
    out.extend_from_slice(&LEAF);
    out
}

/// An `ExportLogsServiceRequest` of one record whose body is `body`.
fn logs_request_with_body(body: &[u8]) -> Vec<u8> {
    let record = length_delimited(0x2a, body);
    let scope_logs = length_delimited(0x12, &record);
    let resource_logs = length_delimited(0x12, &scope_logs);
    length_delimited(0x0a, &resource_logs)
}

fn array_depth(value: &AnyValue) -> usize {
    let mut depth = 0;
    let mut current = value;
    while let AnyValue::Array(items) = current {
        let Some(first) = items.first() else { break };
        depth += 1;
        current = first;
    }
    depth
}

#[test]
fn values_nested_past_what_protobufjs_reads_are_refused_not_followed(
) -> Result<(), Box<dyn std::error::Error>> {
    // Deep enough to exhaust any thread's stack if each level were followed.
    let refused = decode_logs_protobuf(&logs_request_with_body(&nested_arrays(200_000)));
    assert!(matches!(refused, Err(CodecError::TooDeep)), "{refused:?}");
    assert_eq!(
        CodecError::TooDeep.to_string(),
        "maximum nesting depth exceeded"
    );
    assert!(matches!(
        decode_logs_protobuf(&logs_request_with_body(&nested_arrays(51))),
        Err(CodecError::TooDeep)
    ));

    // As deep as protobufjs reads a log body's arrays (its limit, 100, counts
    // the four messages around the body too): read whole.
    let read = decode_logs_protobuf(&logs_request_with_body(&nested_arrays(48)))?;
    let body = read
        .resource_logs
        .first()
        .and_then(|r| r.scope_logs.first())
        .and_then(|s| s.log_records.first())
        .and_then(|l| l.body.as_ref())
        .ok_or("the record keeps its body")?;
    assert_eq!(array_depth(body), 48);
    Ok(())
}

#[test]
fn a4_t4_10_profile_values_frame_types_hash_separator_lines_and_correlation(
) -> Result<(), Box<dyn std::error::Error>> {
    let dict = ProfilesDictionary {
        string_table: vec![
            String::new(),               // 0
            "cpu".into(),                // 1
            "nanoseconds".into(),        // 2
            "handleRequest".into(),      // 3
            "server.rs".into(),          // 4
            "profile.frame.type".into(), // 5
            "go".into(),                 // 6
            "trace_id".into(),           // 7
            "span_id".into(),            // 8
            "resource.trace.id".into(),  // 9
        ],
        attribute_table: vec![
            ProfileKeyValueAndUnit::default(), // 0: sentinel
            ProfileKeyValueAndUnit {
                key_strindex: 5,
                value: Some(AnyValue::String("go".into())),
                unit_strindex: 0,
            },
            ProfileKeyValueAndUnit {
                key_strindex: 7,
                value: Some(AnyValue::String("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into())),
                unit_strindex: 0,
            },
            ProfileKeyValueAndUnit {
                key_strindex: 8,
                value: Some(AnyValue::String("bbbbbbbbbbbbbbbb".into())),
                unit_strindex: 0,
            },
            ProfileKeyValueAndUnit {
                key_strindex: 9,
                value: Some(AnyValue::String("cccccccccccccccccccccccccccccccc".into())),
                unit_strindex: 0,
            },
        ],
        function_table: vec![
            ProfileFunction::default(), // 0: empty name -> "<unknown>"
            ProfileFunction {
                name_strindex: 3,
                system_name_strindex: 0,
                filename_strindex: 4,
                start_line: 10,
            },
        ],
        location_table: vec![
            // 0: line == 0 omits `:0`, carries explicit `profile.frame.type = "go"`
            ProfileLocation {
                mapping_index: 0,
                address: 0,
                lines: vec![ProfileLine {
                    function_index: 1,
                    line: 0,
                    column: 0,
                }],
                attribute_indices: vec![1],
            },
            // 1: empty lines with address == 0 still emits "0x0" and defaults frame_type to "unknown"
            ProfileLocation {
                mapping_index: 0,
                address: 0,
                lines: vec![],
                attribute_indices: vec![],
            },
            // 2: positive line emits ":42" and empty function name emits "<unknown>"
            ProfileLocation {
                mapping_index: 0,
                address: 0x1234,
                lines: vec![
                    ProfileLine {
                        function_index: 1,
                        line: 42,
                        column: 0,
                    },
                    ProfileLine {
                        function_index: 0,
                        line: 5,
                        column: 0,
                    },
                ],
                attribute_indices: vec![],
            },
        ],
        stack_table: vec![ProfileStack {
            location_indices: vec![0, 1, 2],
        }],
        link_table: vec![
            ProfileLink::default(), // 0: sentinel
            // 1: all-zero hex IDs must be rejected
            ProfileLink {
                trace_id: "00000000000000000000000000000000".into(),
                span_id: "0000000000000000".into(),
            },
        ],
        ..Default::default()
    };

    let prof = OtlpProfile {
        sample_type: Some(ProfileValueType {
            type_strindex: 1,
            unit_strindex: 2,
        }),
        samples: vec![
            // Empty values + 3 timestamps -> value == 3; all-zero link falls back to labels
            OtlpProfileSample {
                stack_index: 0,
                link_index: 1,
                attribute_indices: vec![2, 3],
                values: vec![],
                timestamps_unix_nano: vec![10, 20, 30],
            },
            // Empty values + empty timestamps -> value == 1
            OtlpProfileSample {
                stack_index: 0,
                link_index: 0,
                attribute_indices: vec![],
                values: vec![],
                timestamps_unix_nano: vec![],
            },
        ],
        ..Default::default()
    };

    let (p_row, s_rows, st_rows) = profile_to_rows(&prof, &dict, None, None, &sample_ctx());
    assert_eq!(s_rows.len(), 2);
    assert_eq!(s_rows[0].value, 3);
    assert_eq!(s_rows[1].value, 1);

    let expected_frames = vec![
        "handleRequest@server.rs".to_string(),
        "0x0".to_string(),
        "handleRequest@server.rs:42".to_string(),
        "<unknown>".to_string(),
    ];
    let expected_types = vec![
        "go".to_string(),
        "unknown".to_string(),
        "unknown".to_string(),
        "unknown".to_string(),
    ];
    let expected_hash = hex::encode(Sha256::digest(expected_frames.join("|").as_bytes()));
    assert_eq!(s_rows[0].stacktrace, expected_frames);
    assert_eq!(s_rows[0].frame_types, expected_types);
    assert_eq!(s_rows[0].stacktrace_hash, expected_hash);
    assert_eq!(st_rows.len(), 1);
    assert_eq!(st_rows[0].stacktrace_hash, expected_hash);

    // All-zero link rejected -> fell back to sample labels & propagated to profile
    assert_eq!(
        s_rows[0].trace_id.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(s_rows[0].span_id.as_deref(), Some("bbbbbbbbbbbbbbbb"));
    assert_eq!(
        p_row.trace_id.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(p_row.span_id.as_deref(), Some("bbbbbbbbbbbbbbbb"));

    // Profile-level fallback to profile attributes when no sample or link provides IDs
    let prof_attr_fallback = OtlpProfile {
        attribute_indices: vec![4],
        samples: vec![OtlpProfileSample {
            stack_index: 0,
            link_index: 1,
            values: vec![5],
            ..Default::default()
        }],
        ..Default::default()
    };
    let (p2, s2, _) = profile_to_rows(&prof_attr_fallback, &dict, None, None, &sample_ctx());
    assert_eq!(s2[0].trace_id, None);
    assert_eq!(
        p2.trace_id.as_deref(),
        Some("cccccccccccccccccccccccccccccccc")
    );
    Ok(())
}

#[test]
fn a4_t4_11_non_finite_floats_filtered_in_protobuf_and_json_metrics(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Direct protobuf/struct metric rows with NaN / +/-Inf across all point types
    let ctx = sample_ctx();
    let gauge = OtlpMetric {
        name: "g.nan".into(),
        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
            value: Some(NumberValue::Double(f64::NAN)),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let g_rows = metric_to_rows(&gauge, None, None, &ctx);
    assert_eq!(g_rows[0].value, None);

    let hist = OtlpMetric {
        name: "h.nonfinite".into(),
        data: OtlpMetricData::Histogram {
            aggregation_temporality: 2,
            data_points: vec![HistogramDataPoint {
                count: 3,
                sum: Some(f64::INFINITY),
                min: Some(f64::NEG_INFINITY),
                max: Some(f64::NAN),
                bucket_counts: vec![1, 2],
                explicit_bounds: vec![0.1, f64::NAN, f64::INFINITY, 1.0, f64::NEG_INFINITY],
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    let h_rows = metric_to_rows(&hist, None, None, &ctx);
    assert_eq!(h_rows[0].sum, None);
    assert_eq!(h_rows[0].value, None);
    assert_eq!(h_rows[0].min, None);
    assert_eq!(h_rows[0].max, None);
    assert_eq!(h_rows[0].explicit_bounds, vec![0.1, 1.0]);
    let h_json = serde_json::to_string(&h_rows[0])?;
    assert!(!h_json.contains("[0.1,null"));

    let summary = OtlpMetric {
        name: "s.nonfinite".into(),
        data: OtlpMetricData::Summary(vec![SummaryDataPoint {
            count: 4,
            sum: f64::NAN,
            quantile_values: vec![
                QuantileValue {
                    quantile: 0.5,
                    value: 10.0,
                },
                QuantileValue {
                    quantile: 0.9,
                    value: f64::NAN,
                },
                QuantileValue {
                    quantile: f64::INFINITY,
                    value: 20.0,
                },
                QuantileValue {
                    quantile: 0.99,
                    value: 42.0,
                },
            ],
            ..Default::default()
        }]),
        ..Default::default()
    };
    let s_rows = metric_to_rows(&summary, None, None, &ctx);
    assert_eq!(s_rows[0].sum, None);
    assert_eq!(s_rows[0].value, None);
    assert_eq!(s_rows[0].summary_quantiles, vec![0.5, 0.99]);
    assert_eq!(s_rows[0].summary_values, vec![10.0, 42.0]);

    // 2. OTLP/JSON with stringified "NaN"/"Infinity"/"-Infinity" AND proto3-elided zeros
    let payload = serde_json::json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [
                    {
                        "name": "json.hist",
                        "histogram": {
                            "dataPoints": [{
                                "count": "2",
                                "sum": "Infinity",
                                "min": "-Infinity",
                                "max": "NaN",
                                "bucketCounts": ["1", "1"],
                                "explicitBounds": [0.25, "NaN", "Infinity", 0.5]
                            }]
                        }
                    },
                    {
                        "name": "json.summary",
                        "summary": {
                            "dataPoints": [{
                                "count": "2",
                                "sum": "NaN",
                                "quantileValues": [
                                    { "quantile": 0.5, "value": "NaN" },
                                    { "quantile": 0.0 },
                                    { "quantile": 0.95, "value": 12.5 }
                                ]
                            }]
                        }
                    }
                ]
            }]
        }]
    });
    let decoded = decode_metrics_json(&serde_json::to_vec(&payload)?)?;
    let m0 = &decoded.resource_metrics[0].scope_metrics[0].metrics[0];
    let r0 = metric_to_rows(m0, None, None, &ctx);
    assert_eq!(r0[0].sum, None);
    assert_eq!(r0[0].min, None);
    assert_eq!(r0[0].max, None);
    assert_eq!(r0[0].explicit_bounds, vec![0.25, 0.5]);

    let m1 = &decoded.resource_metrics[0].scope_metrics[0].metrics[1];
    let r1 = metric_to_rows(m1, None, None, &ctx);
    assert_eq!(r1[0].sum, None);
    assert_eq!(r1[0].summary_quantiles, vec![0.0, 0.95]);
    assert_eq!(r1[0].summary_values, vec![0.0, 12.5]);
    Ok(())
}

/// A stale marker of a summary, as the Prometheus receiver sends one: no quantile has a value, and
/// each names a series that ended (#16854).
#[test]
fn a_summarys_stale_marker_keeps_its_quantiles_in_json_and_in_protobuf(
) -> Result<(), Box<dyn std::error::Error>> {
    let point = |flags: u32, values: [serde_json::Value; 3]| {
        let [half, most, all] = values;
        serde_json::json!({
            "flags": flags,
            "quantileValues": [
                { "quantile": 0.5, "value": half },
                { "quantile": 0.99, "value": most },
                { "quantile": 0.99, "value": all },
                { "quantile": "NaN", "value": 1 },
            ]
        })
    };
    let nan = || serde_json::json!("NaN");
    let payload = serde_json::json!({
        "resourceMetrics": [{ "scopeMetrics": [{ "metrics": [{
            "name": "rpc.duration",
            "summary": { "dataPoints": [
                point(1, [nan(), nan(), nan()]),
                point(1, [nan(), 2.into(), nan()]),
                point(0, [nan(), 2.into(), nan()]),
            ] }
        }] }] }]
    });
    let sent_as_json = decode_metrics_json(&serde_json::to_vec(&payload)?)?;
    let sent_as_protobuf = decode_metrics_protobuf(&encode_metrics_protobuf(&sent_as_json))?;
    for request in [sent_as_json, sent_as_protobuf] {
        let metric = &request.resource_metrics[0].scope_metrics[0].metrics[0];
        let stored: Vec<(Vec<f64>, Vec<f64>)> = metric_to_rows(metric, None, None, &sample_ctx())
            .into_iter()
            .map(|row| (row.summary_quantiles, row.summary_values))
            .collect();
        assert_eq!(
            stored,
            [
                (vec![0.5, 0.99], vec![]),
                (vec![0.99, 0.5], vec![]),
                (vec![0.99], vec![2.0]),
            ]
        );
    }
    Ok(())
}

/// A point that does not say when it was read was read when it arrived, in both of its times
/// (#16859).
#[test]
fn a_metric_point_without_a_time_is_stored_at_the_time_it_arrived(
) -> Result<(), Box<dyn std::error::Error>> {
    keep_fixed_times();
    let points = serde_json::json!([
        {},
        { "timeUnixNano": "0" },
        { "timeUnixNano": "1700000000000000001" },
    ]);
    let kinds = [
        "gauge",
        "sum",
        "histogram",
        "exponentialHistogram",
        "summary",
    ];
    let metrics: Vec<serde_json::Value> = kinds
        .iter()
        .map(|kind| serde_json::json!({ "name": kind, *kind: { "dataPoints": points } }))
        .collect();
    let payload = serde_json::json!({
        "resourceMetrics": [{ "scopeMetrics": [{ "metrics": metrics }] }]
    });
    let request = decode_metrics_json(&serde_json::to_vec(&payload)?)?;
    let ctx = sample_ctx();
    let arrived = (
        ctx.now.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        u64::try_from(ctx.now.timestamp_nanos_opt().ok_or("no time")?)?,
    );
    let read = (
        "2023-11-14 22:13:20.000000".to_string(),
        1_700_000_000_000_000_001,
    );
    for metric in &request.resource_metrics[0].scope_metrics[0].metrics {
        let stored: Vec<(String, u64)> = metric_to_rows(metric, None, None, &ctx)
            .into_iter()
            .map(|row| (row.time, row.time_unix_nano))
            .collect();
        assert_eq!(
            stored,
            [arrived.clone(), arrived.clone(), read.clone()],
            "{}",
            metric.name
        );
    }
    Ok(())
}

#[test]
fn a4_t4_15_otlp_json_parses_all_25_severity_number_enum_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("SEVERITY_NUMBER_UNSPECIFIED", 0),
        ("SEVERITY_NUMBER_TRACE", 1),
        ("SEVERITY_NUMBER_TRACE2", 2),
        ("SEVERITY_NUMBER_TRACE3", 3),
        ("SEVERITY_NUMBER_TRACE4", 4),
        ("SEVERITY_NUMBER_DEBUG", 5),
        ("SEVERITY_NUMBER_DEBUG2", 6),
        ("SEVERITY_NUMBER_DEBUG3", 7),
        ("SEVERITY_NUMBER_DEBUG4", 8),
        ("SEVERITY_NUMBER_INFO", 9),
        ("SEVERITY_NUMBER_INFO2", 10),
        ("SEVERITY_NUMBER_INFO3", 11),
        ("SEVERITY_NUMBER_INFO4", 12),
        ("SEVERITY_NUMBER_WARN", 13),
        ("SEVERITY_NUMBER_WARN2", 14),
        ("SEVERITY_NUMBER_WARN3", 15),
        ("SEVERITY_NUMBER_WARN4", 16),
        ("SEVERITY_NUMBER_ERROR", 17),
        ("SEVERITY_NUMBER_ERROR2", 18),
        ("SEVERITY_NUMBER_ERROR3", 19),
        ("SEVERITY_NUMBER_ERROR4", 20),
        ("SEVERITY_NUMBER_FATAL", 21),
        ("SEVERITY_NUMBER_FATAL2", 22),
        ("SEVERITY_NUMBER_FATAL3", 23),
        ("SEVERITY_NUMBER_FATAL4", 24),
    ];
    let records: Vec<serde_json::Value> = cases
        .iter()
        .map(|(name, _)| serde_json::json!({ "severityNumber": name }))
        .collect();
    let payload = serde_json::json!({
        "resourceLogs": [{ "scopeLogs": [{ "logRecords": records }] }]
    });
    let decoded = decode_logs_json(&serde_json::to_vec(&payload)?)?;
    let got = &decoded.resource_logs[0].scope_logs[0].log_records;
    assert_eq!(got.len(), cases.len());
    for (rec, (name, expected)) in got.iter().zip(cases.iter()) {
        assert_eq!(rec.severity_number, *expected, "enum {name}");
    }
    Ok(())
}

/// A row keeps every attribute as a text, and knows what it was sent as: a scrub rule hides in a
/// list's texts and leaves its keys, and reads a text that says the same whole (#17165), and one
/// that reads keys leaves a number, true and false (#18159).
#[test]
fn a_row_knows_what_its_attributes_were_sent_as() {
    let list = AnyValue::Array(vec![AnyValue::KvList(vec![KeyValue {
        key: "city".to_string(),
        value: AnyValue::String("Oslo".to_string()),
    }])]);
    let text = r#"[{"city":"Oslo"}]"#;
    let nested = |digits_are_numbers| Some(SentAs::Nested { digits_are_numbers });
    let sent = [
        ("a list", list, text, nested(false)),
        ("a text", AnyValue::String(text.to_string()), text, None),
        (
            "a list of numbers",
            AnyValue::Array(vec![AnyValue::Int(7), AnyValue::String("x".to_string())]),
            r#"["7","x"]"#,
            nested(true),
        ),
        (
            "a list of numbers and digits",
            AnyValue::Array(vec![AnyValue::Int(7), AnyValue::String("8".to_string())]),
            r#"["7","8"]"#,
            nested(false),
        ),
        ("a number", AnyValue::Int(7), "7", Some(SentAs::WholeNumber)),
        (
            "a decimal",
            AnyValue::Double(0.5),
            "0.5",
            Some(SentAs::Decimal),
        ),
        (
            "a decimal that has none",
            AnyValue::Double(7.0),
            "7",
            Some(SentAs::Decimal),
        ),
        ("a flag", AnyValue::Bool(true), "true", Some(SentAs::Flag)),
        ("digits", AnyValue::String("7".to_string()), "7", None),
        ("bytes", AnyValue::Bytes(vec![1]), "AQ==", None),
    ];
    let attributes: Vec<KeyValue> = sent
        .iter()
        .map(|(key, value, ..)| KeyValue {
            key: (*key).to_string(),
            value: value.clone(),
        })
        .collect();
    let log = OtlpLogRecord {
        attributes: attributes.clone(),
        ..OtlpLogRecord::default()
    };
    let span = OtlpSpan {
        attributes,
        ..OtlpSpan::default()
    };
    let log = log_record_to_row(&log, None, None, &sample_ctx());
    let span = span_to_row(&span, None, None, &sample_ctx());
    for (stored, sent_as) in [
        (log.attributes, log.sent.own),
        (span.attributes, span.sent.own),
    ] {
        for (key, _, text, as_what) in &sent {
            assert_eq!(stored[*key], *text, "{key}");
            assert_eq!(sent_as.get(*key), as_what.as_ref(), "{key}");
        }
    }
}

/// A whole number as senders write it: Python writes `time.time() * 1e9` as
/// `1.7661234567890123e+18`, and what it divided as `5.0`.
#[test]
fn a_whole_number_is_read_however_its_sender_writes_it() -> TestResult {
    let as_a_double = 1_766_123_456_789_012_224;
    for (written, number) in [
        ("5", 5),
        ("\"5\"", 5),
        ("\" 5 \"", 5),
        ("5.0", 5),
        ("\"5.0\"", 5),
        ("5e0", 5),
        ("\"0.5e1\"", 5),
        ("5.9", 5),
        ("1766123456789012345", 1_766_123_456_789_012_345),
        ("\"1766123456789012345\"", 1_766_123_456_789_012_345),
        ("1.7661234567890123e+18", as_a_double),
        ("\"1.7661234567890123e+18\"", as_a_double),
        ("18446744073709551615", u64::MAX),
        ("\"18446744073709551615\"", u64::MAX),
        ("0", 0),
        ("-5", 0),
        ("-5.0", 0),
        ("1e40", 0),
        ("null", 0),
        ("true", 0),
        ("[5]", 0),
        ("\"\"", 0),
        ("\"five\"", 0),
        ("\"5 ms\"", 0),
        ("\"NaN\"", 0),
    ] {
        let logs = decode_logs_json(
            format!(
                r#"{{"resourceLogs":[{{"scopeLogs":[{{"logRecords":[{{
                    "timeUnixNano":{written},"observedTimeUnixNano":{written}
                }}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let record = &logs.resource_logs[0].scope_logs[0].log_records[0];
        assert_eq!(record.time_unix_nano, number, "{written}");
        assert_eq!(record.observed_time_unix_nano, number, "{written}");

        let traces = decode_traces_json(
            format!(
                r#"{{"resourceSpans":[{{"scopeSpans":[{{"spans":[{{
                    "startTimeUnixNano":{written},"endTimeUnixNano":{written},
                    "events":[{{"timeUnixNano":{written}}}]
                }}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let span = &traces.resource_spans[0].scope_spans[0].spans[0];
        assert_eq!(span.start_time_unix_nano, number, "{written}");
        assert_eq!(span.end_time_unix_nano, number, "{written}");
        assert_eq!(span.events[0].time_unix_nano, number, "{written}");

        let metrics = decode_metrics_json(
            format!(
                r#"{{"resourceMetrics":[{{"scopeMetrics":[{{"metrics":[{{"name":"m","histogram":{{
                    "dataPoints":[{{
                        "startTimeUnixNano":{written},"timeUnixNano":{written},"count":{written},
                        "bucketCounts":[{written},1],"explicitBounds":["5.0"]
                    }}]
                }}}}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let metric = &metrics.resource_metrics[0].scope_metrics[0].metrics[0];
        let OtlpMetricData::Histogram { data_points, .. } = &metric.data else {
            return Err("expected a histogram".into());
        };
        let point = &data_points[0];
        assert_eq!(point.start_time_unix_nano, number, "{written}");
        assert_eq!(point.time_unix_nano, number, "{written}");
        assert_eq!(point.count, number, "{written}");
        assert_eq!(point.bucket_counts, [number, 1], "{written}");
        assert_eq!(point.explicit_bounds, [5.0]);
    }
    Ok(())
}

/// A constant is its name or its number, and "unspecified" for anything else.
#[test]
fn a_constant_is_read_by_its_name_and_by_its_number() -> TestResult {
    for (written, number) in [
        ("2", 2),
        ("\"2\"", 2),
        ("2.0", 2),
        ("\"2.0\"", 2),
        ("\"two\"", 0),
        ("null", 0),
        ("4294967298", 0),
    ] {
        let logs = decode_logs_json(
            format!(
                r#"{{"resourceLogs":[{{"scopeLogs":[{{"logRecords":[{{"severityNumber":{written}}}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let record = &logs.resource_logs[0].scope_logs[0].log_records[0];
        assert_eq!(record.severity_number, number, "{written}");
        let traces = decode_traces_json(
            format!(
                r#"{{"resourceSpans":[{{"scopeSpans":[{{"spans":[{{
                    "kind":{written},"status":{{"code":{written}}}
                }}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let span = &traces.resource_spans[0].scope_spans[0].spans[0];
        assert_eq!((span.kind, span.status_code), (number, number), "{written}");
        let metrics = decode_metrics_json(
            format!(
                r#"{{"resourceMetrics":[{{"scopeMetrics":[{{"metrics":[{{"name":"m","sum":{{
                    "aggregationTemporality":{written},"dataPoints":[]
                }}}}]}}]}}]}}"#
            )
            .as_bytes(),
        )?;
        let metric = &metrics.resource_metrics[0].scope_metrics[0].metrics[0];
        let OtlpMetricData::Sum {
            aggregation_temporality,
            ..
        } = metric.data
        else {
            return Err("expected a sum".into());
        };
        assert_eq!(aggregation_temporality, number, "{written}");
    }
    Ok(())
}

/// A reading keeps its fraction and its size, and what is no number is no reading: never a 0 that
/// nobody measured.
#[test]
fn a_reading_is_the_number_that_was_sent() -> TestResult {
    let int = |number| Some(NumberValue::Int(number));
    let double = |number| Some(NumberValue::Double(number));
    for (point, reading) in [
        (r#""asInt":42"#, int(42)),
        (r#""asInt":"42""#, int(42)),
        (r#""asInt":"-42""#, int(-42)),
        (r#""asInt":42.0"#, double(42.0)),
        (r#""asInt":"42.0""#, double(42.0)),
        (r#""asInt":" 42 ""#, int(42)),
        (r#""asInt":12.5"#, double(12.5)),
        (r#""asInt":"1e3""#, double(1000.0)),
        (
            r#""asInt":18446744073709551615"#,
            double(18_446_744_073_709_551_615.0),
        ),
        (r#""asInt":"n/a""#, None),
        (r#""asInt":"""#, None),
        (r#""asInt":null"#, None),
        (r#""asInt":true"#, None),
        (r#""asDouble":1.5"#, double(1.5)),
        (r#""asDouble":"1.5""#, double(1.5)),
        (r#""asDouble":5"#, double(5.0)),
        (r#""asDouble":"NaN""#, None),
        (r#""asDouble":"NaN","asInt":"3""#, int(3)),
        (r#""flags":0"#, None),
    ] {
        let body = format!(
            r#"{{"resourceMetrics":[{{"scopeMetrics":[{{"metrics":[{{"name":"m","gauge":{{
                "dataPoints":[{{{point},"exemplars":[{{{point}}}]}}]
            }}}}]}}]}}]}}"#
        );
        let metrics = decode_metrics_json(body.as_bytes())?;
        let metric = &metrics.resource_metrics[0].scope_metrics[0].metrics[0];
        let OtlpMetricData::Gauge(points) = &metric.data else {
            return Err("expected a gauge".into());
        };
        assert_eq!(points[0].value, reading, "{point}");
        assert_eq!(points[0].exemplars[0].value, reading, "{point}");
    }
    Ok(())
}

/// An attribute's value of another type than its field's name says is kept as it was sent.
#[test]
fn an_attribute_s_value_is_the_one_that_was_sent() -> TestResult {
    for (value, stored) in [
        (r#"{"stringValue":"checkout"}"#, "checkout"),
        (r#"{"stringValue":8080}"#, "8080"),
        (r#"{"stringValue":true}"#, "true"),
        (r#"{"stringValue":""}"#, ""),
        (r#"{"intValue":"12"}"#, "12"),
        (r#"{"intValue":12}"#, "12"),
        (r#"{"intValue":12.0}"#, "12"),
        (r#"{"intValue":12.5}"#, "12.5"),
        (r#"{"intValue":"twelve"}"#, "twelve"),
        (
            r#"{"intValue":"18446744073709551615"}"#,
            "18446744073709551615",
        ),
        (r#"{"doubleValue":12.5}"#, "12.5"),
        (r#"{"doubleValue":"12.5"}"#, "12.5"),
        (r#"{"doubleValue":12}"#, "12"),
        (r#"{"doubleValue":"NaN"}"#, "NaN"),
        (r#"{"boolValue":true}"#, "true"),
        (r#"{"boolValue":"true"}"#, "true"),
        (r#"{"boolValue":"False"}"#, "false"),
        (r#"{"boolValue":1}"#, "1"),
        (
            r#"{"stringValue":null,"intValue":null,"doubleValue":2.5}"#,
            "2.5",
        ),
        (r#"{"intValue":null,"boolValue":false}"#, "false"),
        (r#""plain""#, "plain"),
        ("7", "7"),
    ] {
        let body = format!(
            r#"{{"resourceLogs":[{{"scopeLogs":[{{"logRecords":[{{
                "attributes":[{{"key":"k","value":{value}}}]
            }}]}}]}}]}}"#
        );
        let logs = decode_logs_json(body.as_bytes())?;
        let record = &logs.resource_logs[0].scope_logs[0].log_records[0];
        let attributes = flatten_attributes(None, None, &record.attributes);
        assert_eq!(
            attributes.get("k").map(String::as_str),
            Some(stored),
            "{value}"
        );
    }
    Ok(())
}

/// A number that names no severity leaves it to the record's text: a logger's own level 50 is an
/// error of OpenTelemetry's only by its word.
#[test]
fn a_severity_past_the_last_one_is_read_from_the_text() {
    for (number, text, severity, severity_number) in [
        (17, "", "Error", 17),
        (17, "info", "Error", 17),
        (24, "", "Fatal", 24),
        (0, "error", "Error", 17),
        (25, "error", "Error", 17),
        (50, "error", "Error", 17),
        (30, "INFO", "Information", 9),
        (30, "", "Unspecified", 0),
        (-1, "warn", "Warning", 13),
    ] {
        assert_eq!(
            normalize_severity_text(text, number),
            (severity.to_string(), severity_number),
            "{number} {text}"
        );
    }
}

/// What a row has nothing for is stored as an empty text or `0`, as the Node server stored it, and
/// is nothing again once the row is read back (#18918).
#[test]
fn what_a_row_has_nothing_for_is_stored_empty() -> TestResult {
    let ctx = sample_ctx();
    let log = log_record_to_row(&OtlpLogRecord::default(), None, None, &ctx);
    let span = OtlpSpan {
        events: vec![OtlpSpanEvent {
            name: "exception".to_string(),
            attributes: vec![KeyValue {
                key: "exception.message".to_string(),
                value: AnyValue::String("Out of paper".to_string()),
            }],
            ..OtlpSpanEvent::default()
        }],
        ..OtlpSpan::default()
    };
    let span = span_to_row(&span, None, None, &ctx);
    let exceptions = extract_exceptions_from_span(&span, None, "key", Utc::now(), 15);
    let exception = exceptions.first().ok_or("no exception")?;
    let profile = OtlpProfile {
        samples: vec![OtlpProfileSample {
            values: vec![1],
            ..OtlpProfileSample::default()
        }],
        ..OtlpProfile::default()
    };
    let (profile, samples, _) =
        profile_to_rows(&profile, &ProfilesDictionary::default(), None, None, &ctx);
    let sample = samples.first().ok_or("no sample")?;

    for (table, row, texts, numbers) in [
        (
            "LogItemV3",
            json!(log),
            &["traceId", "spanId", "body"][..],
            &["observedTimeUnixNano"][..],
        ),
        (
            "SpanItemV3",
            json!(span),
            &[
                "parentSpanId",
                "traceState",
                "llmSystem",
                "llmOperation",
                "llmRequestModel",
                "llmResponseModel",
                "llmAgentName",
                "llmToolName",
                "llmUserId",
                "llmUserEmail",
                "llmTeam",
            ],
            &[],
        ),
        (
            "ExceptionItemV3",
            json!(exception),
            &["exceptionType", "stackTrace", "release", "environment"],
            &["spanStatusCode"],
        ),
        (
            "ProfileItemV3",
            json!(profile),
            &["traceId", "spanId", "periodType", "originalPayloadFormat"],
            &["period"],
        ),
        (
            "ProfileSampleItemV3",
            json!(sample),
            &["traceId", "spanId"],
            &[],
        ),
    ] {
        for column in texts {
            assert_eq!(row[*column], "", "{table}.{column}");
        }
        for column in numbers {
            assert_eq!(row[*column], 0, "{table}.{column}");
        }
    }
    let read: LogItemV3 = serde_json::from_value(json!(log))?;
    assert_eq!(read.trace_id, None);
    assert_eq!(read.observed_time_unix_nano, None);
    Ok(())
}
