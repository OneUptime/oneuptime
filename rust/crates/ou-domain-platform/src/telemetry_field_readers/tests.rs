use super::monitors_and_rules::*;
use super::views_and_dashboards::*;
use super::*;
use ou_telemetry::pipelines::compile_filter;

const SERVICE: &str = "0192f1a0-0000-7000-8000-000000000001";
const OTHER: &str = "0192f1a0-0000-7000-8000-000000000002";

fn steps(step: &str, value: Value) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": { "id": "s1", step: value } }
        ] }
    })
}

#[test]
fn a_stored_value_is_read_as_node_reads_it() {
    assert_eq!(
        read_service_scope(
            &json!([{ "_type": "ObjectID", "value": SERVICE.to_uppercase() }, SERVICE, "x"])
        ),
        Some(vec![SERVICE.to_string()])
    );
    assert_eq!(read_service_scope(&json!([])), None);
    assert_eq!(
        read_filter_texts(&json!({ "_type": "Includes", "value": ["a", 2, true, "a", ""] })),
        vec!["a", "2", "true"]
    );
    assert_eq!(
        read_pinned_values(&json!({ "_type": "EqualTo", "value": "prod" })),
        Some(vec!["prod".to_string()])
    );
    assert_eq!(read_pinned_values(&json!("{{env}}")), None);
    assert_eq!(
        read_pinned_values(&json!({ "_type": "Search", "value": "x" })),
        None
    );
    assert!(is_partial_filter_value(&json!("api-*")));
    assert!(is_partial_filter_value(
        &json!({ "_type": "StartsWith", "value": "a" })
    ));
    assert!(!is_partial_filter_value(&json!(["a", "b"])));
}

#[test]
fn a_monitor_s_steps_are_walked_into_their_queries() {
    let logs = steps(
        "logMonitor",
        json!({
            "attributes": { "env": "prod", "user.email": { "_type": "Search", "value": "acme" } },
            "body": "timeout",
            "severityTexts": ["Error", "Fatal"],
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": SERVICE }],
            "groupByAttributes": ["host.name"],
            "resolvedByAttributes": { "state": "ok" },
        }),
    );
    let queries = find_monitor_telemetry_queries(&logs);
    assert_eq!(queries.len(), 2);
    let first = &queries[0];
    assert_eq!(first.signal, Signal::Log);
    assert_eq!(first.service_ids, Some(vec![SERVICE.to_string()]));
    assert_eq!(
        first.pinned.get("severityText"),
        Some(&vec!["Error".to_string(), "Fatal".to_string()])
    );
    assert_eq!(
        first.pinned.get("attributes.env"),
        Some(&vec!["prod".to_string()])
    );
    assert!(!first.pinned.contains_key("attributes.user.email"));
    let uses: Vec<(FieldPart, Option<&str>, FieldUse)> = first
        .references
        .iter()
        .map(|r| (r.part, r.key.as_deref(), r.field_use))
        .collect();
    assert!(uses.contains(&(FieldPart::Attributes, Some("env"), FieldUse::Filter)));
    assert!(uses.contains(&(FieldPart::Attributes, Some("user.email"), FieldUse::Search)));
    assert!(uses.contains(&(FieldPart::Body, None, FieldUse::Search)));
    assert!(uses.contains(&(FieldPart::Attributes, Some("host.name"), FieldUse::GroupBy)));
    assert_eq!(
        queries[1].pinned.get("attributes.state"),
        Some(&vec!["ok".to_string()])
    );

    // Kept as text, an exceptions step reads both the spans and the logs it comes from.
    let exceptions =
        Value::String(steps("exceptionMonitor", json!({ "message": "NullPointer" })).to_string());
    let queries = find_monitor_telemetry_queries(&exceptions);
    assert_eq!(
        queries.iter().map(|q| q.signal).collect::<Vec<_>>(),
        vec![Signal::Trace, Signal::Log]
    );
    assert_eq!(
        find_monitor_telemetry_queries(&json!("not json")),
        Vec::new()
    );
}

#[test]
fn a_filter_leaves_alone_only_the_queries_it_cannot_match() {
    let row_fields: BTreeSet<&'static str> = ["severityText", "body", "primaryEntityId"]
        .into_iter()
        .collect();
    let errors_of_prod = find_monitor_telemetry_queries(&steps(
        "logMonitor",
        json!({
            "attributes": { "env": "prod" },
            "severityTexts": ["Error"],
            "telemetryServiceIds": [SERVICE],
        }),
    ));
    let reaches = |query: &str| {
        let filter = compile_filter(query, false);
        let reading = DropFilterReading {
            signal: Signal::Log,
            filter: &filter,
            row_fields: &row_fields,
        };
        does_drop_filter_reach_query(&reading, &errors_of_prod[0])
    };
    assert!(!reaches("severityText = 'Debug'"));
    assert!(reaches("severityText = 'Error'"));
    assert!(!reaches("env = 'staging'"));
    assert!(!reaches("attributes.env IN ('dev', 'staging')"));
    assert!(reaches("attributes.env LIKE 'PR%'"));
    assert!(!reaches(&format!("primaryEntityId = '{OTHER}'")));
    assert!(reaches(&format!("primaryEntityId = '{SERVICE}'")));
    // The body is not pinned: not known, so it reaches.
    assert!(reaches("body LIKE 'timeout'"));
    assert!(!reaches("severityText = 'Debug' AND body LIKE 'x'"));
    assert!(reaches("severityText = 'Debug' OR body LIKE 'x'"));
    assert!(!reaches("NOT severityText = 'Error'"));
    // A log filter takes no span.
    let filter = compile_filter("severityText = 'Error'", false);
    let spans = DropFilterReading {
        signal: Signal::Trace,
        filter: &filter,
        row_fields: &row_fields,
    };
    assert!(!does_drop_filter_reach_query(&spans, &errors_of_prod[0]));
}

#[test]
fn a_request_slo_reads_its_services_entry_spans_by_its_filter() {
    let slo = |sli_type: &str, filter: Option<&str>, services: &[&str]| RequestSlo {
        sli_type: sli_type.to_string(),
        request_filter: filter.map(str::to_string),
        service_ids: services.iter().map(|id| (*id).to_string()).collect(),
    };
    let checkout = slo(
        "Request Success",
        Some(r#"@http.route:/checkout* name:"POST /checkout""#),
        &[SERVICE],
    );
    let queries = slo_telemetry_queries(&checkout);
    assert_eq!(queries.len(), 1);
    let query = &queries[0];
    assert_eq!(query.signal, Signal::Trace);
    assert_eq!(query.service_ids, Some(vec![SERVICE.to_string()]));
    assert_eq!(
        query.pinned.get("isEntrySpan"),
        Some(&vec!["true".to_string()])
    );
    assert_eq!(
        query.pinned.get("name"),
        Some(&vec!["POST /checkout".to_string()])
    );
    assert!(!query.pinned.contains_key("attributes.http.route"));
    let reads: Vec<(FieldPart, Option<&str>, FieldUse)> = query
        .references
        .iter()
        .map(|r| (r.part, r.key.as_deref(), r.field_use))
        .collect();
    assert_eq!(
        reads,
        vec![
            (FieldPart::Attributes, Some("http.route"), FieldUse::Search),
            (FieldPart::SpanName, None, FieldUse::Filter),
        ]
    );
    // Another kind of SLO, or one of no service, reads no span.
    assert!(slo_telemetry_queries(&slo("Metric", None, &[SERVICE])).is_empty());
    assert!(slo_telemetry_queries(&slo("Request Latency", None, &[])).is_empty());

    let row_fields: BTreeSet<&'static str> = ["name", "isEntrySpan", "primaryEntityId"]
        .into_iter()
        .collect();
    let reaches = |filter: &str| {
        let filter = ou_telemetry::pipelines::compile_filter(filter, false);
        let reading = DropFilterReading {
            signal: Signal::Trace,
            filter: &filter,
            row_fields: &row_fields,
        };
        does_drop_filter_reach_query(&reading, query)
    };
    assert!(!reaches("name = 'GET /health'"));
    assert!(reaches("name = 'POST /checkout'"));
    assert!(!reaches("isEntrySpan = 'false'"));
}

/// What references read, sorted: an attributes map's order is no reader's.
fn reads_of(references: &[FieldReference]) -> Vec<(Signal, FieldPart, Option<&str>, FieldUse)> {
    let mut reads: Vec<(Signal, FieldPart, Option<&str>, FieldUse)> = references
        .iter()
        .map(|r| (r.signal, r.part, r.key.as_deref(), r.field_use))
        .collect();
    reads.sort_by_key(|read| format!("{read:?}"));
    reads
}

fn sorted(
    mut reads: Vec<(Signal, FieldPart, Option<&'static str>, FieldUse)>,
) -> Vec<(Signal, FieldPart, Option<&'static str>, FieldUse)> {
    reads.sort_by_key(|read| format!("{read:?}"));
    reads
}

#[test]
fn a_log_recording_rule_reads_its_filters_its_value_and_its_groups() {
    let definition = json!({
        "filter": {
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": SERVICE }, 7],
            "severityTexts": ["Error", 3],
            "body": "payment failed",
            "attributeFilters": [
                { "key": " env ", "value": "prod" },
                { "key": "", "value": "x" },
                "junk",
            ],
        },
        "aggregationType": "Avg",
        "valueAttribute": "latency_ms",
        "groupByAttributes": ["region", 5],
    });
    let references = log_recording_rule_field_references(&definition);
    assert_eq!(
        reads_of(&references),
        sorted(vec![
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("env"),
                FieldUse::Filter
            ),
            (Signal::Log, FieldPart::Body, None, FieldUse::Search),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("latency_ms"),
                FieldUse::Value
            ),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("region"),
                FieldUse::GroupBy
            ),
        ])
    );
    assert!(references
        .iter()
        .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
    let queries = log_recording_rule_telemetry_queries(&definition);
    assert_eq!(queries.len(), 1);
    assert_eq!(
        queries[0].pinned.get("severityText"),
        Some(&vec!["Error".to_string()])
    );
    assert_eq!(
        queries[0].pinned.get("attributes.env"),
        Some(&vec!["prod".to_string()])
    );
    // A count reads no attribute's value; a definition kept as text is read too.
    let counting =
        json!({ "aggregationType": "Count", "valueAttribute": "latency_ms" }).to_string();
    assert!(log_recording_rule_field_references(&json!(counting)).is_empty());
    assert_eq!(
        log_recording_rule_telemetry_queries(&json!(counting)).len(),
        1
    );
    assert!(log_recording_rule_telemetry_queries(&json!([1])).is_empty());
}

#[test]
fn a_trace_recording_rule_reads_each_source_and_what_it_groups_by() {
    let definition = json!({
        "sources": [
            {
                "spanKind": "SpanKindServer", "onlyErrors": true, "spanNameRegex": "^GET ",
                "filterAttributes": [
                    { "key": "http.route", "value": "/checkout" },
                    { "key": "http.route", "value": "/other" },
                    { "key": "tenant", "value": " " },
                ],
                "filterAttributeKey": "env", "filterAttributeValue": "prod",
            },
            "junk",
        ],
        "groupByAttribute": "name",
    });
    assert_eq!(
        reads_of(&trace_recording_rule_field_references(&definition)),
        sorted(vec![
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("env"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("http.route"),
                FieldUse::Filter
            ),
            (Signal::Trace, FieldPart::SpanName, None, FieldUse::Search),
            (Signal::Trace, FieldPart::SpanName, None, FieldUse::GroupBy),
        ])
    );
    let queries = trace_recording_rule_telemetry_queries(&definition);
    assert_eq!(queries.len(), 1);
    let query = &queries[0];
    assert_eq!(query.service_ids, None);
    for (field, value) in [
        ("kind", "SpanKindServer"),
        ("statusCode", "2"),
        ("attributes.http.route", "/checkout"),
        ("attributes.env", "prod"),
    ] {
        assert_eq!(
            query.pinned.get(field),
            Some(&vec![value.to_string()]),
            "{field}"
        );
    }
    assert!(!query.pinned.contains_key("attributes.tenant"));
    // A column it groups by is no attribute; another key is.
    let by_status = json!({ "sources": [{}], "groupByAttribute": "statusCode" });
    assert!(trace_recording_rule_field_references(&by_status).is_empty());
    assert_eq!(trace_recording_rule_telemetry_queries(&by_status).len(), 1);
    assert_eq!(
        reads_of(&trace_recording_rule_field_references(
            &json!({ "groupByAttribute": "tenant" })
        )),
        vec![(
            Signal::Trace,
            FieldPart::Attributes,
            Some("tenant"),
            FieldUse::GroupBy
        )]
    );
}

#[test]
fn a_saved_filter_is_read_from_either_shape_it_was_stored_in() {
    assert_eq!(
        read_saved_view_filters(&json!([
            ["a", 1],
            { "0": "b", "1": true },
            { "0": "c", "2": "x" },
            ["", "y"],
            [null, "z"],
            ["d"],
            "junk",
            {},
        ])),
        vec![
            ("a".to_string(), "1".to_string()),
            ("b".to_string(), "true".to_string()),
            ("d".to_string(), String::new()),
        ]
    );
    assert!(read_saved_view_filters(&json!({ "0": ["a", "b"] })).is_empty());
}

#[test]
fn a_logs_saved_view_reads_its_filters_of_its_page_service() {
    let scope = json!(format!("Service:{SERVICE}"));
    let view = json!({
        "attributes": { "user.email": "alice@example.com" },
        "body": "timeout",
        "severityText": "Error",
        "primaryEntityId": [SERVICE, OTHER],
    });
    let references = log_saved_view_field_references(&view, &scope);
    assert_eq!(
        reads_of(&references),
        sorted(vec![
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("user.email"),
                FieldUse::Filter
            ),
            (Signal::Log, FieldPart::Body, None, FieldUse::Search),
        ])
    );
    // The page's service narrows the two the query names.
    assert!(references
        .iter()
        .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
    let queries = log_saved_view_telemetry_queries(&view, &scope);
    assert_eq!(
        queries[0].pinned.get("severityText"),
        Some(&vec!["Error".to_string()])
    );
    assert_eq!(
        queries[0].pinned.get("attributes.user.email"),
        Some(&vec!["alice@example.com".to_string()])
    );
    // A page that is no service's, or a scope that cannot be read, narrows nothing.
    let home = log_saved_view_field_references(&view, &json!("home"));
    assert_eq!(
        home[0].service_ids,
        Some(vec![SERVICE.to_string(), OTHER.to_string()])
    );
    assert_eq!(read_scope_service_ids(&json!("service:%E0%A4%A")), None);
    assert_eq!(read_scope_service_ids(&json!("service:%zz")), None);
    // Two scopes that share none: the first is kept.
    assert_eq!(
        narrower_scope(
            Some(vec![OTHER.to_string()]),
            Some(vec![SERVICE.to_string()])
        ),
        Some(vec![OTHER.to_string()])
    );
}

#[test]
fn a_traces_saved_view_reads_its_facets_and_its_search() {
    let view = json!({
        "filters": [
            ["serviceId", SERVICE],
            ["!serviceId", OTHER],
            { "0": "attributes.http.route", "1": "/checkout" },
            ["!attributes.env", "staging"],
            ["attributeSearches.user.id", "42"],
            ["kind", "server"],
        ],
        "search": "name:\"GET /checkout\" @tenant:acme statusmessage:timeout status:error slow",
    });
    let references = trace_saved_view_field_references(&view);
    assert_eq!(
        reads_of(&references),
        sorted(vec![
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("env"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("http.route"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("user.id"),
                FieldUse::Filter
            ),
            (Signal::Trace, FieldPart::SpanName, None, FieldUse::Filter),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("tenant"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::StatusMessage,
                None,
                FieldUse::Filter
            ),
            (Signal::Trace, FieldPart::SpanName, None, FieldUse::Search),
        ])
    );
    assert!(references
        .iter()
        .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
    let queries = trace_saved_view_telemetry_queries(&view);
    assert_eq!(queries.len(), 1);
    let pinned = &queries[0].pinned;
    assert_eq!(
        pinned.get("attributes.http.route"),
        Some(&vec!["/checkout".to_string()])
    );
    assert_eq!(pinned.get("name"), Some(&vec!["GET /checkout".to_string()]));
    assert_eq!(
        pinned.get("attributes.tenant"),
        Some(&vec!["acme".to_string()])
    );
    // An excluded facet, a searched one, and the explorer's own fields pin nothing.
    for unpinned in [
        "attributes.env",
        "attributes.user.id",
        "statusmessage",
        "status",
    ] {
        assert!(!pinned.contains_key(unpinned), "{unpinned}");
    }
    assert_eq!(queries[0].service_ids, Some(vec![SERVICE.to_string()]));
    // A term with a "-" before it keeps what it is not.
    let negated = trace_saved_view_telemetry_queries(&json!({ "search": "-@tenant:acme" }));
    assert!(negated[0].pinned.is_empty());
}

#[test]
fn an_exceptions_saved_view_reads_spans_events_and_the_logs_they_came_from() {
    let view = json!({
        "filters": [["attributes.user.email", "alice@example.com"], ["serviceId", SERVICE]],
        "search": "type:TypeError checkout @order.id:42",
    });
    let references = exception_saved_view_field_references(&view);
    assert_eq!(
        reads_of(&references),
        sorted(vec![
            (
                Signal::Trace,
                FieldPart::Events,
                Some("user.email"),
                FieldUse::Filter
            ),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("user.email"),
                FieldUse::Filter
            ),
            (Signal::Trace, FieldPart::Events, None, FieldUse::Search),
            (Signal::Log, FieldPart::Body, None, FieldUse::Search),
            (
                Signal::Trace,
                FieldPart::Events,
                Some("order.id"),
                FieldUse::Filter
            ),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("order.id"),
                FieldUse::Filter
            ),
        ])
    );
    let queries = exception_saved_view_telemetry_queries(&view);
    assert_eq!(
        queries.iter().map(|q| q.signal).collect::<Vec<_>>(),
        vec![Signal::Trace, Signal::Log]
    );
    for query in &queries {
        assert!(query.pinned.is_empty());
        assert_eq!(query.service_ids, Some(vec![SERVICE.to_string()]));
        assert_eq!(query.references.len(), 3);
        assert!(query.references.iter().all(|r| r.signal == query.signal));
    }
}

#[test]
fn a_kind_of_several_tables_keeps_what_it_could_read() {
    let reader = |name: &str| Reader {
        id: name.to_lowercase(),
        name: name.to_string(),
        list: Some("logs"),
        widgets: None,
        reads: Vec::new(),
    };
    let kind = merged(vec![
        ReadersOfKind {
            readers: vec![reader("b")],
            hidden_count: 1,
            is_checked: true,
        },
        ReadersOfKind::unchecked(),
        ReadersOfKind {
            readers: vec![reader("A")],
            hidden_count: 2,
            is_checked: true,
        },
    ]);
    assert_eq!(kind.readers, vec![reader("A"), reader("b")]);
    assert_eq!((kind.hidden_count, kind.is_checked), (3, false));
    assert_eq!(
        serde_json::to_value(&kind.readers[0]).ok(),
        Some(json!({ "id": "a", "name": "A", "list": "logs", "reads": [] }))
    );
}

/// A dashboard of a log stream, a trace table, a text widget and a variable of an attribute.
fn a_dashboard() -> Value {
    json!({
        "_type": "DashboardViewConfig",
        "value": {
            "components": [
                {
                    "componentType": "LogStream", "componentId": "LOGS",
                    "arguments": {
                        "title": "Failed payments", "bodyContains": "timeout",
                        "attributeFilterQuery": "@user.email:alice* severity:error env:prod",
                        "severityFilters": ["Error"],
                    },
                },
                {
                    "componentType": "TraceTable",
                    "arguments": "{\"tableTitle\":\"Checkout\",\"attributeFilters\":\"http.route=/checkout; env = prod; =x; bare\",\"groupByAttribute\":\"name\"}",
                },
                { "componentType": "Text", "arguments": { "text": "hello" } },
            ],
            "variables": [
                { "type": "Telemetry Attribute", "attributeKey": " tenant " },
                { "type": "Custom", "attributeKey": "region" },
            ],
        },
    })
}

#[test]
fn a_dashboard_reads_its_log_and_trace_widgets_and_its_variables() {
    let readings = dashboard_readings(&json!(a_dashboard().to_string()));
    let widgets: Vec<&ReaderWidget> = readings.widgets.iter().map(|w| &w.widget).collect();
    assert_eq!(
        widgets,
        vec![
            &ReaderWidget {
                id: "logs".to_string(),
                title: "Failed payments".to_string(),
                widget_type: "LogStream".to_string(),
            },
            &ReaderWidget {
                id: "00000000-0000-4000-8000-000000000001".to_string(),
                title: "Checkout".to_string(),
                widget_type: "TraceTable".to_string(),
            },
        ]
    );
    // The search text's attributes, not its columns.
    assert_eq!(
        reads_of(&readings.widgets[0].references),
        sorted(vec![
            (Signal::Log, FieldPart::Body, None, FieldUse::Search),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("user.email"),
                FieldUse::Search
            ),
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("env"),
                FieldUse::Filter
            ),
        ])
    );
    assert_eq!(
        readings.widgets[0].queries[0].pinned.get("severityText"),
        Some(&vec!["Error".to_string()])
    );
    assert_eq!(
        reads_of(&readings.widgets[1].references),
        sorted(vec![
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("http.route"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("env"),
                FieldUse::Filter
            ),
            (Signal::Trace, FieldPart::SpanName, None, FieldUse::GroupBy),
        ])
    );
    // A trace widget's filters pin nothing: the board's variables fill them in.
    assert!(readings.widgets[1].queries[0].pinned.is_empty());
    assert_eq!(
        reads_of(&readings.variables),
        sorted(vec![
            (
                Signal::Log,
                FieldPart::Attributes,
                Some("tenant"),
                FieldUse::Filter
            ),
            (
                Signal::Trace,
                FieldPart::Attributes,
                Some("tenant"),
                FieldUse::Filter
            ),
        ])
    );
    assert!(dashboard_readings(&json!("not json")).widgets.is_empty());
}

#[test]
fn two_filters_of_one_key_in_a_log_search_are_both_kept() {
    let both = log_query_attributes("@k:a* @k:*b");
    assert_eq!(both["k"].as_array().map(Vec::len), Some(2), "{both}");
    assert!(is_partial_filter_value(&both["k"]));
    // A text already there, or one added, keeps the first.
    assert_eq!(log_query_attributes("k:v @k:w*"), json!({ "k": "v" }));
    assert_eq!(log_query_attributes("@k:w* k:v")["k"].as_str(), None);
    assert_eq!(
        log_query_attributes("severity:error trace:abc words"),
        Value::Null
    );
    assert_eq!(
        log_query_attributes("@severityText:crit"),
        json!({ "severityText": "Error" })
    );
}

#[test]
fn a_dashboard_names_the_widgets_that_read_what_a_change_takes() {
    let config = a_dashboard();
    let of_env = |reference: &FieldReference| reference.key.as_deref() == Some("env");
    let parts = dashboard_parts(&config, ReaderQuestion::Field(&of_env));
    let reader = as_reader_of_parts(
        "d".to_string(),
        "Board".to_string(),
        &parts,
        ReaderQuestion::Field(&of_env),
    );
    let reader = reader.map(|reader| (reader.widgets, reader.reads));
    let widgets = |ids: &[&str]| {
        dashboard_readings(&config)
            .widgets
            .into_iter()
            .map(|reading| reading.widget)
            .filter(|widget| ids.contains(&widget.widget_type.as_str()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        reader,
        Some((
            Some(widgets(&["LogStream", "TraceTable"])),
            vec![FieldRead {
                part: FieldPart::Attributes,
                key: Some("env".to_string()),
                field_use: FieldUse::Filter,
            }],
        ))
    );
    // A variable reads its attribute outside every widget: the board is named, no widget.
    let of_tenant = |reference: &FieldReference| reference.key.as_deref() == Some("tenant");
    let parts = dashboard_parts(&config, ReaderQuestion::Field(&of_tenant));
    let reader = as_reader_of_parts(
        "d".to_string(),
        "Board".to_string(),
        &parts,
        ReaderQuestion::Field(&of_tenant),
    );
    assert_eq!(reader.map(|reader| reader.widgets), Some(None));
    // Of queries: the widgets whose query is reached, one with no filter too.
    let of_spans = |query: &ReadQuery| query.signal == Signal::Trace;
    let parts = dashboard_parts(&config, ReaderQuestion::Query(&of_spans));
    assert_eq!(parts.len(), 2);
    let reader = as_reader_of_parts(
        "d".to_string(),
        "Board".to_string(),
        &parts,
        ReaderQuestion::Query(&of_spans),
    );
    assert_eq!(
        reader.and_then(|reader| reader.widgets),
        Some(widgets(&["TraceTable"]))
    );
}

#[test]
fn a_reader_says_the_first_few_fields_once() {
    let queries = find_monitor_telemetry_queries(&steps(
        "logMonitor",
        json!({
            "attributes": { "a": "1", "A": "2", "b": "3", "c": "4" },
            "body": "x",
        }),
    ));
    let references: Vec<FieldReference> = queries
        .iter()
        .flat_map(|query| query.references.iter().cloned())
        .collect();
    let ask = |question: ReaderQuestion<'_>| {
        as_reader(
            "id".to_string(),
            "Mine".to_string(),
            &references,
            &queries,
            question,
        )
    };
    let every_query = |_: &ReadQuery| true;
    let reads = ask(ReaderQuestion::Query(&every_query))
        .map(|reader| reader.reads)
        .unwrap_or_default();
    assert_eq!(reads.len(), MAX_READS_PER_READER);
    assert_eq!(
        serde_json::to_value(&reads[0]).ok(),
        Some(json!({ "part": "attributes", "key": "A", "use": "filter" }))
    );
    let no_query = |_: &ReadQuery| false;
    assert!(ask(ReaderQuestion::Query(&no_query)).is_none());

    // Asked of fields, only the fields the change takes are said.
    let of_b = |reference: &FieldReference| reference.key.as_deref() == Some("b");
    assert_eq!(
        ask(ReaderQuestion::Field(&of_b)).map(|reader| reader.reads),
        Some(vec![FieldRead {
            part: FieldPart::Attributes,
            key: Some("b".to_string()),
            field_use: FieldUse::Filter,
        }])
    );
    let no_field = |_: &FieldReference| false;
    assert!(ask(ReaderQuestion::Field(&no_field)).is_none());
}
