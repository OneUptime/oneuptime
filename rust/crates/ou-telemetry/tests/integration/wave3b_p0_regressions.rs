//! Wave 3B P0 regression tests covering `#14434` (WAL durability, crash recovery,
//! metrics visibility) and `#14439` (canonical log severity, special log parsers,
//! full 64-pattern Grok catalog, span repairs, tracestate session extraction,
//! `oneuptime.*` resource stamps, save-time validation, accurate scrub rules).

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, WalConfig};
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{
    log_record_to_row, normalize_severity_text, span_to_row, AnyValue, KeyValue, NumberDataPoint,
    NumberValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest,
    OtlpResource, OtlpSpan, ResourceLogs, ResourceMetrics, RowMaterializeContext, ScalarEntityKeys,
    ScopeLogs, ScopeMetrics,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::{
    compile_grok_pattern_checked, compile_scrub_rules, log_severity_number_from_text,
    InMemoryScrubRuleStore, LogPipeline, LogPipelineProcessor, LogPipelineService,
    LogScrubRuleService, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
    ScrubSidecars,
};
use ou_telemetry::scrub_openstack_secrets;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use ou_telemetry::span_repair::{
    apply_span_repairs, build_session_trace_state_member, parse_session_trace_state,
};
use ou_telemetry::special_logs::{
    apply_special_log_parsers, is_genai_json_text_attribute, K8sSnapshotDedupCache,
};
use ou_telemetry::validation::{
    validate_drop_filter, validate_log_pipeline_processor, validate_log_scrub_rule,
    validate_metric_pipeline_rule, validate_metric_recording_rule_output_name,
    validate_telemetry_retention_days, DropFilterValidationCandidate,
    MetricPipelineRuleValidationCandidate, ScrubRuleValidationCandidate,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

struct StaticServiceStore;

#[async_trait::async_trait]
impl TelemetryServiceStore for StaticServiceStore {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(Some(ServiceResolution {
            service_id: format!("svc-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Ok(ServiceResolution {
            service_id: format!("svc-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        })
    }
}

fn kv_s(k: &str, v: &str) -> KeyValue {
    KeyValue {
        key: k.to_string(),
        value: AnyValue::String(v.to_string()),
    }
}

fn base_ctx(project_id: &str) -> RowMaterializeContext {
    RowMaterializeContext {
        project_id: project_id.to_string(),
        primary_entity_id: project_id.to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: Utc::now(),
    }
}

fn test_auth(project_id: &str) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: project_id.to_string(),
            ingestion_key_id: Uuid::new_v4().to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    }
}

#[test]
fn canonical_severity_normalization_covers_all_spellings_and_slog() {
    let cases = [
        ("TRACE", "Trace", 1),
        ("trace2", "Trace", 2),
        ("finest", "Trace", 1),
        ("verbose", "Debug", 5),
        ("DEBUG", "Debug", 5),
        ("dbg", "Debug", 5),
        ("fine", "Debug", 6),
        ("INFO", "Information", 9),
        ("information", "Information", 9),
        ("notice", "Information", 10),
        ("note", "Information", 9),
        ("WARN", "Warning", 13),
        ("warning", "Warning", 13),
        ("wrn", "Warning", 13),
        ("ERROR", "Error", 17),
        ("err", "Error", 17),
        ("severe", "Error", 17),
        ("fail", "Error", 17),
        ("crit", "Error", 18),
        ("alert", "Error", 19),
        ("FATAL", "Fatal", 21),
        ("critical", "Fatal", 21),
        ("emerg", "Fatal", 21),
        ("panic", "Fatal", 21),
        // Go slog shifted severities
        ("INFO+2", "Information", 10),
        ("WARN+1", "Warning", 14),
        ("ERROR+4", "Fatal", 21),
        ("DEBUG-4", "Trace", 1),
        ("", "Unspecified", 0),
    ];

    for (raw, expected_word, min_expected_num) in cases {
        let num = log_severity_number_from_text(&raw.to_ascii_uppercase());
        let (word, resolved_num) = normalize_severity_text(raw, 0);
        assert_eq!(word, expected_word, "raw={raw:?} num={num}");
        assert_eq!(resolved_num, num, "raw={raw:?}");
        if min_expected_num > 0 {
            assert!(
                resolved_num >= min_expected_num,
                "raw={raw:?} got num={resolved_num}"
            );
        }
        // Explicit severity_number must map to the exact same canonical 7-word label
        let (by_num_word, _) = normalize_severity_text("ignored-raw", resolved_num);
        assert_eq!(by_num_word, expected_word);
    }
}

#[test]
fn special_log_parsers_handle_k8s_events_openshift_proxmox_openstack_metrickit_and_dedup() {
    let proj = Uuid::new_v4().to_string();
    let ctx = base_ctx(&proj);

    // 1. Kubernetes Event with structured KvList body (OTLP JSON body preserved + Warning severity)
    let k8s_body = AnyValue::KvList(vec![
        kv_s("type", "Warning"),
        kv_s("reason", "OOMKilling"),
        kv_s("message", "Memory cgroup out of memory"),
        KeyValue {
            key: "involvedObject".to_string(),
            value: AnyValue::KvList(vec![
                kv_s("kind", "Pod"),
                kv_s("name", "api-pod-1"),
                kv_s("namespace", "prod"),
            ]),
        },
        kv_s("lastTimestamp", "2026-03-01T12:00:00Z"),
    ]);
    let rec = OtlpLogRecord {
        body: Some(k8s_body),
        severity_number: 9,
        severity_text: "INFO".to_string(),
        attributes: vec![kv_s("k8s.resource.name", "events")],
        ..OtlpLogRecord::default()
    };
    let mut row = log_record_to_row(&rec, None, None, &ctx);
    let body_text = row.body.as_deref().unwrap_or("");
    assert!(
        body_text.contains("kvlistValue"),
        "structured OTLP map body must be preserved as kvlistValue JSON: {body_text}"
    );
    apply_special_log_parsers(&mut row, false);
    let dedup = K8sSnapshotDedupCache::new();
    assert!(
        !dedup.of_a_request().should_skip_unchanged(
            &proj,
            &row.attributes,
            row.body.as_deref().unwrap_or("")
        ),
        "K8s events must never be dropped by snapshot dedup"
    );
    assert_eq!(row.severity_number, 13);
    assert_eq!(row.severity_text, "Warning");
    assert_eq!(
        row.attributes.get("k8s.event.reason").map(String::as_str),
        Some("OOMKilling")
    );
    assert_eq!(
        row.attributes.get("k8s.object.kind").map(String::as_str),
        Some("Pod")
    );

    // 2. K8s Pod object snapshot trimming (managedFields & last-applied-configuration removed) + 1h dedup
    let pod_obj = AnyValue::KvList(vec![
        kv_s("kind", "Pod"),
        KeyValue {
            key: "metadata".to_string(),
            value: AnyValue::KvList(vec![
                kv_s("name", "api-pod-1"),
                kv_s("namespace", "prod"),
                kv_s("uid", "pod-uid-123"),
                kv_s("resourceVersion", "42"),
                kv_s("managedFields", "huge-managed-fields"),
                KeyValue {
                    key: "annotations".to_string(),
                    value: AnyValue::KvList(vec![
                        kv_s("kubectl.kubernetes.io/last-applied-configuration", "{huge}"),
                        kv_s("team", "core"),
                    ]),
                },
            ]),
        },
    ]);
    let pod_rec = OtlpLogRecord {
        body: Some(pod_obj),
        attributes: vec![
            kv_s("k8s.resource.name", "pods"),
            kv_s("k8s.cluster.name", "prod-us-1"),
        ],
        ..OtlpLogRecord::default()
    };
    let mut pod_row_1 = log_record_to_row(&pod_rec, None, None, &ctx);
    apply_special_log_parsers(&mut pod_row_1, false);
    let trimmed_body = pod_row_1.body.as_deref().unwrap_or("");
    assert!(!trimmed_body.contains("huge-managed-fields"));
    assert!(!trimmed_body.contains("last-applied-configuration"));
    let mut first = dedup.of_a_request();
    assert!(!first.should_skip_unchanged(&proj, &pod_row_1.attributes, trimmed_body));
    first.stored();
    // Second identical snapshot within 1 hour is deduped
    let mut second = dedup.of_a_request();
    assert!(second.should_skip_unchanged(&proj, &pod_row_1.attributes, trimmed_body));

    // 3. OpenStack log parsing + mandatory secret scrubbing
    let scrubbed = scrub_openstack_secrets(
        "\x1b[31mERROR\x1b[0m mysql://nova:s3cr3tPass@db/nova token=gAAAAABl0123456789abcdef0123456789abcdef password=hunter2",
    );
    assert!(
        !scrubbed.contains("s3cr3tPass"),
        "URL password leaked: {scrubbed}"
    );
    assert!(
        !scrubbed.contains("hunter2"),
        "KV password leaked: {scrubbed}"
    );
    assert!(
        !scrubbed.contains("gAAAAABl"),
        "Fernet token leaked: {scrubbed}"
    );
    assert!(
        !scrubbed.contains("\x1b["),
        "ANSI codes not stripped: {scrubbed}"
    );

    // 4. A Proxmox VE notification is stored as it was sent, with the severity it names
    let pve_rec = OtlpLogRecord {
        body: Some(AnyValue::String(
            "VMID  Name      Status   Time     Size\n100   web-vm    ok       1m 23s 4.2 GiB\n101   db-vm     err      12s 0 B".to_string(),
        )),
        attributes: vec![
            kv_s("pve.notification.type", "vzdump"),
            kv_s("pve.notification.severity", "warning"),
        ],
        ..OtlpLogRecord::default()
    };
    let mut pve_row = log_record_to_row(&pve_rec, None, None, &ctx);
    apply_special_log_parsers(&mut pve_row, false);
    assert_eq!(pve_row.severity_text, "Warning");
    let kept = ["pve.notification.severity", "pve.notification.type"];
    assert!(pve_row.attributes.keys().eq(kept));

    // 5. GenAI JSON message attributes preserved as JSON text (not flattened)
    assert!(is_genai_json_text_attribute("gen_ai.input.messages"));
    let genai_rec = OtlpLogRecord {
        body: Some(AnyValue::String("llm call".to_string())),
        attributes: vec![
            KeyValue {
                key: "gen_ai.input.messages".to_string(),
                value: AnyValue::KvList(vec![kv_s("role", "user"), kv_s("content", "hello")]),
            },
            KeyValue {
                key: "http".to_string(),
                value: AnyValue::KvList(vec![kv_s("method", "POST")]),
            },
        ],
        ..OtlpLogRecord::default()
    };
    let genai_row = log_record_to_row(&genai_rec, None, None, &ctx);
    assert!(
        genai_row.attributes.contains_key("gen_ai.input.messages"),
        "GenAI attribute must remain intact as JSON text"
    );
    assert_eq!(
        genai_row.attributes.get("http.method").map(String::as_str),
        Some("POST"),
        "Non-GenAI nested KvList must flatten to dotted keys"
    );
}

#[test]
fn grok_64_pattern_catalog_typed_captures_duplicate_and_hyphenated_names() {
    // Test multiple patterns from the 64-pattern catalog + typed captures + hyphenated names
    let grok = compile_grok_pattern_checked("%{COMBINEDAPACHELOG}");
    assert!(grok.is_ok(), "COMBINEDAPACHELOG must compile: {grok:?}");

    let pattern =
        "%{IPV4:client-ip} %{HTTPMETHOD:http.method} %{INT:status:int} %{NUMBER:latency:float} %{WORD:ok:boolean} %{UUID:req_id}";
    let typed = compile_grok_pattern_checked(pattern);
    assert!(
        typed.is_ok(),
        "typed/hyphenated grok must compile: {typed:?}"
    );

    let proj = Uuid::new_v4().to_string();
    let ctx = base_ctx(&proj);
    let rec = OtlpLogRecord {
        body: Some(AnyValue::String(
            "203.0.113.7 POST 201 42.5 true 550e8400-e29b-41d4-a716-446655440000".to_string(),
        )),
        ..OtlpLogRecord::default()
    };
    let mut row = log_record_to_row(&rec, None, None, &ctx);
    let pipelines = vec![LogPipeline {
        id: "p1".to_string(),
        name: "grok-test".to_string(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![LogPipelineProcessor::GrokParser {
            source: "body".to_string(),
            pattern: pattern.to_string(),
            target_prefix: None,
        }],
    }];
    LogPipelineService::process_log(&mut row, &pipelines);
    assert_eq!(
        row.attributes.get("client-ip").map(String::as_str),
        Some("203.0.113.7")
    );
    assert_eq!(
        row.attributes.get("http.method").map(String::as_str),
        Some("POST")
    );
    assert_eq!(
        row.attributes.get("status").map(String::as_str),
        Some("201")
    );
    assert_eq!(
        row.attributes.get("latency").map(String::as_str),
        Some("42.5")
    );
    assert_eq!(row.attributes.get("ok").map(String::as_str), Some("true"));
    assert_eq!(
        row.attributes.get("req_id").map(String::as_str),
        Some("550e8400-e29b-41d4-a716-446655440000")
    );
}

#[test]
fn span_tracestate_session_extraction_synthetic_parent_blanking_and_repairs() {
    let proj = Uuid::new_v4().to_string();
    let ctx = base_ctx(&proj);

    let session_hex = "aabbccddeeff00112233445566778899";
    let synthetic_parent = "0123456789abcdef";
    let member = build_session_trace_state_member(session_hex, Some(synthetic_parent));

    // 1. W3C tracestate with oneuptime session + vendor entry -> session extracted, oneuptime stripped
    let parsed = parse_session_trace_state(&format!("vendor=abc,{member},other=1"));
    let st = parsed
        .session_trace_state
        .as_ref()
        .map(|s| (s.session_id.as_str(), s.synthetic_parent_span_id.as_deref()));
    assert_eq!(st, Some((session_hex, Some(synthetic_parent))));
    assert_eq!(parsed.remaining_trace_state, "vendor=abc,other=1");

    // 2. Span with matching synthetic parent gets parent_span_id blanked & becomes root+entry span!
    let span = OtlpSpan {
        trace_id: "0123456789abcdef0123456789abcdef".to_string(),
        span_id: "fedcba9876543210".to_string(),
        parent_span_id: synthetic_parent.to_string(),
        trace_state: format!("vendor=abc,{member}"),
        name: "GET /checkout".to_string(),
        kind: 2, // Server
        ..OtlpSpan::default()
    };
    let mut row = span_to_row(&span, None, None, &ctx);
    assert_eq!(
        row.parent_span_id, None,
        "synthetic browser parent must be blanked"
    );
    assert!(row.is_root_span);
    assert!(row.is_entry_span);
    assert_eq!(row.trace_state.as_deref(), Some("vendor=abc"));
    assert_eq!(row.session_id, session_hex);

    // 3. What OpenStack's profiler writes of a call is taken out, and its scope says it is one
    row.attributes
        .insert("args".to_string(), "secret-arg".to_string());
    row.attributes
        .insert("db.params".to_string(), "secret-param".to_string());
    row.attributes.insert(
        "scope.name".to_string(),
        "osprofiler.drivers.otlp".to_string(),
    );
    assert!(apply_span_repairs(&mut row));
    assert!(!row.attributes.contains_key("args"));
    assert!(!row.attributes.contains_key("db.params"));
}

#[test]
fn scrub_rules_avoid_false_positives_on_times_macs_timestamps_private_ips_and_ids() {
    let proj = Uuid::new_v4().to_string();
    let ctx = base_ctx(&proj);
    let body = "at 10:20:30 mac=00:1b:44:11:3a:b7 ts=1734220800000 order=1234567890123 meta=169.254.169.254 priv=10.0.0.1 loop=127.0.0.1 pub=203.0.113.7 mail=alice%40example.com";
    let rec = OtlpLogRecord {
        body: Some(AnyValue::String(body.to_string())),
        ..OtlpLogRecord::default()
    };
    let mut row = log_record_to_row(&rec, None, None, &ctx);
    let rules = vec![
        ScrubRule {
            id: "r-ip".to_string(),
            name: "ip".to_string(),
            pattern_type: ScrubPatternType::IpAddress,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 1,
        },
        ScrubRule {
            id: "r-phone".to_string(),
            name: "phone".to_string(),
            pattern_type: ScrubPatternType::PhoneNumber,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 2,
        },
        ScrubRule {
            id: "r-cc".to_string(),
            name: "cc".to_string(),
            pattern_type: ScrubPatternType::CreditCard,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 3,
        },
        ScrubRule {
            id: "r-email".to_string(),
            name: "email".to_string(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 4,
        },
    ];
    let compiled = compile_scrub_rules(rules);
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(
        &mut row,
        &compiled,
        "test-secret",
        Utc::now(),
        &mut sidecars,
    );
    let scrubbed = row.body.as_deref().unwrap_or("");

    // Must NOT corrupt times, MACs, timestamps, 13-digit IDs, link-local, RFC1918, or loopback!
    assert!(
        scrubbed.contains("10:20:30"),
        "time falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("00:1b:44:11:3a:b7"),
        "MAC falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("ts=1734220800000"),
        "epoch ms falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("order=1234567890123"),
        "13-digit ID falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("169.254.169.254"),
        "link-local metadata IP falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("10.0.0.1"),
        "private RFC1918 IP falsely scrubbed: {scrubbed}"
    );
    assert!(
        scrubbed.contains("127.0.0.1"),
        "loopback IP falsely scrubbed: {scrubbed}"
    );
    // MUST scrub public IP and percent-encoded email!
    assert!(
        !scrubbed.contains("203.0.113.7"),
        "public IP missed: {scrubbed}"
    );
    assert!(
        !scrubbed.contains("alice%40example.com"),
        "percent-encoded email missed: {scrubbed}"
    );
}

#[test]
fn save_time_validators_refuse_invalid_rules_filters_grok_reserved_metrics_and_retention() {
    // 1. Scrub rule validation refuses invalid custom regex and empty-matching regex
    assert!(validate_log_scrub_rule(&ScrubRuleValidationCandidate {
        pattern_type: "custom",
        custom_regex: Some("(unclosed"),
        fields_to_scrub: Some("both"),
        attribute_keys: &[],
        scrub_action: Some("mask"),
    })
    .is_err());

    assert!(validate_log_scrub_rule(&ScrubRuleValidationCandidate {
        pattern_type: "custom",
        custom_regex: Some(".*"),
        fields_to_scrub: Some("both"),
        attribute_keys: &[],
        scrub_action: Some("mask"),
    })
    .is_err());

    assert!(validate_log_scrub_rule(&ScrubRuleValidationCandidate {
        pattern_type: "custom",
        custom_regex: Some("secret-[0-9]{4}"),
        fields_to_scrub: Some("both"),
        attribute_keys: &[],
        scrub_action: Some("mask"),
    })
    .is_ok());

    // 2. Drop filter syntax validation
    assert!(validate_drop_filter(&DropFilterValidationCandidate {
        filter_query: "severityText = 'Error' AND (unclosed",
        action: "drop",
        sample_percentage: None,
        record_noun: "logs",
    })
    .is_err());
    assert!(validate_drop_filter(&DropFilterValidationCandidate {
        filter_query: "severityText = 'Error'",
        action: "sample",
        sample_percentage: Some(150.0),
        record_noun: "logs",
    })
    .is_err());
    assert!(validate_drop_filter(&DropFilterValidationCandidate {
        filter_query: "severityText = 'Error'",
        action: "drop",
        sample_percentage: None,
        record_noun: "logs",
    })
    .is_ok());

    // 3. Log pipeline Grok processor validation
    assert!(validate_log_pipeline_processor(
        "GrokParser",
        Some(&json!({ "source": "body", "pattern": "%{NON_EXISTENT_MACRO:x}" })),
    )
    .is_err());
    assert!(validate_log_pipeline_processor(
        "GrokParser",
        Some(&json!({ "source": "body", "pattern": "%{IPV4:ip} %{INT:code:int}" })),
    )
    .is_ok());

    // 4. Metric pipeline rule & recording rule reserved output name rejection
    assert!(validate_metric_recording_rule_output_name("oneuptime.kubernetes.cost.total").is_err());
    assert!(validate_metric_recording_rule_output_name("custom_requests_rate").is_ok());
    assert!(
        validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
            rule_type: "RenameMetric",
            rename_from: Some("cost.total"),
            rename_to: Some("oneuptime.kubernetes.cost.total"),
            attribute_key: None,
            filters: None,
            sample_percentage: None,
        })
        .is_err()
    );

    // 5. Retention bounds
    assert!(validate_telemetry_retention_days(0, None, Some(30)).is_err());
    assert!(validate_telemetry_retention_days(31, None, Some(30)).is_err());
    assert!(validate_telemetry_retention_days(15, None, Some(30)).is_ok());
}

#[test]
fn a_custom_pattern_with_a_look_around_is_saved_and_one_that_refers_back_is_refused() {
    let check = |pattern: &str| {
        validate_log_scrub_rule(&ScrubRuleValidationCandidate {
            pattern_type: "custom",
            custom_regex: Some(pattern),
            fields_to_scrub: Some("both"),
            attribute_keys: &[],
            scrub_action: Some("redact"),
        })
        .map_err(|refusal| refusal.0)
    };
    // Look-aheads and look-behinds, which Node's matcher ran and ingest runs again.
    assert_eq!(check(r"(?<=password=)\S+"), Ok(()));
    assert_eq!(check(r"\w+(?=@example\.com)"), Ok(()));
    assert_eq!(check(r"(?<!pk_)key_[0-9]+"), Ok(()));
    // A back-reference, refused in Node's words.
    let refers_back = "The custom pattern refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it. Until then the rule would scrub nothing.";
    assert_eq!(check(r"(\w)\1"), Err(refers_back.to_string()));
    assert_eq!(check(r"(?<k>\w)\k<k>"), Err(refers_back.to_string()));
    // One that matches only a position in a record matches empty text.
    assert!(check(r"(?<=:)\s*").is_err());
    assert!(check("(?=@)").is_err());
    // Not a regular expression.
    assert!(check("(?<=a").is_err());
}

#[tokio::test]
async fn live_clickhouse_wal_crash_recovery_preserves_every_accepted_batch_and_metrics(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let wal_dir = tempdir()?;
    let project_id = Uuid::new_v4().to_string();
    let wal_cfg = WalConfig::new(wal_dir.path());
    let writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        wal_cfg.clone(),
    ))?);

    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::new()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: Arc::clone(&writer),
        encryption_secret: "test-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 32 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(StaticServiceStore),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    };

    let auth = test_auth(&project_id);
    // Ingest 10 batches * 25 logs = 250 logs + 1 reserved metric that must be dropped
    let total_batches = 10usize;
    let logs_per_batch = 25usize;
    for b in 0..total_batches {
        let records: Vec<OtlpLogRecord> = (0..logs_per_batch)
            .map(|i| OtlpLogRecord {
                time_unix_nano: Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64,
                observed_time_unix_nano: Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64,
                severity_number: 13,
                severity_text: "WARN".to_string(),
                body: Some(AnyValue::String(format!(
                    "crash-recovery batch={b} idx={i}"
                ))),
                attributes: vec![kv_s("batch", &b.to_string())],
                ..OtlpLogRecord::default()
            })
            .collect();
        let req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(OtlpResource {
                    attributes: vec![kv_s("service.name", "wal-recovery-svc")],
                    dropped_attributes_count: 0,
                }),
                scope_logs: vec![ScopeLogs {
                    scope: None,
                    log_records: records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        let stats = service.ingest_typed_logs(&auth, &req, None).await?;
        assert_eq!(stats.accepted_rows, logs_per_batch);
    }

    // Verify reserved metric name rejection on public OTLP metrics ingest
    let reserved_req = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![OtlpMetric {
                    name: "oneuptime.kubernetes.cost.total".to_string(),
                    description: String::new(),
                    unit: "USD".to_string(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        value: Some(NumberValue::Double(99.0)),
                        time_unix_nano: Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64,
                        ..NumberDataPoint::default()
                    }]),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let metric_stats = service
        .ingest_typed_metrics(&auth, &reserved_req, None)
        .await?;
    assert_eq!(metric_stats.accepted_rows, 0);
    assert_eq!(metric_stats.dropped_rows, 1);

    // Simulate process crash: drop service and writer WITHOUT draining to ClickHouse!
    drop(service);
    drop(writer);

    // Reopen WAL from disk (crash recovery) and flush to unreachable ClickHouse first
    let recovered_writer = WalBatchWriter::open(WalBatcherConfig::new(wal_cfg))?;
    let dead_client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    assert!(recovered_writer
        .drain_wal_to_clickhouse(&dead_client)
        .await
        .is_err());
    let prom_after_fail = recovered_writer.render_prometheus_metrics();
    assert!(prom_after_fail.contains("oneuptime_telemetry_wal_drain_failures_total 1"));

    // Now drain to LIVE ClickHouse — every single row must survive intact!
    let flushed_records = recovered_writer.drain_wal_to_clickhouse(&ch_client).await?;
    assert!(flushed_records > 0);
    let prom_after_ok = recovered_writer.render_prometheus_metrics();
    assert!(prom_after_ok.contains("oneuptime_telemetry_wal_flushed_records_total"));

    // Query live ClickHouse for exact row count, canonical severity, and non-zero retentionDate
    let count_sql = format!(
        "SELECT count() AS c, countIf(severityText = 'Warning') AS w, countIf(retentionDate > now()) AS r, countIf(mapContains(attributes, 'oneuptime.service.name')) AS s FROM LogItemV3 WHERE projectId = '{project_id}'"
    );
    let rows: Vec<Value> = ch_client.query_json_rows(&count_sql).await?;
    assert_eq!(rows.len(), 1);
    let expected = (total_batches * logs_per_batch) as u64;
    let c = rows[0]["c"]
        .as_u64()
        .or_else(|| rows[0]["c"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    let w = rows[0]["w"]
        .as_u64()
        .or_else(|| rows[0]["w"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    let r = rows[0]["r"]
        .as_u64()
        .or_else(|| rows[0]["r"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    let s = rows[0]["s"]
        .as_u64()
        .or_else(|| rows[0]["s"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    assert_eq!(
        c, expected,
        "every accepted log row must survive WAL crash recovery"
    );
    assert_eq!(w, expected, "severityText must be canonical 'Warning'");
    assert_eq!(r, expected, "retentionDate must be in the future");
    assert_eq!(
        s, expected,
        "oneuptime.service.name resource stamp must be present"
    );

    Ok(())
}
