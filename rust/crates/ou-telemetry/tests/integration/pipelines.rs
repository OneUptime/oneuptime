use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_data_classifier::js::JsString;
use ou_data_classifier::regexp::Regex as JsRegex;
use ou_data_classifier::{find_sensitive_values, Scanner};
use ou_security::log_parsers::ssh::SSH_AUTHENTICATION_METHODS;
use ou_security::log_parsers::web_attack::WEB_ATTACK_MARKERS;
use ou_telemetry::otlp_codec::{
    LogItemV3, MetricItemV3, ScalarEntityKeys, SentAs, SentAttributes, SpanItemV3,
};
use ou_telemetry::pipelines::{
    builtin_llm_pricing_catalog, canonicalize_ip, compile_filter, compile_grok_pattern,
    compile_scrub_rules, evaluate_filter, is_openstack_default_drop_filter,
    is_reserved_metric_name, parse_key_value_pairs, scrub_hash_token, scrub_mask_value,
    should_drop_by_sampling, CategoryRule, DropFilterAction, DropFilterRule,
    InMemoryScrubRuleStore, LlmModelPrice, LlmModelPriceService, LogDropFilterService, LogPipeline,
    LogPipelineProcessor, LogPipelineService, LogScrubRuleService, MetricFilterCheckOn,
    MetricFilterCombinator, MetricFilterConditionType, MetricPipelineRule,
    MetricPipelineRuleService, MetricPipelineRuleType, MetricRuleFilter, PipelineRuleCache,
    RowFieldLookup, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubSidecars,
    SeverityMapping, SpanKindMapping, SpanNameMapping, SpanStatusMapping, TraceDropFilterService,
    TracePipeline, TracePipelineProcessor, TracePipelineService, TraceScrubRuleService,
    SCRUB_REDACTED_TEXT,
};
use ou_telemetry::pipelines::{
    compared_scrub_rule_key, does_scrub_rule_find, does_scrub_rule_find_under_key,
    is_sensitive_attribute_key, ScrubRuleKeyMatcher, OWN_SCRUB_PATTERN_OVERRUNS_PER_BATCH,
};
use ou_telemetry::scrub_built_in_patterns::{
    does_key_name, utf16_ranges_to_bytes, BuiltInFinder, CREDIT_CARD_PATTERN_SOURCE,
    EMAIL_PATTERN_SOURCE, PHONE_NUMBER_PATTERN_SOURCE, SSN_PATTERN_SOURCE,
};
use ou_telemetry::scrub_rules::read_scrub_rule_keys;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) fn make_log(
    body: &str,
    sev_text: &str,
    sev_num: i32,
    attrs: &[(&str, &str)],
) -> LogItemV3 {
    let map: BTreeMap<String, String> = attrs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    LogItemV3 {
        id: "lg-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        time_unix_nano: 1,
        severity_text: sev_text.to_string(),
        severity_number: sev_num,
        attributes: map,
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: Some("a".repeat(32)),
        span_id: Some("b".repeat(16)),
        session_id: String::new(),
        body: Some(body.to_string()),
        observed_time_unix_nano: Some(2),
        dropped_attributes_count: Some(0),
        flags: Some(1),
        retention_date: "2026-01-16 00:00:00".to_string(),
    }
}

/// A log whose attributes were sent as the lists and the maps their JSON texts are of.
fn log_of_lists(attrs: &[(&str, &str)]) -> LogItemV3 {
    let mut log = make_log("", "INFO", 9, attrs);
    let nested = SentAs::Nested {
        digits_are_numbers: false,
    };
    log.sent.own = log
        .attributes
        .keys()
        .map(|key| (key.clone(), nested))
        .collect();
    log
}

pub(crate) fn make_span(name: &str, kind: &str, attrs: &[(&str, &str)]) -> SpanItemV3 {
    let map: BTreeMap<String, String> = attrs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    SpanItemV3 {
        id: "sp-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        start_time: "2026-01-01 00:00:00.000000000".to_string(),
        end_time: "2026-01-01 00:00:01.000000000".to_string(),
        start_time_unix_nano: 100,
        duration_unix_nano: 100,
        end_time_unix_nano: 200,
        trace_id: "a".repeat(32),
        span_id: "b".repeat(16),
        session_id: String::new(),
        parent_span_id: Some("c".repeat(16)),
        trace_state: None,
        attributes: map,
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: Vec::new(),
        links: Vec::new(),
        status_code: Some(0),
        status_message: None,
        name: Some(name.to_string()),
        kind: Some(kind.to_string()),
        has_exception: false,
        is_root_span: false,
        is_entry_span: false,
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
        retention_date: "2026-01-16 00:00:00".to_string(),
    }
}

/// A rule can ask which attributes a record has: `attributeKeys` is a column of the table it will
/// be stored in, though no record is sent there with it (#12622).
#[test]
fn a_rule_reads_the_keys_of_a_records_attributes() {
    let attributes = [("http.route", "/cart"), ("env", "prod")];
    let logs = [&attributes[..], &[]].map(|attributes| make_log("", "INFO", 9, attributes));
    let spans = [&attributes[..], &[]].map(|attributes| make_span("GET", "", attributes));
    for (query, of_two, of_none) in [
        ("attributeKeys = 'env,http.route'", true, false),
        ("attributeKeys LIKE '%http.route%'", true, false),
        ("attributeKeys LIKE '%user.id%'", false, false),
        ("NOT attributeKeys LIKE '%env%'", false, true),
        ("attributeKeys = ''", false, true),
    ] {
        let rule = || DropFilterRule {
            id: "keys".to_string(),
            name: "By its keys".to_string(),
            filter_query: query.to_string(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 1,
        };
        let of_logs = LogDropFilterService::compile(vec![rule()], false);
        let dropped = |log| LogDropFilterService::should_drop_log(log, &of_logs, || 0.5);
        assert_eq!(logs.each_ref().map(dropped), [of_two, of_none], "{query}");
        let of_spans = TraceDropFilterService::compile(vec![rule()]);
        let dropped = |span| TraceDropFilterService::should_drop_span(span, &of_spans, || 0.5);
        assert_eq!(spans.each_ref().map(dropped), [of_two, of_none], "{query}");
    }

    // They are those it has by then, not those it came with.
    let mut log = make_log("", "INFO", 9, &[("legacy.level", "crit")]);
    let renames_and_asks = LogPipeline {
        id: "keys".to_string(),
        name: "By its keys".to_string(),
        filter_query: "attributeKeys = 'legacy.level'".to_string(),
        sort_order: 1,
        processors: vec![
            LogPipelineProcessor::AttributeRemapper {
                source_key: "legacy.level".to_string(),
                target_key: "level".to_string(),
                preserve_source: false,
                override_on_conflict: true,
            },
            LogPipelineProcessor::CategoryProcessor {
                target_key: "category".to_string(),
                categories: vec![CategoryRule {
                    name: "leveled".to_string(),
                    filter_query: "attributeKeys = 'level'".to_string(),
                }],
            },
        ],
    };
    LogPipelineService::process_log(&mut log, &[renames_and_asks]);
    let category = log.attributes.get("category").map(String::as_str);
    assert_eq!(category, Some("leveled"));
}

fn make_metric(name: &str, service_id: &str, attrs: &[(&str, &str)]) -> MetricItemV3 {
    let map: BTreeMap<String, String> = attrs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    MetricItemV3 {
        id: "m-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: service_id.to_string(),
        primary_entity_type: Some("service".to_string()),
        name: name.to_string(),
        aggregation_temporality: Some("Cumulative".to_string()),
        metric_point_type: Some("Sum".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        start_time: None,
        time_unix_nano: 1,
        start_time_unix_nano: None,
        attributes: map,
        monitor_step_id: String::new(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        is_monotonic: Some(true),
        count: None,
        sum: None,
        value: Some(1.0),
        min: None,
        max: None,
        bucket_counts: Vec::new(),
        explicit_bounds: Vec::new(),
        scale: None,
        zero_count: None,
        positive_offset: None,
        positive_bucket_counts: Vec::new(),
        negative_offset: None,
        negative_bucket_counts: Vec::new(),
        summary_quantiles: Vec::new(),
        summary_values: Vec::new(),
        trace_id: None,
        span_id: None,
        retention_date: "2026-01-16 00:00:00".to_string(),
    }
}

#[test]
fn linear_time_filter_evaluator_and_drop_filters_with_openstack_preservation() {
    // Empty filter: false for drop filters, true for pipelines
    let log = make_log(
        "Healthcheck OK 200",
        "Information",
        9,
        &[("env", "prod"), ("latency_ms", "250")],
    );
    assert!(!evaluate_filter(&log, &compile_filter("", false)));
    assert!(evaluate_filter(&log, &compile_filter("", true)));

    // Boolean expressions: AND, OR, NOT, parens, =, !=, IN, LIKE
    let f = compile_filter(
        "(severityText = 'Information' AND attributes.latency_ms = '250') AND NOT (attributes.env = 'dev')",
        false,
    );
    assert!(evaluate_filter(&log, &f));

    let f_in = compile_filter(
        "attributes.env IN ('prod', 'staging') AND body LIKE '%Healthcheck%200' AND body LIKE 'OK'",
        false,
    );
    assert!(evaluate_filter(&log, &f_in));

    let f_not_in = compile_filter(
        "NOT attributes.env IN ('dev', 'qa') AND attributes.env != 'local'",
        false,
    );
    assert!(evaluate_filter(&log, &f_not_in));

    // Sampling helpers (fail-safe: None / <=0 / >=100 keeps all -> returns false)
    assert!(!should_drop_by_sampling(None, 0.5));
    assert!(!should_drop_by_sampling(Some(0.0), 0.0));
    assert!(!should_drop_by_sampling(Some(100.0), 0.99));
    assert!(!should_drop_by_sampling(Some(25.0), 0.10));
    assert!(should_drop_by_sampling(Some(25.0), 0.50));

    let os_rule = DropFilterRule {
        id: "os-1".to_string(),
        name: "OpenStack: Drop debug noise".to_string(),
        filter_query: "openstack.log.level = 'DEBUG'".to_string(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    };
    assert!(is_openstack_default_drop_filter(&os_rule));
    // Each of the three Node's OpenStackLogDefaults made, as it wrote their queries.
    for (name, query) in [
        ("OpenStack: DEBUG lines", "openstack.log.level = 'DEBUG'"),
        (
            "OpenStack: health checks",
            "openstack.log.noise = 'health-check'",
        ),
        (
            "OpenStack: routine notifications",
            "openstack.event.importance = 'routine'",
        ),
    ] {
        let rule = DropFilterRule {
            name: name.to_string(),
            filter_query: query.to_string(),
            ..os_rule.clone()
        };
        assert!(is_openstack_default_drop_filter(&rule), "{name}");
    }

    // Trace drop filters (Drop + Sample + empty query matches nothing)
    let trace_rules = TraceDropFilterService::compile(vec![
        DropFilterRule {
            id: "t-empty".into(),
            name: "empty".into(),
            filter_query: String::new(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 0,
        },
        DropFilterRule {
            id: "t-sample".into(),
            name: "sample health".into(),
            filter_query: "name = 'GET /health'".into(),
            action: DropFilterAction::Sample,
            sample_percentage: Some(10.0),
            sort_order: 1,
        },
    ]);
    let health_span = make_span("GET /health", "SPAN_KIND_SERVER", &[]);
    assert!(!TraceDropFilterService::should_drop_span(
        &health_span,
        &trace_rules,
        || 0.05
    ));
    assert!(TraceDropFilterService::should_drop_span(
        &health_span,
        &trace_rules,
        || 0.50
    ));
}

/// The filters OneUptime adds for OpenStack keep every line Security Events' log scan reads, and
/// nothing else (#18681).
#[test]
fn openstacks_own_drop_filters_keep_what_security_events_reads() {
    let own = DropFilterRule {
        id: "os-1".to_string(),
        name: "OpenStack: DEBUG lines".to_string(),
        filter_query: "openstack.log.level = 'DEBUG'".to_string(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    };
    let is_dropped = |body: &str, rule: &DropFilterRule, security_events_reads_logs: bool| {
        let filters = LogDropFilterService::compile(vec![rule.clone()], security_events_reads_logs);
        let line = make_log(body, "Debug", 5, &[("openstack.log.level", "DEBUG")]);
        LogDropFilterService::should_drop_log(&line, &filters, || 0.5)
    };

    // Every kind of attack the scan knows, however it is written.
    let attacks: Vec<String> = WEB_ATTACK_MARKERS
        .iter()
        .flat_map(|(_, markers)| markers.iter())
        .map(|marker| {
            format!("DEBUG nova.api.openstack.wsgi [req-1] GET /v2.1/servers?name={marker}")
        })
        .collect();
    // And who came in, or did not.
    let sign_ins = SSH_AUTHENTICATION_METHODS.iter().flat_map(|method| {
        ["Failed", "Accepted"]
            .map(|outcome| format!("{outcome} {method} for stack from 203.0.113.9 port 52100 ssh2"))
    });
    let others = [
        "Invalid user admin from 203.0.113.9 port 52100",
        "stack : TTY=pts/0 ; PWD=/opt/stack ; USER=root ; COMMAND=/usr/bin/id",
    ];
    let read = attacks
        .iter()
        .cloned()
        .chain(sign_ins)
        .chain(others.map(str::to_string));
    for line in read {
        assert!(!is_dropped(&line, &own, true), "{line}");
        // Where Security Events reads no logs, nothing is kept for it.
        assert!(is_dropped(&line, &own, false), "{line}");
    }

    // What an OpenStack service writes all day, though it speaks of sign-ins.
    for line in [
        "DEBUG keystone.auth.plugins.core [req-1] Checking the token of user 6f1c in project 9b2e",
        "DEBUG keystone.server.flask.request_processing.middleware.auth_context [-] RBAC: auth_context: {}",
        "DEBUG keystonemiddleware.auth_token [-] Unauthorized: the service token was refused, asking for another",
        "DEBUG nova.policy [req-1] Access denied by the policy os_compute_api:servers:show, trying the next",
        "DEBUG oslo_concurrency.processutils [req-1] Running cmd (subprocess): sudo: nova-rootwrap",
    ] {
        assert!(is_dropped(line, &own, true), "{line}");
    }

    // A filter a person changed is theirs: it drops all it matches.
    let queries = [
        (
            "OpenStack: DEBUG lines",
            "openstack.log.level IN ('DEBUG', 'TRACE')",
        ),
        ("Debug lines of our cloud", "openstack.log.level = 'DEBUG'"),
    ];
    for (name, filter_query) in queries {
        let changed = DropFilterRule {
            name: name.to_string(),
            filter_query: filter_query.to_string(),
            ..own.clone()
        };
        for line in &attacks {
            assert!(is_dropped(line, &changed, true), "{name}: {line}");
        }
    }
}

#[tokio::test]
async fn fail_closed_scrubbing_all_10_patterns_3_actions_and_sidecars() -> TestResult {
    let store = InMemoryScrubRuleStore::new();
    let now = Utc::now();

    // 1. Fail-closed when store cannot be read -> ScrubRulesUnreadableError!
    store.set_unreadable("proj-bad", true);
    assert!(LogScrubRuleService::load_compiled(&store, "proj-bad")
        .await
        .is_err());
    assert!(TraceScrubRuleService::load_compiled(&store, "proj-bad")
        .await
        .is_err());

    // 2. All 10 ScrubPatternTypes across all 3 ScrubActionTypes (Redact, Mask, Hash)
    let rules = vec![
        ScrubRule {
            id: "r-email".into(),
            name: "email".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Hash,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 1,
        },
        ScrubRule {
            id: "r-card".into(),
            name: "card".into(),
            pattern_type: ScrubPatternType::CreditCard,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 2,
        },
        ScrubRule {
            id: "r-ssn".into(),
            name: "ssn".into(),
            pattern_type: ScrubPatternType::Ssn,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 3,
        },
        ScrubRule {
            id: "r-phone".into(),
            name: "phone".into(),
            pattern_type: ScrubPatternType::PhoneNumber,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 4,
        },
        ScrubRule {
            id: "r-ip".into(),
            name: "ip".into(),
            pattern_type: ScrubPatternType::IpAddress,
            custom_regex: None,
            scrub_action: ScrubActionType::Hash,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 5,
        },
        ScrubRule {
            id: "r-postal".into(),
            name: "postal".into(),
            pattern_type: ScrubPatternType::PostalCode,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 6,
        },
        ScrubRule {
            id: "r-coords".into(),
            name: "coords".into(),
            pattern_type: ScrubPatternType::Coordinates,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 7,
        },
        ScrubRule {
            id: "r-sens".into(),
            name: "sensitive keys".into(),
            pattern_type: ScrubPatternType::SensitiveKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Attributes,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 8,
        },
        ScrubRule {
            id: "r-named".into(),
            name: "named keys".into(),
            pattern_type: ScrubPatternType::NamedKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Hash,
            fields_to_scrub: ScrubFieldsTarget::Attributes,
            service_id: None,
            service_name: None,
            attribute_keys: vec!["enduser.id".into()],
            sort_order: 9,
        },
        ScrubRule {
            id: "r-custom".into(),
            name: "custom".into(),
            pattern_type: ScrubPatternType::Custom,
            custom_regex: Some(r"SECRET_[A-Z0-9]+".into()),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: Some("svc-1".into()),
            service_name: None,
            attribute_keys: vec![],
            sort_order: 10,
        },
    ];
    store.set_log_rules("proj-1", rules.clone());
    store.set_trace_rules("proj-1", rules);

    let compiled_logs = LogScrubRuleService::load_compiled(&store, "proj-1").await?;
    assert_eq!(compiled_logs.len(), 10);

    let mut log = make_log(
        "user alice@example.com card 4111-2222-3333-4444 ssn 123-45-6789 phone 415-555-0199 ip ::ffff:203.0.113.7 zip 94107 gps 37.7749, -122.4194 tok SECRET_XYZ99",
        "Information",
        9,
        &[
            ("http.client_ip", "::ffff:203.0.113.7"),
            ("enduser.id", "alice@example.com"),
            ("api_key", "super-secret-api-key"),
            ("service.version", "2.0.0"),
        ],
    );
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &compiled_logs, "enc-secret", now, &mut sidecars);
    let body = log.body.as_deref().unwrap_or("");
    assert!(!body.contains("alice@example.com"));
    assert!(!body.contains("4111-2222-3333-4444"));
    assert!(!body.contains("123-45-6789"));
    assert!(!body.contains("203.0.113.7"));
    assert!(!body.contains("SECRET_XYZ99"));
    assert!(body.contains("[HASHED:"));
    assert!(body.contains(SCRUB_REDACTED_TEXT));
    assert_eq!(
        log.attributes.get("api_key").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    // What the rules changed is counted; a Hash rule keeps nothing of what it hid, neither the
    // address nor the user behind their tokens.
    assert!(!sidecars.value_counts.is_empty());
    assert!(log
        .attributes
        .get("enduser.id")
        .is_some_and(|token| token.starts_with("[HASHED:")));
    let kept = format!("{sidecars:?}");
    assert!(!kept.contains("203.0.113.7"), "{kept}");
    assert!(!kept.contains("alice@example.com"), "{kept}");

    // Trace scrubbing covers name, status_message, attributes, events, links!
    let compiled_traces = TraceScrubRuleService::load_compiled(&store, "proj-1").await?;
    let mut span = make_span(
        "GET /users/alice@example.com",
        "SPAN_KIND_SERVER",
        &[("user.email", "alice@example.com"), ("password", "hunter2")],
    );
    span.status_message = Some("failed for SECRET_ABC1".to_string());
    span.events = vec![json!({
        "name": "exception",
        "attributes": { "exception.message": "card 4111-2222-3333-4444 rejected" }
    })];
    span.links = vec![json!({
        "attributes": { "client.ip": "198.51.100.9" }
    })];
    let mut trace_sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(
        &mut span,
        &compiled_traces,
        "enc-secret",
        now,
        &mut trace_sidecars,
    );
    assert!(!span
        .name
        .as_deref()
        .unwrap_or("")
        .contains("alice@example.com"));
    assert_eq!(
        span.attributes.get("password").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert!(span
        .links
        .first()
        .and_then(|link| link["attributes"]["client.ip"].as_str())
        .is_some_and(|token| token.starts_with("[HASHED:")));
    assert!(!format!("{trace_sidecars:?}").contains("198.51.100.9"));

    // Verify canonicalize_ip, hash token non-all-digit guarantee, and mask helpers
    assert_eq!(canonicalize_ip("::ffff:192.0.2.5"), "192.0.2.5");
    assert_eq!(canonicalize_ip("2001:DB8::1"), "2001:db8::1");
    let tok = scrub_hash_token("sec", "p1", "192.0.2.5");
    assert!(tok.starts_with("[HASHED:") && tok.ends_with(']'));
    let hex_part = &tok["[HASHED:".len()..tok.len() - 1];
    assert_eq!(hex_part.len(), 16);
    assert!(hex_part.chars().any(|c| matches!(c, 'a'..='f')));

    assert_eq!(
        scrub_mask_value("alice@example.com", ScrubPatternType::Email),
        "a***@***.com"
    );
    assert!(
        scrub_mask_value("4111-2222-3333-4444", ScrubPatternType::CreditCard).ends_with("4444")
    );
    assert!(scrub_mask_value("123-45-6789", ScrubPatternType::Ssn).ends_with("6789"));
    assert!(scrub_mask_value("415-555-0199", ScrubPatternType::PhoneNumber).ends_with("0199"));
    assert_eq!(
        scrub_mask_value("203.0.113.7", ScrubPatternType::IpAddress),
        "***.***.***.***"
    );
    assert_eq!(
        scrub_mask_value("2001:db8::1", ScrubPatternType::IpAddress),
        "****:****:****:****:****:****:****:****"
    );
    assert_eq!(
        scrub_mask_value("94107", ScrubPatternType::PostalCode),
        "9***7"
    );
    // First and last characters, and a star for each between them (`maskKeepingEnds`).
    assert_eq!(
        scrub_mask_value("37.77, -122.41", ScrubPatternType::Coordinates),
        "3************1"
    );

    Ok(())
}

#[test]
fn sixteen_mib_single_line_log_linear_time_stress_test() {
    // 16 MiB single-line adversarial payload designed to trigger catastrophic backtracking
    // in backtracking regex engines (repeated digits, emails-almost, a's, quotes, key=val).
    let unit = "aaaa@bbbb 4111-2222-3333-444x 123-45-678x key=val ";
    let repeats = (16 * 1024 * 1024) / unit.len();
    let mut big_line = String::with_capacity(16 * 1024 * 1024 + 64);
    for _ in 0..repeats {
        big_line.push_str(unit);
    }
    big_line.push_str("tail alice@example.com 198.51.100.42");
    assert!(big_line.len() >= 16 * 1024 * 1024);

    let mut log = make_log(&big_line, "Information", 9, &[]);
    let drop_rules = LogDropFilterService::compile(
        vec![DropFilterRule {
            id: "d1".into(),
            name: "like".into(),
            filter_query: "body LIKE '%never-matches-anything-xyz%'".into(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 1,
        }],
        false,
    );
    let scrub_rules = compile_scrub_rules(vec![
        ScrubRule {
            id: "s1".into(),
            name: "email".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 1,
        },
        ScrubRule {
            id: "s2".into(),
            name: "ip".into(),
            pattern_type: ScrubPatternType::IpAddress,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 2,
        },
        ScrubRule {
            id: "s3".into(),
            name: "custom".into(),
            pattern_type: ScrubPatternType::Custom,
            custom_regex: Some(r"(?:a+)+$".into()),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 3,
        },
    ]);

    let start = Instant::now();
    assert!(!LogDropFilterService::should_drop_log(
        &log,
        &drop_rules,
        || 0.5
    ));
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &scrub_rules, "sec", Utc::now(), &mut sidecars);
    let elapsed = start.elapsed();
    let tail = &log.body.as_deref().unwrap_or("")
        [log.body.as_deref().unwrap_or("").len().saturating_sub(64)..];
    assert!(tail.contains(SCRUB_REDACTED_TEXT));
    // Must complete in bounded linear time (generous 5s ceiling for debug/llvm-cov builds!)
    assert!(
        elapsed < Duration::from_secs(5),
        "16 MiB log processing took too long: {elapsed:?}"
    );
}

#[test]
fn log_and_trace_pipelines_all_five_processors_each() -> TestResult {
    // 1. LogPipelineService: all 5 processors in sortOrder
    let mut log = make_log(
        "192.0.2.10 503 env=prod region=\"us-east-1\"",
        "Information",
        9,
        &[("legacy.lvl", "crit")],
    );
    let pipelines = vec![
        LogPipeline {
            id: "p2".into(),
            name: "second".into(),
            filter_query: String::new(),
            sort_order: 2,
            processors: vec![LogPipelineProcessor::CategoryProcessor {
                target_key: "log.category".into(),
                categories: vec![CategoryRule {
                    name: "server_error".into(),
                    filter_query: "attributes.http_status LIKE '5%'".into(),
                }],
            }],
        },
        LogPipeline {
            id: "p1".into(),
            name: "first".into(),
            filter_query: String::new(),
            sort_order: 1,
            processors: vec![
                LogPipelineProcessor::AttributeRemapper {
                    source_key: "legacy.lvl".into(),
                    target_key: "level".into(),
                    preserve_source: false,
                    override_on_conflict: true,
                },
                LogPipelineProcessor::SeverityRemapper {
                    source_key: "level".into(),
                    mappings: vec![SeverityMapping {
                        match_value: "crit".into(),
                        severity_text: "Fatal".into(),
                    }],
                },
                LogPipelineProcessor::GrokParser {
                    source: "body".into(),
                    pattern: "%{IP:client_ip} %{INT:http_status}".into(),
                    target_prefix: None,
                },
                LogPipelineProcessor::KeyValueParser {
                    source: "body".into(),
                    pair_delimiter: None,
                    kv_delimiter: None,
                    target_prefix: Some("kv.".into()),
                    override_on_conflict: false,
                },
            ],
        },
    ];
    LogPipelineService::process_log(&mut log, &pipelines);
    assert!(!log.attributes.contains_key("legacy.lvl"));
    assert_eq!(
        log.attributes.get("level").map(String::as_str),
        Some("crit")
    );
    assert_eq!(log.severity_text, "Fatal");
    assert_eq!(log.severity_number, 21);
    assert_eq!(
        log.attributes.get("client_ip").map(String::as_str),
        Some("192.0.2.10")
    );
    assert_eq!(
        log.attributes.get("http_status").map(String::as_str),
        Some("503")
    );
    assert_eq!(
        log.attributes.get("kv.env").map(String::as_str),
        Some("prod")
    );
    assert_eq!(
        log.attributes.get("kv.region").map(String::as_str),
        Some("us-east-1")
    );
    assert_eq!(
        log.attributes.get("log.category").map(String::as_str),
        Some("server_error")
    );

    // Grok & KV direct helper coverage
    assert!(compile_grok_pattern("%{WORD:w} %{NUMBER:n} %{UUID:u}").is_some());
    let kv: BTreeMap<String, String> =
        parse_key_value_pairs("a=1;b='two three'", Some(";"), Some("="))
            .into_iter()
            .collect();
    assert_eq!(kv.get("a").map(String::as_str), Some("1"));
    assert_eq!(kv.get("b").map(String::as_str), Some("two three"));

    // 2. TracePipelineService: all 5 processors + recompute isEntrySpan / llmIssues / llmUserMessagePreview
    let mut span = make_span(
        "old-op",
        "SPAN_KIND_INTERNAL",
        &[
            ("custom.route", "POST /ai"),
            ("custom.err", "rate_limit"),
            ("custom.role", "server"),
            ("gen_ai.system", "openai"),
            ("gen_ai.request.model", "gpt-4o"),
            ("gen_ai.usage.input_tokens", "1000"),
            ("gen_ai.usage.output_tokens", "500"),
            ("gen_ai.prompt.0.role", "user"),
            ("gen_ai.prompt.0.content", "Hello assistant"),
        ],
    );
    let trace_pipelines = vec![TracePipeline {
        id: "tp1".into(),
        name: "normalize".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            TracePipelineProcessor::AttributeRemapper {
                source_key: "custom.route".into(),
                target_key: "http.route".into(),
                preserve_source: true,
                override_on_conflict: true,
            },
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "http.route".into(),
                mappings: vec![SpanNameMapping {
                    match_value: "POST /ai".into(),
                    new_name: "AI Chat".into(),
                }],
            },
            TracePipelineProcessor::StatusRemapper {
                source_key: "custom.err".into(),
                mappings: vec![SpanStatusMapping {
                    match_value: "rate_limit".into(),
                    status_code: 2,
                    status_message: Some("429 Too Many Requests".into()),
                }],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "custom.role".into(),
                mappings: vec![SpanKindMapping {
                    match_value: "server".into(),
                    kind: "SPAN_KIND_SERVER".into(),
                }],
            },
            TracePipelineProcessor::CategoryProcessor {
                target_key: "span.tier".into(),
                categories: vec![CategoryRule {
                    name: "ai".into(),
                    filter_query: "name = 'AI Chat'".into(),
                }],
            },
        ],
    }];
    TracePipelineService::process_span(&mut span, &trace_pipelines, &[]);
    assert_eq!(span.name.as_deref(), Some("AI Chat"));
    assert_eq!(span.status_code, Some(2));
    assert_eq!(span.kind.as_deref(), Some("SPAN_KIND_SERVER"));
    assert!(span.is_entry_span);
    assert!(span.is_llm_span);
    assert_eq!(
        span.attributes.get("span.tier").map(String::as_str),
        Some("ai")
    );
    assert_eq!(span.llm_user_message_preview, "Hello assistant");
    assert!(span.llm_issues.iter().any(|i| i == "failed"));

    Ok(())
}

#[test]
fn metric_pipeline_rules_all_8_types_service_precedence_and_reserved_prefix_guard() -> TestResult {
    assert!(is_reserved_metric_name(
        "oneuptime.rum.session.replay.count"
    ));
    assert!(is_reserved_metric_name("oneuptime.rum.product.click"));
    assert!(is_reserved_metric_name("oneuptime.kubernetes.cost.cpu"));
    assert!(!is_reserved_metric_name("app.requests.total"));

    let rules = vec![
        // Service-scoped rule runs BEFORE project-wide even if higher sort_order!
        MetricPipelineRule {
            id: "svc-add".into(),
            service_id: Some("svc-1".into()),
            rule_type: MetricPipelineRuleType::AddAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::Contains,
                value: Some("http.".into()),
            }],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: Some("tier".into()),
            add_attribute_value: Some("service".into()),
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 10,
        },
        MetricPipelineRule {
            id: "proj-rename-attr".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RenameAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("old_tag".into()),
                condition_type: MetricFilterConditionType::IsNotEmpty,
                value: None,
            }],
            rename_from_key: Some("old_tag".into()),
            rename_to_key: Some("new_tag".into()),
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 1,
        },
        MetricPipelineRule {
            id: "proj-redact".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RedactAttribute,
            filter_condition: MetricFilterCombinator::Any,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("secret".into()),
                condition_type: MetricFilterConditionType::Contains,
                value: Some("tok".into()),
            }],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: Some("secret".into()),
            add_attribute_value: None,
            redact_replacement: Some("[MASKED]".into()),
            sample_percentage: None,
            sort_order: 2,
        },
        MetricPipelineRule {
            id: "proj-remove".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RemoveAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: Some("drop_me".into()),
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 3,
        },
        MetricPipelineRule {
            id: "proj-rename-metric".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RenameMetric,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::Equals,
                value: Some("http.reqs".into()),
            }],
            rename_from_key: None,
            rename_to_key: Some("http.requests.total".into()),
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 4,
        },
        MetricPipelineRule {
            id: "proj-filter-allow".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::Filter,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::MatchesRegex,
                value: Some(r"^http\..+".into()),
            }],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 5,
        },
        MetricPipelineRule {
            id: "proj-sample".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::Sample,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: Some(50.0),
            sort_order: 6,
        },
    ];

    let row = make_metric(
        "http.reqs",
        "svc-1",
        &[("old_tag", "v1"), ("secret", "tok-99"), ("drop_me", "yes")],
    );
    let out = MetricPipelineRuleService::apply_rules(row, &rules, || 0.25)
        .ok_or("expected metric to survive")?;
    assert_eq!(out.name, "http.requests.total");
    assert_eq!(
        out.attributes.get("tier").map(String::as_str),
        Some("service")
    );
    assert_eq!(
        out.attributes.get("new_tag").map(String::as_str),
        Some("v1")
    );
    assert_eq!(
        out.attributes.get("secret").map(String::as_str),
        Some("[MASKED]")
    );
    assert!(!out.attributes.contains_key("drop_me"));

    // RenameMetric into reserved OneUptime prefix is FORBIDDEN (dropped)!
    let reserved_rename = vec![MetricPipelineRule {
        id: "bad-ren".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::RenameMetric,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![],
        rename_from_key: Some("custom.m".into()),
        rename_to_key: Some("oneuptime.rum.product.spoof".into()),
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order: 1,
    }];
    let spoof = make_metric("custom.m", "svc-1", &[]);
    assert!(MetricPipelineRuleService::apply_rules(spoof, &reserved_rename, || 0.0).is_none());

    // Drop rule drops matching metric
    let drop_rule = vec![MetricPipelineRule {
        id: "dr".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::Drop,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![MetricRuleFilter {
            check_on: MetricFilterCheckOn::MetricName,
            attribute_key: None,
            condition_type: MetricFilterConditionType::Contains,
            value: Some(".debug".into()),
        }],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order: 1,
    }];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("foo.debug", "svc-1", &[]),
        &drop_rule,
        || 0.0
    )
    .is_none());

    Ok(())
}

#[test]
fn llm_model_price_catalog_overrides_and_17_genai_columns() -> TestResult {
    assert!(builtin_llm_pricing_catalog().len() >= 25);

    // Normalized candidates strip routing prefixes (us.anthropic., models/, openrouter)
    let cands =
        LlmModelPriceService::normalized_candidates("us.anthropic.claude-sonnet-4-20250514-v1:0");
    assert!(cands.iter().any(|c| c.starts_with("claude-sonnet-4")));

    // Version boundary guard: "gpt-5" must NOT match "gpt-5.4" or "gpt-50"!
    assert!(LlmModelPriceService::builtin_prefix_matches(
        "gpt-5",
        "gpt-5-2025-08-07"
    ));
    assert!(!LlmModelPriceService::builtin_prefix_matches(
        "gpt-5", "gpt-5.4"
    ));
    assert!(!LlmModelPriceService::builtin_prefix_matches(
        "gpt-5", "gpt-50"
    ));

    // Built-in pricing & project custom override tie-breaking
    let p_builtin = LlmModelPriceService::find_price("gpt-4o-2024-08-06", &[])
        .ok_or("expected gpt-4o built-in")?;
    assert!(p_builtin.input_price_per_million > 0.0);

    let custom = vec![LlmModelPrice {
        model_prefix: "gpt-4o".into(),
        input_price_per_million: 1.0,
        output_price_per_million: 2.0,
        cache_read_price_per_million: Some(0.5),
        cache_write_price_per_million: Some(1.5),
        long_prompt: None,
    }];
    let p_ov = LlmModelPriceService::find_price("gpt-4o", &custom).ok_or("expected override")?;
    assert!((p_ov.input_price_per_million - 1.0).abs() < 1e-9);

    let cost = LlmModelPriceService::compute_cost_usd(
        "gpt-4o", 1_000_000, 500_000, 200_000, 100_000, &custom,
    )
    .ok_or("expected computed cost")?;
    // An override's cached tokens cost its input price (Node keeps no cache
    // prices of an override): 1_000_000 * 1.0 + 500_000 * 2.0 = 2.0
    assert!((cost - 2.0).abs() < 1e-6);

    // Full 17-column GenAI enrichment & exclusion of downstream customer user keys
    let mut span = make_span(
        "chat claude-sonnet-4",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.provider.name", "anthropic"),
            ("gen_ai.operation.name", "chat"),
            (
                "gen_ai.request.model",
                "us.anthropic.claude-sonnet-4-20250514",
            ),
            ("gen_ai.response.model", "claude-sonnet-4-20250514"),
            ("gen_ai.agent.name", "support-bot"),
            ("gen_ai.tool.name", "search_kb"),
            ("gen_ai.usage.input_tokens", "2000"),
            ("gen_ai.usage.output_tokens", "1000"),
            ("gen_ai.conversation.id", "conv-42"),
            ("user.id", "staff-7"),
            ("user.email", "staff@acme.test"),
            ("team.name", "platform"),
            ("gen_ai.prompt.0.role", "user"),
            ("gen_ai.prompt.0.content", "How do I configure OTLP?"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut span, &[]);
    assert!(span.is_llm_span);
    assert_eq!(span.llm_system.as_deref(), Some("anthropic"));
    assert_eq!(span.llm_operation.as_deref(), Some("chat"));
    assert_eq!(span.llm_agent_name.as_deref(), Some("support-bot"));
    assert_eq!(span.llm_tool_name.as_deref(), Some("search_kb"));
    assert_eq!(span.llm_input_tokens, 2000);
    assert_eq!(span.llm_output_tokens, 1000);
    assert_eq!(span.llm_total_tokens, 3000);
    assert!(span.llm_cost > 0.0);
    assert_eq!(span.llm_conversation_id, "conv-42");
    assert_eq!(span.llm_user_id.as_deref(), Some("staff-7"));
    assert_eq!(span.llm_user_email.as_deref(), Some("staff@acme.test"));
    assert_eq!(span.llm_team.as_deref(), Some("platform"));
    // A chat is an answer, whichever agent and tool it names.
    assert_eq!(span.llm_call_kind, "answer");
    // The question is read off the row as it is stored, after scrub rules and pipelines.
    TracePipelineService::process_span(&mut span, &[], &[]);
    assert_eq!(span.llm_user_message_preview, "How do I configure OTLP?");

    // Claude Code traces beta bare usage keys + Claude Opus 4.8 pricing (Telemetry.spec.ts:299).
    let mut cc_span = make_span(
        "claude_code.llm_request",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "anthropic"),
            ("gen_ai.request.model", "claude-opus-4-8"),
            ("input_tokens", "12"),
            ("output_tokens", "640"),
            ("cache_read_tokens", "48000"),
            ("cache_creation_tokens", "2100"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut cc_span, &[]);
    assert!(cc_span.is_llm_span);
    assert_eq!(cc_span.llm_input_tokens, 50_112);
    assert_eq!(cc_span.llm_output_tokens, 640);
    assert_eq!(cc_span.llm_total_tokens, 50_752);
    assert!(
        (cc_span.llm_cost - 0.053185).abs() < 1e-8,
        "expected $0.053185, got {}",
        cc_span.llm_cost
    );

    // The newest question in the JSON of gen_ai.input.messages is the call's preview.
    let mut conv_span = make_span(
        "chat e2e-model",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("gen_ai.request.model", "e2e-model"),
            ("gen_ai.conversation.id", "e2e-chat-1"),
            (
                "gen_ai.input.messages",
                r#"[{"role":"system","parts":[{"type":"text","content":"Be brief."}]},{"role":"user","parts":[{"type":"text","content":"Where should I travel in May?"}]},{"role":"assistant","parts":[{"type":"text","content":"To the coast."}]},{"role":"user","parts":[{"type":"text","content":"And in June?"}]}]"#,
            ),
        ],
    );
    LlmModelPriceService::enrich_span(&mut conv_span, &[]);
    TracePipelineService::process_span(&mut conv_span, &[], &[]);
    assert_eq!(conv_span.llm_user_message_preview, "And in June?");

    // Span with only downstream `gen_ai.user` / `llm.user` / `end_user_id` must NOT populate `llm_user_id`
    let mut span_no_staff = make_span(
        "chat gpt-4o",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("gen_ai.request.model", "gpt-4o"),
            ("gen_ai.user", "customer-123"),
            ("llm.user", "customer-456"),
            ("end_user_id", "customer-789"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut span_no_staff, &[]);
    assert!(span_no_staff.is_llm_span);
    assert_eq!(span_no_staff.llm_user_id, None);

    Ok(())
}

#[tokio::test]
async fn pipeline_rule_cache_with_ou_cache_pubsub_invalidation() -> TestResult {
    let backend = Arc::new(LocalCacheBackend::new(1000));
    let cache: Arc<PipelineRuleCache<Vec<String>>> = Arc::new(PipelineRuleCache::new(
        "log_drop_filters",
        Duration::from_secs(60),
        Arc::clone(&backend) as _,
        Arc::clone(&backend) as _,
    ));

    let loads = Arc::new(AtomicUsize::new(0));
    let listener = cache.spawn_invalidation_listener().await?;

    // 1st call invokes loader
    let v1: Vec<String> = cache
        .get_or_load("proj-cache", || {
            let loads = Arc::clone(&loads);
            async move {
                loads.fetch_add(1, Ordering::SeqCst);
                Ok::<_, String>(vec!["rule-1".to_string()])
            }
        })
        .await
        .map_err(|e| format!("load failed: {e}"))?;
    assert_eq!(v1, vec!["rule-1"]);
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // 2nd call hits cache (loader NOT called)
    let v2: Vec<String> = cache
        .get_or_load("proj-cache", || {
            let loads = Arc::clone(&loads);
            async move {
                loads.fetch_add(1, Ordering::SeqCst);
                Ok::<_, String>(vec!["rule-2".to_string()])
            }
        })
        .await
        .map_err(|e| format!("load failed: {e}"))?;
    assert_eq!(v2, vec!["rule-1"]);
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // Invalidate & broadcast over pub/sub
    cache.invalidate_and_broadcast("proj-cache").await;
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 3rd call reloads fresh value!
    let v3: Vec<String> = cache
        .get_or_load("proj-cache", || {
            let loads = Arc::clone(&loads);
            async move {
                loads.fetch_add(1, Ordering::SeqCst);
                Ok::<_, String>(vec!["rule-2".to_string()])
            }
        })
        .await
        .map_err(|e| format!("load failed: {e}"))?;
    assert_eq!(v3, vec!["rule-2"]);
    assert_eq!(loads.load(Ordering::SeqCst), 2);

    listener.abort();
    Ok(())
}

#[test]
fn pipelines_deep_edge_cases_filters_scrub_grok_kv_metrics_and_llm() -> TestResult {
    let now = Utc::now();

    // 1. Filter parser edge cases: OR, escaped quote, LIKE without wildcards, Log & Span field lookups
    let log = make_log(
        "user 'bob' logged in",
        "WARN",
        13,
        &[("resource.service.name", "auth-svc")],
    );
    let f_or = compile_filter(
        "severityNumber = 99 OR (body LIKE \"'bob'\" AND traceId != '' AND spanId != '' AND sessionId = '' AND service.name = 'auth-svc')",
        false,
    );
    assert!(evaluate_filter(&log, &f_or));
    // Malformed filter query safely compiles to AlwaysFalse
    assert!(!evaluate_filter(&log, &compile_filter("= = =", false)));
    // Escaped quote inside string literal
    let f_esc = compile_filter(r"body LIKE '\'bob\''", false);
    assert!(evaluate_filter(&log, &f_esc));

    let span = make_span(
        "GET /items",
        "SPAN_KIND_CLIENT",
        &[("resource.env", "prod")],
    );
    let f_sp = compile_filter(
        "kind = 'SPAN_KIND_CLIENT' AND statusCode = 0 AND statusMessage = '' AND traceId != '' AND spanId != '' AND parentSpanId != '' AND durationUnixNano = 100 AND env = 'prod'",
        false,
    );
    assert!(evaluate_filter(&span, &f_sp));

    // 2. Drop filters: Sample on logs, Drop on traces
    let log_sample = LogDropFilterService::compile(
        vec![DropFilterRule {
            id: "ls".into(),
            name: "sample".into(),
            filter_query: "severityText = 'WARN'".into(),
            action: DropFilterAction::Sample,
            sample_percentage: Some(20.0),
            sort_order: 1,
        }],
        false,
    );
    assert!(!LogDropFilterService::should_drop_log(
        &log,
        &log_sample,
        || 0.1
    ));
    assert!(LogDropFilterService::should_drop_log(
        &log,
        &log_sample,
        || 0.9
    ));

    let trace_drop = TraceDropFilterService::compile(vec![DropFilterRule {
        id: "td".into(),
        name: "drop".into(),
        filter_query: "name = 'GET /items'".into(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    }]);
    assert!(TraceDropFilterService::should_drop_span(
        &span,
        &trace_drop,
        || 0.0
    ));

    // 3. Scrubbing edge cases: empty custom regex skipped, empty NamedKeys skipped,
    //    service_id mismatch skipped, Body-only vs Attributes-only target scoping, Mask short string & malformed email.
    //    (A custom regex no matcher runs hides values whole: its own test below.)
    let edge_scrub = compile_scrub_rules(vec![
        ScrubRule {
            id: "empty-custom".into(),
            name: "empty".into(),
            pattern_type: ScrubPatternType::Custom,
            custom_regex: Some(String::new()),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 1,
        },
        ScrubRule {
            id: "empty-named".into(),
            name: "empty named".into(),
            pattern_type: ScrubPatternType::NamedKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Attributes,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 3,
        },
        ScrubRule {
            id: "other-svc".into(),
            name: "other svc".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: Some("svc-other".into()),
            service_name: None,
            attribute_keys: vec![],
            sort_order: 4,
        },
        ScrubRule {
            id: "named-mask".into(),
            name: "named mask".into(),
            pattern_type: ScrubPatternType::NamedKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Attributes,
            service_id: None,
            service_name: None,
            attribute_keys: vec!["token_key".into()],
            sort_order: 5,
        },
    ]);
    assert_eq!(edge_scrub.len(), 2);
    let mut l_edge = make_log("alice@example.com", "INFO", 9, &[("token_key", "abcdef")]);
    let mut sc_edge = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut l_edge, &edge_scrub, "sec", now, &mut sc_edge);
    // other-svc rule did NOT touch email
    assert_eq!(l_edge.body.as_deref(), Some("alice@example.com"));
    // named-mask masked token_key
    assert_eq!(
        l_edge.attributes.get("token_key").map(String::as_str),
        Some("a****f")
    );

    assert_eq!(scrub_mask_value("ab", ScrubPatternType::Custom), "***");
    assert_eq!(
        scrub_mask_value("no-at-sign", ScrubPatternType::Email),
        "***@***.***"
    );
    assert_eq!(canonicalize_ip("not-an-ip"), "not-an-ip");

    // 4. Grok macros + attribute source + target_prefix + non-matching line + KV from attribute
    let mut log_grok = make_log(
        "unmatched-body",
        "INFO",
        9,
        &[
            ("raw.line", "WARN /api/v1 2026-01-01T00:00:00Z 550e8400-e29b-41d4-a716-446655440000 3.14 rest here"),
            ("raw.kv", "x:10|y:20"),
            ("existing", "keep-me"),
            ("src.dup", "new-val"),
        ],
    );
    let lp = vec![
        LogPipeline {
            id: "skip".into(),
            name: "non-matching".into(),
            filter_query: "severityText = 'FATAL'".into(),
            sort_order: 0,
            processors: vec![],
        },
        LogPipeline {
            id: "run".into(),
            name: "all-opts".into(),
            filter_query: String::new(),
            sort_order: 1,
            processors: vec![
                LogPipelineProcessor::AttributeRemapper {
                    source_key: "src.dup".into(),
                    target_key: "existing".into(),
                    preserve_source: true,
                    override_on_conflict: false,
                },
                LogPipelineProcessor::GrokParser {
                    source: "attributes.raw.line".into(),
                    pattern: "%{LOGLEVEL:lvl} %{URIPATH:path} %{TIMESTAMP_ISO8601:ts} %{UUID:id} %{NUMBER:num} %{GREEDYDATA:tail}".into(),
                    target_prefix: Some("g.".into()),
                },
                LogPipelineProcessor::GrokParser {
                    source: "body".into(),
                    pattern: "%{IP:ip}".into(),
                    target_prefix: None,
                },
                LogPipelineProcessor::KeyValueParser {
                    source: "attributes.raw.kv".into(),
                    pair_delimiter: Some("|".into()),
                    kv_delimiter: Some(":".into()),
                    target_prefix: None,
                    override_on_conflict: false,
                },
            ],
        },
    ];
    LogPipelineService::process_log(&mut log_grok, &lp);
    assert_eq!(
        log_grok.attributes.get("existing").map(String::as_str),
        Some("keep-me")
    );
    assert_eq!(
        log_grok.attributes.get("g.lvl").map(String::as_str),
        Some("WARN")
    );
    assert_eq!(
        log_grok.attributes.get("g.path").map(String::as_str),
        Some("/api/v1")
    );
    assert_eq!(log_grok.attributes.get("x").map(String::as_str), Some("10"));
    assert_eq!(log_grok.attributes.get("y").map(String::as_str), Some("20"));

    // 5. TracePipelineService edge cases: filter skip, preserve_source=false, override=false,
    //    SpanNameRemapper from "name", SpanKindRemapper from "kind", StatusRemapper without message
    let mut sp_edge = make_span(
        "raw-span",
        "SPAN_KIND_CLIENT",
        &[("src", "v1"), ("dst", "existing"), ("st", "ok")],
    );
    let tp = vec![
        TracePipeline {
            id: "skip".into(),
            name: "skip".into(),
            filter_query: "name = 'other'".into(),
            sort_order: 0,
            processors: vec![],
        },
        TracePipeline {
            id: "run".into(),
            name: "run".into(),
            filter_query: String::new(),
            sort_order: 1,
            processors: vec![
                TracePipelineProcessor::AttributeRemapper {
                    source_key: "src".into(),
                    target_key: "dst".into(),
                    preserve_source: false,
                    override_on_conflict: false,
                },
                TracePipelineProcessor::SpanNameRemapper {
                    source_key: "name".into(),
                    mappings: vec![SpanNameMapping {
                        match_value: "raw-span".into(),
                        new_name: "renamed-span".into(),
                    }],
                },
                TracePipelineProcessor::SpanKindRemapper {
                    source_key: "kind".into(),
                    mappings: vec![SpanKindMapping {
                        match_value: "SPAN_KIND_CLIENT".into(),
                        kind: "SPAN_KIND_PRODUCER".into(),
                    }],
                },
                TracePipelineProcessor::StatusRemapper {
                    source_key: "st".into(),
                    mappings: vec![SpanStatusMapping {
                        match_value: "ok".into(),
                        status_code: 1,
                        status_message: None,
                    }],
                },
            ],
        },
    ];
    TracePipelineService::process_span(&mut sp_edge, &tp, &[]);
    assert_eq!(sp_edge.name.as_deref(), Some("renamed-span"));
    assert_eq!(sp_edge.kind.as_deref(), Some("SPAN_KIND_PRODUCER"));
    assert_eq!(sp_edge.status_code, Some(1));
    assert_eq!(
        sp_edge.attributes.get("dst").map(String::as_str),
        Some("existing")
    );

    // 6. MetricPipelineRuleService: every MetricFilterConditionType + Filter drop + Sample drop + Redact default
    let m_conds = vec![MetricPipelineRule {
        id: "c1".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::RedactAttribute,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::NotEquals,
                value: Some("other".into()),
            },
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::DoesNotMatchRegex,
                value: Some("^bad".into()),
            },
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("present".into()),
                condition_type: MetricFilterConditionType::IsPresent,
                value: None,
            },
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("missing".into()),
                condition_type: MetricFilterConditionType::IsNotPresent,
                value: None,
            },
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("empty".into()),
                condition_type: MetricFilterConditionType::IsEmpty,
                value: None,
            },
        ],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: Some("present".into()),
        add_attribute_value: None,
        redact_replacement: None, // defaults to [REDACTED]
        sample_percentage: None,
        sort_order: 1,
    }];
    let m_in = make_metric("good.m", "svc-1", &[("present", "secret"), ("empty", "")]);
    let m_out = MetricPipelineRuleService::apply_rules(m_in, &m_conds, || 0.0)
        .ok_or("expected metric to pass")?;
    assert_eq!(
        m_out.attributes.get("present").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );

    // Filter rejects non-matching; Sample drops when random_unit >= pct
    let m_filt = vec![MetricPipelineRule {
        id: "f".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::Filter,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![MetricRuleFilter {
            check_on: MetricFilterCheckOn::MetricName,
            attribute_key: None,
            condition_type: MetricFilterConditionType::Equals,
            value: Some("only.this".into()),
        }],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order: 1,
    }];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("other.m", "svc-1", &[]),
        &m_filt,
        || 0.0
    )
    .is_none());
    let m_samp = vec![MetricPipelineRule {
        id: "s".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::Sample,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: Some(10.0),
        sort_order: 1,
    }];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("m", "svc-1", &[]),
        &m_samp,
        || 0.9
    )
    .is_none());

    // 7. LLM normalization, provider mapping, call kinds, JSON input messages, truncation & 0-token cost
    assert!(LlmModelPriceService::normalized_candidates("").is_empty());
    let c_or = LlmModelPriceService::normalized_candidates("openrouter/openai/gpt-4o:latest");
    assert!(c_or.iter().any(|c| c.starts_with("gpt-4o")));
    let c_cl = LlmModelPriceService::normalized_candidates("anthropic/claude-sonnet-4.5");
    assert!(c_cl.iter().any(|c| c == "claude-sonnet-4-5"));
    let c_v =
        LlmModelPriceService::normalized_candidates("publishers/google/models/gemini-2.5-pro@2025");
    assert!(c_v.iter().any(|c| c.starts_with("gemini-2.5-pro")));
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("gpt-4o", 0, 0, 0, 0, &[]),
        None
    );
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("unknown-model-zzz", 10, 10, 0, 0, &[]),
        None
    );

    // Azure endpoint detection, embeddings call kind, a preview of 300 characters
    let long_prompt = "z".repeat(400);
    let input_msgs = json!([
        {"role": "system", "content": "sys"},
        {"role": "user", "content": long_prompt}
    ])
    .to_string();
    let mut az_llm = make_span(
        "embed",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "azure_openai"),
            ("server.address", "myres.openai.azure.com"),
            ("gen_ai.operation.name", "embeddings"),
            ("gen_ai.request.model", "text-embedding-3-large"),
            ("gen_ai.usage.input_tokens", "100"),
            ("gen_ai.response.finish_reasons", "[\"length\"]"),
            ("gen_ai.input.messages", &input_msgs),
        ],
    );
    LlmModelPriceService::enrich_span(&mut az_llm, &[]);
    assert_eq!(az_llm.llm_system.as_deref(), Some("azure.ai.openai"));
    assert_eq!(az_llm.llm_call_kind, "embedding");
    // An embedding gives no answer that could be cut off.
    assert!(az_llm.llm_issues.is_empty());
    TracePipelineService::process_span(&mut az_llm, &[], &[]);
    assert_eq!(az_llm.llm_user_message_preview.len(), 300);

    // Bedrock / Vertex provider aliases & tool/agent call kinds
    for (prov, op, expected_prov, kind) in [
        ("bedrock", "execute_tool", "aws.bedrock", "tool"),
        ("vertex_ai", "invoke_agent", "gcp.vertex_ai", "agent"),
    ] {
        let mut s = make_span(
            "ai",
            "SPAN_KIND_CLIENT",
            &[
                ("gen_ai.system", prov),
                ("gen_ai.operation.name", op),
                ("gen_ai.request.model", "claude-sonnet-4"),
            ],
        );
        LlmModelPriceService::enrich_span(&mut s, &[]);
        assert_eq!(s.llm_system.as_deref(), Some(expected_prov));
        assert_eq!(s.llm_call_kind, kind);
    }

    Ok(())
}

#[tokio::test]
async fn pipelines_cache_debug_error_and_remaining_processor_branches() -> TestResult {
    let now = Utc::now();

    // 1. PipelineRuleCache Debug + invalidation_channel + loader error + corrupt cached JSON recovery
    let backend = Arc::new(LocalCacheBackend::new(100));
    let cache: PipelineRuleCache<Vec<String>> = PipelineRuleCache::new(
        "test-kind",
        Duration::from_secs(60),
        Arc::clone(&backend) as _,
        Arc::clone(&backend) as _,
    );
    assert!(format!("{cache:?}").contains("PipelineRuleCache"));
    assert!(cache.invalidation_channel().ends_with("test-kind"));

    // Loader error propagates cleanly
    let err: Result<Vec<String>, &str> = cache
        .get_or_load("proj-err", || async { Err("db down") })
        .await;
    assert_eq!(err, Err("db down"));

    // Corrupt cached JSON falls through to fresh loader
    use ou_cache::CacheBackend;
    backend
        .set(
            "telemetry:rules:test-kind:proj-corrupt",
            "{not-json".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let fresh: Vec<String> = cache
        .get_or_load("proj-corrupt", || async {
            Ok::<_, String>(vec!["recovered".to_string()])
        })
        .await
        .map_err(|e| format!("unexpected err: {e}"))?;
    assert_eq!(fresh, vec!["recovered"]);

    // 2. Scrubbing remaining branches: Body-only skips attributes, Attributes-only skips body,
    //    empty attribute value returns 0, key_set restricts regex rule to named attribute,
    //    span with no body / non-matching service_id skipped
    let scoped = compile_scrub_rules(vec![
        ScrubRule {
            id: "body-only".into(),
            name: "body only".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 1,
        },
        ScrubRule {
            id: "attr-keyset".into(),
            name: "keyset email".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Attributes,
            service_id: None,
            service_name: None,
            attribute_keys: vec!["contact".into()],
            sort_order: 2,
        },
    ]);
    let mut log = make_log(
        "body alice@example.com",
        "INFO",
        9,
        &[
            ("contact", "bob@example.com"),
            ("other", "carol@example.com"),
            ("empty_v", ""),
        ],
    );
    let mut sc = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &scoped, "sec", now, &mut sc);
    assert_eq!(log.body.as_deref(), Some("body [REDACTED]"));
    assert_eq!(
        log.attributes.get("contact").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        log.attributes.get("other").map(String::as_str),
        Some("carol@example.com")
    );

    // Span with different service_id skips service-scoped rule
    let svc_only = compile_scrub_rules(vec![ScrubRule {
        id: "sp-svc".into(),
        name: "svc".into(),
        pattern_type: ScrubPatternType::Email,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: Some("other-svc".into()),
        service_name: None,
        attribute_keys: vec![],
        sort_order: 1,
    }]);
    let mut sp_skip = make_span("alice@example.com", "SPAN_KIND_INTERNAL", &[]);
    TraceScrubRuleService::scrub_span(&mut sp_skip, &svc_only, "sec", now, &mut sc);
    assert_eq!(sp_skip.name.as_deref(), Some("alice@example.com"));

    // 3. LogPipelineProcessor & TracePipelineProcessor missing-source / empty-source / invalid-grok branches
    let mut l_empty = make_log("", "INFO", 9, &[]);
    let lp_empty = vec![LogPipeline {
        id: "e".into(),
        name: "e".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            LogPipelineProcessor::AttributeRemapper {
                source_key: "absent".into(),
                target_key: "dst".into(),
                preserve_source: false,
                override_on_conflict: true,
            },
            LogPipelineProcessor::GrokParser {
                source: String::new(), // defaults to body (which is empty!)
                pattern: "%{NOTSPACE:ns} %{DATA:d} %{HTTPMETHOD:m} %{IP}".into(),
                target_prefix: None,
            },
            LogPipelineProcessor::GrokParser {
                source: "body".into(),
                pattern: "%{UNKNOWN_MACRO:x}".into(),
                target_prefix: None,
            },
            LogPipelineProcessor::KeyValueParser {
                source: String::new(), // empty body
                pair_delimiter: None,
                kv_delimiter: None,
                target_prefix: None,
                override_on_conflict: false,
            },
        ],
    }];
    LogPipelineService::process_log(&mut l_empty, &lp_empty);
    assert!(compile_grok_pattern("%{HTTPMETHOD:m} %{NOTSPACE:ns} %{DATA:d} %{IP}").is_some());
    assert!(compile_grok_pattern("%{NO_SUCH_MACRO:x}").is_none());

    let mut sp_abs = make_span("n", "SPAN_KIND_INTERNAL", &[]);
    let tp_abs = vec![TracePipeline {
        id: "t".into(),
        name: "t".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            TracePipelineProcessor::AttributeRemapper {
                source_key: "absent".into(),
                target_key: "dst".into(),
                preserve_source: true,
                override_on_conflict: true,
            },
            TracePipelineProcessor::CategoryProcessor {
                target_key: "cat".into(),
                categories: vec![CategoryRule {
                    name: "none".into(),
                    filter_query: "name = 'never'".into(),
                }],
            },
        ],
    }];
    TracePipelineService::process_span(&mut sp_abs, &tp_abs, &[]);
    assert!(!sp_abs.attributes.contains_key("cat"));

    // 4. MetricPipelineRuleService: missing attribute_key on Attribute filter, invalid regex, non-matching rule
    let m_bad = vec![MetricPipelineRule {
        id: "bad-attr".into(),
        service_id: None,
        rule_type: MetricPipelineRuleType::Drop,
        filter_condition: MetricFilterCombinator::Any,
        filters: vec![
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: None,
                condition_type: MetricFilterConditionType::IsPresent,
                value: None,
            },
            MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::MatchesRegex,
                value: Some("[unclosed".into()),
            },
        ],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order: 1,
    }];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("ok.m", "svc-1", &[]),
        &m_bad,
        || 0.0
    )
    .is_some());

    // 5. LLM remaining branches: dash-version guard `gpt-5` != `gpt-5-2`, explicit `gen_ai.usage.cost`,
    //    `retrieval` & `other` call kinds, `azure_openai` without endpoint URL, invalid override ignored
    assert!(!LlmModelPriceService::builtin_prefix_matches(
        "gpt-5", "gpt-5-2"
    ));
    assert!(LlmModelPriceService::builtin_prefix_matches(
        "gpt-5", "gpt-5-01"
    ));
    assert!(!LlmModelPriceService::builtin_prefix_matches("", "gpt-5"));

    let bad_overrides = vec![LlmModelPrice {
        model_prefix: "gpt-4o".into(),
        input_price_per_million: -5.0,
        output_price_per_million: 1.0,
        cache_read_price_per_million: None,
        cache_write_price_per_million: None,
        long_prompt: None,
    }];
    // Negative override ignored -> falls back to built-in!
    assert!(LlmModelPriceService::find_price("gpt-4o", &bad_overrides).is_some());

    let mut sp_ret = make_span(
        "rag",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "azure_openai"),
            ("gen_ai.operation.name", "retrieval"),
            ("gen_ai.usage.cost", "0.42"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut sp_ret, &[]);
    assert_eq!(sp_ret.llm_system.as_deref(), Some("azure.ai.openai"));
    assert_eq!(sp_ret.llm_call_kind, "retrieval");
    assert!((sp_ret.llm_cost - 0.42).abs() < 1e-9);

    // An operation nobody knows is none of the kinds, whatever it sounds like.
    for operation in ["ping", "retrieve_documents"] {
        let mut sp_other = make_span(
            "misc",
            "SPAN_KIND_CLIENT",
            &[
                ("gen_ai.system", "custom-ai"),
                ("gen_ai.operation.name", operation),
            ],
        );
        LlmModelPriceService::enrich_span(&mut sp_other, &[]);
        assert_eq!(sp_other.llm_call_kind, "other");
    }

    Ok(())
}

#[test]
fn pipelines_final_branch_coverage_polish() -> TestResult {
    // 1. Filter parser: IN without parens, trailing comma/invalid tokens, Log/Span fallback attrs
    let log = make_log("body", "INFO", 9, &[("a", "1"), ("b", "2")]);
    assert!(evaluate_filter(
        &log,
        &compile_filter("a IN ('1', '2')", false)
    ));
    assert!(!evaluate_filter(
        &log,
        &compile_filter("a NOT IN ('1')", false)
    ));
    assert!(!evaluate_filter(
        &log,
        &compile_filter("a > 'not-a-number'", false)
    ));
    assert!(!evaluate_filter(&log, &compile_filter("a ==", false)));
    assert!(!evaluate_filter(&log, &compile_filter("()", false)));

    // 2. Scrubbing: trace scrub on empty attribute, named key on span event & link, SensitiveKeys on event
    let rules = compile_scrub_rules(vec![
        ScrubRule {
            id: "r-named-ev".into(),
            name: "named".into(),
            pattern_type: ScrubPatternType::NamedKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec!["custom_pii_field".into()],
            sort_order: 1,
        },
        ScrubRule {
            id: "r-sens-ev".into(),
            name: "sens".into(),
            pattern_type: ScrubPatternType::SensitiveKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Hash,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 2,
        },
        ScrubRule {
            id: "r-email-body".into(),
            name: "email".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Mask,
            fields_to_scrub: ScrubFieldsTarget::Body,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 3,
        },
    ]);
    let mut span = make_span(
        "call alice@example.com",
        "SPAN_KIND_CLIENT",
        &[
            ("empty_attr", ""),
            ("custom_pii_field", "val"),
            ("other", "ok"),
        ],
    );
    span.events = vec![json!({
        "name": "exception",
        "attributes": { "custom_pii_field": "ev-pii", "api_key": "k1", "empty": "", "num": 42 }
    })];
    span.links = vec![json!({
        "attributes": { "custom_pii_field": "lk-pii", "empty": "", "num": 1 }
    })];
    let mut sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.attributes.get("custom_pii_field").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        span.events[0]["attributes"]["custom_pii_field"],
        "[REDACTED]"
    );
    assert_eq!(
        span.links[0]["attributes"]["custom_pii_field"],
        "[REDACTED]"
    );

    // 3. Scrub mask edge cases: short digits (<4) for Card/SSN/Phone, IPv6 mapped IPv4
    assert!(scrub_mask_value("12", ScrubPatternType::CreditCard).contains("****"));
    assert!(scrub_mask_value("12", ScrubPatternType::Ssn).contains("***"));
    assert!(scrub_mask_value("12", ScrubPatternType::PhoneNumber).contains("***"));

    // 4. KeyValueParser: quoted values with spaces, escaped chars, unquoted pairs
    let pairs = parse_key_value_pairs("a=\"hello world\" b='foo bar' bare c=3", None, None);
    assert_eq!(pairs.len(), 3);

    // 5. MetricPipelineRuleService: service-scoped rule skips non-matching service,
    //    RenameAttribute missing source, RemoveAttribute missing key, RenameMetric empty target
    let noop_rules = vec![
        MetricPipelineRule {
            id: "other-svc".into(),
            service_id: Some("other-svc".into()),
            rule_type: MetricPipelineRuleType::Drop,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 1,
        },
        MetricPipelineRule {
            id: "ren-miss".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RenameAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: Some("absent".into()),
            rename_to_key: Some("dst".into()),
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 2,
        },
        MetricPipelineRule {
            id: "rem-miss".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RemoveAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: Some("absent".into()),
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 3,
        },
        MetricPipelineRule {
            id: "ren-m-empty".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RenameMetric,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: Some(String::new()),
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 4,
        },
        MetricPipelineRule {
            id: "red-miss".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::RedactAttribute,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: Some("absent".into()),
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 5,
        },
    ];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("keep.m", "svc-1", &[]),
        &noop_rules,
        || 0.5
    )
    .is_some());

    // 6. LLM: override with longer prefix beats shorter override, and equal prefix beats built-in
    let two_ovs = vec![
        LlmModelPrice {
            model_prefix: "gpt-4".into(),
            input_price_per_million: 10.0,
            output_price_per_million: 20.0,
            cache_read_price_per_million: None,
            cache_write_price_per_million: None,
            long_prompt: None,
        },
        LlmModelPrice {
            model_prefix: "gpt-4o-mini".into(),
            input_price_per_million: 0.1,
            output_price_per_million: 0.2,
            cache_read_price_per_million: None,
            cache_write_price_per_million: None,
            long_prompt: None,
        },
    ];
    let p = LlmModelPriceService::find_price("gpt-4o-mini-2024", &two_ovs)
        .ok_or("expected longest override")?;
    assert_eq!(p.model_prefix, "gpt-4o-mini");

    // Non-LLM span untouched
    let mut plain_span = make_span("GET /ok", "SPAN_KIND_SERVER", &[("http.method", "GET")]);
    LlmModelPriceService::enrich_span(&mut plain_span, &[]);
    assert!(!plain_span.is_llm_span);

    Ok(())
}

#[test]
fn pipelines_complete_operator_processor_and_scrub_polish() -> TestResult {
    // 1. Filter parser & evaluator remaining branches (NOT, IN with non-ident stop, missing value, Log fields)
    let log = make_log("alpha beta", "INFO", 9, &[("k", "10"), ("x", "v")]);
    assert!(evaluate_filter(
        &log,
        &compile_filter("NOT (k = '99')", false)
    ));
    assert!(!evaluate_filter(&log, &compile_filter("k IN ( = )", false)));
    assert!(!evaluate_filter(&log, &compile_filter("k LIKE", false)));
    assert!(!evaluate_filter(&log, &compile_filter("k < 'abc'", false)));
    assert!(!evaluate_filter(&log, &compile_filter("k <= 'abc'", false)));
    assert!(!evaluate_filter(&log, &compile_filter("k >= 'abc'", false)));

    // 2. scrub_hash_token empty project_id returns [REDACTED]
    assert_eq!(scrub_hash_token("sec", "   ", "val"), SCRUB_REDACTED_TEXT);
    // scrub_mask_value Email with trailing dot (`a@b.`): its first character and its ending, as
    // Node's `ScrubAction.mask` leaves it.
    assert_eq!(
        scrub_mask_value("a@b.", ScrubPatternType::Email),
        "a***@***."
    );

    // 3. LogPipelineProcessor: remove source_key when preserve_source=false & target_key != source_key,
    //    SeverityRemapper non-matching mapping, CategoryProcessor non-matching, GrokParser invalid pattern,
    //    KeyValueParser non-empty body with bare non-kv token
    let mut l2 = make_log("just-a-word", "INFO", 9, &[("s", "v")]);
    let lp2 = vec![LogPipeline {
        id: "p".into(),
        name: "p".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            LogPipelineProcessor::AttributeRemapper {
                source_key: "s".into(),
                target_key: "t".into(),
                preserve_source: false,
                override_on_conflict: true,
            },
            LogPipelineProcessor::SeverityRemapper {
                source_key: "severityText".into(),
                mappings: vec![SeverityMapping {
                    match_value: "NO_MATCH".into(),
                    severity_text: "ERROR".into(),
                }],
            },
            LogPipelineProcessor::CategoryProcessor {
                target_key: "cat".into(),
                categories: vec![CategoryRule {
                    name: "c".into(),
                    filter_query: "severityText = 'FATAL'".into(),
                }],
            },
            LogPipelineProcessor::GrokParser {
                source: "body".into(),
                pattern: "%{NO_SUCH:x}".into(),
                target_prefix: None,
            },
            LogPipelineProcessor::KeyValueParser {
                source: "body".into(),
                pair_delimiter: None,
                kv_delimiter: None,
                target_prefix: None,
                override_on_conflict: false,
            },
        ],
    }];
    LogPipelineService::process_log(&mut l2, &lp2);
    assert!(!l2.attributes.contains_key("s"));
    assert_eq!(l2.attributes.get("t").map(String::as_str), Some("v"));

    // 4. TracePipelineProcessor: AttributeRemapper preserve_source=false actually deletes source_key,
    //    SpanNameRemapper/StatusRemapper/SpanKindRemapper non-matching & missing source
    let mut sp2 = make_span("op", "SPAN_KIND_INTERNAL", &[("s", "v"), ("st", "nope")]);
    let tp2 = vec![TracePipeline {
        id: "t".into(),
        name: "t".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            TracePipelineProcessor::AttributeRemapper {
                source_key: "s".into(),
                target_key: "t".into(),
                preserve_source: false,
                override_on_conflict: true,
            },
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "name".into(),
                mappings: vec![SpanNameMapping {
                    match_value: "NO_MATCH".into(),
                    new_name: "x".into(),
                }],
            },
            TracePipelineProcessor::StatusRemapper {
                source_key: "missing_st".into(),
                mappings: vec![],
            },
            TracePipelineProcessor::StatusRemapper {
                source_key: "st".into(),
                mappings: vec![SpanStatusMapping {
                    match_value: "NO_MATCH".into(),
                    status_code: 2,
                    status_message: None,
                }],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "kind".into(),
                mappings: vec![SpanKindMapping {
                    match_value: "NO_MATCH".into(),
                    kind: "SPAN_KIND_SERVER".into(),
                }],
            },
        ],
    }];
    TracePipelineService::process_span(&mut sp2, &tp2, &[]);
    assert!(!sp2.attributes.contains_key("s"));
    assert_eq!(sp2.attributes.get("t").map(String::as_str), Some("v"));

    // 5. MetricPipelineRuleService: Filter rule passing + RenameMetric non-matching filter
    let m_pass = vec![
        MetricPipelineRule {
            id: "f-pass".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::Filter,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 1,
        },
        MetricPipelineRule {
            id: "nomatch".into(),
            service_id: None,
            rule_type: MetricPipelineRuleType::Drop,
            filter_condition: MetricFilterCombinator::All,
            filters: vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::MetricName,
                attribute_key: None,
                condition_type: MetricFilterConditionType::Equals,
                value: Some("other".into()),
            }],
            rename_from_key: None,
            rename_to_key: None,
            add_attribute_key: None,
            add_attribute_value: None,
            redact_replacement: None,
            sample_percentage: None,
            sort_order: 2,
        },
    ];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("m1", "svc-1", &[]),
        &m_pass,
        || 0.0
    )
    .is_some());

    // 6. LLM: non-numeric token/cost strings safely ignored
    let mut sp_nan = make_span(
        "chat",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("gen_ai.request.model", "gpt-4o"),
            ("gen_ai.usage.input_tokens", "not-a-number"),
            ("gen_ai.usage.cost", "NaN"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut sp_nan, &[]);
    assert_eq!(sp_nan.llm_input_tokens, 0);
    assert_eq!(sp_nan.llm_cost, 0.0);

    Ok(())
}

#[test]
fn pipelines_final_98_percent_polish() -> TestResult {
    // 1. KeyValueParser trailing whitespace + empty key skipped
    let kvs = parse_key_value_pairs("  a=1   =bad  b=2  ", None, None);
    assert_eq!(kvs.len(), 2);

    // 2. Scrubbing log with body = None & span with name = None, status_message = None
    let email_rule = compile_scrub_rules(vec![ScrubRule {
        id: "e".into(),
        name: "e".into(),
        pattern_type: ScrubPatternType::Email,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: vec![],
        sort_order: 1,
    }]);
    let mut l_none = make_log("", "INFO", 9, &[]);
    l_none.body = None;
    let mut sc = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut l_none, &email_rule, "sec", Utc::now(), &mut sc);
    assert!(l_none.body.is_none());

    let mut sp_none = make_span("", "SPAN_KIND_INTERNAL", &[]);
    sp_none.name = None;
    sp_none.status_message = None;
    TraceScrubRuleService::scrub_span(&mut sp_none, &email_rule, "sec", Utc::now(), &mut sc);
    assert!(sp_none.name.is_none());

    // 3. LLM: shorter custom override loses to longer built-in catalog entry (`gpt-4o-mini` vs custom `gpt-4`)
    let short_ov = vec![LlmModelPrice {
        model_prefix: "gpt-4".into(),
        input_price_per_million: 99.0,
        output_price_per_million: 99.0,
        cache_read_price_per_million: None,
        cache_write_price_per_million: None,
        long_prompt: None,
    }];
    let chosen = LlmModelPriceService::find_price("gpt-4o-mini", &short_ov)
        .ok_or("expected longer builtin")?;
    assert_eq!(chosen.model_prefix, "gpt-4o-mini");

    // 4. Filter: Log with body = None, Span with name = None / kind = None / status_code = None
    assert!(!evaluate_filter(
        &l_none,
        &compile_filter("body = 'x'", false)
    ));
    sp_none.kind = None;
    sp_none.status_code = None;
    assert!(!evaluate_filter(
        &sp_none,
        &compile_filter("name = 'x' OR kind = 'y' OR statusCode = '2'", false)
    ));

    // 5. LLM response_model fallback when request_model absent + cache token attrs + total_tokens
    let mut sp_resp_only = make_span(
        "chat",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "anthropic"),
            ("gen_ai.response.model", "claude-3-5-sonnet-20241022"),
            ("gen_ai.usage.input_tokens", "500"),
            ("gen_ai.usage.output_tokens", "100"),
            ("gen_ai.usage.cache_read_input_tokens", "200"),
            ("gen_ai.usage.cache_creation_input_tokens", "50"),
            ("gen_ai.usage.total_tokens", "600"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut sp_resp_only, &[]);
    assert_eq!(
        sp_resp_only.llm_request_model.as_deref(),
        Some("claude-3-5-sonnet-20241022")
    );
    assert!(sp_resp_only.llm_cost > 0.0);

    // 6. Trace scrub non-object events/links skipped cleanly & attribute key_set filter
    let mut sp_weird = make_span(
        "op",
        "SPAN_KIND_CLIENT",
        &[("email_a", "a@b.com"), ("email_b", "c@d.com")],
    );
    sp_weird.events = vec![json!(42), json!({"name": "e", "attributes": {"k": 123}})];
    sp_weird.links = vec![json!(99), json!({"attributes": {"k": true}})];
    let keyset_rule = compile_scrub_rules(vec![ScrubRule {
        id: "ks".into(),
        name: "ks".into(),
        pattern_type: ScrubPatternType::Email,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Attributes,
        service_id: None,
        service_name: None,
        attribute_keys: vec!["email_a".into()],
        sort_order: 1,
    }]);
    TraceScrubRuleService::scrub_span(&mut sp_weird, &keyset_rule, "sec", Utc::now(), &mut sc);
    assert_eq!(
        sp_weird.attributes.get("email_a").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        sp_weird.attributes.get("email_b").map(String::as_str),
        Some("c@d.com")
    );

    // 7. InMemoryScrubRuleStore default & empty project returns Ok(empty)
    let st = InMemoryScrubRuleStore::default();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    assert!(rt
        .block_on(LogScrubRuleService::load_compiled(&st, "none"))?
        .is_empty());

    // 8. Grok pattern with non-capturing macro `%{IP}` and escaped literal chars
    assert!(compile_grok_pattern("%{IP} [literal] (paren)").is_some());

    Ok(())
}

#[test]
fn filter_queries_that_crashed_the_tokenizer_compile_safely() {
    // A backslash before a multi-byte character escapes the whole character
    // (it used to split it and panic on the next slice); Node's tokenizer
    // takes the next character as it is.
    let log = make_log("é", "INFO", 9, &[]);
    assert!(evaluate_filter(
        &log,
        &compile_filter(r"body = '\é'", false)
    ));

    // A `!` not followed by `=` cannot be parsed (Node's tokenizer stops
    // advancing on it and never returns; the old Rust one looped pushing
    // empty identifiers until memory ran out): the query never matches,
    // not even where an empty query would.
    assert!(!evaluate_filter(
        &log,
        &compile_filter("body = 'é' AND !", false)
    ));
    assert!(!evaluate_filter(&log, &compile_filter("!", true)));
}

#[test]
fn filters_read_queries_as_nodes_log_filter_evaluator_does() {
    // Each query's answer is what Node's compileFilter and
    // evaluateCompiledFilter (LogFilterEvaluator.ts) give for this record.
    let log = make_log(
        "user_id 5 failed\nsecond line",
        "WARN",
        13,
        &[("env", "prod"), ("k", "10")],
    );
    for (query, node) in [
        // LIKE without `%` is a substring, its `_` literal; with `%`, an
        // anchored pattern whose `%` and `_` do not cross a line break.
        ("body LIKE 'user_id'", true),
        ("severityText LIKE 'w_rn'", false),
        ("severityText LIKE 'w_rn%'", true),
        ("body LIKE '%failed%'", false),
        ("body LIKE 'user%'", false),
        // Only `=`, `!=`, LIKE and IN are operators: anything else fails to
        // parse, and an unparsable filter never matches.
        ("k > 5", false),
        ("body CONTAINS 'user'", false),
        ("env NOT IN ('dev')", false),
        ("NOT env = 'dev'", true),
        // A comma is part of a word, so a list item written straight after
        // a comma is passed over, as is an unquoted item after `(`.
        ("env IN ('dev','prod')", false),
        ("env IN ('dev', 'prod')", true),
        ("env IN (prod)", false),
        // An IN list without parentheses takes every later value.
        ("env IN 'prod' AND k = '99'", true),
        // A field is a word, never a quoted string; a value may be either.
        ("'env' = 'prod'", false),
        ("env = prod", true),
        ("env='prod' OR k='99'", true),
        ("env = 'prod' AND", false),
        ("(env = 'prod'", true),
        // JavaScript's white space, a no-break space among it, separates.
        ("env\u{a0}= 'prod'", true),
    ] {
        assert_eq!(
            evaluate_filter(&log, &compile_filter(query, false)),
            node,
            "{query}"
        );
    }

    // Keywords are whole words in any case; `ORDER` and `INDEX` are fields.
    let cased = make_log("x", "INFO", 9, &[("ORDER", "1"), ("INDEX", "2")]);
    assert!(evaluate_filter(
        &cased,
        &compile_filter("ORDER = '1' and INDEX in ('2')", false)
    ));
    // A backslash ending the query is kept.
    let slash = make_log("a\\", "INFO", 9, &[]);
    assert!(evaluate_filter(
        &slash,
        &compile_filter("body = 'a\\", false)
    ));
    // `_` is no carriage return either, as JavaScript's `.` is none.
    let cr = make_log("a\rb", "INFO", 9, &[]);
    assert!(!evaluate_filter(
        &cr,
        &compile_filter("body LIKE 'a_b%'", false)
    ));
    // A query of white space alone, JavaScript's included, is empty.
    assert!(evaluate_filter(&slash, &compile_filter("\u{feff}", true)));
}

fn metric_rule(rule_type: MetricPipelineRuleType, sort_order: i32) -> MetricPipelineRule {
    MetricPipelineRule {
        id: format!("rule-{sort_order}"),
        service_id: None,
        rule_type,
        filter_condition: MetricFilterCombinator::All,
        filters: vec![],
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order,
    }
}

#[test]
fn remove_and_redact_attribute_rules_name_their_key_as_node_reads_it() -> TestResult {
    // MetricPipelineEngine.ts reads the key of both from addAttributeKey
    // alone ("For AddAttribute / RemoveAttribute / RedactAttribute: the
    // attribute key to act on"); a rule naming it only in renameFromKey
    // changes nothing.
    let mut remove = metric_rule(MetricPipelineRuleType::RemoveAttribute, 1);
    remove.rename_from_key = Some("a".into());
    let mut redact = metric_rule(MetricPipelineRuleType::RedactAttribute, 2);
    redact.rename_from_key = Some("b".into());
    let row = make_metric("m", "svc-1", &[("a", "1"), ("b", "2")]);
    let out =
        MetricPipelineRuleService::apply_rules(row, &[remove, redact], || 0.0).ok_or("dropped")?;
    assert_eq!(out.attributes.get("a").map(String::as_str), Some("1"));
    assert_eq!(out.attributes.get("b").map(String::as_str), Some("2"));
    Ok(())
}

#[test]
fn metrics_renamed_into_oneuptime_names_are_dropped() -> TestResult {
    // The name the pipeline ends with counts, and only when it differs from the name the metric
    // came with. Each rule renames what the one before it named.
    let renamed = |from: &str, to: &[&str]| {
        let named = std::iter::once(&from).chain(to);
        let rules: Vec<MetricPipelineRule> = to
            .iter()
            .zip(named)
            .zip(1..)
            .map(|((new_name, name), order)| {
                let mut rule = metric_rule(MetricPipelineRuleType::RenameMetric, order);
                rule.rename_from_key = Some((*name).to_string());
                rule.rename_to_key = Some((*new_name).to_string());
                rule
            })
            .collect();
        MetricPipelineRuleService::apply_rules(make_metric(from, "svc-1", &[]), &rules, || 0.0)
            .map(|row| row.name)
    };
    for reserved in [
        "oneuptime.rum.session.replay.bytes",
        "oneuptime.rum.product.clicks",
        "oneuptime.kubernetes.cost.cpu",
        "oneuptime.vmware.swap.rate",
        "oneuptime.telemetry.budget.bytes",
        "oneuptime.telemetry.usage.rows",
        // In any case and with blanks around it, U+FEFF and the Kelvin sign included.
        "\u{feff} OneUptime.\u{212A}ubernetes.Cost.cpu",
        " oneuptime.rum.session.replay.bytes",
    ] {
        assert_eq!(renamed("app.m", &[reserved]), None, "{reserved:?}");
    }
    // A reserved name passed through on the way is no reason to drop...
    assert_eq!(
        renamed("app.m", &["oneuptime.rum.product.x", "app.n"]).as_deref(),
        Some("app.n")
    );
    // ...nor one the metric already had.
    assert_eq!(
        renamed(
            "oneuptime.kubernetes.cost.cpu",
            &["oneuptime.kubernetes.cost.cpu"]
        )
        .as_deref(),
        Some("oneuptime.kubernetes.cost.cpu")
    );
    assert!(is_reserved_metric_name("oneuptime.vmware.swap.rate"));
    Ok(())
}

#[test]
fn llm_prices_are_looked_up_as_nodes_llm_cost_catalog_looks_them_up() {
    // Expected costs are Node's LlmCostCatalogUtil.computeCostInUSD for the
    // same model, tokens and project overrides.
    let price = |prefix: &str, input: f64, output: f64, cache: Option<(f64, f64)>| LlmModelPrice {
        model_prefix: prefix.to_string(),
        input_price_per_million: input,
        output_price_per_million: output,
        cache_read_price_per_million: cache.map(|(read, _)| read),
        cache_write_price_per_million: cache.map(|(_, write)| write),
        long_prompt: None,
    };
    let overrides = vec![
        price("jamba", 2.0, 8.0, None),
        price("my-model", 1.0, 2.0, Some((0.1, 5.0))),
        price(" MODÈLE ", 3.0, 3.0, None),
    ];
    // "ai21." is a routing prefix, as "anthropic." is.
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("ai21.jamba-1-5-large", 1000, 100, 0, 0, &overrides),
        Some(0.0028)
    );
    // A project override is priced by input and output alone: its cached
    // tokens cost the input price, whatever cache prices it carries.
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("my-model-v1", 1000, 100, 500, 200, &overrides),
        Some(0.0012)
    );
    // On equal length an override beats a built-in entry, even one found
    // for an earlier candidate ("gpt-4o" matches the first, the override
    // "gpt-4x" the last segment).
    let tie = vec![price("gpt-4x", 7.0, 7.0, None)];
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("gpt-4o/gpt-4x", 1000, 0, 0, 0, &tie),
        Some(0.007)
    );
    // Routing prefixes and the last path segment are candidates; an empty
    // remainder or segment is not.
    assert_eq!(
        LlmModelPriceService::normalized_candidates(" US.Anthropic.model-x.1/ "),
        vec![
            "us.anthropic.model-x.1/",
            "anthropic.model-x.1/",
            "model-x.1/"
        ]
    );
    assert_eq!(
        LlmModelPriceService::normalized_candidates("us."),
        vec!["us."]
    );
    // Prefix and model are lowercased in full, not in ASCII alone.
    assert_eq!(
        LlmModelPriceService::compute_cost_usd("modèle-x", 1000, 0, 0, 0, &overrides),
        Some(0.003)
    );
}

type PairRules = std::collections::HashMap<(i32, i32), String>;

/// Every call goes through this one loader type, so all of them exercise
/// the same compiled copy of `get_or_load`.
async fn load_pairs(
    cache: &PipelineRuleCache<PairRules>,
    fresh: Result<PairRules, String>,
) -> Result<PairRules, String> {
    cache
        .get_or_load("proj-pairs", || async move { fresh })
        .await
}

/// A pub/sub whose one subscription the test can close, as a broker
/// connection that goes away closes it.
#[derive(Default)]
struct ClosablePubSub(parking_lot::Mutex<Option<tokio::sync::mpsc::Sender<String>>>);

#[async_trait::async_trait]
impl ou_cache::PubSubBackend for ClosablePubSub {
    async fn publish(&self, _channel: &str, payload: String) -> Result<(), ou_cache::CacheError> {
        let subscriber = self.0.lock().clone();
        if let Some(tx) = subscriber {
            let _ = tx.send(payload).await;
        }
        Ok(())
    }

    async fn subscribe(
        &self,
        _channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, ou_cache::CacheError> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        *self.0.lock() = Some(tx);
        Ok(rx)
    }
}

#[tokio::test]
async fn rule_cache_skips_what_it_cannot_store_or_read_and_its_listener_ends_with_its_channel(
) -> TestResult {
    use ou_cache::CacheBackend;

    let backend = Arc::new(LocalCacheBackend::new(100));
    let pubsub = Arc::new(ClosablePubSub::default());
    let cache = PipelineRuleCache::<PairRules>::new(
        "pairs",
        Duration::from_secs(60),
        Arc::clone(&backend) as _,
        Arc::clone(&pubsub) as _,
    );
    let listener = cache.spawn_invalidation_listener().await?;
    let some_pairs: PairRules = [((1, 2), "x".to_string())].into_iter().collect();

    // Rules JSON cannot hold (tuple keys) are returned but not cached...
    assert_eq!(
        load_pairs(&cache, Ok(some_pairs.clone())).await?,
        some_pairs
    );
    assert_eq!(backend.get("telemetry:rules:pairs:proj-pairs").await?, None);
    // ...while rules it can hold are cached and then served from the cache.
    assert_eq!(
        load_pairs(&cache, Ok(PairRules::new())).await?,
        PairRules::new()
    );
    assert_eq!(
        load_pairs(&cache, Ok(some_pairs.clone())).await?,
        PairRules::new()
    );

    // A cached value that no longer reads as the rules is loaded afresh,
    // and the loader's error is the caller's.
    backend
        .set(
            "telemetry:rules:pairs:proj-pairs",
            "[1]".into(),
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(
        load_pairs(&cache, Err("store down".into())).await,
        Err("store down".into())
    );

    // An invalidation evicts the cached rules; once the channel closes, the
    // listener ends on its own.
    assert_eq!(
        load_pairs(&cache, Ok(PairRules::new())).await?,
        PairRules::new()
    );
    cache.invalidate_and_broadcast("proj-pairs").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(backend.get("telemetry:rules:pairs:proj-pairs").await?, None);
    pubsub.0.lock().take();
    tokio::time::timeout(Duration::from_secs(5), listener).await??;
    Ok(())
}

#[test]
fn filters_scrubs_processors_and_metric_rules_take_their_less_trodden_paths() -> TestResult {
    // LIKE with `%` escapes the pattern's own regex characters.
    let dotted = make_log("xa.by", "INFO", 9, &[]);
    assert!(evaluate_filter(
        &dotted,
        &compile_filter("body LIKE '%a.b%'", false)
    ));
    let undotted = make_log("xaZby", "INFO", 9, &[]);
    assert!(!evaluate_filter(
        &undotted,
        &compile_filter("body LIKE '%a.b%'", false)
    ));
    // A field the record does not have reads as empty text.
    assert!(evaluate_filter(
        &dotted,
        &compile_filter("missing = ''", false)
    ));
    // A span's `attributes.` field falls back to its resource attribute.
    let span = make_span("GET /", "SPAN_KIND_SERVER", &[("resource.env", "prod")]);
    assert!(evaluate_filter(
        &span,
        &compile_filter("attributes.env = 'prod'", false)
    ));

    // Drop filters are kept in sort order.
    let rule = |id: &str, sort_order: i32| DropFilterRule {
        id: id.into(),
        name: id.into(),
        filter_query: "body = 'x'".into(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order,
    };
    let compiled = LogDropFilterService::compile(vec![rule("late", 2), rule("early", 1)], false);
    let order: Vec<&str> = compiled.iter().map(|f| f.rule.id.as_str()).collect();
    assert_eq!(order, ["early", "late"]);

    // Grok: a multi-byte literal, an unclosed `%{` (text as any other), and an
    // optional group that took no part.
    assert!(compile_grok_pattern("%{WORD").is_some());
    let mut log = make_log("éabc", "INFO", 9, &[("keep", "1")]);
    let pipelines = vec![LogPipeline {
        id: "p".into(),
        name: "p".into(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![
            LogPipelineProcessor::GrokParser {
                source: "body".into(),
                pattern: "é%{WORD:w}(?: %{NUMBER:n})?".into(),
                target_prefix: None,
            },
            LogPipelineProcessor::AttributeRemapper {
                source_key: "keep".into(),
                target_key: "kept".into(),
                preserve_source: true,
                override_on_conflict: true,
            },
        ],
    }];
    LogPipelineService::process_log(&mut log, &pipelines);
    assert_eq!(log.attributes.get("w").map(String::as_str), Some("abc"));
    assert!(!log.attributes.contains_key("n"));
    assert_eq!(log.attributes.get("keep").map(String::as_str), Some("1"));
    assert_eq!(log.attributes.get("kept").map(String::as_str), Some("1"));

    // Metric rules: two service rules run in sort order; renaming or
    // removing an attribute the row lacks changes nothing.
    let mut first = metric_rule(MetricPipelineRuleType::AddAttribute, 2);
    first.service_id = Some("svc-1".into());
    first.add_attribute_key = Some("stage".into());
    first.add_attribute_value = Some("second".into());
    let mut second = metric_rule(MetricPipelineRuleType::AddAttribute, 1);
    second.service_id = Some("svc-1".into());
    second.add_attribute_key = Some("stage".into());
    second.add_attribute_value = Some("first".into());
    let mut rename = metric_rule(MetricPipelineRuleType::RenameAttribute, 3);
    rename.rename_from_key = Some("absent".into());
    rename.rename_to_key = Some("other".into());
    let mut remove = metric_rule(MetricPipelineRuleType::RemoveAttribute, 4);
    remove.add_attribute_key = Some("absent".into());
    // Rules missing the key they act on change nothing either.
    let mut rename_to_nothing = metric_rule(MetricPipelineRuleType::RenameAttribute, 5);
    rename_to_nothing.rename_from_key = Some("stage".into());
    let add_nothing = metric_rule(MetricPipelineRuleType::AddAttribute, 6);
    let out = MetricPipelineRuleService::apply_rules(
        make_metric("m", "svc-1", &[]),
        &[
            first,
            second,
            rename,
            remove,
            rename_to_nothing,
            add_nothing,
        ],
        || 0.0,
    )
    .ok_or("dropped")?;
    assert_eq!(
        out.attributes.get("stage").map(String::as_str),
        Some("second")
    );
    assert_eq!(out.attributes.len(), 1);
    assert!(!out.attributes.contains_key("other"));

    // Built-in prefixes: a size suffix or a tag is no later version.
    assert!(LlmModelPriceService::builtin_prefix_matches(
        "gpt-4",
        "gpt-4-32k"
    ));
    assert!(LlmModelPriceService::builtin_prefix_matches(
        "gpt-4", "gpt-4:0"
    ));

    // LLM attributes: the first key holding text, or a finite number, wins.
    let mut llm = make_span(
        "chat",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("gen_ai.request.model", "   "),
            ("llm.model_name", "gpt-4o"),
            ("gen_ai.usage.input_tokens", "inf"),
            ("gen_ai.usage.prompt_tokens", "lots"),
            ("llm.token_count.prompt", "120"),
            ("gen_ai.usage.cost", "NaN"),
            ("gen_ai.usage.cost_usd", "free"),
            ("gen_ai.usage.total_cost", "0.5"),
        ],
    );
    LlmModelPriceService::enrich_span(&mut llm, &[]);
    assert_eq!(llm.llm_request_model.as_deref(), Some("gpt-4o"));
    assert_eq!(llm.llm_input_tokens, 120);
    assert!((llm.llm_cost - 0.5).abs() < 1e-9);
    Ok(())
}

fn custom_scrub(pattern: &str, body: &str) -> Option<String> {
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "custom".into(),
        name: "custom".into(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(pattern.into()),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Body,
        service_id: None,
        service_name: None,
        attribute_keys: vec![],
        sort_order: 1,
    }]);
    let mut log = make_log(body, "INFO", 9, &[]);
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    log.body
}

#[test]
fn custom_scrub_patterns_are_compiled_as_written() {
    // Node's compileScrubRuleCustomRegex compiles the pattern as it is
    // stored: its leading space is part of what it matches.
    assert_eq!(
        custom_scrub(" x", "a x xb").as_deref(),
        Some("a[REDACTED][REDACTED]b")
    );
}

#[test]
fn custom_scrub_patterns_that_match_empty_text_scrub_as_nodes_do() {
    // Node keeps such a pattern (saved before the API refused it) and, as a
    // global JavaScript pattern, replaces every empty match too - even one
    // right after a match. Outputs from Node's LogScrubEngine.scrubLog.
    assert_eq!(
        custom_scrub("x*", "axxb").as_deref(),
        Some("[REDACTED]a[REDACTED][REDACTED]b[REDACTED]")
    );
    assert_eq!(
        custom_scrub(r"\b", "ab cd").as_deref(),
        Some("[REDACTED]ab[REDACTED] [REDACTED]cd[REDACTED]")
    );
    assert_eq!(
        custom_scrub("x*", "é").as_deref(),
        Some("[REDACTED]é[REDACTED]")
    );
}

/// What Node's own code makes of a scrub rule's saved keys
/// (`readScrubRuleKeys`, `toComparedScrubRuleKey`, `ScrubRuleKeyMatcher`),
/// printed by ts-node.
const NODE_SCRUB_RULE_KEYS: &str = include_str!("../fixtures/node_scrub_rule_keys.json");

#[test]
fn a_rules_keys_are_read_and_name_attributes_as_nodes_do() -> TestResult {
    let node: serde_json::Value = serde_json::from_str(NODE_SCRUB_RULE_KEYS)?;
    for case in node["readScrubRuleKeys"].as_array().ok_or("cases")? {
        let saved = match &case["saved"] {
            serde_json::Value::Null => None,
            saved => Some(saved),
        };
        assert_eq!(
            json!(read_scrub_rule_keys(saved)),
            case["keys"],
            "{}",
            case["saved"]
        );
    }
    for case in node["toComparedScrubRuleKey"].as_array().ok_or("cases")? {
        let key = case["key"].as_str().ok_or("a key")?;
        assert_eq!(
            json!(compared_scrub_rule_key(key)),
            case["compared"],
            "{key}"
        );
    }
    for case in node["matches"].as_array().ok_or("cases")? {
        let keys: Vec<String> = serde_json::from_value(case["keys"].clone())?;
        let attribute = case["attribute"].as_str().ok_or("an attribute")?;
        let matcher = ScrubRuleKeyMatcher::new(&keys);
        assert_eq!(
            json!(matcher.matches(attribute)),
            case["matches"],
            "{keys:?} {attribute}"
        );
        assert_eq!(
            matcher.is_empty(),
            keys.iter().all(|key| key.trim().is_empty())
        );
    }

    // A Named Attributes rule hides what its keys name, by a dotted prefix too.
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "named".into(),
        name: "named".into(),
        pattern_type: ScrubPatternType::NamedKeys,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: vec!["User".into()],
        sort_order: 1,
    }]);
    let mut log = make_log(
        "body",
        "INFO",
        9,
        &[
            ("user.email", "a@b.com"),
            ("user.0.name", "Ann"),
            ("username", "ann"),
        ],
    );
    let mut sc = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sc);
    assert_eq!(
        log.attributes.get("user.email").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        log.attributes.get("user.0.name").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        log.attributes.get("username").map(String::as_str),
        Some("ann")
    );
    Ok(())
}

/// A span holding an email address in every text a rule can read.
fn span_with_an_address_everywhere() -> SpanItemV3 {
    let mut span = make_span(
        "mail a@b.com",
        "SPAN_KIND_SERVER",
        &[("user.email", "a@b.com"), ("note", "c@d.com")],
    );
    span.status_message = Some("failed for a@b.com".into());
    span.events = vec![
        json!({
            "name": "sent to a@b.com",
            "attributes": { "user.email": "a@b.com", "count": 1 }
        }),
        // An event of no name has none to scrub.
        json!({ "attributes": { "count": 2 } }),
    ];
    span.links = vec![json!({ "attributes": { "user.email": "a@b.com" } })];
    span
}

/// Where a span still holds its address after `rule` ran.
fn left_after(pattern_type: ScrubPatternType, fields: ScrubFieldsTarget) -> Vec<&'static str> {
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "r".into(),
        name: "r".into(),
        pattern_type,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: fields,
        service_id: None,
        service_name: None,
        attribute_keys: match pattern_type {
            ScrubPatternType::NamedKeys => vec!["user".into()],
            _ => Vec::new(),
        },
        sort_order: 1,
    }]);
    let mut span = span_with_an_address_everywhere();
    let mut sc = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sc);
    let has = |text: Option<&str>| text.is_some_and(|text| text.contains("a@b.com"));
    let mut left = Vec::new();
    if has(span.name.as_deref()) {
        left.push("name");
    }
    if has(span.status_message.as_deref()) {
        left.push("status");
    }
    if has(span.attributes.get("user.email").map(String::as_str)) {
        left.push("attributes");
    }
    if has(span.links[0]["attributes"]["user.email"].as_str()) {
        left.push("links");
    }
    if has(span.events[0]["name"].as_str()) {
        left.push("event name");
    }
    if has(span.events[0]["attributes"]["user.email"].as_str()) {
        left.push("events");
    }
    left
}

#[test]
fn a_trace_rule_reads_what_its_scope_says_as_nodes_trace_engine_does() {
    use ScrubFieldsTarget::{All, Attributes, Body, Both, Events, Name};
    use ScrubPatternType::{Email, NamedKeys, SensitiveKeys};
    let everywhere = vec![
        "name",
        "status",
        "attributes",
        "links",
        "event name",
        "events",
    ];
    // All: every text a span stores; the log scope Both reads as All.
    assert!(left_after(Email, All).is_empty());
    assert!(left_after(Email, Both).is_empty());
    // Name: the span's name alone; the log scope Body reads as Name.
    for name_only in [Name, Body] {
        assert_eq!(
            left_after(Email, name_only),
            ["status", "attributes", "links", "event name", "events"]
        );
    }
    // Attributes: the span's own and its links', not its events'.
    assert_eq!(
        left_after(Email, Attributes),
        ["name", "status", "event name", "events"]
    );
    // Events: its events' attributes, not their names.
    assert_eq!(
        left_after(Email, Events),
        ["name", "status", "attributes", "links", "event name"]
    );
    // A Named Attributes rule reads the attributes its scope names; saved
    // for the name, which it cannot read, every one.
    assert_eq!(
        left_after(NamedKeys, Events),
        ["name", "status", "attributes", "links", "event name"]
    );
    assert_eq!(
        left_after(NamedKeys, Name),
        ["name", "status", "event name"]
    );
    assert_eq!(left_after(SensitiveKeys, Name), everywhere);

    // A Sensitive Attribute Keys rule reads every attribute, whatever its scope.
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "s".into(),
        name: "s".into(),
        pattern_type: SensitiveKeys,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: Name,
        service_id: None,
        service_name: None,
        attribute_keys: vec!["ignored".into()],
        sort_order: 1,
    }]);
    let mut span = make_span("op", "SPAN_KIND_SERVER", &[("password", "hunter2")]);
    span.events = vec![json!({ "name": "e", "attributes": { "password": "hunter2" } })];
    span.links = vec![json!({ "attributes": { "password": "hunter2" } })];
    let mut sc = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sc);
    assert_eq!(
        span.attributes.get("password").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        span.events[0]["attributes"]["password"],
        SCRUB_REDACTED_TEXT
    );
    assert_eq!(span.links[0]["attributes"]["password"], SCRUB_REDACTED_TEXT);
}

/// A filter is read, evaluated and freed one level at a time: one nested or chained past what a
/// person writes matches nothing, as one that cannot be read.
#[test]
fn a_filter_nested_too_deeply_matches_nothing() {
    let log = make_log("a line", "ERROR", 17, &[]);
    let term = "severityText = 'ERROR'";
    let levels = 50_000;
    for query in [
        format!("{}{term}{}", "(".repeat(levels), ")".repeat(levels)),
        format!("{}{term}", "NOT ".repeat(levels)),
        format!("{term}{}", format!(" OR {term}").repeat(levels)),
        format!("{term}{}", format!(" AND {term}").repeat(levels)),
    ] {
        assert!(!evaluate_filter(&log, &compile_filter(&query, true)));
    }
    for query in [
        format!("{}{term}{}", "(".repeat(100), ")".repeat(100)),
        format!("{}{term}", "NOT ".repeat(100)),
        format!("{term}{}", " OR severityText = 'INFO'".repeat(500)),
    ] {
        assert!(
            evaluate_filter(&log, &compile_filter(&query, false)),
            "{}",
            &query[..20]
        );
    }
}

/// Rows are kept at most as long as a retention may be set to, whatever number a row of settings
/// holds.
#[test]
fn a_retention_of_any_number_of_days_makes_a_date() {
    let now = chrono::DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default();
    for days in [3_650, 999_999_999, i64::MAX] {
        assert_eq!(
            ou_telemetry::otlp_codec::format_retention_date(now, days),
            "2036-12-14 09:33:20"
        );
    }
    assert_eq!(
        ou_telemetry::otlp_codec::format_retention_date(now, i64::MIN),
        "2026-12-18 09:33:20"
    );
}

/// What a rule finds in a text is what ingest scrubs of it: the readers lookup asks this of the
/// values a saved query filters on.
#[test]
fn a_rule_finds_in_a_text_what_ingest_scrubs_of_it() {
    let rule = |pattern_type: ScrubPatternType, custom_regex: Option<&str>| {
        compile_scrub_rules(vec![ScrubRule {
            id: "r".into(),
            name: "r".into(),
            pattern_type,
            custom_regex: custom_regex.map(str::to_string),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec!["user.email".into()],
            sort_order: 1,
        }])
    };
    let email = rule(ScrubPatternType::Email, None);
    assert!(does_scrub_rule_find(&email[0], "alice@example.com"));
    assert!(does_scrub_rule_find(&email[0], "to=alice%40example.com"));
    assert!(!does_scrub_rule_find(&email[0], "alice"));
    // An IP Address rule hides public and documentation addresses, and keeps a private one.
    let ip = rule(ScrubPatternType::IpAddress, None);
    assert!(does_scrub_rule_find(&ip[0], "203.0.113.7"));
    assert!(does_scrub_rule_find(&ip[0], "2001:db8::1"));
    assert!(!does_scrub_rule_find(&ip[0], "10.0.0.1"));
    // A Credit Card rule hides its own pattern's sixteen digits, in groups or not, those that fail
    // the Luhn check among them, and every card Data Security finds, an American Express number's
    // fifteen digits too; a timestamp's thirteen digits are no card (Node's
    // `ScrubBuiltInPatterns`).
    let card = rule(ScrubPatternType::CreditCard, None);
    assert!(does_scrub_rule_find(&card[0], "4111 1111 1111 1112"));
    assert!(does_scrub_rule_find(&card[0], "4111111111111111"));
    assert!(does_scrub_rule_find(&card[0], "4111111111111112"));
    assert!(does_scrub_rule_find(&card[0], "card 3782 822463 10005"));
    assert!(!does_scrub_rule_find(&card[0], "timestamp 1700000000000"));
    let custom = rule(ScrubPatternType::Custom, Some("ord-[0-9]+"));
    assert!(does_scrub_rule_find(&custom[0], "paid ord-1234"));
    assert!(!does_scrub_rule_find(&custom[0], "paid"));
    // A rule of keys finds nothing in a text: its key says what it hides.
    for keyed in [
        rule(ScrubPatternType::SensitiveKeys, None),
        rule(ScrubPatternType::NamedKeys, None),
    ] {
        assert!(!does_scrub_rule_find(&keyed[0], "password=hunter2"));
    }

    assert!(is_sensitive_attribute_key(
        "http.request.header.authorization"
    ));
    assert!(is_sensitive_attribute_key("user.API_KEY"));
    assert!(!is_sensitive_attribute_key("user.email"));
}

/// A rule of `pattern_type` hiding with `action` what it finds in `fields`, naming `keys`.
fn scrub_rule_of(
    pattern_type: ScrubPatternType,
    action: ScrubActionType,
    fields: ScrubFieldsTarget,
    keys: &[&str],
) -> ScrubRule {
    ScrubRule {
        id: format!("r-{pattern_type:?}"),
        name: format!("{pattern_type:?}"),
        pattern_type,
        custom_regex: None,
        scrub_action: action,
        fields_to_scrub: fields,
        service_id: None,
        service_name: None,
        attribute_keys: keys.iter().map(|key| (*key).to_string()).collect(),
        sort_order: 1,
    }
}

/// A rule of `pattern_type` hiding with Redact what it finds in `fields`, naming `keys`.
fn redacting(
    pattern_type: ScrubPatternType,
    fields: ScrubFieldsTarget,
    keys: &[&str],
) -> ScrubRule {
    scrub_rule_of(pattern_type, ScrubActionType::Redact, fields, keys)
}

/// A log's attribute value as a rule leaves it, "" when it has none.
fn log_value(log: &LogItemV3, key: &str) -> String {
    log.attributes.get(key).cloned().unwrap_or_default()
}

/// A Sensitive Attribute Keys or Named Attributes rule keeps the attribute holding the record's
/// own session id, or an AI call's conversation id, which its column keeps (#8924), and hides
/// every other value under such a key as before.
#[test]
fn a_key_targeted_rule_keeps_the_records_own_session_and_conversation_ids() {
    let sensitive = compile_scrub_rules(vec![redacting(
        ScrubPatternType::SensitiveKeys,
        ScrubFieldsTarget::Both,
        &[],
    )]);
    let mut sidecars = ScrubSidecars::default();
    let mut log = make_log(
        "page viewed",
        "INFO",
        9,
        &[
            ("session.id", "sess-1"),
            ("resource.session.id", " sess-1 "),
            ("session_id", "backend-login-session"),
            ("http.session.id", "sess-1"),
            ("cookie", "a=b"),
        ],
    );
    log.session_id = "sess-1".to_string();
    LogScrubRuleService::scrub_log(&mut log, &sensitive, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&log, "session.id"), "sess-1");
    // Read as its column reads it, trimmed.
    assert_eq!(log_value(&log, "resource.session.id"), " sess-1 ");
    assert_eq!(log_value(&log, "session_id"), SCRUB_REDACTED_TEXT);
    // The same id under a key it is not read from is hidden.
    assert_eq!(log_value(&log, "http.session.id"), SCRUB_REDACTED_TEXT);
    assert_eq!(log_value(&log, "cookie"), SCRUB_REDACTED_TEXT);

    // A session.id that is not the record's own is hidden, and so is one of a record with none.
    let mut other = make_log("page viewed", "INFO", 9, &[("session.id", "someone-else")]);
    other.session_id = "sess-1".to_string();
    LogScrubRuleService::scrub_log(&mut other, &sensitive, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&other, "session.id"), SCRUB_REDACTED_TEXT);
    let mut without = make_log("page viewed", "INFO", 9, &[("session.id", "sess-1")]);
    LogScrubRuleService::scrub_log(&mut without, &sensitive, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&without, "session.id"), SCRUB_REDACTED_TEXT);

    // A Named Attributes rule that names it keeps it too, and hides the rest it names.
    let named = compile_scrub_rules(vec![redacting(
        ScrubPatternType::NamedKeys,
        ScrubFieldsTarget::Attributes,
        &["session.id", "user.email"],
    )]);
    let mut named_log = make_log(
        "page viewed",
        "INFO",
        9,
        &[("session.id", "sess-1"), ("user.email", "jane@example.com")],
    );
    named_log.session_id = "sess-1".to_string();
    LogScrubRuleService::scrub_log(&mut named_log, &named, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&named_log, "session.id"), "sess-1");
    assert_eq!(log_value(&named_log, "user.email"), SCRUB_REDACTED_TEXT);

    // A pattern rule reads the value as before: a correlation id is no shelter from it.
    let custom = compile_scrub_rules(vec![ScrubRule {
        custom_regex: Some("sess-[0-9]+".to_string()),
        ..redacting(ScrubPatternType::Custom, ScrubFieldsTarget::Attributes, &[])
    }]);
    let mut custom_log = make_log("page viewed", "INFO", 9, &[("session.id", "sess-1")]);
    custom_log.session_id = "sess-1".to_string();
    LogScrubRuleService::scrub_log(&mut custom_log, &custom, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&custom_log, "session.id"), SCRUB_REDACTED_TEXT);

    // A browser span keeps its own session id; an event's attributes are read as before.
    let mut span = make_span(
        "GET /",
        "SPAN_KIND_CLIENT",
        &[("session.id", "sess-2"), ("cookie", "a=b")],
    );
    span.session_id = "sess-2".to_string();
    span.events = vec![json!({"name": "e", "attributes": {"session.id": "sess-2"}})];
    span.links = vec![json!({"attributes": {"session.id": "sess-2"}})];
    TraceScrubRuleService::scrub_span(&mut span, &sensitive, "sec", Utc::now(), &mut sidecars);
    let span_value =
        |span: &SpanItemV3, key: &str| span.attributes.get(key).cloned().unwrap_or_default();
    assert_eq!(span_value(&span, "session.id"), "sess-2");
    assert_eq!(span_value(&span, "cookie"), SCRUB_REDACTED_TEXT);
    assert_eq!(
        span.events[0]["attributes"]["session.id"],
        json!(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        span.links[0]["attributes"]["session.id"],
        json!(SCRUB_REDACTED_TEXT)
    );

    // An AI call keeps its conversation id, which its column reads once the span is scrubbed: a
    // conversation is no longer filed under the rule's text.
    let mut chat = make_span(
        "chat gpt-4o",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("langfuse.session.id", "chat-7"),
            ("traceloop.association.properties.session_id", "chat-7"),
            ("ai.telemetry.metadata.sessionId", "chat-8"),
        ],
    );
    TraceScrubRuleService::scrub_span(&mut chat, &sensitive, "sec", Utc::now(), &mut sidecars);
    assert_eq!(span_value(&chat, "langfuse.session.id"), "chat-7");
    assert_eq!(
        span_value(&chat, "traceloop.association.properties.session_id"),
        "chat-7"
    );
    // Not the conversation the column reads: hidden.
    assert_eq!(
        span_value(&chat, "ai.telemetry.metadata.sessionId"),
        SCRUB_REDACTED_TEXT
    );
    LlmModelPriceService::enrich_span(&mut chat, &[]);
    assert_eq!(chat.llm_conversation_id, "chat-7");

    // A span that is no AI call has no conversation id: langfuse.session.id is hidden.
    let mut plain = make_span(
        "GET /",
        "SPAN_KIND_SERVER",
        &[("langfuse.session.id", "chat-7")],
    );
    TraceScrubRuleService::scrub_span(&mut plain, &sensitive, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span_value(&plain, "langfuse.session.id"),
        SCRUB_REDACTED_TEXT
    );
}

/// What a Phone Number or SSN rule hides under a key that names its type (Node's
/// `ScrubEnginesUnderKeys.test.ts`, #11383): the pattern type, the key, the value, and what Mask
/// leaves of it.
const HIDDEN_UNDER_ITS_KEY: [(ScrubPatternType, &str, &str, &str); 5] = [
    // A national number alone.
    (
        ScrubPatternType::PhoneNumber,
        "user.phone",
        "02012345678",
        "***-***-5678",
    ),
    // One of nine digits.
    (
        ScrubPatternType::PhoneNumber,
        "customer.mobile",
        "612345678",
        "***-***-5678",
    ),
    // A whole value of a phone's shape.
    (
        ScrubPatternType::PhoneNumber,
        "phone_number",
        "020 1234 5678",
        "***-***-5678",
    ),
    // Nine digits in a row.
    (
        ScrubPatternType::Ssn,
        "customer.ssn",
        "536221234",
        "***-**-1234",
    ),
    (
        ScrubPatternType::Ssn,
        "applicant.social_security_number",
        "536221234",
        "***-**-1234",
    ),
];

/// What a Phone Number or SSN rule keeps: under a key that names nothing, or what passes no check.
const KEPT_UNDER_A_KEY: [(ScrubPatternType, &str, &str); 11] = [
    (ScrubPatternType::PhoneNumber, "order.id", "02012345678"),
    (ScrubPatternType::PhoneNumber, "request.number", "612345678"),
    (ScrubPatternType::PhoneNumber, "user.phones", "02012345678"),
    // Eleven digits no word names: a ten-digit text its own pattern hides, as Node's did.
    (ScrubPatternType::PhoneNumber, "duration_ns", "20123456789"),
    (ScrubPatternType::PhoneNumber, "user.phone", "000000000"),
    (ScrubPatternType::PhoneNumber, "user.phone", "n/a"),
    (ScrubPatternType::Ssn, "order.id", "536221234"),
    (ScrubPatternType::Ssn, "customer.ref", "536221234"),
    (ScrubPatternType::Ssn, "customer.ssn", "666221234"),
    (ScrubPatternType::Ssn, "customer.ssn", "123456789"),
    (ScrubPatternType::Ssn, "customer.ssn", "5362212345"),
];

const SCRUB_ACTIONS: [ScrubActionType; 3] = [
    ScrubActionType::Redact,
    ScrubActionType::Mask,
    ScrubActionType::Hash,
];

/// What `action` leaves of `value`, which a rule hides whole: Mask's `mask`, Hash's token of it.
fn left_of(action: ScrubActionType, value: &str, mask: &str) -> String {
    match action {
        ScrubActionType::Redact => SCRUB_REDACTED_TEXT.to_string(),
        ScrubActionType::Mask => mask.to_string(),
        ScrubActionType::Hash => scrub_hash_token("sec", "proj-1", value),
    }
}

/// A Phone Number or SSN rule reads a log's attribute as the key holding it says, as Data Security
/// reads it there (#11383), under each action; what no key names, or no check passes, it keeps.
#[test]
fn a_phone_or_ssn_rule_reads_a_logs_attribute_under_the_key_that_names_it() {
    let mut sidecars = ScrubSidecars::default();
    for action in SCRUB_ACTIONS {
        for (pattern_type, key, value, mask) in HIDDEN_UNDER_ITS_KEY {
            let rules = compile_scrub_rules(vec![scrub_rule_of(
                pattern_type,
                action,
                ScrubFieldsTarget::Both,
                &[],
            )]);
            let mut log = make_log(
                "signed up",
                "INFO",
                9,
                &[(key, value), ("http.method", "POST")],
            );
            LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
            assert_eq!(
                (action, key, log_value(&log, key)),
                (action, key, left_of(action, value, mask))
            );
            assert_eq!(log_value(&log, "http.method"), "POST");
            assert_eq!(log.body.as_deref(), Some("signed up"));
        }
        for (pattern_type, key, value) in KEPT_UNDER_A_KEY {
            let rules = compile_scrub_rules(vec![scrub_rule_of(
                pattern_type,
                action,
                ScrubFieldsTarget::Both,
                &[],
            )]);
            let mut log = make_log("ok", "INFO", 9, &[(key, value)]);
            LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
            assert_eq!(
                (action, key, log_value(&log, key)),
                (action, key, value.to_string())
            );
        }
    }

    // Typed in fullwidth digits, it is found too.
    for (pattern_type, key, value) in [
        (
            ScrubPatternType::PhoneNumber,
            "msisdn",
            "４４７７００９００１２３",
        ),
        (ScrubPatternType::Ssn, "ssn", "５３６２２１２３４"),
    ] {
        let rules =
            compile_scrub_rules(vec![redacting(pattern_type, ScrubFieldsTarget::Both, &[])]);
        let mut log = make_log("ok", "INFO", 9, &[(key, value)]);
        LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
        assert_eq!(log_value(&log, key), SCRUB_REDACTED_TEXT);
    }

    // A body is read as it is: no key names its value.
    for (pattern_type, value) in [
        (ScrubPatternType::PhoneNumber, "02012345678"),
        (ScrubPatternType::Ssn, "536221234"),
    ] {
        let rules =
            compile_scrub_rules(vec![redacting(pattern_type, ScrubFieldsTarget::Both, &[])]);
        let mut log = make_log(value, "INFO", 9, &[]);
        LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
        assert_eq!(log.body.as_deref(), Some(value));
    }

    // A rule that names attributes reads each under its own key, a dotted prefix too; a body-only
    // rule reads no attribute.
    let named = compile_scrub_rules(vec![redacting(
        ScrubPatternType::PhoneNumber,
        ScrubFieldsTarget::Both,
        &["user", "order.id"],
    )]);
    let mut log = make_log(
        "",
        "INFO",
        9,
        &[("user.phone", "02012345678"), ("order.id", "02012345678")],
    );
    LogScrubRuleService::scrub_log(&mut log, &named, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&log, "user.phone"), SCRUB_REDACTED_TEXT);
    assert_eq!(log_value(&log, "order.id"), "02012345678");
    let body_only = compile_scrub_rules(vec![redacting(
        ScrubPatternType::PhoneNumber,
        ScrubFieldsTarget::Body,
        &[],
    )]);
    let mut log = make_log("", "INFO", 9, &[("user.phone", "02012345678")]);
    LogScrubRuleService::scrub_log(&mut log, &body_only, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log_value(&log, "user.phone"), "02012345678");
}

/// A list or a map stored as its JSON text under a key that names a rule's type is read as Data
/// Security reads that text (#11383, #11500): each text and number it finds is hidden, a number as
/// the rule's text, and the JSON stays JSON with its keys as they were.
#[test]
fn a_list_or_a_map_under_a_key_that_names_it_keeps_its_shape() -> TestResult {
    let rules = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PhoneNumber, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::Ssn, ScrubFieldsTarget::Both, &[]),
    ]);
    let mut sidecars = ScrubSidecars::default();
    let mut log = log_of_lists(&[
        ("user.phone", r#"["02012345678","n/a","02087654321"]"#),
        ("customer.ssn", r#"["536221234",7]"#),
        ("applicant.ssn", r#"{"primary":"536221234","count":2}"#),
        ("customer.ssns", r#"{"primary":"536221234","count":2}"#),
        (
            "contact.phone",
            r#"[{"system":"phone","value":2012345678}]"#,
        ),
        (
            "user.phone_numbers",
            r#"{"02012345678":"home", "work": "tel: 02087654321"}"#,
        ),
        ("order.ids", r#"["02012345678",536221234]"#),
    ]);
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    let read = |key: &str| -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_str(&log_value(&log, key))
    };
    assert_eq!(
        read("user.phone")?,
        json!([SCRUB_REDACTED_TEXT, "n/a", SCRUB_REDACTED_TEXT])
    );
    assert_eq!(read("customer.ssn")?, json!([SCRUB_REDACTED_TEXT, 7]));
    assert_eq!(
        read("applicant.ssn")?,
        json!({"primary": SCRUB_REDACTED_TEXT, "count": 2})
    );
    // `customer.ssns` names nothing ("ssns" is no word for it): its text is read alone.
    assert_eq!(
        read("customer.ssns")?,
        json!({"primary": "536221234", "count": 2})
    );
    assert_eq!(
        read("contact.phone")?,
        json!([{"system": "phone", "value": SCRUB_REDACTED_TEXT}])
    );
    // A key is never changed; a text with an escape keeps it.
    assert_eq!(
        log_value(&log, "user.phone_numbers"),
        r#"{"02012345678":"home", "work": "tel: [REDACTED]"}"#
    );
    assert_eq!(log_value(&log, "order.ids"), r#"["02012345678",536221234]"#);
    Ok(())
}

/// The trace engine reads a span's, a link's and an event's attributes under their keys, an
/// event's under its event's name before its key, as Data Security names it (#11383); a number,
/// a list or a map only under a key that names the rule's type (#11500). A span's name and status
/// message are read as they are.
#[test]
fn a_phone_or_ssn_rule_reads_a_spans_attributes_under_the_keys_that_name_them() {
    let mut sidecars = ScrubSidecars::default();
    for action in SCRUB_ACTIONS {
        for (pattern_type, key, value, mask) in HIDDEN_UNDER_ITS_KEY {
            let rules = compile_scrub_rules(vec![scrub_rule_of(
                pattern_type,
                action,
                ScrubFieldsTarget::All,
                &[],
            )]);
            let mut span = make_span("POST /signup", "SPAN_KIND_SERVER", &[(key, value)]);
            span.events = vec![json!({"name": "verified", "attributes": {key: value}})];
            span.links = vec![json!({"attributes": {key: value}})];
            TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
            let left = left_of(action, value, mask);
            assert_eq!(span.attributes.get(key), Some(&left));
            assert_eq!(span.events[0]["attributes"], json!({key: left}));
            assert_eq!(span.links[0]["attributes"], json!({key: left}));
            assert_eq!(span.name.as_deref(), Some("POST /signup"));
        }
    }

    // A number sent as one under a key that names it is hidden, as its text; elsewhere it stays.
    let phone = compile_scrub_rules(vec![scrub_rule_of(
        ScrubPatternType::PhoneNumber,
        ScrubActionType::Hash,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let ssn = compile_scrub_rules(vec![redacting(
        ScrubPatternType::Ssn,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let mut span = make_span("charge", "SPAN_KIND_SERVER", &[]);
    span.events = vec![json!({
        "name": "charged",
        "attributes": {
            "user.phone": 2012345678,
            "duration_ns": 2012345678,
            "customer.ssn": [536221234, "n/a"],
            "retry.count": 536221234,
            "customer.ref": [536221234],
        },
    })];
    TraceScrubRuleService::scrub_span(&mut span, &phone, "sec", Utc::now(), &mut sidecars);
    TraceScrubRuleService::scrub_span(&mut span, &ssn, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.events[0]["attributes"],
        json!({
            "user.phone": scrub_hash_token("sec", "proj-1", "2012345678"),
            "duration_ns": 2012345678,
            "customer.ssn": [SCRUB_REDACTED_TEXT, "n/a"],
            "retry.count": 536221234,
            "customer.ref": [536221234],
        })
    );

    // An event's generic key is read under its event's name: the first event's, not the second's.
    let rules = compile_scrub_rules(vec![redacting(
        ScrubPatternType::PhoneNumber,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let mut span = make_span("notify", "SPAN_KIND_SERVER", &[]);
    span.events = vec![
        json!({"name": "phone", "attributes": {"number": "02012345678"}}),
        json!({"name": "order", "attributes": {"number": "02012345678"}}),
    ];
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.events[0]["attributes"],
        json!({"number": SCRUB_REDACTED_TEXT})
    );
    assert_eq!(
        span.events[1]["attributes"],
        json!({"number": "02012345678"})
    );

    // A span's name and status message: no key names them.
    let both = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PhoneNumber, ScrubFieldsTarget::All, &[]),
        redacting(ScrubPatternType::Ssn, ScrubFieldsTarget::All, &[]),
    ]);
    let mut span = make_span("02012345678", "SPAN_KIND_SERVER", &[]);
    span.status_message = Some("536221234".to_string());
    TraceScrubRuleService::scrub_span(&mut span, &both, "sec", Utc::now(), &mut sidecars);
    assert_eq!(span.name.as_deref(), Some("02012345678"));
    assert_eq!(span.status_message.as_deref(), Some("536221234"));
}

/// The matcher the scrub rule forms ask reads a value under its key as ingest does (#11383).
#[test]
fn the_scrub_rule_matcher_reads_a_value_under_its_key() -> TestResult {
    let rules = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PhoneNumber, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::Ssn, ScrubFieldsTarget::Both, &[]),
        redacting(
            ScrubPatternType::SensitiveKeys,
            ScrubFieldsTarget::Both,
            &[],
        ),
    ]);
    let [phone, ssn, keys] = rules.as_slice() else {
        return Err("three rules".into());
    };
    assert!(does_scrub_rule_find_under_key(
        phone,
        Some("user.phone"),
        "02012345678"
    ));
    assert!(!does_scrub_rule_find_under_key(
        phone,
        Some("order.id"),
        "02012345678"
    ));
    assert!(!does_scrub_rule_find(phone, "02012345678"));
    assert!(does_scrub_rule_find_under_key(
        ssn,
        Some("customer.ssn"),
        "536221234"
    ));
    assert!(!does_scrub_rule_find_under_key(
        ssn,
        Some("customer.ssn"),
        "666221234"
    ));
    // A key-targeted rule finds nothing in a value: the key tells what it hides.
    assert!(!does_scrub_rule_find_under_key(
        keys,
        Some("password"),
        "hunter2"
    ));
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// What a built-in scrub pattern hides, as Node's `ScrubBuiltInPatterns`,
// `ScrubPostalCodeAndCoordinates`, `ScrubEnginesUnderKeys` and `ScrubEnginesBareNumbers` tests read
// it: its own pattern's matches, in every reading of a value, and what Data Security's detectors
// find of its type (#15139).
// ------------------------------------------------------------------------------------------------

/// A log's body as a Redact rule of `pattern_type` leaves it.
fn redacted_body(pattern_type: ScrubPatternType, text: &str) -> String {
    let rules = compile_scrub_rules(vec![redacting(pattern_type, ScrubFieldsTarget::Both, &[])]);
    let mut log = make_log(text, "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(
        &mut log,
        &rules,
        "sec",
        Utc::now(),
        &mut ScrubSidecars::default(),
    );
    log.body.unwrap_or_default()
}

/// What `finder` hides in `text` held under `key` - or alone - as the text writes it.
fn hidden_by(finder: BuiltInFinder, key: Option<&str>, text: &str) -> Vec<String> {
    let hinted = key.is_some_and(|key| does_key_name(key, finder.data_type_id()));
    finder
        .find(text, hinted)
        .into_iter()
        .map(|(start, end)| text[start..end].to_string())
        .collect()
}

/// What a built-in pattern's own regular expression alone leaves of `text` as written, its
/// matches redacted, as JavaScript finds them: what a rule hid before it read the detectors.
fn own_pattern_redacted(source: &str, text: &str) -> String {
    let Ok(pattern) = JsRegex::new(source, "g") else {
        return format!("{source} does not compile");
    };
    let units = JsString::from(text);
    pattern
        .replace_all(units.as_js(), |_| JsString::from(SCRUB_REDACTED_TEXT))
        .to_string()
}

/// Every match of a built-in pattern's own regular expression in `text`, as JavaScript finds it,
/// lies inside what the finder hides there: a rule hides everything it hid before.
fn assert_own_matches_hidden(finder: BuiltInFinder, source: &str, text: &str) {
    let Ok(pattern) = JsRegex::new(source, "g") else {
        assert_eq!(source, "a pattern that compiles");
        return;
    };
    let units = JsString::from(text);
    let own: Vec<(usize, usize)> = pattern
        .find_iter(units.as_js())
        .map(|found| (found.start, found.end))
        .collect();
    assert!(!own.is_empty(), "{text}: its own pattern finds nothing");
    let hidden = finder.find(text, false);
    for (start, end) in utf16_ranges_to_bytes(text, &own) {
        assert!(
            hidden.iter().any(|&(from, to)| from <= start && end <= to),
            "{text}: {} is not hidden",
            &text[start..end]
        );
    }
}

/// Every finding of the finder's type Data Security's scanner makes in `text` lies inside what
/// the finder hides there (Node's `expectFoundHidden`): a rule hides what its coverage counts.
fn assert_found_hidden(finder: BuiltInFinder, text: &str) {
    let hidden = finder.find(text, false);
    for found in find_sensitive_values(text, Scanner::built_in()) {
        if found.data_type_id != finder.data_type_id() {
            continue;
        }
        let placed = utf16_ranges_to_bytes(text, &[(found.start, found.end)]);
        let Some(&(start, end)) = placed.first() else {
            continue;
        };
        assert!(
            hidden.iter().any(|&(from, to)| from <= start && end <= to),
            "{text}: {} is not hidden",
            &text[start..end]
        );
    }
}

#[test]
fn an_email_rule_hides_an_address_in_every_reading_and_every_script() {
    for (text, scrubbed) in [
        (
            "GET /signup?email=jane.doe%40acmecorp.io HTTP/1.1",
            "GET /signup?email=[REDACTED] HTTP/1.1",
        ),
        ("u=Jane.Doe%2Bnews%40AcmeCorp.io&n=1", "u=[REDACTED]&n=1"),
        ("to=jane%2Edoe%40acmecorp%2Eio", "to=[REDACTED]"),
        (
            "next=%2Fsignup%3Femail%3Djane%2540acmecorp.io",
            "next=%2Fsignup%3Femail%3D[REDACTED]",
        ),
        ("to 张伟@acmecorp.io ok", "to [REDACTED] ok"),
        ("to josé.garcía@acmecorp.io ok", "to [REDACTED] ok"),
        ("to user@例え.jp ok", "to [REDACTED] ok"),
        ("to почта@пример.рф ok", "to [REDACTED] ok"),
        ("to user@пример.xn--p1ai ok", "to [REDACTED] ok"),
        ("邮箱jane@acmecorp.io已发送", "邮箱[REDACTED]已发送"),
        ("user jane@acmecorp.io in", "user [REDACTED] in"),
        (
            "mail ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ ok",
            "mail [REDACTED] ok",
        ),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::Email, text),
            scrubbed,
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::Email, text);
    }
    // Everything its own pattern hid, as written.
    for text in [
        "logo@2x.png",
        "-@http.route:/health",
        "a@b.co and x.y+z@sub.domain.example.org",
        "jane@acme.io-prod",
        "jane@acme.md",
    ] {
        assert_own_matches_hidden(BuiltInFinder::Email, EMAIL_PATTERN_SOURCE, text);
    }
    // The rest of an encoded URL stays, and what is no address.
    assert_eq!(
        hidden_by(
            BuiltInFinder::Email,
            None,
            "https://app.io/cb?to=jane%40acmecorp.io&next=%2Fhome%3Ftab%3D2"
        ),
        ["jane%40acmecorp.io"]
    );
    for text in [
        "GET /search?q=jane%40&n=1",
        "100%40 off",
        "@用户 你好",
        "邮箱 张伟@ 已发送",
        "caf%C3%A9 at noon",
        "no address here",
        "",
    ] {
        assert!(
            hidden_by(BuiltInFinder::Email, None, text).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn a_credit_card_rule_hides_a_card_in_every_script_and_every_brand() {
    for (text, scrubbed) in [
        (
            "カード番号：４５３２ ０１５１ １２８３ ０３６６",
            "カード番号：[REDACTED]",
        ),
        ("رقم البطاقة ٤٥٣٢٠١٥١١٢٨٣٠٣٦٦", "رقم البطاقة [REDACTED]"),
        ("شماره کارت ۴۵۳۲-۰۱۵۱-۱۲۸۳-۰۳۶۶", "شماره کارت [REDACTED]"),
        ("कार्ड ४५३२ ०१५१ १२८३ ०३६६ अस्वीकृत", "कार्ड [REDACTED] अस्वीकृत"),
        (
            "card ４５３２ 0151 1283 0366 declined",
            "card [REDACTED] declined",
        ),
        (
            "卡号４５３２０１５１１２８３０３６６已拒绝",
            "卡号[REDACTED]已拒绝",
        ),
        (
            "card 3782 822463 10005 declined",
            "card [REDACTED] declined",
        ),
        (
            "card 4532 0151 1283 0366 declined",
            "card [REDACTED] declined",
        ),
        ("card=4539+1488+0343+6467&n=1", "card=[REDACTED]&n=1"),
        (
            "カード ４５３２－０１５１－１２８３－０３６６",
            "カード [REDACTED]",
        ),
        ("カード 4532－0151－1283－0366", "カード [REDACTED]"),
        ("card 4111–1111–1111–1111 ok", "card [REDACTED] ok"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::CreditCard, text),
            scrubbed,
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::CreditCard, text);
    }
    // A digit of another script beside a card is no part of it.
    assert_eq!(
        hidden_by(BuiltInFinder::CreditCard, None, "۴۵۳۲۰۱۵۱۱۲۸۳۰۳۶۶١ end"),
        ["۴۵۳۲۰۱۵۱۱۲۸۳۰۳۶۶"]
    );
    // Everything its own pattern hid, sixteen digits that fail the Luhn check among them.
    for text in [
        "card 4532 0151 1283 0367",
        "ref 1234-5678-9012-3456",
        "n 1111222233334444",
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::CreditCard, text),
            own_pattern_redacted(CREDIT_CARD_PATTERN_SOURCE, text),
            "{text}"
        );
    }
    for text in [
        "order ４１１１ １１１１",
        "timestamp 1700000000000",
        "٤١١١١١١١١١١١١",
        "no digits",
        "",
    ] {
        assert!(
            hidden_by(BuiltInFinder::CreditCard, None, text).is_empty(),
            "{text}"
        );
    }
}

/// International numbers as people write them in each country (Node's
/// `INTERNATIONAL_PHONE_NUMBERS`), a few of each shape.
const INTERNATIONAL_PHONE_NUMBERS: [&str; 16] = [
    "+44 20 7946 0958",
    "+44 (0)20 7946 0958",
    "+44 7911 123456",
    "(+44) 20 7946 0958",
    "+49 30 123456",
    "+49-30-123456",
    "+33 6 12 34 56 78",
    "+91 98765 43210",
    "+81 3-1234-5678",
    "+61 412 345 678",
    "+86 138 0013 8000",
    "+7 (495) 123-45-67",
    "+55 11 91234-5678",
    "+353 1 234 5678",
    "+852 2123 4567",
    "+1-555-123-4567",
];

#[test]
fn a_phone_number_rule_hides_what_data_security_calls_a_phone_number() {
    for phone in INTERNATIONAL_PHONE_NUMBERS {
        let text = format!("SMS to {phone} was not delivered");
        let scrubbed = redacted_body(ScrubPatternType::PhoneNumber, &text);
        assert!(
            !scrubbed.bytes().any(|byte| byte.is_ascii_digit()),
            "{phone}: {scrubbed}"
        );
        // Not one digit of it is left, and the text around it stays.
        assert!(
            scrubbed.starts_with("SMS to ")
                && scrubbed.ends_with(" was not delivered")
                && scrubbed.contains(SCRUB_REDACTED_TEXT),
            "{phone}: {scrubbed}"
        );
        assert_found_hidden(BuiltInFinder::PhoneNumber, &text);
    }
    for (written, hidden) in [
        ("+44 20 7946 0958", "+44 20 7946 0958"),
        ("+44 207 946 0958", "+44 207 946 0958"),
        ("+442079460958", "+442079460958"),
        ("+44.20.7946.0958", "+44.20.7946.0958"),
        ("+1.415.555.2671", "+1.415.555.2671"),
        ("\"+33 6 12 34 56 78\"", "+33 6 12 34 56 78"),
        ("+49 30 123456.", "+49 30 123456"),
        ("+44 20 7946 0958abc", "+44 20 7946 0958"),
        ("07911 123456", "07911 123456"),
        ("415.555.2671", "415.555.2671"),
    ] {
        let text = format!("call {written} now");
        assert_eq!(
            hidden_by(BuiltInFinder::PhoneNumber, None, &text),
            [hidden],
            "{text}"
        );
    }
    for (text, scrubbed) in [
        (
            "GET /callback?phone=%2B44%2020%207946%200958&step=2 HTTP/1.1",
            "GET /callback?phone=[REDACTED]&step=2 HTTP/1.1",
        ),
        (
            "GET /callback?phone=+44%2020%207946%200958 HTTP/1.1",
            "GET /callback?phone=[REDACTED] HTTP/1.1",
        ),
        ("/sms?to=%28415%29%20555-2671", "/sms?to=[REDACTED]"),
        ("رقم الهاتف +٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨", "رقم الهاتف [REDACTED]"),
        ("電話：+８１ ３-１２３４-５６７８", "電話：[REDACTED]"),
        ("phone +44 ２０ 7946 0958", "phone [REDACTED]"),
        ("call +49\u{a0}30\u{a0}123456 now", "call [REDACTED] now"),
        (
            "電話：＋８１ ３－１２３４－５６７８ 自宅",
            "電話：[REDACTED] 自宅",
        ),
        ("電話：（４１５）３２１－８７３１", "電話：[REDACTED]"),
        ("携帯 ０７９１１\u{3000}１２３４５６", "携帯 [REDACTED]"),
        (
            "GET /callback?phone=%EF%BC%8B81+3%EF%BC%8D1234%EF%BC%8D5678 HTTP/1.1",
            "GET /callback?phone=[REDACTED] HTTP/1.1",
        ),
        (
            "{\"tel\":\"＋８１ ３－１２３４－５６７８\"}",
            "{\"tel\":\"[REDACTED]\"}",
        ),
        (
            "forwarded +44 20 7946 0958 to +49 30 123456 and 555-123-4567, ref 42",
            "forwarded [REDACTED] to [REDACTED] and [REDACTED], ref 42",
        ),
        // The US pattern half-hid it before; the rule hides it whole.
        ("call +44 207 946 0958 failed", "call [REDACTED] failed"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::PhoneNumber, text),
            scrubbed,
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::PhoneNumber, text);
    }
    // Everything its own pattern hid, any ten digits among them.
    for text in [
        "call 555-123-4567 now",
        "call (555) 123-4567 now",
        "call +1 555 123 4567 now",
        "call 1-555-123-4567 now",
        "call 5551234567 now",
        "ref 1234-567890-1234",
    ] {
        assert_own_matches_hidden(
            BuiltInFinder::PhoneNumber,
            PHONE_NUMBER_PATTERN_SOURCE,
            text,
        );
    }
    for text in ["order 0201234567", "tel 0201234567"] {
        assert_eq!(
            redacted_body(ScrubPatternType::PhoneNumber, text),
            text.replace("0201234567", SCRUB_REDACTED_TEXT),
            "{text}"
        );
    }
}

#[test]
fn a_phone_number_rule_leaves_what_only_looks_like_one() {
    // An order number, a timestamp or a time zone's offset, a version, an id, a decimal, a
    // coordinate, an address: hidden by nothing more than the rule's own pattern hid before.
    for text in [
        "order ORD-2024-000123 failed",
        "order 1234 5678 failed",
        "order 123 456 789 failed",
        "order 12-34-56-78 failed",
        "at 2026-11-24 10:15:00 +0000 failed",
        "at Sat Nov 24 10:15:00 +0100 2026 failed",
        "at 2026-11-24T10:15:00+01:00 failed",
        "at UTC +1 2026-11-24 10:15:00 failed",
        "build v1.2.3+build.5 failed",
        "upgrade to version +2.3.4.5 failed",
        "semver 1.0.0-rc.1+20261124 failed",
        "trace 4bf92f3577b34da6a3ce929d0e0e4736 failed",
        "delta +51.507217 out of range",
        "balance +1 000 000 000 left",
        "at +40.6894-074.0447/ failed",
        "at +51.507217, -0.127758 failed",
        "peer +192.168.100.200 refused",
        "call +0044 20 7946 0958 failed",
        "call ++44 20 7946 0958 failed",
        "call +44 2079 failed",
        "call +1 2 3 4 5 6 7 8 failed",
        "call +44 20 7946 0958 12 34 failed",
        "call +1-800-FLOWERS failed",
        "delta %2B51.507217 out of range",
        "/assets/logo%2B2x.png",
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::PhoneNumber, text),
            own_pattern_redacted(PHONE_NUMBER_PATTERN_SOURCE, text),
            "{text}"
        );
        assert!(
            BuiltInFinder::PhoneNumber
                .find_by_detectors(text, false)
                .is_empty(),
            "{text}"
        );
    }
    for text in ["دلتا +٥١٫٥٠٧٢١٧", "+١ ٢ ٣ ٤ ٥ ٦ ٧ ٨", "UTC +١ ٢٠٢٦-١١-٢٤"]
    {
        assert!(
            hidden_by(BuiltInFinder::PhoneNumber, None, text).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn a_national_number_is_hidden_beside_the_word_that_names_it() {
    for (text, scrubbed) in [
        ("tel 02012345678 ok", "tel [REDACTED] ok"),
        ("Tel: 02012345678", "Tel: [REDACTED]"),
        (
            "user phone=02012345678 saved",
            "user phone=[REDACTED] saved",
        ),
        ("mobile 447911123456", "mobile [REDACTED]"),
        ("cell number: 201234567", "cell number: [REDACTED]"),
        ("cell: 0612345678", "cell: [REDACTED]"),
        ("fax 02012345678", "fax [REDACTED]"),
        ("02012345678 (tel)", "[REDACTED] (tel)"),
        ("{\"tel\":\"02012345678\"}", "{\"tel\":\"[REDACTED]\"}"),
        (
            "GET /x?phone%3D02012345678 HTTP/1.1",
            "GET /x?phone%3D[REDACTED] HTTP/1.1",
        ),
        (
            "GET /x?phone+number=02012345678 HTTP/1.1",
            "GET /x?phone+number=[REDACTED] HTTP/1.1",
        ),
        ("%74%65%6C=02012345678", "%74%65%6C=[REDACTED]"),
        ("tel ０２０１２３４５６７８", "tel [REDACTED]"),
        ("tel ٠٢٠١٢٣٤٥٦٧٨", "tel [REDACTED]"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::PhoneNumber, text),
            scrubbed,
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::PhoneNumber, text);
    }
    for text in [
        "order 02012345678 ok",
        "telemetry 02012345678 ok",
        "hotel 02012345678 ok",
        "callback 02012345678 ok",
        "tel 02012345678901234 ok",
        "tel 111111111 ok",
        "cell: 201234567",
        "cell 104857600",
    ] {
        assert!(
            hidden_by(BuiltInFinder::PhoneNumber, None, text).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn an_ssn_rule_hides_what_data_security_calls_a_social_security_number() {
    for (text, scrubbed) in [
        ("ssn 123-45-6789 on file", "ssn [REDACTED] on file"),
        ("ssn 536.22.8731 on file", "ssn [REDACTED] on file"),
        ("ssn 536 22 8731 on file", "ssn [REDACTED] on file"),
        ("الرقم ١٢٣-٤٥-٦٧٨٩", "الرقم [REDACTED]"),
        ("番号 １２３-４５-６７８９", "番号 [REDACTED]"),
        ("ssn ١٢٣-45-6789 on file", "ssn [REDACTED] on file"),
        ("{\"ssn\":\"536.22.8731\"}", "{\"ssn\":\"[REDACTED]\"}"),
        ("SSN ５３６－２２－８７３１ ok", "SSN [REDACTED] ok"),
        ("SSN 536－22－8731 ok", "SSN [REDACTED] ok"),
        ("ssn=536+22+8731&n=1", "ssn=[REDACTED]&n=1"),
        ("SSN 536221234 ok", "SSN [REDACTED] ok"),
        ("ssn: 536221234", "ssn: [REDACTED]"),
        (
            "Social Security Number: 536221234",
            "Social Security Number: [REDACTED]",
        ),
        ("536221234 (ssn)", "[REDACTED] (ssn)"),
        (
            "GET /apply?social+security+number=536221234 HTTP/1.1",
            "GET /apply?social+security+number=[REDACTED] HTTP/1.1",
        ),
        ("SSN ５３６２２１２３４", "SSN [REDACTED]"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::Ssn, text),
            scrubbed,
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::Ssn, text);
    }
    // Everything its own pattern hid, numbers no SSN can be among them.
    for text in [
        "ssn 000-12-3456",
        "ssn 666-12-3456",
        "ssn 987-65-4321",
        "ref 123-45-6789-01",
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::Ssn, text),
            own_pattern_redacted(SSN_PATTERN_SOURCE, text),
            "{text}"
        );
    }
    for text in [
        "ssn 000.12.3456",
        "ssn 666 12 3456",
        "ref 123.45.6789.01",
        "peer 123.45.67.89",
        "order 123456789",
        "ref 536221234 ok",
        "ssns 536221234 ok",
        "SSN 666221234",
        "SSN 123456789",
        "SSN 5362212345",
        "SSN 12-536221234-7",
    ] {
        assert!(
            hidden_by(BuiltInFinder::Ssn, None, text).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn a_postal_code_and_a_coordinates_rule_hide_what_the_detectors_find() {
    for (text, hidden) in [
        ("shipped to SW1A 2AA today", "SW1A 2AA"),
        ("office at K1A 0B1 ok", "K1A 0B1"),
        ("office at K1A0B1 ok", "K1A0B1"),
        ("shipped to zip 94107 ok", "94107"),
        ("zip code: 94107-1234", "94107-1234"),
        ("{\"zipcode\": \"10001\"}", "10001"),
        ("postal 30301 ok", "30301"),
        ("94107 zip", "94107"),
        ("送付先 ＳＷ１Ａ ２ＡＡ", "ＳＷ１Ａ ２ＡＡ"),
        ("GET /x?postcode=SW1A+2AA HTTP/1.1", "SW1A+2AA"),
        ("zip ９４１０７ ok", "９４１０７"),
    ] {
        assert_eq!(
            hidden_by(BuiltInFinder::PostalCode, None, text),
            [hidden],
            "{text}"
        );
    }
    // Five digits beside no word - a port, an order - were hidden before; no longer.
    for text in [
        "order 94107 shipped",
        "port 54321 open",
        "zip 00000 ok",
        "zip 941071 ok",
        "unzip 94107 ok",
        "status ok, 3 of 5 done",
    ] {
        assert!(
            hidden_by(BuiltInFinder::PostalCode, None, text).is_empty(),
            "{text}"
        );
        assert_eq!(redacted_body(ScrubPatternType::PostalCode, text), text);
    }
    for (key, value) in [
        ("address.zip", "94107"),
        ("shipping.postal_code", "94107-1234"),
        ("customer.zipcode", "10001"),
        ("billing.zip_code", "  30301  "),
        ("postcode", "94107"),
    ] {
        assert_eq!(
            hidden_by(BuiltInFinder::PostalCode, Some(key), value),
            [value.trim()],
            "{key}"
        );
    }
    assert!(hidden_by(BuiltInFinder::PostalCode, Some("order.id"), "94107").is_empty());
    assert!(hidden_by(BuiltInFinder::PostalCode, Some("address.zip"), "00000").is_empty());
    assert_eq!(
        hidden_by(BuiltInFinder::PostalCode, Some("order.id"), "SW1A 2AA"),
        ["SW1A 2AA"]
    );

    for (text, hidden) in [
        ("at 51.50722, -0.12750 now", "51.50722, -0.12750"),
        ("at 51.50722,-0.12750 now", "51.50722,-0.12750"),
        ("pin lat 51.50722 ok", "51.50722"),
        ("pin lng -0.12750 ok", "-0.12750"),
        ("latitude: 40.74844", "40.74844"),
        ("{\"longitude\": -73.98566}", "-73.98566"),
    ] {
        assert_eq!(
            hidden_by(BuiltInFinder::Coordinates, None, text),
            [hidden],
            "{text}"
        );
    }
    for text in [
        "ratio 0.12345 ok",
        "lat 51.507 ok",
        "at 51.507, -0.127 now",
        "lng 190.12345 ok",
        "at 0.00000, 0.00000 now",
    ] {
        assert!(
            hidden_by(BuiltInFinder::Coordinates, None, text).is_empty(),
            "{text}"
        );
    }
    for (key, value) in [
        ("location.lat", "51.50722"),
        ("device.lng", "-0.12750"),
        ("geo.latitude", "40.74844"),
        ("gps", "40.74844"),
    ] {
        assert_eq!(
            hidden_by(BuiltInFinder::Coordinates, Some(key), value),
            [value],
            "{key}"
        );
    }
    assert!(hidden_by(BuiltInFinder::Coordinates, Some("metrics.ratio"), "0.12345").is_empty());
}

/// The engines run the Postal Code and Coordinates rules on a log's body and attributes, and a
/// span's, an event's under its event's name, and a link's (Node's
/// `ScrubPostalCodeAndCoordinates`), under Redact and Mask.
#[test]
fn the_engines_hide_a_postal_code_and_a_coordinate_where_data_security_finds_them() {
    let mut sidecars = ScrubSidecars::default();
    for (action, zip, latitude) in [
        (ScrubActionType::Redact, "[REDACTED]", "[REDACTED]"),
        (ScrubActionType::Mask, "9***7", "5******2"),
    ] {
        let postal = compile_scrub_rules(vec![scrub_rule_of(
            ScrubPatternType::PostalCode,
            action,
            ScrubFieldsTarget::Both,
            &[],
        )]);
        let mut log = make_log(
            "parcel shipped to zip 94107; the order number for it is 94107",
            "INFO",
            9,
            &[("address.zip", "94107"), ("order.id", "94107")],
        );
        LogScrubRuleService::scrub_log(&mut log, &postal, "sec", Utc::now(), &mut sidecars);
        assert_eq!(
            log.body.as_deref(),
            Some(format!("parcel shipped to zip {zip}; the order number for it is 94107").as_str())
        );
        assert_eq!(log_value(&log, "address.zip"), zip);
        assert_eq!(log_value(&log, "order.id"), "94107");

        let coordinates = compile_scrub_rules(vec![scrub_rule_of(
            ScrubPatternType::Coordinates,
            action,
            ScrubFieldsTarget::Both,
            &[],
        )]);
        let mut log = make_log(
            "pin at lat 51.50722",
            "INFO",
            9,
            &[("location.lat", "51.50722"), ("ratio", "0.5")],
        );
        LogScrubRuleService::scrub_log(&mut log, &coordinates, "sec", Utc::now(), &mut sidecars);
        assert_eq!(
            log.body.as_deref(),
            Some(format!("pin at lat {latitude}").as_str())
        );
        assert_eq!(log_value(&log, "location.lat"), latitude);
        assert_eq!(log_value(&log, "ratio"), "0.5");
    }

    let rules = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PostalCode, ScrubFieldsTarget::All, &[]),
        redacting(ScrubPatternType::Coordinates, ScrubFieldsTarget::All, &[]),
    ]);
    let mut span = make_span(
        "GET /store",
        "SPAN_KIND_SERVER",
        &[("store.zip", "94107"), ("store.id", "94107")],
    );
    span.events = vec![json!({"name": "zip", "attributes": {"value": "94107"}})];
    span.links = vec![json!({"attributes": {"device.lat": "51.50722"}})];
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.attributes.get("store.zip").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        span.attributes.get("store.id").map(String::as_str),
        Some("94107")
    );
    assert_eq!(
        span.events[0]["attributes"]["value"],
        json!(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(
        span.links[0]["attributes"]["device.lat"],
        json!(SCRUB_REDACTED_TEXT)
    );
}

/// A list or a map stored as its JSON text is read with its own words under any key (#11500): a
/// map's key is a word right beside its value. What the detectors find is hidden in the texts and
/// numbers that hold it, the JSON stays JSON, and a key is never changed.
#[test]
fn a_list_or_a_map_under_any_key_is_read_with_its_own_words() -> TestResult {
    let rules = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PhoneNumber, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::Ssn, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::PostalCode, ScrubFieldsTarget::Both, &[]),
    ]);
    let mut sidecars = ScrubSidecars::default();
    let mut log = log_of_lists(&[
        (
            "patient.telecom",
            r#"[{"system":"phone","value":"02012345678"}]"#,
        ),
        (
            "patient.contact",
            r#"[{"system":"phone","value":2012345678}]"#,
        ),
        ("applicant", r#"{"ssn":"536221234","name":"n/a"}"#),
        ("shipment", r#"{"zip":94107}"#),
        ("parcel", r#"{"weight":94107}"#),
        ("order.items", r#"["02012345678",536221234,94107]"#),
    ]);
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    let read = |key: &str| -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_str(&log_value(&log, key))
    };
    assert_eq!(
        read("patient.telecom")?,
        json!([{"system": "phone", "value": SCRUB_REDACTED_TEXT}])
    );
    assert_eq!(
        read("patient.contact")?,
        json!([{"system": "phone", "value": SCRUB_REDACTED_TEXT}])
    );
    assert_eq!(
        read("applicant")?,
        json!({"ssn": SCRUB_REDACTED_TEXT, "name": "n/a"})
    );
    assert_eq!(read("shipment")?, json!({"zip": SCRUB_REDACTED_TEXT}));
    assert_eq!(log_value(&log, "parcel"), r#"{"weight":94107}"#);
    // No word names any of them: the list stays as it was.
    assert_eq!(
        log_value(&log, "order.items"),
        r#"["02012345678",536221234,94107]"#
    );

    // An event's list or map is read the same, and every rule that reads values reads its texts.
    let email = compile_scrub_rules(vec![redacting(
        ScrubPatternType::Email,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let mut span = make_span("notify", "SPAN_KIND_SERVER", &[]);
    span.events = vec![json!({
        "name": "sent",
        "attributes": {
            "telecom": [{"system": "phone", "value": "02012345678"}],
            "to": ["jane@acmecorp.io", {"jane@acmecorp.io": "cc"}],
        },
    })];
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    TraceScrubRuleService::scrub_span(&mut span, &email, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.events[0]["attributes"],
        json!({
            "telecom": [{"system": "phone", "value": SCRUB_REDACTED_TEXT}],
            "to": [SCRUB_REDACTED_TEXT, {"jane@acmecorp.io": "cc"}],
        })
    );
    Ok(())
}

/// A number sent as one under a key that names nothing is hidden where the type's detectors find
/// a value in its digits alone - a card number, by its brand's range and length and its Luhn check
/// (#11565) - and a timestamp, a count or an id that passes no check stays the number it is.
#[test]
fn a_number_under_a_key_that_names_nothing_is_hidden_only_where_its_digits_say_so() {
    let mut sidecars = ScrubSidecars::default();
    for action in SCRUB_ACTIONS {
        let rules = compile_scrub_rules(vec![scrub_rule_of(
            ScrubPatternType::CreditCard,
            action,
            ScrubFieldsTarget::All,
            &[],
        )]);
        let mut span = make_span("charge", "SPAN_KIND_SERVER", &[]);
        span.events = vec![json!({
            "name": "charged",
            "attributes": {
                "payment.ref": 4539148803436467_u64,
                "order.id": 4539148803436468_u64,
                "ts": 1734220800000_u64,
            },
        })];
        TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
        assert_eq!(
            span.events[0]["attributes"],
            json!({
                "payment.ref": left_of(action, "4539148803436467", "****-****-****-6467"),
                "order.id": 4539148803436468_u64,
                "ts": 1734220800000_u64,
            }),
            "{action:?}"
        );
    }
}

/// The scrub rule forms' lookup asks the same finder: what a rule takes from a saved query's value
/// under its key, a list's or a map's words among them.
#[test]
fn the_scrub_rule_matcher_finds_what_the_detectors_find() -> TestResult {
    let rules = compile_scrub_rules(vec![
        redacting(ScrubPatternType::PhoneNumber, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::PostalCode, ScrubFieldsTarget::Both, &[]),
        redacting(ScrubPatternType::Coordinates, ScrubFieldsTarget::Both, &[]),
    ]);
    let [phone, postal, coordinates] = rules.as_slice() else {
        return Err("three rules".into());
    };
    assert!(does_scrub_rule_find(phone, "tel 02012345678"));
    assert!(does_scrub_rule_find(phone, "07911 123456"));
    assert!(!does_scrub_rule_find(phone, "order 02012345678"));
    assert!(does_scrub_rule_find_under_key(
        phone,
        Some("patient.telecom"),
        r#"[{"system":"phone","value":"02012345678"}]"#
    ));
    assert!(does_scrub_rule_find(postal, "zip 94107"));
    assert!(!does_scrub_rule_find(postal, "port 54321"));
    assert!(does_scrub_rule_find_under_key(
        postal,
        Some("address.zip"),
        "94107"
    ));
    assert!(does_scrub_rule_find(coordinates, "lat 51.50722"));
    assert!(does_scrub_rule_find_under_key(
        coordinates,
        Some("location.lat"),
        "51.50722"
    ));
    assert!(!does_scrub_rule_find_under_key(
        coordinates,
        Some("metrics.ratio"),
        "0.12345"
    ));
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// An IP Address rule hides exactly what Data Security calls an IP address (Node's
// `ScrubIpAddress`), and the rules of keys hide a number, a list or a map in an event's or a link's
// attributes as Node's engine did (#15187).
// ------------------------------------------------------------------------------------------------

#[test]
fn an_ip_address_rule_hides_what_data_security_calls_an_ip_address() {
    for (text, address) in [
        ("client 8.8.8.8 sent", "8.8.8.8"),
        ("remote_addr=81.2.69.142", "81.2.69.142"),
        ("from 203.0.113.7", "203.0.113.7"),
        ("via 198.51.100.23", "198.51.100.23"),
        ("peer 192.0.2.1;", "192.0.2.1"),
        ("client 2001:4860:4860::8888 sent", "2001:4860:4860::8888"),
        (
            "src=2a00:1450:4001:081b:0000:0000:0000:200e",
            "2a00:1450:4001:081b:0000:0000:0000:200e",
        ),
        ("src=2A00:1450:4001:81B::200E", "2A00:1450:4001:81B::200E"),
        ("peer 2001:db8::1 up", "2001:db8::1"),
        ("connection from ::ffff:8.8.8.8", "::ffff:8.8.8.8"),
        ("peer ::ffff:808:808", "::ffff:808:808"),
        ("peer 0:0:0:0:0:ffff:808:808", "0:0:0:0:0:ffff:808:808"),
        ("upstream 64:ff9b::192.0.2.1", "64:ff9b::192.0.2.1"),
        ("client 2001::1 sent", "2001::1"),
        ("peer 2A00::BEEF up", "2A00::BEEF"),
        ("upstream 2001::8.8.8.8", "2001::8.8.8.8"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::IpAddress, text),
            text.replace(address, SCRUB_REDACTED_TEXT),
            "{text}"
        );
        assert_found_hidden(BuiltInFinder::IpAddress, text);
    }
    for (text, scrubbed) in [
        (
            "dial [2001:db8::1]:443 failed",
            "dial [[REDACTED]]:443 failed",
        ),
        ("from ::ffff:8.8.8.8:52344", "from [REDACTED]:52344"),
        ("from 8.8.8.8:53", "from [REDACTED]:53"),
        ("bound to 2001:db8::1%eth0", "bound to [REDACTED]%eth0"),
        (
            "route 2606::1/64 via 2001::1.",
            "route [REDACTED]/64 via [REDACTED].",
        ),
        ("GET http://8.8.8.8/health", "GET http://[REDACTED]/health"),
        ("ssh user@203.0.113.9", "ssh user@[REDACTED]"),
        (
            "x-forwarded-for: 203.0.113.7, 10.0.0.1, 2001:db8::5",
            "x-forwarded-for: [REDACTED], 10.0.0.1, [REDACTED]",
        ),
        (
            "{\"client\":\"2001::1\",\"peer\":\"fe80::1\"}",
            "{\"client\":\"[REDACTED]\",\"peer\":\"fe80::1\"}",
        ),
        ("peer ip:2a00:1450::1 ok", "peer ip:[REDACTED] ok"),
    ] {
        assert_eq!(
            redacted_body(ScrubPatternType::IpAddress, text),
            scrubbed,
            "{text}"
        );
    }
    // What is no one's personal data stays: private, loopback, link-local, metadata, multicast.
    for address in [
        "10.0.0.12",
        "172.16.5.4",
        "192.168.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "::1",
        "fe80::1",
        "fe80::1%eth0",
        "fd00::1",
        "fd00:ec2::254",
        "ff02::1",
        "::ffff:10.0.0.1",
        "::ffff:127.0.0.1",
    ] {
        let text = format!("peer {address} ok");
        assert_eq!(
            redacted_body(ScrubPatternType::IpAddress, &text),
            text,
            "{address}"
        );
    }
    for text in [
        "at 10:20:30 mac=00:1b:44:11:3a:b7",
        "release 1.2.3.4.5",
        "target=http://169.254.169.254/latest/meta-data/",
    ] {
        assert_eq!(redacted_body(ScrubPatternType::IpAddress, text), text);
    }
}

/// An address is one spelling for every way it is written, for its Hash token and its mask
/// (`ScrubIpAddress.canonicalize`, `ScrubIpAddress.mask`).
#[test]
fn an_address_is_one_spelling_however_it_is_written() {
    for (written, canonical) in [
        ("203.0.113.7", "203.0.113.7"),
        ("::ffff:203.0.113.7", "203.0.113.7"),
        ("::ffff:cb00:7107", "203.0.113.7"),
        ("2001:DB8:0:0:0:0:0:1", "2001:db8::1"),
        ("2001%3Adb8%3A%3A1", "2001:db8::1"),
        ("１９２．０．２．１", "192.0.2.1"),
        ("not-an-ip", "not-an-ip"),
    ] {
        assert_eq!(canonicalize_ip(written), canonical, "{written}");
    }
    assert_eq!(
        scrub_mask_value("2001%3Adb8%3A%3A1", ScrubPatternType::IpAddress),
        "****:****:****:****:****:****:****:****"
    );
    assert_eq!(
        scrub_mask_value("::ffff:8.8.8.8", ScrubPatternType::IpAddress),
        "***.***.***.***"
    );
    assert_eq!(
        scrub_mask_value("１９２．０．２．１", ScrubPatternType::IpAddress),
        "***.***.***.***"
    );
    // A Hash rule's token is that of the address written plainly.
    let rules = compile_scrub_rules(vec![scrub_rule_of(
        ScrubPatternType::IpAddress,
        ScrubActionType::Hash,
        ScrubFieldsTarget::Both,
        &[],
    )]);
    let mut sidecars = ScrubSidecars::default();
    let mut log = make_log("GET http://[2001%3Adb8%3A%3A1]/a", "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    let token = scrub_hash_token("sec", "proj-1", "2001:db8::1");
    assert_eq!(
        log.body.as_deref(),
        Some(format!("GET http://[{token}]/a").as_str())
    );
    // Nothing of the address is kept beside its token.
    assert!(!format!("{sidecars:?}").contains("2001:db8::1"));
}

/// A Named Attributes rule hides the whole value of an event's or a link's attribute it names, a
/// number too, and every text and number of a list or a map, its keys kept (#11383).
#[test]
fn a_named_attributes_rule_hides_a_number_a_list_or_a_map_it_names() {
    let mut sidecars = ScrubSidecars::default();
    for action in SCRUB_ACTIONS {
        let rules = compile_scrub_rules(vec![scrub_rule_of(
            ScrubPatternType::NamedKeys,
            action,
            ScrubFieldsTarget::All,
            &["patient"],
        )]);
        let mut span = make_span("visit", "SPAN_KIND_SERVER", &[]);
        span.events = vec![json!({
            "name": "admitted",
            "attributes": {
                "patient.id": 4711,
                "patient.contacts": [{"phone": "0201234", "rank": 1}, true],
                "ward": 12,
            },
        })];
        span.links = vec![json!({"attributes": {"patient.age": 42}})];
        TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
        let hidden = |value: &str| match action {
            ScrubActionType::Redact => SCRUB_REDACTED_TEXT.to_string(),
            ScrubActionType::Mask => scrub_mask_value(value, ScrubPatternType::NamedKeys),
            ScrubActionType::Hash => scrub_hash_token("sec", "proj-1", value),
        };
        assert_eq!(
            span.events[0]["attributes"],
            json!({
                "patient.id": hidden("4711"),
                "patient.contacts": [{"phone": hidden("0201234"), "rank": hidden("1")}, true],
                "ward": 12,
            }),
            "{action:?}"
        );
        assert_eq!(
            span.links[0]["attributes"],
            json!({"patient.age": hidden("42")}),
            "{action:?}"
        );
    }
}

/// A Sensitive Attribute Keys rule hides every text of an event's or a link's attribute under a
/// key that looks secret, a list's and a map's too, and a number there only where Data Security
/// finds sensitive data in it (#11565): a card's digits, never an AI call's token count.
#[test]
fn a_sensitive_keys_rule_hides_a_number_under_a_secret_key_only_where_its_digits_say_so() {
    let rules = compile_scrub_rules(vec![redacting(
        ScrubPatternType::SensitiveKeys,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let mut sidecars = ScrubSidecars::default();
    let mut span = make_span("charge", "SPAN_KIND_SERVER", &[]);
    span.events = vec![json!({
        "name": "charged",
        "attributes": {
            "credit_card": 4539148803436467_u64,
            "gen_ai.usage.input_tokens": 1234,
            "api_keys": ["sk-one", {"note": "sk-two"}],
            "card_number_list": [4539148803436467_u64, 7],
            "region": "eu",
        },
    })];
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.events[0]["attributes"],
        json!({
            "credit_card": SCRUB_REDACTED_TEXT,
            "gen_ai.usage.input_tokens": 1234,
            "api_keys": [SCRUB_REDACTED_TEXT, {"note": SCRUB_REDACTED_TEXT}],
            "card_number_list": [SCRUB_REDACTED_TEXT, 7],
            "region": "eu",
        })
    );
}

// ------------------------------------------------------------------------------------------------
// A Sensitive Attribute Keys rule reads the keys inside a JSON text a value holds or a log body is
// (Node's `ScrubJsonKeys`, #8993, #6513): every text under a key that looks secret is hidden, the
// rest of the text kept as it was written (#15187).
// ------------------------------------------------------------------------------------------------

#[test]
fn a_sensitive_keys_rule_hides_the_secrets_inside_a_json_text_an_attribute_holds() {
    let mut sidecars = ScrubSidecars::default();
    for action in SCRUB_ACTIONS {
        let rules = compile_scrub_rules(vec![scrub_rule_of(
            ScrubPatternType::SensitiveKeys,
            action,
            ScrubFieldsTarget::Both,
            &[],
        )]);
        let mut log = make_log(
            "signed in",
            "INFO",
            9,
            &[
                (
                    "http.request.body",
                    r#"{"user":"ada","password":"hunter2","n":1.50}"#,
                ),
                (
                    "otel.attributes",
                    r#"[{"key":"db.password","value":{"stringValue":"pw"}},{"key":"db.user","value":"u"}]"#,
                ),
                ("note", "password=hunter2"),
            ],
        );
        LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
        let hidden = |value: &str| match action {
            ScrubActionType::Redact => SCRUB_REDACTED_TEXT.to_string(),
            ScrubActionType::Mask => scrub_mask_value(value, ScrubPatternType::SensitiveKeys),
            ScrubActionType::Hash => scrub_hash_token("sec", "proj-1", value),
        };
        assert_eq!(
            log_value(&log, "http.request.body"),
            format!(
                r#"{{"user":"ada","password":{},"n":1.50}}"#,
                json!(hidden("hunter2"))
            ),
            "{action:?}"
        );
        assert_eq!(
            log_value(&log, "otel.attributes"),
            format!(
                r#"[{{"key":"db.password","value":{{"stringValue":{}}}}},{{"key":"db.user","value":"u"}}]"#,
                json!(hidden("pw"))
            ),
            "{action:?}"
        );
        // Free text is no JSON text: a pattern rule reads it, this rule does not.
        assert_eq!(log_value(&log, "note"), "password=hunter2");
        assert_eq!(log.body.as_deref(), Some("signed in"));
    }
}

#[test]
fn a_sensitive_keys_rule_reads_a_json_body_before_any_rule_changes_it() {
    // A rule of attributes alone still reads the keys of a structured body (#6513).
    let rules = compile_scrub_rules(vec![
        redacting(
            ScrubPatternType::SensitiveKeys,
            ScrubFieldsTarget::Attributes,
            &[],
        ),
        redacting(ScrubPatternType::Email, ScrubFieldsTarget::Both, &[]),
    ]);
    let mut sidecars = ScrubSidecars::default();
    let body = serde_json::json!({
        "msg": "login for ada@acmecorp.io",
        "credentials": {"api_key": "k-123", "retries": 3},
        "log": r#"{"token":"t-456","level":"info"}"#,
    })
    .to_string();
    let mut log = make_log(&body, "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    let scrubbed: serde_json::Value =
        serde_json::from_str(log.body.as_deref().unwrap_or_default()).unwrap_or_default();
    assert_eq!(
        scrubbed,
        json!({
            "msg": "login for [REDACTED]",
            "credentials": {"api_key": SCRUB_REDACTED_TEXT, "retries": 3},
            "log": r#"{"token":"[REDACTED]","level":"info"}"#,
        })
    );
}

#[test]
fn a_sensitive_keys_rule_hides_the_secrets_inside_a_spans_json_texts_lists_and_maps() {
    let rules = compile_scrub_rules(vec![redacting(
        ScrubPatternType::SensitiveKeys,
        ScrubFieldsTarget::All,
        &[],
    )]);
    let mut sidecars = ScrubSidecars::default();
    let mut span = make_span(
        "POST /login",
        "SPAN_KIND_SERVER",
        &[("http.request.body", r#"{"password":"hunter2"}"#)],
    );
    span.events = vec![json!({
        "name": "request",
        "attributes": {
            "headers": {"authorization": "Bearer x", "accept": "*/*", "count": 2},
            "payload": r#"{"client_secret":"s","scope":"read"}"#,
        },
    })];
    TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.attributes.get("http.request.body").map(String::as_str),
        Some(r#"{"password":"[REDACTED]"}"#)
    );
    assert_eq!(
        span.events[0]["attributes"],
        json!({
            "headers": {"authorization": SCRUB_REDACTED_TEXT, "accept": "*/*", "count": 2},
            "payload": r#"{"client_secret":"[REDACTED]","scope":"read"}"#,
        })
    );
}

#[test]
fn a_custom_pattern_with_a_look_around_hides_what_it_hid_in_node() {
    // Saved under Node, whose matcher ran look-aheads and look-behinds: the rule still hides
    // what it hid there, and only that.
    assert_eq!(
        custom_scrub(r"(?<=password=)\S+", "login password=hunter2 user=ada").as_deref(),
        Some("login password=[REDACTED] user=ada")
    );
    assert_eq!(
        custom_scrub(
            r"(?<=token: )\w+(?= end)",
            "token: abc123 end, token: zz9 more"
        )
        .as_deref(),
        Some("token: [REDACTED] end, token: zz9 more")
    );
    // A negative look-behind: a key that is not a public one.
    assert_eq!(
        custom_scrub(r"(?<!pk_)key_[0-9]+", "key_1 pk_key_2 key_3").as_deref(),
        Some("[REDACTED] pk_key_2 [REDACTED]")
    );
    // A look-behind of any length, as JavaScript's.
    assert_eq!(
        custom_scrub(r"(?<=secret\s*=\s*)\w+", "secret =  s3cr3t; secret=x").as_deref(),
        Some("secret =  [REDACTED]; secret=[REDACTED]")
    );
    // Nothing to hide: the text stays as it was.
    assert_eq!(
        custom_scrub(r"(?<=password=)\S+", "no secrets here").as_deref(),
        Some("no secrets here")
    );

    // The readers lookup asks the same matcher.
    let rule = compile_scrub_rules(vec![ScrubRule {
        id: "r".into(),
        name: "r".into(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(r"(?<=password=)\S+".into()),
        scrub_action: ScrubActionType::Mask,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: vec![],
        sort_order: 1,
    }]);
    assert!(does_scrub_rule_find(&rule[0], "password=hunter2"));
    assert!(!does_scrub_rule_find(&rule[0], "hunter2"));

    // Attributes and a span's texts are read the same way.
    let mut log = make_log(
        "ok",
        "INFO",
        9,
        &[("http.url", "/login?password=hunter2"), ("user", "ada")],
    );
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &rule, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        log.attributes.get("http.url").map(String::as_str),
        Some("/login?password=h*****2")
    );
    assert_eq!(log.attributes.get("user").map(String::as_str), Some("ada"));
    let mut span = make_span("GET /login?password=hunter2", "SPAN_KIND_SERVER", &[]);
    TraceScrubRuleService::scrub_span(&mut span, &rule, "sec", Utc::now(), &mut sidecars);
    assert_eq!(span.name.as_deref(), Some("GET /login?password=h*****2"));
}

#[test]
fn a_custom_pattern_no_matcher_here_runs_hides_every_value_it_reads() {
    // A back-reference, which Node's matcher refused too, or a pattern nothing compiles: the
    // rule is not skipped as though it hid nothing; each value it reads is hidden whole.
    for pattern in [r"(\w)\1", r"(?<k>\w)\k<k>", "(?<=a"] {
        assert_eq!(
            custom_scrub(pattern, "aa bb password=hunter2").as_deref(),
            Some("[REDACTED]"),
            "{pattern}"
        );
        assert_eq!(custom_scrub(pattern, "").as_deref(), Some(""), "{pattern}");
    }
    let rule = compile_scrub_rules(vec![ScrubRule {
        id: "r".into(),
        name: "r".into(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(r"(\w)\1".into()),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Attributes,
        service_id: None,
        service_name: None,
        attribute_keys: vec!["http.url".into()],
        sort_order: 1,
    }]);
    let mut log = make_log(
        "body is not read",
        "INFO",
        9,
        &[("http.url", "/a?b=c"), ("user", "ada")],
    );
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &rule, "sec", Utc::now(), &mut sidecars);
    assert_eq!(log.body.as_deref(), Some("body is not read"));
    assert_eq!(
        log.attributes.get("http.url").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert_eq!(log.attributes.get("user").map(String::as_str), Some("ada"));
}

#[test]
fn a_look_around_reads_a_long_text_in_time_that_grows_with_it() {
    // Every `a` may be read two ways, which takes a backtracking engine a time that doubles with
    // each. Nothing here is a match, and nothing is hidden.
    let started = Instant::now();
    for length in [64, 60_000] {
        let long = format!("keep {}!", "a".repeat(length));
        assert_eq!(
            custom_scrub(r"(?:a|(?=a)a)*b", &long).as_deref(),
            Some(long.as_str())
        );
    }
    assert_eq!(
        custom_scrub(r"(?:a|(?=a)a)*b", "x aab y").as_deref(),
        Some("x [REDACTED] y")
    );
    // A password in a line of 60,000 characters.
    let long = format!("{}Password1 {}", "x ".repeat(20_000), "y ".repeat(10_000));
    assert_eq!(
        custom_scrub(r"\b(?=\w*\d)(?=\w*[A-Z])\w{8,}\b", &long),
        Some(long.replace("Password1", "[REDACTED]"))
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_pattern_that_takes_too_long_to_read_a_text_hides_it_whole() {
    // Each `a` may be any of the 900 the pattern counts: so many ways at once that reading 12,000
    // of them is given up.
    let pattern = r"b(?=a)(?:a?){900}";
    let started = Instant::now();
    let long = format!("keep b{}", "a".repeat(12_000));
    assert_eq!(custom_scrub(pattern, &long).as_deref(), Some("[REDACTED]"));
    // A text it can read keeps what is no match.
    assert_eq!(
        custom_scrub(pattern, "keep baa bc").as_deref(),
        Some("keep [REDACTED] bc")
    );

    // It takes a batch's work no further: after OWN_SCRUB_PATTERN_OVERRUNS_PER_BATCH such texts it
    // hides what it reads whole, unread.
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "r".into(),
        name: "r".into(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(pattern.into()),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Attributes,
        service_id: None,
        service_name: None,
        attribute_keys: vec![],
        sort_order: 1,
    }]);
    let overruns = usize::try_from(OWN_SCRUB_PATTERN_OVERRUNS_PER_BATCH).unwrap_or(usize::MAX);
    let keys: Vec<String> = (0..overruns).map(|n| format!("a{n}")).collect();
    let mut attributes: Vec<(&str, &str)> =
        keys.iter().map(|k| (k.as_str(), long.as_str())).collect();
    attributes.push(("z", "keep baa bc"));
    let mut log = make_log("ok", "INFO", 9, &attributes);
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    for key in &keys {
        assert_eq!(
            log.attributes.get(key).map(String::as_str),
            Some(SCRUB_REDACTED_TEXT)
        );
    }
    assert_eq!(
        log.attributes.get("z").map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );
    assert!(started.elapsed() < Duration::from_secs(60));
}

// ------------------------------------------------------------------------------------------------
// A Custom Regex rule reads a value in every reading Data Security's detectors read it in, reads a
// match as the reading it was found in reads it, and reads a list's or a map's JSON text (Node's
// `ReadingsScrubRegExp`, `ScrubRuleCustomReadings`, #15187).
// ------------------------------------------------------------------------------------------------

/// A custom rule of `pattern` hiding with `action` what it finds in `fields`, naming `keys`.
fn custom_rule(
    pattern: &str,
    action: ScrubActionType,
    fields: ScrubFieldsTarget,
    keys: &[&str],
) -> Vec<ou_telemetry::pipelines::CompiledScrubRule> {
    let mut rule = scrub_rule_of(ScrubPatternType::Custom, action, fields, keys);
    rule.custom_regex = Some(pattern.to_string());
    compile_scrub_rules(vec![rule])
}

/// A log's body as a custom Redact rule of `pattern` leaves it.
fn custom_redacted_body(pattern: &str, text: &str) -> String {
    let rules = custom_rule(
        pattern,
        ScrubActionType::Redact,
        ScrubFieldsTarget::Both,
        &[],
    );
    let mut log = make_log(text, "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(
        &mut log,
        &rules,
        "sec",
        Utc::now(),
        &mut ScrubSidecars::default(),
    );
    log.body.unwrap_or_default()
}

#[test]
fn a_custom_rule_reads_a_value_with_its_escapes_read_and_in_every_scripts_digits() {
    let token = ["ghp", "Zx8Kq2Lm9Pw4Rt6Hy3Nc8Vb5Jm1Df7Gs0AeQ"].join("_");
    let escaped = token.replace('_', "%5F");
    // A match whose own characters are escaped is hidden whole, escapes and all.
    assert_eq!(
        custom_redacted_body("ghp_[A-Za-z0-9]{36}", &format!("state={escaped}&y=2")),
        "state=[REDACTED]&y=2"
    );
    // One as written and one only a reading holds are both hidden, each once.
    assert_eq!(
        custom_redacted_body("ghp_[A-Za-z0-9]{36}", &format!("a={token} b={escaped}")),
        "a=[REDACTED] b=[REDACTED]"
    );
    // A pattern with a look-behind, as Scrub It writes one, reads every reading too.
    assert_eq!(
        custom_redacted_body(
            "(?<![A-Za-z0-9_])ghp_[A-Za-z0-9]{36}(?![A-Za-z0-9])",
            &format!("state={escaped}&y=2")
        ),
        "state=[REDACTED]&y=2"
    );
    // A character escaped in UTF-8 is read as it is.
    assert_eq!(
        custom_redacted_body("José", "name=Jos%C3%A9&x=1"),
        "name=[REDACTED]&x=1"
    );
    // An IBAN in Arabic-Indic, Persian or fullwidth digits is hidden as written.
    let iban = r"\b[A-Z]{2}[0-9]{2}(?: ?[0-9]{4}){4} ?[0-9]{2}\b";
    for written in [
        "DE٨٩ ٣٧٠٤ ٠٠٤٤ ٠٥٣٢ ٠١٣٠ ٠٠",
        "DE۸۹۳۷۰۴۰۰۴۴۰۵۳۲۰۱۳۰۰۰",
        "DE８９ ３７０４ ００４４ ０５３２ ０１３０ ００",
    ] {
        assert_eq!(
            custom_redacted_body(iban, &format!("iban {written} on file")),
            "iban [REDACTED] on file",
            "{written}"
        );
    }
    // A text with nothing to read otherwise is read as before.
    assert_eq!(
        custom_redacted_body("EMP-[0-9]{6}", "C++ and a+b and EMP-004211"),
        "C++ and a+b and [REDACTED]"
    );
    assert_eq!(custom_redacted_body("%40", "a%40b"), "a[REDACTED]b");
}

#[test]
fn a_custom_rule_reads_a_value_as_a_query_string_writes_it_and_hashes_it_as_it_reads() {
    let iban = r"\b[A-Z]{2}[0-9]{2}(?: ?[0-9]{4}){4} ?[0-9]{2}\b";
    for written in [
        "DE89+3704+0044+0532+0130+00",
        "DE89%203704%200044%200532%200130%2000",
        "DE89+3704%200044+0532%200130+00",
    ] {
        assert_eq!(
            custom_redacted_body(iban, &format!("GET /pay?iban={written}&step=2")),
            "GET /pay?iban=[REDACTED]&step=2",
            "{written}"
        );
    }
    // Found only with its "+"s read as spaces, a match is hashed and masked as it reads so.
    let mut sidecars = ScrubSidecars::default();
    let hash = custom_rule(iban, ScrubActionType::Hash, ScrubFieldsTarget::Both, &[]);
    let mut log = make_log("iban=DE89+3704+0044+0532+0130+00&x=1", "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(&mut log, &hash, "sec", Utc::now(), &mut sidecars);
    let token = scrub_hash_token("sec", "proj-1", "DE89 3704 0044 0532 0130 00");
    assert_eq!(
        log.body.as_deref(),
        Some(format!("iban={token}&x=1").as_str())
    );
    // A "+" the pattern matches as written is the value's own, and stays in what is hashed.
    let key = custom_rule(
        "[A-Za-z0-9+/]{12}",
        ScrubActionType::Hash,
        ScrubFieldsTarget::Both,
        &[],
    );
    let mut log = make_log("key=ab+cd/ef+gh1&x=1", "INFO", 9, &[]);
    LogScrubRuleService::scrub_log(&mut log, &key, "sec", Utc::now(), &mut sidecars);
    let token = scrub_hash_token("sec", "proj-1", "ab+cd/ef+gh1");
    assert_eq!(
        log.body.as_deref(),
        Some(format!("key={token}&x=1").as_str())
    );
}

/// A custom pattern over a list or a map reads its JSON text, which Data Security reads, as well
/// as each text alone: a match that reaches from a key into its value hides the value, never the
/// key (#11502). A custom rule that names an attribute reads a number there as its text.
#[test]
fn a_custom_rule_reads_a_lists_or_a_maps_json_text_and_a_number_it_names() {
    let rules = custom_rule(
        r#"cvv"?\s*[:=]\s*"?[0-9]{3,4}"#,
        ScrubActionType::Redact,
        ScrubFieldsTarget::Both,
        &[],
    );
    let mut sidecars = ScrubSidecars::default();
    let mut log = log_of_lists(&[("payment", r#"{"cvv":"123","amount":5}"#)]);
    LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        log_value(&log, "payment"),
        r#"{"cvv":"[REDACTED]","amount":5}"#
    );

    let named = custom_rule(
        "[0-9]{4}",
        ScrubActionType::Redact,
        ScrubFieldsTarget::All,
        &["employee"],
    );
    let mut span = make_span("badge", "SPAN_KIND_SERVER", &[]);
    span.events = vec![json!({
        "name": "scanned",
        "attributes": {"employee.id": 4711, "door": 4712},
    })];
    TraceScrubRuleService::scrub_span(&mut span, &named, "sec", Utc::now(), &mut sidecars);
    assert_eq!(
        span.events[0]["attributes"],
        json!({"employee.id": SCRUB_REDACTED_TEXT, "door": 4712})
    );
}

#[test]
fn metric_pipeline_regex_uses_js_linear_regexp_with_lookarounds_and_other_readings() {
    // Lookaround pattern of the shape `build_scrub_pattern_for_data_type` produces
    // (negative lookbehind + lookahead + inline case-insensitive modifier group).
    let iban_lookaround = r"(?<![A-Za-z0-9])(?i:DE)\d{2}(?:[ -]\d{4}){4}[ -]\d{2}(?![A-Za-z0-9])";

    let mut redact_iban = metric_rule(MetricPipelineRuleType::RedactAttribute, 1);
    redact_iban.add_attribute_key = Some("payment.ref".into());
    redact_iban.filters = vec![MetricRuleFilter {
        check_on: MetricFilterCheckOn::Attribute,
        attribute_key: Some("payment.ref".into()),
        condition_type: MetricFilterConditionType::MatchesRegex,
        value: Some(iban_lookaround.into()),
    }];

    // Plain match via lookbehind/lookahead + inline modifier group.
    let plain = make_metric(
        "checkout.total",
        "svc-1",
        &[("payment.ref", "iban=de89 3704 0044 0532 0130 00&ok=1")],
    );
    let out = MetricPipelineRuleService::apply_rules(plain, &[redact_iban.clone()], || 0.0);
    assert_eq!(
        out.as_ref()
            .and_then(|row| row.attributes.get("payment.ref"))
            .map(String::as_str),
        Some(SCRUB_REDACTED_TEXT)
    );

    // Adjacent alphanumeric breaks the lookbehind -> does not match.
    let adjacent = make_metric(
        "checkout.total",
        "svc-1",
        &[("payment.ref", "XDE89 3704 0044 0532 0130 00")],
    );
    let out = MetricPipelineRuleService::apply_rules(adjacent, &[redact_iban.clone()], || 0.0);
    assert_eq!(
        out.as_ref()
            .and_then(|row| row.attributes.get("payment.ref"))
            .map(String::as_str),
        Some("XDE89 3704 0044 0532 0130 00")
    );

    // Hiding rules (`Drop`, `RedactAttribute`, `RemoveAttribute`) also check alternate
    // readings (percent-encoded, `+`-as-space, non-ASCII digits, fullwidth letters).
    for encoded in [
        "DE89%203704%200044%200532%200130%2000",
        "DE89+3704+0044+0532+0130+00",
        "\u{ff24}\u{ff25}89 3704 0044 0532 0130 00",
    ] {
        let row = make_metric("checkout.total", "svc-1", &[("payment.ref", encoded)]);
        let out = MetricPipelineRuleService::apply_rules(row, &[redact_iban.clone()], || 0.0);
        assert_eq!(
            out.as_ref()
                .and_then(|r| r.attributes.get("payment.ref"))
                .map(String::as_str),
            Some(SCRUB_REDACTED_TEXT),
            "expected hiding rule to match alternate reading of {encoded}"
        );
    }

    // Non-hiding rule (`AddAttribute`) evaluates only the value as written.
    let mut tag_non_hiding = metric_rule(MetricPipelineRuleType::AddAttribute, 2);
    tag_non_hiding.add_attribute_key = Some("tagged".into());
    tag_non_hiding.add_attribute_value = Some("yes".into());
    tag_non_hiding.filters = redact_iban.filters.clone();
    let encoded_row = make_metric(
        "checkout.total",
        "svc-1",
        &[("payment.ref", "DE89%203704%200044%200532%200130%2000")],
    );
    let out = MetricPipelineRuleService::apply_rules(encoded_row, &[tag_non_hiding], || 0.0);
    assert!(
        out.as_ref()
            .is_some_and(|r| !r.attributes.contains_key("tagged")),
        "non-hiding rule must not match alternate reading"
    );

    // `DoesNotMatchRegex` works with lookarounds too, and rejects backreferences/invalid patterns
    // by treating them as non-matching (matching Node's `MetricPipelineEngine`).
    let mut keep_non_iban = metric_rule(MetricPipelineRuleType::Drop, 3);
    keep_non_iban.filters = vec![MetricRuleFilter {
        check_on: MetricFilterCheckOn::Attribute,
        attribute_key: Some("payment.ref".into()),
        condition_type: MetricFilterConditionType::DoesNotMatchRegex,
        value: Some(iban_lookaround.into()),
    }];
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric("m", "svc-1", &[("payment.ref", "hello")]),
        &[keep_non_iban.clone()],
        || 0.0
    )
    .is_none());
    assert!(MetricPipelineRuleService::apply_rules(
        make_metric(
            "m",
            "svc-1",
            &[("payment.ref", "DE89 3704 0044 0532 0130 00")]
        ),
        &[keep_non_iban],
        || 0.0
    )
    .is_some());

    for bad_pattern in [r"([a-z]+)-\1", "[unclosed"] {
        for condition in [
            MetricFilterConditionType::MatchesRegex,
            MetricFilterConditionType::DoesNotMatchRegex,
        ] {
            let mut drop_bad = metric_rule(MetricPipelineRuleType::Drop, 4);
            drop_bad.filters = vec![MetricRuleFilter {
                check_on: MetricFilterCheckOn::Attribute,
                attribute_key: Some("k".into()),
                condition_type: condition,
                value: Some(bad_pattern.into()),
            }];
            assert!(
                MetricPipelineRuleService::apply_rules(
                    make_metric("m", "svc-1", &[("k", "abc-abc")]),
                    &[drop_bad],
                    || 0.0
                )
                .is_some(),
                "pattern {bad_pattern} with {condition:?} must be treated as non-matching"
            );
        }
    }
}

#[test]
fn a4_t4_03_row_field_lookup_exposes_all_log_span_and_llm_fields() {
    let mut log = make_log("hello", "Information", 9, &[("fallback_key", "from-attr")]);
    log.project_id = "proj-42".into();
    log.primary_entity_id = "svc-logs".into();
    log.primary_entity_type = Some("Service".into());
    assert_eq!(log.get_field("projectId"), "proj-42");
    assert_eq!(log.get_field("primaryEntityId"), "svc-logs");
    assert_eq!(log.get_field("primaryEntityType"), "Service");

    // When an Option field is None, fall back to attributes (Node `getRowFieldValue` parity)
    log.primary_entity_type = None;
    log.attributes
        .insert("primaryEntityType".into(), "AttrEntity".into());
    assert_eq!(log.get_field("primaryEntityType"), "AttrEntity");
    assert!(evaluate_filter(
        &log,
        &compile_filter("primaryEntityId = 'svc-logs'", false)
    ));

    let mut span = make_span(
        "chat gpt-4o",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.system", "openai"),
            ("gen_ai.operation.name", "chat"),
            ("gen_ai.request.model", "gpt-4o"),
            ("gen_ai.response.model", "gpt-4o-2024-08-06"),
            ("gen_ai.usage.input_tokens", "100"),
            ("gen_ai.usage.output_tokens", "50"),
            ("gen_ai.conversation.id", "conv-9"),
            ("user.id", "emp-7"),
            ("user.email", "emp7@example.com"),
            ("team.id", "platform"),
            ("gen_ai.prompt.0.role", "user"),
            ("gen_ai.prompt.0.content", "Explain Rust lifetimes"),
        ],
    );
    span.project_id = "proj-42".into();
    span.primary_entity_id = "svc-ai".into();
    span.primary_entity_type = Some("Service".into());
    span.has_exception = true;
    span.is_root_span = true;
    span.is_entry_span = true;
    span.trace_state = Some("vendor=1".into());
    span.status_code = Some(2);
    LlmModelPriceService::enrich_span(&mut span, &[]);
    TracePipelineService::process_span(&mut span, &[], &[]);

    assert_eq!(span.get_field("projectId"), "proj-42");
    assert_eq!(span.get_field("primaryEntityId"), "svc-ai");
    assert_eq!(span.get_field("primaryEntityType"), "Service");
    assert_eq!(span.get_field("hasException"), "true");
    assert_eq!(span.get_field("isRootSpan"), "true");
    assert_eq!(span.get_field("isEntrySpan"), "true");
    assert_eq!(span.get_field("traceState"), "vendor=1");
    assert_eq!(span.get_field("isLlmSpan"), "true");
    assert_eq!(span.get_field("llmSystem"), "openai");
    assert_eq!(span.get_field("llmOperation"), "chat");
    assert_eq!(span.get_field("llmRequestModel"), "gpt-4o");
    assert_eq!(span.get_field("llmResponseModel"), "gpt-4o-2024-08-06");
    assert_eq!(span.get_field("llmInputTokens"), "100");
    assert_eq!(span.get_field("llmOutputTokens"), "50");
    assert_eq!(span.get_field("llmTotalTokens"), "150");
    assert_eq!(span.get_field("llmConversationId"), "conv-9");
    assert_eq!(span.get_field("llmUserId"), "emp-7");
    assert_eq!(span.get_field("llmUserEmail"), "emp7@example.com");
    assert_eq!(span.get_field("llmTeam"), "platform");
    assert_eq!(span.get_field("llmCallKind"), "answer");
    assert_eq!(span.get_field("llmIssues"), "failed");
    assert_eq!(
        span.get_field("llmUserMessagePreview"),
        "Explain Rust lifetimes"
    );
    assert!(span.get_field("llmCost").parse::<f64>().unwrap_or(0.0) > 0.0);

    // Filter evaluation on boolean + LLM fields
    let drop_llm = TraceDropFilterService::compile(vec![DropFilterRule {
        id: "df-llm".into(),
        name: "drop openai error roots".into(),
        filter_query:
            "primaryEntityId = 'svc-ai' AND hasException = 'true' AND isRootSpan = 'true' AND isLlmSpan = 'true' AND llmSystem = 'openai'"
                .into(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    }]);
    assert!(TraceDropFilterService::should_drop_span(
        &span,
        &drop_llm,
        || 0.5
    ));
}
