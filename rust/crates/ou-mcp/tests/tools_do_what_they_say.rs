//! MCP tools do what they say, or say that they cannot (#14465): no tool this server lists
//! answers a success for work it did not do. Each of the hand-written tools OneUptime's MCP
//! server offered is either offered here or refused in words the agent reads - an error result,
//! with nothing done - and none of those refused is listed.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_mcp::*;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
const RW_KEY: &str = "rw-api-key-1";

/// Every hand-written tool of Node's MCP server (`packages/App/FeatureSet/MCP/Tools` at
/// 9d77202ce4e): the 92 that `WorkflowTools`, `SetupTools`, `ClosedLoopTools`,
/// `SreIntelligenceTools`, `DataSecurityTools`, `DocsTools`, `PublicStatusPageTools`,
/// `HelperTools`, `CallReadTool` and `MoveInList` define.
const NODE_HAND_WRITTEN_TOOLS: &[&str] = &[
    // WorkflowTools
    "acknowledge_incident",
    "resolve_incident",
    "acknowledge_alert",
    "resolve_alert",
    "add_incident_note",
    "add_alert_note",
    "get_data_table_freshness",
    "get_data_table_lineage",
    "oneuptime_whoami",
    "get_setup_health",
    // ClosedLoopTools
    "list_ai_insights",
    "list_code_tasks",
    "list_auto_remediation_suggestions",
    "get_ai_outcomes",
    "get_pull_request_production_verdict",
    "record_deployment",
    "trigger_runbook",
    "trigger_workflow",
    "confirm_or_dismiss_insight",
    "start_code_task",
    "watch_pull_request_in_production",
    // SreIntelligenceTools
    "lookup_context",
    "get_trace",
    "query_traces",
    "query_feature_flag_impact",
    "baseline_anomaly",
    "query_metrics",
    "top_exceptions",
    "find_code_for_exception",
    "search_code",
    "read_code_file",
    "log_histogram",
    "search_logs",
    "get_profile_hotspots",
    "compare_profiles",
    "get_profile_function",
    "recent_changes",
    "get_change_details",
    "query_slos",
    "query_monitors",
    "get_on_call_status",
    "query_on_call_pages",
    "query_on_call_policies",
    "query_incidents",
    "search_incidents",
    "get_incident_timeline",
    "query_alerts",
    "search_alerts",
    "get_alert_timeline",
    "get_ai_investigation",
    "query_ai_insights",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_containers",
    "query_rum_applications",
    "query_rum_web_vitals",
    "query_runbooks",
    "search_security_events",
    "security_event_summary",
    // DocsTools, PublicStatusPageTools, HelperTools, CallReadTool, MoveInList
    "search_docs",
    "read_docs",
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
    "get_public_status_page_scheduled_maintenance",
    "get_public_status_page_announcements",
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_call_read_tool",
    "oneuptime_move_in_list",
    // SetupTools
    "set_up_website_monitoring",
    "set_up_monitor",
    "set_up_service_monitor",
    "set_up_slo",
    "apply_setup_health_fix",
    "set_up_paging",
    "add_to_on_call_policy",
    "invite_people",
    "publish_status_page",
    "set_how_to_reach_me",
    "add_monitors_to_status_page",
    "who_is_told",
    // DataSecurityTools
    "query_data_security_proposals",
    "draft_data_security_rule",
    "scrub_data_security_finding",
    "judge_data_security_finding",
    "change_data_security_issue",
    "set_data_store_owners",
    "save_data_security_rule",
    "respond_on_data_store",
    "fix_data_security_issue_with_ai",
    "decide_data_security_proposal",
];

/// The hand-written tools this server runs. Every other tool it lists is a generated CRUD tool of
/// a Postgres model, run through `PgService`.
const RUN_HERE: &[&str] = &[
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_whoami",
    "oneuptime_call_read_tool",
    "acknowledge_incident",
    "resolve_incident",
    "acknowledge_alert",
    "resolve_alert",
    "add_incident_note",
    "add_alert_note",
    "oneuptime_move_in_list",
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
    "get_public_status_page_scheduled_maintenance",
    "get_public_status_page_announcements",
];

fn every_listing(catalog: &McpCatalog, policy: WritePolicy) -> Vec<(String, Vec<String>)> {
    let mut listings = vec![(
        "default".to_string(),
        catalog
            .list_tools(None, policy)
            .into_iter()
            .map(|t| t.name.clone())
            .collect(),
    )];
    for toolset in AVAILABLE_TOOLSETS {
        listings.push((
            (*toolset).to_string(),
            catalog
                .list_tools(Some(&[*toolset]), policy)
                .into_iter()
                .map(|t| t.name.clone())
                .collect(),
        ));
    }
    listings
}

#[test]
fn node_offered_92_hand_written_tools() {
    let unique: BTreeSet<&str> = NODE_HAND_WRITTEN_TOOLS.iter().copied().collect();
    assert_eq!(NODE_HAND_WRITTEN_TOOLS.len(), 92);
    assert_eq!(unique.len(), 92, "no name twice");
}

#[test]
fn every_listed_tool_is_one_this_server_runs() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    for (listing, names) in every_listing(&catalog, WritePolicy::default()) {
        // The helpers are in every listing.
        assert!(names.iter().any(|n| n == "oneuptime_help"), "{listing}");
        for name in names {
            let tool = catalog
                .find_tool(&name)
                .ok_or_else(|| format!("{listing} lists {name}, which the catalog cannot find"))?;
            let generated = tool
                .table_name
                .as_deref()
                .is_some_and(|t| ou_schema_ir::find_pg_table(t).is_some());
            assert!(
                generated || RUN_HERE.contains(&name.as_str()),
                "{listing} lists '{name}', which nothing here runs"
            );
            assert!(
                !tool.is_analytics,
                "{listing} lists the ClickHouse tool '{name}'"
            );
            assert!(
                catalog.not_offered_yet(&name).is_none(),
                "'{name}' is listed and also said not to be offered"
            );
        }
    }
    Ok(())
}

#[test]
fn each_of_nodes_tools_is_offered_or_refused_in_words() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    for name in NODE_HAND_WRITTEN_TOOLS {
        match catalog.resolve_callable_tool(name, None, WritePolicy::default()) {
            Ok(tool) => assert!(
                RUN_HERE.contains(name) || tool.table_name.is_some(),
                "'{name}' is offered but nothing runs it"
            ),
            Err(ToolCallRefusal::NotOfferedYet { name: refused, why }) => {
                assert_eq!(&refused, name);
                let message = ToolCallRefusal::NotOfferedYet {
                    name: refused.clone(),
                    why,
                }
                .message();
                assert!(message.contains("not available on this OneUptime server yet"));
                assert!(message.contains("Nothing was done"));
                assert!(message.contains(TOOLS_NOT_OFFERED_YET_ISSUE));
            }
            Err(other) => return Err(format!("'{name}' is refused as {other:?}").into()),
        }
    }
    // Every name the server refuses this way is one of Node's, or one this server offered in
    // place of one of Node's, or a ClickHouse model's.
    for name in catalog.tools_not_offered_yet() {
        let analytics = name.starts_with("list_") || name.starts_with("count_");
        assert!(
            NODE_HAND_WRITTEN_TOOLS.contains(&name)
                || TOOLS_NOT_OFFERED_YET.contains(&name)
                || analytics,
            "'{name}' is said to be not offered yet, but no OneUptime server offered it"
        );
    }
    Ok(())
}

#[test]
fn clickhouse_tools_are_refused_until_this_server_reads_clickhouse() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    assert!(catalog.ch_mcp_table_count() > 0);
    for name in ["list_logs", "count_logs", "list_spans", "list_metrics"] {
        assert!(catalog.find_tool(name).is_none(), "{name} is offered");
        let why = catalog.not_offered_yet(name).ok_or(name)?;
        assert!(why.contains("ClickHouse"), "{name}: {why}");
    }
    // The Postgres models' tools are not touched.
    assert!(catalog.find_tool("list_incidents").is_some());
    assert!(catalog.find_tool("create_incident").is_some());
    Ok(())
}

#[test]
fn incident_and_alert_creates_take_their_owners_beside_their_fields() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    for (tool, takes) in [
        ("create_incident", true),
        ("create_alert", true),
        ("create_label", false),
    ] {
        let schema = &catalog.find_tool(tool).ok_or(tool)?.input_schema;
        for key in [OWNER_USERS_ON_CREATE_KEY, OWNER_TEAMS_ON_CREATE_KEY] {
            assert_eq!(
                schema["properties"].get(key).is_some(),
                takes,
                "{tool}.{key}"
            );
        }
    }

    // Owners are read as lists of IDs, each once, and left out of the record.
    let args: Map<String, Value> = json!({
        "title": "Checkout is down",
        "ownerUsers": ["550E8400-E29B-41D4-A716-446655440000", "550e8400-e29b-41d4-a716-446655440000"],
        "ownerTeams": "660e8400-e29b-41d4-a716-446655440000",
    })
    .as_object()
    .cloned()
    .ok_or("object")?;
    let misc = extract_owners_on_create("Incident", &args)?;
    assert_eq!(
        Value::Object(misc),
        json!({
            "ownerUsers": ["550E8400-E29B-41D4-A716-446655440000"],
            "ownerTeams": ["660e8400-e29b-41d4-a716-446655440000"],
        })
    );
    let data = extract_create_data("Incident", &args).ok_or("data")?;
    assert_eq!(Value::Object(data), json!({ "title": "Checkout is down" }));
    // A table that takes no owners keeps such a field as one of its own.
    assert!(extract_owners_on_create("Label", &args)?.is_empty());

    // An owner that is not an ID is refused before anything is made, saying where to find one.
    let bad: Map<String, Value> = json!({ "title": "x", "ownerTeams": ["SRE"] })
        .as_object()
        .cloned()
        .ok_or("object")?;
    let refused = extract_owners_on_create("Alert", &bad)
        .err()
        .ok_or("refused")?;
    assert!(refused.contains("Invalid ownerTeams entry 'SRE'") && refused.contains("list_teams"));
    Ok(())
}

#[test]
fn update_tools_take_their_fields_in_data_or_at_the_top_level() -> TestResult {
    let wrapped: Map<String, Value> = json!({ "id": "x", "data": { "name": "Prod" } })
        .as_object()
        .cloned()
        .ok_or("object")?;
    let flat: Map<String, Value> = json!({ "id": "x", "name": "Prod" })
        .as_object()
        .cloned()
        .ok_or("object")?;
    assert_eq!(extract_update_data(&wrapped), extract_update_data(&flat));
    assert_eq!(
        extract_update_data(&flat).map(Value::Object),
        Some(json!({ "name": "Prod" }))
    );
    let only_id: Map<String, Value> = json!({ "id": "x" }).as_object().cloned().ok_or("object")?;
    assert!(extract_update_data(&only_id).is_none());
    Ok(())
}

#[tokio::test]
async fn a_backend_never_answers_ok_for_a_tool_it_cannot_run() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let backend = InMemoryMcpBackend::new();
    let mut tool = catalog
        .find_tool("oneuptime_help")
        .ok_or("oneuptime_help")?
        .clone();
    tool.name = "invite_people".to_string();
    let ctx = ToolExecutionContext {
        project_id: Some(PROJECT.to_string()),
        permissions: BTreeSet::from(["ProjectOwner".to_string()]),
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let args: Map<String, Value> = json!({ "emails": ["dana@example.test"] })
        .as_object()
        .cloned()
        .ok_or("object")?;
    let error = backend
        .execute_tool(&catalog, &tool, &args, &ctx)
        .await
        .err()
        .ok_or("a tool nothing runs answered a success")?;
    assert!(error.contains("not available on this OneUptime server yet"));
    Ok(())
}

fn state() -> (Arc<McpState>, Arc<InMemoryMcpBackend>) {
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        cfg,
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let backend = Arc::new(InMemoryMcpBackend::new());
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        RW_KEY,
        ApiKeyIdentity {
            project_id: Some(PROJECT.to_string()),
            key_name: "RW Key".to_string(),
            permissions: BTreeSet::from(["ProjectOwner".to_string()]),
            can_write: true,
            is_master_admin: false,
        },
    );
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        backend.clone(),
        api_keys,
    ));
    (state, backend)
}

async fn rpc(
    app: &axum::Router,
    body: Value,
    api_key: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json");
    if let Some(key) = api_key {
        request = request.header(HEADER_X_API_KEY, key);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn inviting_over_mcp_is_refused_in_words_and_not_audited_as_done() -> TestResult {
    let (state, _) = state();
    let app = build_router(Arc::clone(&state));

    let (status, body) = rpc(
        &app,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "invite_people", "arguments": { "emails": ["dana@example.test"] } }
        }),
        Some(RW_KEY),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let result = &body["result"];
    assert_eq!(result["isError"], true, "{body}");
    assert_eq!(result["structuredContent"]["success"], false);
    let error = result["structuredContent"]["error"]
        .as_str()
        .ok_or("error")?;
    assert!(error.contains("'invite_people' tool is not available on this OneUptime server yet"));
    assert!(error.contains("Nothing was done"));
    assert_eq!(
        result["structuredContent"]["suggestion"],
        NOT_OFFERED_YET_SUGGESTION
    );
    assert!(
        !state.audit_entries().iter().any(|e| e.success),
        "a refused call is never recorded as done"
    );

    // A ClickHouse model's tool says why.
    let (_, logs) = rpc(
        &app,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "list_logs", "arguments": {} }
        }),
        Some(RW_KEY),
    )
    .await?;
    assert_eq!(logs["result"]["isError"], true);
    assert!(logs["result"]["structuredContent"]["error"]
        .as_str()
        .is_some_and(|e| e.contains("ClickHouse")));

    // The public status page tools no longer answer "Operational" for any address.
    let (_, page) = rpc(
        &app,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "get_public_status_page_overview", "arguments": { "statusPageUrl": "https://status.example.com" } }
        }),
        None,
    )
    .await?;
    assert_eq!(page["result"]["isError"], true, "{page}");
    assert!(!page.to_string().contains("Operational"));

    // None of them is listed, by default or with every toolset.
    for query in ["/mcp", "/mcp?toolsets=all"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(query)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/json")
                    .body(Body::from(
                        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }).to_string(),
                    ))?,
            )
            .await?;
        let listed: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .ok_or("tools")?
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"list_incidents"), "{query}");
        for name in &names {
            assert!(
                state.catalog.not_offered_yet(name).is_none(),
                "{query} lists '{name}'"
            );
        }
    }
    Ok(())
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

#[tokio::test]
async fn call_read_tool_runs_reads_and_refuses_the_rest_as_node_did() -> TestResult {
    let (state, _) = state();
    let app = build_router(Arc::clone(&state));
    let refused = |body: &Value| -> (bool, String, String) {
        let content = &body["result"]["structuredContent"];
        (
            body["result"]["isError"] == true,
            content["error"].as_str().unwrap_or_default().to_owned(),
            content["suggestion"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    };

    // A read outside core runs as that read.
    let (_, listed) = rpc(
        &app,
        call(
            1,
            "oneuptime_call_read_tool",
            json!({ "tool": "list_labels", "arguments": { "limit": 5 } }),
        ),
        Some(RW_KEY),
    )
    .await?;
    assert_ne!(listed["result"]["isError"], true, "{listed}");
    assert!(state
        .audit_entries()
        .iter()
        .any(|e| e.tool_name == "list_labels" && e.success));

    for (arguments, error, suggestion) in [
        (
            json!({ "tool": "create_label", "arguments": { "name": "x" } }),
            "Tool 'create_label' modifies data and cannot be invoked through 'oneuptime_call_read_tool', which is strictly read-only.",
            "Do not retry write tools through 'oneuptime_call_read_tool'. Reconnect with ?toolsets=core,incidents or ?toolsets=all to call 'create_label' directly.",
        ),
        (
            json!({ "tool": "oneuptime_help" }),
            "Tool 'oneuptime_help' is a public tool already listed directly on this server and does not run through 'oneuptime_call_read_tool'.",
            "Call 'oneuptime_help' directly instead of through 'oneuptime_call_read_tool'.",
        ),
        (
            json!({ "tool": "oneuptime_call_read_tool" }),
            "Cannot invoke 'oneuptime_call_read_tool' recursively.",
            "Pass the name of the read-only resource or workflow tool directly in 'tool'.",
        ),
        (
            json!({ "tool": "list_labels", "arguments": [1] }),
            "Parameter 'arguments' must be a JSON object.",
            "Pass an object matching the target tool's parameters, or omit 'arguments' if the tool takes none.",
        ),
        (
            json!({ "tool": "no_such_tool" }),
            "Tool 'no_such_tool' is not available in the active toolsets (or does not exist).",
            "Use 'oneuptime_list_resources' to see available resources and their read-only tools, or connect with ?toolsets=all.",
        ),
    ] {
        let (_, body) = rpc(&app, call(2, "oneuptime_call_read_tool", arguments), Some(RW_KEY)).await?;
        assert_eq!(refused(&body), (true, error.to_owned(), suggestion.to_owned()), "{body}");
    }

    // A tool not offered yet is refused through it in the same words as directly.
    let (_, body) = rpc(
        &app,
        call(
            3,
            "oneuptime_call_read_tool",
            json!({ "tool": "who_is_told" }),
        ),
        Some(RW_KEY),
    )
    .await?;
    let (is_error, error, suggestion) = refused(&body);
    assert!(
        is_error
            && error.contains("'who_is_told' tool is not available on this OneUptime server yet")
    );
    assert_eq!(suggestion, NOT_OFFERED_YET_SUGGESTION);
    Ok(())
}

#[tokio::test]
async fn describe_resource_takes_nodes_resource_and_list_resources_says_what_is_not_offered(
) -> TestResult {
    let (state, _) = state();
    let app = build_router(Arc::clone(&state));
    for name in [
        "Incident Severity",
        "IncidentSeverity",
        "list_incident_severities",
    ] {
        let (_, body) = rpc(
            &app,
            call(
                1,
                "oneuptime_describe_resource",
                json!({ "resource": name }),
            ),
            None,
        )
        .await?;
        assert_eq!(
            body["result"]["structuredContent"]["tableName"], "IncidentSeverity",
            "{name}: {body}"
        );
    }
    // The name it took before still works.
    let (_, body) = rpc(
        &app,
        call(
            2,
            "oneuptime_describe_resource",
            json!({ "tableName": "Incident" }),
        ),
        None,
    )
    .await?;
    assert_eq!(body["result"]["structuredContent"]["tableName"], "Incident");
    let (_, body) = rpc(
        &app,
        call(
            3,
            "oneuptime_describe_resource",
            json!({ "resource": "Nope" }),
        ),
        None,
    )
    .await?;
    assert_eq!(
        body["result"]["structuredContent"]["error"],
        "Unknown resource \"Nope\". Use oneuptime_list_resources to see the resources."
    );
    // Telemetry is described, and says its tools are not offered yet.
    let (_, body) = rpc(
        &app,
        call(
            4,
            "oneuptime_describe_resource",
            json!({ "resource": "list_logs" }),
        ),
        None,
    )
    .await?;
    assert!(body["result"]["structuredContent"]["toolsNotOfferedYet"]
        .as_str()
        .is_some_and(|why| why.contains("ClickHouse")));

    let (_, body) = rpc(&app, call(5, "oneuptime_list_resources", json!({})), None).await?;
    let answer = &body["result"]["structuredContent"];
    assert!(answer["postgresTables"]
        .as_array()
        .is_some_and(|tables| tables.iter().any(|t| t == "Incident")));
    assert!(answer.get("clickhouseTables").is_none());
    assert!(answer["telemetryNotOfferedYet"]["tables"]
        .as_array()
        .is_some_and(|tables| tables
            .iter()
            .any(|t| t.as_str().is_some_and(|t| t.starts_with("LogItem")))));
    Ok(())
}
