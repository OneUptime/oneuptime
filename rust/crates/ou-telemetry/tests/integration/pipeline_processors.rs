//! The pipeline processors and metric rules do to a record what Node's do:
//! `LogPipelineService`, `TracePipelineService` and `MetricPipelineEngine`,
//! with the key=value lines and severity texts Node's own code read for the
//! fixture (tests/fixtures/node_key_values_and_severities.json).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ou_telemetry::otlp_codec::{
    LogItemV3, MetricItemV3, ScalarEntityKeys, SentAttributes, SpanItemV3,
};
use ou_telemetry::pipelines::{
    log_severity_number_from_text, normalize_log_severity, normalize_target_prefix,
    parse_key_value_pairs, resolve_key_value_parser_options, CategoryRule, DropFilterAction,
    DropFilterRule, LlmPriceOverrides, LogDropFilterService, LogPipeline, LogPipelineProcessor,
    LogPipelineService, MetricFilterCheckOn, MetricFilterCombinator, MetricFilterConditionType,
    MetricPipelineRule, MetricPipelineRuleService, MetricPipelineRuleType, MetricRuleFilter,
    SeverityMapping, SpanKindMapping, SpanNameMapping, SpanStatusMapping, TraceDropFilterService,
    TracePipeline, TracePipelineProcessor, TracePipelineService,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn attributes(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn log(body: &str, pairs: &[(&str, &str)]) -> LogItemV3 {
    LogItemV3 {
        id: "lg-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        time_unix_nano: 1,
        severity_text: "Information".to_string(),
        severity_number: 9,
        attributes: attributes(pairs),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: Some(body.to_string()),
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: "2026-01-16 00:00:00".to_string(),
    }
}

fn span(name: Option<&str>, kind: Option<&str>, pairs: &[(&str, &str)]) -> SpanItemV3 {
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
        parent_span_id: None,
        trace_state: None,
        attributes: attributes(pairs),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: Vec::new(),
        links: Vec::new(),
        status_code: Some(0),
        status_message: Some("as sent".to_string()),
        name: name.map(str::to_string),
        kind: kind.map(str::to_string),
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

fn metric(name: &str, pairs: &[(&str, &str)]) -> MetricItemV3 {
    MetricItemV3 {
        id: "m-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        name: name.to_string(),
        aggregation_temporality: None,
        metric_point_type: Some("Gauge".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        start_time: None,
        time_unix_nano: 1,
        start_time_unix_nano: None,
        attributes: attributes(pairs),
        monitor_step_id: String::new(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        is_monotonic: None,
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

fn log_pipeline(processors: Vec<LogPipelineProcessor>) -> Vec<LogPipeline> {
    vec![LogPipeline {
        id: "p".to_string(),
        name: "p".to_string(),
        filter_query: String::new(),
        sort_order: 0,
        processors,
    }]
}

fn trace_pipeline(processors: Vec<TracePipelineProcessor>) -> Vec<TracePipeline> {
    vec![TracePipeline {
        id: "p".to_string(),
        name: "p".to_string(),
        filter_query: String::new(),
        sort_order: 0,
        processors,
    }]
}

fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_key_values_and_severities.json"
    ))?)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[test]
fn key_value_lines_are_read_into_the_pairs_node_reads() -> TestResult {
    let fixture = fixture()?;
    let cases = fixture["pairs"].as_array().ok_or("no pairs")?;
    assert!(cases.len() > 20);
    for case in cases {
        let mut line = String::new();
        for part in case["parts"].as_array().ok_or("no parts")? {
            let times = usize::try_from(part[1].as_u64().ok_or("no count")?)?;
            line.push_str(&part[0].as_str().ok_or("no text")?.repeat(times));
        }
        let expected: Vec<(String, String)> = match case["pairs"].as_array() {
            // Delimiters Node refuses: the processor does not run.
            None => Vec::new(),
            Some(pairs) => pairs
                .iter()
                .map(|pair| {
                    (
                        pair[0].as_str().unwrap_or_default().to_string(),
                        pair[1].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect(),
        };
        let parsed = parse_key_value_pairs(
            &line,
            text(case, "pairDelimiter"),
            text(case, "keyValueDelimiter"),
        );
        assert_eq!(parsed, expected, "{}", case["parts"]);
    }
    Ok(())
}

#[test]
fn key_value_delimiters_are_refused_in_nodes_words() -> TestResult {
    let fixture = fixture()?;
    for case in fixture["delimiters"].as_array().ok_or("no delimiters")? {
        let options = &case["options"];
        let saved = |key: &str| match options.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.as_str())),
            // Node's message for a delimiter that is no text, which the
            // provider gives before the parser sees it.
            Some(_) => Err(()),
        };
        let resolved = match (saved("pairDelimiter"), saved("keyValueDelimiter")) {
            (Ok(pair), Ok(key_value)) => resolve_key_value_parser_options(pair, key_value),
            (Err(()), _) => Err("Pair delimiter must be text.".to_string()),
            (_, Err(())) => Err("Key-value delimiter must be text.".to_string()),
        };
        match text(case, "error") {
            Some(error) => assert_eq!(resolved, Err(error.to_string()), "{options}"),
            None => {
                let pair = case["resolved"]["pairDelimiter"]
                    .as_str()
                    .map(str::to_string);
                let key_value = text(&case["resolved"], "keyValueDelimiter")
                    .ok_or("no key-value delimiter")?
                    .to_string();
                assert_eq!(resolved, Ok((pair, key_value)), "{options}");
            }
        }
    }
    Ok(())
}

#[test]
fn severity_texts_are_read_as_node_reads_them() -> TestResult {
    let fixture = fixture()?;
    for case in fixture["severities"].as_array().ok_or("no severities")? {
        let Some(saved) = text(case, "text") else {
            // Not text: no severity, as Node's normalizeLogSeverity says.
            continue;
        };
        let expected = text(case, "severity").map(|severity| {
            let number = case["number"].as_i64().and_then(|n| i32::try_from(n).ok());
            (severity.to_string(), number.unwrap_or(-1))
        });
        let read = normalize_log_severity(saved).map(|(text, number)| (text.to_string(), number));
        assert_eq!(read, expected, "{saved:?}");
    }
    assert_eq!(log_severity_number_from_text("TRACE3"), 3);
    assert_eq!(log_severity_number_from_text("DEBUG+0"), 0);
    Ok(())
}

#[test]
fn the_severity_remapper_reads_the_attribute_whatever_its_case() {
    let remapper = |mappings: Vec<SeverityMapping>| {
        log_pipeline(vec![LogPipelineProcessor::SeverityRemapper {
            source_key: "level".to_string(),
            mappings,
        }])
    };
    let mapping = |match_value: &str, severity_text: &str| SeverityMapping {
        match_value: match_value.to_string(),
        severity_text: severity_text.to_string(),
    };

    // Any case of either, the severity's own text and number.
    let mut row = log("x", &[("level", "CRIT")]);
    LogPipelineService::process_log(
        &mut row,
        &remapper(vec![mapping("nope", "debug"), mapping("Crit", " fatal ")]),
    );
    assert_eq!(
        (row.severity_text.as_str(), row.severity_number),
        ("Fatal", 21)
    );

    // A severity no log has changes nothing; nor a mapping not matched, nor
    // a log without the attribute, nor a field that is no attribute.
    for (pairs, mappings) in [
        (vec![("level", "crit")], vec![mapping("crit", "nonsense")]),
        (vec![("level", "crit")], vec![mapping("warn", "warn")]),
        (vec![], vec![mapping("crit", "fatal")]),
    ] {
        let mut row = log("x", &pairs);
        LogPipelineService::process_log(&mut row, &remapper(mappings));
        assert_eq!(
            (row.severity_text.as_str(), row.severity_number),
            ("Information", 9)
        );
    }
    let mut row = log("crit", &[]);
    LogPipelineService::process_log(
        &mut row,
        &log_pipeline(vec![LogPipelineProcessor::SeverityRemapper {
            source_key: "body".to_string(),
            mappings: vec![mapping("crit", "fatal")],
        }]),
    );
    assert_eq!(row.severity_number, 9);

    // Unspecified is a severity too.
    let mut row = log("x", &[("level", "none")]);
    LogPipelineService::process_log(&mut row, &remapper(vec![mapping("none", "unspecified")]));
    assert_eq!(
        (row.severity_text.as_str(), row.severity_number),
        ("Unspecified", 0)
    );
}

#[test]
fn a_remapped_attribute_lets_its_source_go_but_not_onto_itself() {
    let remap = |source: &str, target: &str, preserve: bool, override_on_conflict: bool| {
        log_pipeline(vec![LogPipelineProcessor::AttributeRemapper {
            source_key: source.to_string(),
            target_key: target.to_string(),
            preserve_source: preserve,
            override_on_conflict,
        }])
    };

    for preserve in [false, true] {
        let mut row = log("x", &[("a", "1")]);
        LogPipelineService::process_log(&mut row, &remap("a", "a", preserve, true));
        assert_eq!(row.attributes, attributes(&[("a", "1")]));
    }

    // Kept when told not to overwrite the target; moved when told to.
    let mut row = log("x", &[("a", "1"), ("b", "2")]);
    LogPipelineService::process_log(&mut row, &remap("a", "b", false, false));
    assert_eq!(row.attributes, attributes(&[("a", "1"), ("b", "2")]));
    LogPipelineService::process_log(&mut row, &remap("a", "b", false, true));
    assert_eq!(row.attributes, attributes(&[("b", "1")]));

    // A source not there changes nothing.
    let mut row = log("x", &[("b", "2")]);
    LogPipelineService::process_log(&mut row, &remap("a", "b", false, true));
    assert_eq!(row.attributes, attributes(&[("b", "2")]));
}

#[test]
fn parsers_write_under_their_prefix_as_a_namespace() {
    assert_eq!(normalize_target_prefix(None), "");
    assert_eq!(normalize_target_prefix(Some("  ")), "");
    assert_eq!(normalize_target_prefix(Some(" http ")), "http.");
    for kept in ["http.", "http_", "http-", "http:"] {
        assert_eq!(normalize_target_prefix(Some(kept)), kept);
    }

    let mut row = log("10.0.0.1 404", &[]);
    LogPipelineService::process_log(
        &mut row,
        &log_pipeline(vec![
            LogPipelineProcessor::GrokParser {
                source: "  ".to_string(),
                pattern: "  %{IP:client} %{INT:status}  ".to_string(),
                target_prefix: Some("http".to_string()),
            },
            // A pattern of nothing, or of a macro no grok has, reads nothing.
            LogPipelineProcessor::GrokParser {
                source: "body".to_string(),
                pattern: "   ".to_string(),
                target_prefix: None,
            },
            LogPipelineProcessor::GrokParser {
                source: "body".to_string(),
                pattern: "%{NO_SUCH:x}".to_string(),
                target_prefix: None,
            },
            // One that does not match the line reads nothing either.
            LogPipelineProcessor::GrokParser {
                source: "body".to_string(),
                pattern: "^%{INT:only}$".to_string(),
                target_prefix: None,
            },
        ]),
    );
    assert_eq!(
        row.attributes,
        attributes(&[("http.client", "10.0.0.1"), ("http.status", "404")])
    );
}

#[test]
fn a_key_value_line_keeps_what_the_log_carries_unless_told_to_overwrite_it() {
    let parser = |override_on_conflict: bool, prefix: Option<&str>| {
        log_pipeline(vec![LogPipelineProcessor::KeyValueParser {
            source: String::new(),
            pair_delimiter: None,
            kv_delimiter: None,
            target_prefix: prefix.map(str::to_string),
            override_on_conflict,
        }])
    };

    // The first value of a key the line repeats; the device ingest set kept.
    let mut row = log("device=evil a=1 a=2", &[("device", "fw-1")]);
    LogPipelineService::process_log(&mut row, &parser(false, None));
    assert_eq!(
        row.attributes,
        attributes(&[("a", "1"), ("device", "fw-1")])
    );

    let mut row = log("device=evil a=1 a=2", &[("device", "fw-1")]);
    LogPipelineService::process_log(&mut row, &parser(true, None));
    assert_eq!(
        row.attributes,
        attributes(&[("a", "1"), ("device", "evil")])
    );

    let mut row = log("a=1", &[]);
    LogPipelineService::process_log(&mut row, &parser(false, Some("kv")));
    assert_eq!(row.attributes, attributes(&[("kv.a", "1")]));

    // An empty source, or delimiters Node refuses, read nothing.
    let mut row = log("", &[]);
    LogPipelineService::process_log(&mut row, &parser(true, None));
    assert!(row.attributes.is_empty());
    let mut row = log("a=1", &[]);
    LogPipelineService::process_log(
        &mut row,
        &log_pipeline(vec![LogPipelineProcessor::KeyValueParser {
            source: "body".to_string(),
            pair_delimiter: Some("=".to_string()),
            kv_delimiter: None,
            target_prefix: None,
            override_on_conflict: true,
        }]),
    );
    assert!(row.attributes.is_empty());
}

#[test]
fn trace_remappers_leave_a_span_without_their_source_alone() {
    let mut row = span(None, None, &[("op", "")]);
    TracePipelineService::process_span(
        &mut row,
        &trace_pipeline(vec![
            // An empty mapping value matches no span that has no name.
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "name".to_string(),
                mappings: vec![SpanNameMapping {
                    match_value: String::new(),
                    new_name: "renamed".to_string(),
                }],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "kind".to_string(),
                mappings: vec![SpanKindMapping {
                    match_value: String::new(),
                    kind: "SPAN_KIND_SERVER".to_string(),
                }],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "missing".to_string(),
                mappings: vec![SpanKindMapping {
                    match_value: String::new(),
                    kind: "SPAN_KIND_SERVER".to_string(),
                }],
            },
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "missing".to_string(),
                mappings: vec![SpanNameMapping {
                    match_value: String::new(),
                    new_name: "renamed".to_string(),
                }],
            },
        ]),
        &LlmPriceOverrides::default(),
    );
    assert_eq!((row.name.as_deref(), row.kind.as_deref()), (None, None));

    // An attribute that is there, empty, is a source like any other.
    TracePipelineService::process_span(
        &mut row,
        &trace_pipeline(vec![
            TracePipelineProcessor::SpanNameRemapper {
                source_key: "op".to_string(),
                mappings: vec![SpanNameMapping {
                    match_value: String::new(),
                    new_name: "renamed".to_string(),
                }],
            },
            TracePipelineProcessor::SpanKindRemapper {
                source_key: "op".to_string(),
                mappings: vec![SpanKindMapping {
                    match_value: String::new(),
                    kind: "SPAN_KIND_SERVER".to_string(),
                }],
            },
            TracePipelineProcessor::StatusRemapper {
                source_key: "op".to_string(),
                mappings: vec![SpanStatusMapping {
                    match_value: String::new(),
                    status_code: 2,
                    status_message: None,
                }],
            },
        ]),
        &LlmPriceOverrides::default(),
    );
    assert_eq!(row.name.as_deref(), Some("renamed"));
    assert_eq!(row.kind.as_deref(), Some("SPAN_KIND_SERVER"));
    assert_eq!(row.status_code, Some(2));
    // The span's own message stays when the mapping sets none.
    assert_eq!(row.status_message.as_deref(), Some("as sent"));

    // Remapped onto itself, an attribute stays.
    let mut row = span(Some("x"), None, &[("a", "1")]);
    TracePipelineService::process_span(
        &mut row,
        &trace_pipeline(vec![TracePipelineProcessor::AttributeRemapper {
            source_key: "a".to_string(),
            target_key: "a".to_string(),
            preserve_source: false,
            override_on_conflict: true,
        }]),
        &LlmPriceOverrides::default(),
    );
    assert_eq!(row.attributes, attributes(&[("a", "1")]));
}

/// A category without conditions, the last of a list, takes what none before it took: of a span as
/// of a log.
#[test]
fn a_category_without_conditions_takes_what_no_other_took() {
    for without in ["", "  "] {
        let categories = |field: &str| {
            [
                ("Payments", format!("{field} LIKE '%pay%'")),
                ("Everything else", without.to_string()),
                ("Never reached", format!("{field} LIKE '%'")),
            ]
            .map(|(name, filter_query)| CategoryRule {
                name: name.to_string(),
                filter_query,
            })
            .to_vec()
        };
        let of_spans = trace_pipeline(vec![TracePipelineProcessor::CategoryProcessor {
            target_key: "area".to_string(),
            categories: categories("name"),
        }]);
        let of_logs = log_pipeline(vec![LogPipelineProcessor::CategoryProcessor {
            target_key: "area".to_string(),
            categories: categories("body"),
        }]);
        for (text, area) in [
            ("POST /pay", "Payments"),
            ("GET /cart", "Everything else"),
            ("GET /help", "Everything else"),
        ] {
            let mut row = span(Some(text), None, &[]);
            TracePipelineService::process_span(&mut row, &of_spans, &LlmPriceOverrides::default());
            assert_eq!(row.attributes["area"], area, "the span {text}");
            let mut row = log(text, &[]);
            LogPipelineService::process_log(&mut row, &of_logs);
            assert_eq!(row.attributes["area"], area, "the log {text}");
        }
    }
}

/// A drop filter without conditions drops nothing, whatever it does with what it matches.
#[test]
fn a_drop_filter_without_conditions_drops_nothing() {
    let filters = |filter_query: &str| {
        [DropFilterAction::Drop, DropFilterAction::Sample].map(|action| DropFilterRule {
            id: "f-1".to_string(),
            name: "Health checks".to_string(),
            filter_query: filter_query.to_string(),
            action,
            sample_percentage: Some(1.0),
            sort_order: 1,
        })
    };
    for (query, of_logs, drops) in [
        ("", "", false),
        ("  ", "  ", false),
        ("name = 'GET /health'", "body = 'GET /health'", true),
    ] {
        for filter in filters(query) {
            let row = span(Some("GET /health"), None, &[]);
            let filter = TraceDropFilterService::compile(vec![filter]);
            let dropped = TraceDropFilterService::dropping_filter(&row, &filter, || 0.5);
            assert_eq!(dropped.is_some(), drops, "a span, {query:?}");
        }
        for filter in filters(of_logs) {
            let row = log("GET /health", &[]);
            let filter = LogDropFilterService::compile(vec![filter], false);
            let dropped = LogDropFilterService::dropping_filter(&row, &filter, || 0.5);
            assert_eq!(dropped.is_some(), drops, "a log, {of_logs:?}");
        }
    }
}

fn rule(rule_type: MetricPipelineRuleType, filters: Vec<MetricRuleFilter>) -> MetricPipelineRule {
    MetricPipelineRule {
        id: "r".to_string(),
        service_id: None,
        rule_type,
        filter_condition: MetricFilterCombinator::All,
        filters,
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: None,
        add_attribute_value: None,
        redact_replacement: None,
        sample_percentage: None,
        sort_order: 0,
    }
}

fn on_attribute(key: &str, condition: MetricFilterConditionType, value: &str) -> MetricRuleFilter {
    MetricRuleFilter {
        check_on: MetricFilterCheckOn::Attribute,
        attribute_key: Some(key.to_string()),
        condition_type: condition,
        value: Some(value.to_string()),
    }
}

fn on_name(condition: MetricFilterConditionType, value: &str) -> MetricRuleFilter {
    MetricRuleFilter {
        check_on: MetricFilterCheckOn::MetricName,
        attribute_key: None,
        condition_type: condition,
        value: Some(value.to_string()),
    }
}

/// Whether a Drop rule of `filter` drops the metric.
fn drops(row: &MetricItemV3, filter: MetricRuleFilter) -> bool {
    let rules = [rule(MetricPipelineRuleType::Drop, vec![filter])];
    MetricPipelineRuleService::apply_rules(row.clone(), &rules, || 0.5).is_none()
}

#[test]
fn metric_filters_ask_what_nodes_ask() {
    use MetricFilterConditionType as C;
    let row = metric(
        "http.server.duration",
        &[("user", "a@b.io"), ("empty", ""), ("route", "/api/x")],
    );

    assert!(drops(&row, on_name(C::NotContains, "client")));
    assert!(!drops(&row, on_name(C::NotContains, "server")));
    assert!(drops(&row, on_name(C::StartsWith, "http.")));
    assert!(!drops(&row, on_name(C::StartsWith, "server")));
    assert!(drops(&row, on_name(C::EndsWith, ".duration")));
    assert!(!drops(&row, on_name(C::EndsWith, "http")));
    assert!(drops(&row, on_attribute("route", C::NotContains, "admin")));
    assert!(drops(&row, on_attribute(" route ", C::StartsWith, "/api")));

    // A metric's name is always there: Node compares none of these on it.
    for condition in [C::IsPresent, C::IsNotPresent, C::IsEmpty, C::IsNotEmpty] {
        assert!(!drops(&row, on_name(condition, "")), "{condition:?}");
    }
    // An attribute not there holds none of the comparisons.
    for condition in [C::NotEquals, C::NotContains, C::DoesNotMatchRegex] {
        assert!(!drops(&row, on_attribute("missing", condition, "x")));
    }
    assert!(drops(&row, on_attribute("missing", C::IsEmpty, "")));
    assert!(drops(&row, on_attribute("empty", C::IsEmpty, "")));
    assert!(!drops(&row, on_attribute("empty", C::IsNotEmpty, "")));
    assert!(drops(&row, on_attribute("missing", C::IsNotPresent, "")));
    assert!(!drops(&row, on_attribute("  ", C::IsNotPresent, "")));

    // What a built-in scrub pattern finds, of the types that read a value.
    assert!(drops(
        &row,
        on_attribute("user", C::MatchesPatternType, "email")
    ));
    assert!(!drops(
        &row,
        on_attribute("route", C::MatchesPatternType, "email")
    ));
    assert!(!drops(
        &row,
        on_attribute("empty", C::MatchesPatternType, "email")
    ));
    // The very finder a scrub rule of the type runs (`holdsPatternType`): its own pattern and what
    // Data Security's detectors find, beside a word that names a value or under a key that does.
    for (pattern, key, value) in [
        ("creditCard", "v", "4111 1111 1111 1111"),
        ("creditCard", "v", "４１１１ １１１１ １１１１ １１１１"),
        ("ssn", "v", "123-45-6789"),
        ("ssn", "v", "SSN 536221234"),
        ("ssn", "customer.ssn", "536221234"),
        ("phoneNumber", "v", "(555) 123-4567"),
        ("phoneNumber", "v", "+44 20 7946 0958"),
        ("phoneNumber", "v", "tel 02012345678"),
        ("phoneNumber", "user.phone", "02012345678"),
        ("ipAddress", "v", "203.0.113.7"),
        ("postalCode", "v", "zip 94107"),
        ("postalCode", "v", "SW1A 2AA"),
        ("postalCode", "address.zip", "94107"),
        ("coordinates", "v", "37.7749, -122.4194"),
        ("coordinates", "location.lat", "51.50722"),
    ] {
        let row = metric("m", &[(key, value)]);
        assert!(
            drops(&row, on_attribute(key, C::MatchesPatternType, pattern)),
            "{pattern} {key}={value}"
        );
    }
    // What only its type's word or key makes one, beside neither; a private address, which no IP
    // Address rule hides.
    for (pattern, key, value) in [
        ("ssn", "v", "536221234"),
        ("phoneNumber", "v", "02012345678"),
        ("phoneNumber", "order.id", "02012345678"),
        ("ipAddress", "v", "10.1.2.3"),
        ("postalCode", "v", "94107"),
        ("postalCode", "v", "port 54321"),
        ("coordinates", "v", "51.50722"),
    ] {
        let row = metric("m", &[(key, value)]);
        assert!(
            !drops(&row, on_attribute(key, C::MatchesPatternType, pattern)),
            "{pattern} {key}={value}"
        );
    }
    for not_a_value_type in ["sensitiveKeys", "namedKeys", "custom", "Email"] {
        assert!(!drops(
            &row,
            on_attribute("user", C::MatchesPatternType, not_a_value_type)
        ));
    }
    // A condition Node does not know never holds.
    assert!(!drops(&row, on_attribute("user", C::Never, "")));
}

/// What `rule` leaves of the attributes `pairs` of a metric; `None` where it drops it.
fn left_by(rule: MetricPipelineRule, pairs: &[(&str, &str)]) -> Option<BTreeMap<String, String>> {
    let row = MetricPipelineRuleService::apply_rules(metric("m", pairs), &[rule], || 0.5)?;
    Some(row.attributes)
}

#[test]
fn a_metric_attribute_renamed_onto_itself_stays() {
    let mut rename = rule(MetricPipelineRuleType::RenameAttribute, Vec::new());
    rename.rename_from_key = Some("a".to_string());
    rename.rename_to_key = Some("a".to_string());
    let left = left_by(rename, &[("a", "1")]);
    assert_eq!(left, Some(attributes(&[("a", "1")])));
}

/// The form asks for "the attribute to act on, such as deployment.environment", which a resource
/// sends and a data point holds with `resource.` in front.
#[test]
fn a_metric_rule_acts_on_an_attribute_that_the_resource_sent() {
    use MetricFilterConditionType as C;
    use MetricPipelineRuleType as T;
    let named = "deployment.environment";
    let sent = [
        ("resource.deployment.environment", "production"),
        ("path", "/pay"),
    ];
    let act = |rule_type, key: &str| {
        let mut rule = rule(rule_type, Vec::new());
        rule.add_attribute_key = Some(key.to_string());
        rule.rename_from_key = Some(key.to_string());
        rule.rename_to_key = Some("env".to_string());
        rule
    };
    for key in [named, "resource.deployment.environment"] {
        let hidden = [
            ("resource.deployment.environment", "[REDACTED]"),
            ("path", "/pay"),
        ];
        for (rule_type, left) in [
            (T::RedactAttribute, attributes(&hidden)),
            (T::RemoveAttribute, attributes(&[("path", "/pay")])),
            (
                T::RenameAttribute,
                attributes(&[("env", "production"), ("path", "/pay")]),
            ),
        ] {
            assert_eq!(
                left_by(act(rule_type, key), &sent),
                Some(left),
                "{rule_type:?} {key}"
            );
        }
        for (condition, value, holds) in [
            (C::Equals, "production", true),
            (C::Equals, "staging", false),
            (C::IsPresent, "", true),
            (C::IsNotPresent, "", false),
            (C::IsEmpty, "", false),
        ] {
            let filter = on_attribute(key, condition, value);
            let kept = left_by(rule(T::Filter, vec![filter.clone()]), &sent);
            assert_eq!(kept.is_some(), holds, "{condition:?} {value} {key}");
            assert_eq!(
                drops(&metric("m", &sent), filter),
                holds,
                "{condition:?} {value}"
            );
        }
    }

    // Where the data point has one of that name, a filter and a rename take its own, and what is
    // hidden is hidden in both. With `resource.` in front the resource's is meant alone.
    let both = [
        (named, "staging"),
        ("resource.deployment.environment", "production"),
    ];
    let hidden = "[REDACTED]";
    for (rule_type, key, left) in [
        (
            T::RedactAttribute,
            named,
            vec![(named, hidden), ("resource.deployment.environment", hidden)],
        ),
        (
            T::RedactAttribute,
            "resource.deployment.environment",
            vec![
                (named, "staging"),
                ("resource.deployment.environment", hidden),
            ],
        ),
        (T::RemoveAttribute, named, vec![]),
        (
            T::RemoveAttribute,
            "resource.deployment.environment",
            vec![(named, "staging")],
        ),
        (
            T::RenameAttribute,
            named,
            vec![
                ("env", "staging"),
                ("resource.deployment.environment", "production"),
            ],
        ),
        (
            T::RenameAttribute,
            "resource.deployment.environment",
            vec![(named, "staging"), ("env", "production")],
        ),
    ] {
        assert_eq!(
            left_by(act(rule_type, key), &both),
            Some(attributes(&left)),
            "{rule_type:?} {key}"
        );
    }
    assert!(drops(
        &metric("m", &both),
        on_attribute(named, C::Equals, "staging")
    ));
    assert!(!drops(
        &metric("m", &both),
        on_attribute(named, C::Equals, "production")
    ));

    // Renamed to the name it was sent under, it is the data point's own from then on.
    let mut rename = act(T::RenameAttribute, named);
    rename.rename_to_key = Some(named.to_string());
    assert_eq!(
        left_by(rename, &sent),
        Some(attributes(&[(named, "production"), ("path", "/pay")]))
    );
}

/// A processor reads its Source Attribute from the resource where the record has none of the name.
#[test]
fn a_processor_reads_an_attribute_that_the_resource_sent() {
    let sent = [("resource.deployment.environment", "production")];
    let named = || "deployment.environment".to_string();
    let severity = log_pipeline(vec![LogPipelineProcessor::SeverityRemapper {
        source_key: named(),
        mappings: vec![SeverityMapping {
            match_value: "Production".to_string(),
            severity_text: "error".to_string(),
        }],
    }]);
    let mut row = log("x", &sent);
    LogPipelineService::process_log(&mut row, &severity);
    assert_eq!(row.severity_text, "Error");
    // Its own is read first.
    let mut row = log("x", &[sent[0], ("deployment.environment", "staging")]);
    LogPipelineService::process_log(&mut row, &severity);
    assert_eq!(row.severity_text, "Information");

    let mappings = |new_name: &str| (named(), "production".to_string(), new_name.to_string());
    let (source_key, match_value, new_name) = mappings("GET /orders");
    let mut pipelines = vec![TracePipelineProcessor::SpanNameRemapper {
        source_key,
        mappings: vec![SpanNameMapping {
            match_value,
            new_name,
        }],
    }];
    let (source_key, match_value, kind) = mappings("SPAN_KIND_SERVER");
    pipelines.push(TracePipelineProcessor::SpanKindRemapper {
        source_key,
        mappings: vec![SpanKindMapping { match_value, kind }],
    });
    let (source_key, match_value, message) = mappings("failed");
    pipelines.push(TracePipelineProcessor::StatusRemapper {
        source_key,
        mappings: vec![SpanStatusMapping {
            match_value,
            status_code: 2,
            status_message: Some(message),
        }],
    });
    let mut row = span(Some("GET"), Some("SPAN_KIND_CLIENT"), &sent);
    TracePipelineService::process_span(
        &mut row,
        &trace_pipeline(pipelines),
        &LlmPriceOverrides::default(),
    );
    assert_eq!(row.name.as_deref(), Some("GET /orders"));
    assert_eq!(row.kind.as_deref(), Some("SPAN_KIND_SERVER"));
    assert_eq!(
        (row.status_code, row.status_message.as_deref()),
        (Some(2), Some("failed"))
    );

    // A copy is written under the name that was typed, and the source let go is the resource's.
    for (preserve_source, left) in [
        (true, vec![sent[0], ("env", "production")]),
        (false, vec![("env", "production")]),
    ] {
        let (source_key, target_key) = (named(), "env".to_string());
        let mut row = log("x", &sent);
        LogPipelineService::process_log(
            &mut row,
            &log_pipeline(vec![LogPipelineProcessor::AttributeRemapper {
                source_key: source_key.clone(),
                target_key: target_key.clone(),
                preserve_source,
                override_on_conflict: false,
            }]),
        );
        assert_eq!(row.attributes, attributes(&left));
        let mut row = span(None, None, &sent);
        TracePipelineService::process_span(
            &mut row,
            &trace_pipeline(vec![TracePipelineProcessor::AttributeRemapper {
                source_key,
                target_key,
                preserve_source,
                override_on_conflict: false,
            }]),
            &LlmPriceOverrides::default(),
        );
        assert_eq!(row.attributes, attributes(&left));
    }
}

/// A rule that renames `from` to `http.server.request.duration`.
fn rename(from: Option<&str>, filters: Vec<MetricRuleFilter>) -> MetricPipelineRule {
    MetricPipelineRule {
        rename_from_key: from.map(str::to_string),
        rename_to_key: Some("http.server.request.duration".to_string()),
        ..rule(MetricPipelineRuleType::RenameMetric, filters)
    }
}

/// Which of the metrics of a service in production, and of one in test, a rule renames.
fn renamed_by(rule: &MetricPipelineRule) -> Vec<String> {
    let names = ["http.server.duration", "\u{fc}ber.dauer", "cpu.usage"];
    let mut renamed = Vec::new();
    for (service, environment) in [("svc-1", "production"), ("svc-2", "test")] {
        for name in names {
            let row = MetricItemV3 {
                primary_entity_id: service.to_string(),
                ..metric(name, &[("env", environment)])
            };
            let stored = MetricPipelineRuleService::apply_rules(
                row.clone(),
                std::slice::from_ref(rule),
                || 0.5,
            );
            let stored_name = stored.map(|stored| stored.name).unwrap_or_default();
            if stored_name == "http.server.request.duration" {
                renamed.push(format!("{environment}: {name}"));
            } else {
                assert_eq!(stored_name, name);
            }
        }
    }
    renamed
}

#[test]
fn a_rename_takes_the_metric_it_names_and_no_other() {
    use MetricFilterConditionType as C;
    let both = [
        "production: http.server.duration",
        "test: http.server.duration",
    ];
    let in_production = [both[0]];
    // Ingest stores a name in lower case, and people type it as they sent it.
    for typed in ["http.server.duration", " HTTP.Server.Duration\t"] {
        assert_eq!(renamed_by(&rename(Some(typed), vec![])), both, "{typed:?}");
    }
    assert_eq!(
        renamed_by(&rename(Some("\u{dc}ber.Dauer"), vec![])),
        ["production: \u{fc}ber.dauer", "test: \u{fc}ber.dauer"]
    );
    assert!(renamed_by(&rename(Some("http.server"), vec![])).is_empty());

    // Its filters and its service only narrow it down.
    let named = Some("http.server.duration");
    let of_production = on_attribute("env", C::Equals, "production");
    assert_eq!(
        renamed_by(&rename(named, vec![of_production])),
        in_production
    );
    let of_another = on_name(C::Equals, "cpu.usage");
    assert!(renamed_by(&rename(named, vec![of_another])).is_empty());
    let of_one_service = MetricPipelineRule {
        service_id: Some("svc-1".to_string()),
        ..rename(named, vec![])
    };
    assert_eq!(renamed_by(&of_one_service), in_production);
}

#[test]
fn a_rename_saved_without_a_name_takes_what_its_filters_match_and_without_filters_nothing() {
    use MetricFilterConditionType as C;
    for unnamed in [None, Some(""), Some("  ")] {
        let on_the_name = on_name(C::StartsWith, "http.server.");
        assert_eq!(
            renamed_by(&rename(unnamed, vec![on_the_name])),
            [
                "production: http.server.duration",
                "test: http.server.duration"
            ]
        );
        let on_the_attribute = on_attribute("env", C::Equals, "test");
        assert_eq!(
            renamed_by(&rename(unnamed, vec![on_the_attribute])).len(),
            3
        );
        assert!(renamed_by(&rename(unnamed, vec![])).is_empty());
    }
}

/// How many bytes the keys and values of a record's attributes hold.
fn held(attributes: &BTreeMap<String, String>) -> usize {
    let lengths = attributes
        .iter()
        .map(|(key, value)| key.len() + value.len());
    lengths.sum()
}

#[test]
fn what_pipelines_and_metric_rules_add_is_in_proportion_to_the_record() -> TestResult {
    const MOST: usize = 128 * 1024;
    let long = "x".repeat(4_096);

    // A parser writes its prefix before each name it finds.
    let line: String = (0..100).map(|at| format!("k{at}=v ")).collect();
    let parsed = |prefix: &str| {
        let mut record = log(&line, &[("own", "1")]);
        let parser = LogPipelineProcessor::KeyValueParser {
            source: String::new(),
            pair_delimiter: None,
            kv_delimiter: None,
            target_prefix: Some(prefix.to_string()),
            override_on_conflict: false,
        };
        LogPipelineService::process_log(&mut record, &log_pipeline(vec![parser]));
        record.attributes
    };
    assert_eq!(parsed("http").len(), 101);
    let with_long_names = parsed(&long);
    assert!(held(&with_long_names) < MOST);
    assert_eq!(with_long_names["own"], "1");

    // A remapper that keeps its source writes the value once more.
    let mut record = log("a line", &[("own", &long)]);
    let copies = (0..64).map(|at| LogPipelineProcessor::AttributeRemapper {
        source_key: "own".to_string(),
        target_key: format!("copy.{at}"),
        preserve_source: true,
        override_on_conflict: true,
    });
    LogPipelineService::process_log(&mut record, &log_pipeline(copies.collect()));
    assert!(held(&record.attributes) < MOST);
    assert_eq!(record.attributes["copy.0"], long);
    assert_eq!(record.attributes["own"], long);

    // A category and a new name of a span.
    let mut record = span(Some("GET /"), None, &[("own", "1")]);
    let categories = (0..64).map(|at| TracePipelineProcessor::CategoryProcessor {
        target_key: format!("category.{at}"),
        categories: vec![CategoryRule {
            name: long.clone(),
            filter_query: String::new(),
        }],
    });
    let renamed = TracePipelineProcessor::SpanNameRemapper {
        source_key: "name".to_string(),
        mappings: vec![SpanNameMapping {
            match_value: "GET /".to_string(),
            new_name: "x".repeat(MOST),
        }],
    };
    let processors = categories.chain([renamed]).collect();
    TracePipelineService::process_span(
        &mut record,
        &trace_pipeline(processors),
        &LlmPriceOverrides::default(),
    );
    assert!(held(&record.attributes) < MOST);
    assert_eq!(record.attributes["category.0"], long);
    assert_eq!(record.name.as_deref(), Some("GET /"));

    // An attribute a metric rule adds.
    let rules: Vec<MetricPipelineRule> = (0..1_000)
        .map(|at| MetricPipelineRule {
            add_attribute_key: Some(format!("team.{at}")),
            add_attribute_value: Some("x".repeat(500)),
            ..rule(MetricPipelineRuleType::AddAttribute, Vec::new())
        })
        .collect();
    let record = metric("requests", &[("own", "1")]);
    let kept = MetricPipelineRuleService::apply_rules(record, &rules, || 0.0);
    let kept = kept.ok_or("the metric is kept")?;
    assert!(held(&kept.attributes) < MOST);
    assert!(kept.attributes.contains_key("team.0"));
    assert_eq!(kept.attributes["own"], "1");
    Ok(())
}

fn severity(match_value: &str, severity_text: &str) -> SeverityMapping {
    SeverityMapping {
        match_value: match_value.to_string(),
        severity_text: severity_text.to_string(),
    }
}

fn span_name(match_value: &str, new_name: &str) -> SpanNameMapping {
    SpanNameMapping {
        match_value: match_value.to_string(),
        new_name: new_name.to_string(),
    }
}

fn span_status(match_value: &str, status_code: i32) -> SpanStatusMapping {
    SpanStatusMapping {
        match_value: match_value.to_string(),
        status_code,
        status_message: None,
    }
}

fn span_kind(match_value: &str, kind: &str) -> SpanKindMapping {
    SpanKindMapping {
        match_value: match_value.to_string(),
        kind: kind.to_string(),
    }
}

/// The processors that map an attribute `from` of a log, and one of a span.
fn remappers(
    severities: Vec<SeverityMapping>,
    names: Vec<SpanNameMapping>,
    statuses: Vec<SpanStatusMapping>,
    kinds: Vec<SpanKindMapping>,
) -> (Vec<LogPipeline>, Vec<TracePipeline>) {
    let source_key = || "from".to_string();
    let of_logs = log_pipeline(vec![LogPipelineProcessor::SeverityRemapper {
        source_key: source_key(),
        mappings: severities,
    }]);
    let of_spans = trace_pipeline(vec![
        TracePipelineProcessor::SpanNameRemapper {
            source_key: source_key(),
            mappings: names,
        },
        TracePipelineProcessor::StatusRemapper {
            source_key: source_key(),
            mappings: statuses,
        },
        TracePipelineProcessor::SpanKindRemapper {
            source_key: source_key(),
            mappings: kinds,
        },
    ]);
    (of_logs, of_spans)
}

/// Two mappings may name one value, those of a severity in two spellings.
#[test]
fn of_the_mappings_of_one_value_the_first_counts() {
    let mapped = |severities: Vec<SeverityMapping>| {
        let (of_logs, _) = remappers(severities, Vec::new(), Vec::new(), Vec::new());
        let mut record = log("x", &[("from", "a")]);
        LogPipelineService::process_log(&mut record, &of_logs);
        record.severity_number
    };
    assert_eq!(
        mapped(vec![severity("A", "warn"), severity("a", "fatal")]),
        13
    );
    // One with a severity that no log has changes nothing, and leaves the value to no other.
    assert_eq!(
        mapped(vec![severity("a", "none"), severity("A", "fatal")]),
        9
    );

    let (_, of_spans) = remappers(
        Vec::new(),
        vec![span_name("a", "first"), span_name("a", "second")],
        vec![span_status("a", 1), span_status("a", 2)],
        vec![
            span_kind("a", "SPAN_KIND_CLIENT"),
            span_kind("a", "SPAN_KIND_SERVER"),
        ],
    );
    let mut record = span(Some("GET /"), None, &[("from", "a")]);
    TracePipelineService::process_span(&mut record, &of_spans, &LlmPriceOverrides::default());
    assert_eq!(record.name.as_deref(), Some("first"));
    assert_eq!(record.status_code, Some(1));
    assert_eq!(record.kind.as_deref(), Some("SPAN_KIND_CLIENT"));

    // Of a span, a value in another spelling is another value.
    let mut record = span(Some("GET /"), None, &[("from", "A")]);
    TracePipelineService::process_span(&mut record, &of_spans, &LlmPriceOverrides::default());
    assert_eq!(record.name.as_deref(), Some("GET /"));
}

/// A record's value is looked up among a remapper's mappings, however many it has: to compare it
/// with each would take minutes here.
#[test]
fn a_remapper_of_many_mappings_reads_a_record_as_fast_as_one_of_few() {
    const MAPPINGS: usize = 100_000;
    const RECORDS: usize = 20_000;
    let values = || (0..MAPPINGS).map(|at| format!("Value-{at:06}"));
    let (of_logs, of_spans) = remappers(
        values().map(|value| severity(&value, "warn")).collect(),
        values().map(|value| span_name(&value, "mapped")).collect(),
        values().map(|value| span_status(&value, 2)).collect(),
        values()
            .map(|value| span_kind(&value, "SPAN_KIND_SERVER"))
            .collect(),
    );
    let last = values().next_back().unwrap_or_default();

    let began = Instant::now();
    let of_logs = LogPipelineService::compile(of_logs);
    let of_spans = TracePipelineService::compile(of_spans);
    let (mut a_log, mut a_span) = (
        log("x", &[("from", &last)]),
        span(None, None, &[("from", &last)]),
    );
    for _ in 0..RECORDS {
        (a_log.severity_number, a_span.name, a_span.kind) = (0, None, None);
        LogPipelineService::process(&mut a_log, &of_logs);
        TracePipelineService::process(&mut a_span, &of_spans, &LlmPriceOverrides::default());
        assert_eq!(a_log.severity_number, 13);
        assert_eq!(a_span.name.as_deref(), Some("mapped"));
        assert_eq!(a_span.kind.as_deref(), Some("SPAN_KIND_SERVER"));
    }
    assert!(
        began.elapsed() < Duration::from_secs(30),
        "{:?}",
        began.elapsed()
    );
}
