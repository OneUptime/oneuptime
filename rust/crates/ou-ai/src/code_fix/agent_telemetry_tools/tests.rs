use super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::*;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use ou_code_host::task_type::CodeFixTaskType;

fn test_scope(services: Vec<(Uuid, &str)>) -> CodeAgentScope {
    CodeAgentScope {
        project_id: Uuid::from_u128(0x1111),
        ai_run_id: Uuid::from_u128(0x2222),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: Uuid::from_u128(0x3333),
        repository_full_name: "acme/checkout".to_string(),
        services: services
            .into_iter()
            .map(|(id, name)| ScopedService {
                id,
                name: name.to_string(),
                method: "stack-trace",
                evidence: "Matched".to_string(),
                path_in_repository: None,
            })
            .collect(),
        read_audience: None,
    }
}

#[test]
fn all_seven_tools_are_defined_in_nodes_order() {
    let defs = tool_definitions();
    let names: Vec<&str> = defs
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(names, CODE_AGENT_TELEMETRY_TOOL_NAMES);
    assert!(is_known_tool("find_production_exceptions"));
    assert!(!is_known_tool("drop_table"));
    assert_eq!(
        unknown_tool_message("drop_table"),
        "\"drop_table\" is not a production telemetry tool. The tools are: find_production_exceptions, query_traces, get_trace, search_logs, query_metrics, find_production_incidents, recent_deploys."
    );
}

#[test]
fn pick_scoped_service_enforces_scope_and_matches_by_id_or_exact_name() {
    let svc_a = Uuid::from_u128(0xaaaa);
    let svc_b = Uuid::from_u128(0xbbbb);
    let single = test_scope(vec![(svc_a, "cart-api")]);
    assert_eq!(
        pick_scoped_service(&Map::new(), &single).map(|s| s.id),
        Ok(svc_a)
    );
    let mut by_name = Map::new();
    by_name.insert("serviceId".to_string(), json!("CART-API"));
    assert_eq!(
        pick_scoped_service(&by_name, &single).map(|s| s.id),
        Ok(svc_a)
    );

    let multi = test_scope(vec![(svc_a, "cart-api"), (svc_b, "billing-api")]);
    let missing_err = pick_scoped_service(&Map::new(), &multi)
        .err()
        .unwrap_or_default();
    assert!(missing_err.starts_with("This repository serves 2 services: pass serviceId"));

    let mut foreign = Map::new();
    foreign.insert("serviceId".to_string(), json!("payments-secret"));
    let refused = pick_scoped_service(&foreign, &multi)
        .err()
        .unwrap_or_default();
    assert!(refused.contains("is not one of the services this repository serves"));
}

#[test]
fn path_normalization_and_frame_matching_match_node() {
    assert_eq!(
        normalize_repository_path("./services\\checkout/./src/cart/total.ts"),
        Some("services/checkout/src/cart/total.ts".to_string())
    );
    assert_eq!(normalize_repository_path("  ./  "), None);

    assert!(contains_identifier(
        "at chargeCard (/app/a.ts:1:1)",
        "chargeCard"
    ));
    assert!(!contains_identifier(
        "at chargeCardNow (/app/a.ts:1:1)",
        "chargeCard"
    ));

    assert!(!contains_identifier(
        &without_file_locations("at handle (/app/src/cart/total.ts:12:5)"),
        "total"
    ));
    assert!(contains_identifier(
        &without_file_locations("at total (/app/src/cart/total.ts:12:5)"),
        "total"
    ));

    let trace = "TypeError: boom\n    at total (/app/src/cart/total.ts:12:5)\n    at handle (/app/src/server.ts:40:3)";
    let matched = find_matching_frames(
        trace,
        &["services/checkout/src/cart/total.ts".to_string()],
        Some("total"),
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].match_kind, "path");
    assert_eq!(
        matched[0].path.as_deref(),
        Some("services/checkout/src/cart/total.ts")
    );

    let top = find_top_frames(trace);
    assert_eq!(top.len(), 2);
}

#[test]
fn render_span_tree_formats_hierarchy_and_errors() {
    let spans = vec![
        TraceSpanRow {
            span_id: "s1".to_string(),
            parent_span_id: String::new(),
            name: "GET /checkout".to_string(),
            duration_unix_nano: 125_456_000.0,
            status_code: 0,
        },
        TraceSpanRow {
            span_id: "s2".to_string(),
            parent_span_id: "s1".to_string(),
            name: "SELECT items".to_string(),
            duration_unix_nano: 42_100_000.0,
            status_code: 2,
        },
        TraceSpanRow {
            span_id: "s3".to_string(),
            parent_span_id: "external-parent".to_string(),
            name: "POST /webhook".to_string(),
            duration_unix_nano: 10_000_000.0,
            status_code: 0,
        },
    ];
    assert_eq!(
        render_span_tree(&spans),
        vec![
            "- GET /checkout (125.46ms)".to_string(),
            "  - SELECT items (42.1ms) [ERROR]".to_string(),
            "- POST /webhook (10ms)".to_string(),
        ]
    );
}

#[test]
fn prepare_rejects_bad_arguments_before_running() {
    let scope = test_scope(vec![(Uuid::from_u128(0xaaaa), "cart-api")]);
    assert_eq!(
        prepare_tool("get_trace", &Map::new(), &scope).err(),
        Some("traceId is required.".to_string())
    );

    let mut too_many_paths = Map::new();
    too_many_paths.insert(
        "paths".to_string(),
        json!((0..11).map(|i| format!("src/f{i}.ts")).collect::<Vec<_>>()),
    );
    assert_eq!(
        prepare_tool("find_production_exceptions", &too_many_paths, &scope).err(),
        Some("Pass at most 10 paths in one call.".to_string())
    );

    let mut long_fn = Map::new();
    long_fn.insert("functionName".to_string(), json!("a".repeat(201)));
    assert_eq!(
        prepare_tool("find_production_exceptions", &long_fn, &scope).err(),
        Some("functionName is too long.".to_string())
    );

    let mut long_search = Map::new();
    long_search.insert("searchText".to_string(), json!("b".repeat(201)));
    assert_eq!(
        prepare_tool("find_production_incidents", &long_search, &scope).err(),
        Some("searchText is too long.".to_string())
    );
}
