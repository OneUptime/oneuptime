//! MCP tools do what they say, or say that they cannot (#14465): no tool this server lists
//! answers a success for work it did not do. Each of the hand-written tools OneUptime's MCP
//! server offered is either offered here or refused in words the agent reads - an error result,
//! with nothing done - and none of those refused is listed.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::UserPermission;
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
/// a Postgres model, run through `PgService`, or a telemetry tool of a ClickHouse model, run
/// through the model's analytics route. `record_deployment` records a change event through the
/// change events' route.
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
    "get_setup_health",
    "get_data_table_freshness",
    "get_data_table_lineage",
    "set_up_website_monitoring",
    "set_up_monitor",
    "set_up_service_monitor",
    "set_up_slo",
    "apply_setup_health_fix",
    "set_up_paging",
    "add_to_on_call_policy",
    "invite_people",
    "set_how_to_reach_me",
    "publish_status_page",
    "add_monitors_to_status_page",
    "who_is_told",
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
    "get_public_status_page_scheduled_maintenance",
    "get_public_status_page_announcements",
    "record_deployment",
    "list_ai_insights",
    "list_code_tasks",
    "list_auto_remediation_suggestions",
    "confirm_or_dismiss_insight",
    "start_code_task",
    "get_ai_outcomes",
    "trigger_runbook",
    "trigger_workflow",
    "get_pull_request_production_verdict",
    "watch_pull_request_in_production",
    "search_docs",
    "read_docs",
    "lookup_context",
    "get_trace",
    "query_traces",
    "search_logs",
    "log_histogram",
    "query_metrics",
    "baseline_anomaly",
    "top_exceptions",
    "get_profile_hotspots",
    "compare_profiles",
    "get_profile_function",
    "recent_changes",
    "get_change_details",
    "find_code_for_exception",
    "search_code",
    "read_code_file",
    "query_feature_flag_impact",
    "query_incidents",
    "search_incidents",
    "get_incident_timeline",
    "query_alerts",
    "search_alerts",
    "get_alert_timeline",
    "get_ai_investigation",
    "query_monitors",
    "query_slos",
    "query_on_call_policies",
    "get_on_call_status",
    "query_on_call_pages",
    "query_runbooks",
    "query_rum_applications",
    "query_rum_web_vitals",
    "query_ai_insights",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_containers",
    "search_security_events",
    "security_event_summary",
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
            let generated = tool.table_name.as_deref().is_some_and(|t| {
                if tool.is_analytics {
                    ou_schema_ir::find_ch_table(t).is_some_and(|ch| ch.crud_api_path.is_some())
                } else {
                    ou_schema_ir::find_pg_table(t).is_some()
                }
            });
            assert!(
                generated || RUN_HERE.contains(&name.as_str()),
                "{listing} lists '{name}', which nothing here runs"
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
            Err(ToolCallRefusal::NotOfferedYet {
                name: refused,
                waits_on: waiting,
            }) => {
                assert_eq!(&refused, name);
                assert_eq!(waiting, waits_on(name));
                let message = ToolCallRefusal::NotOfferedYet {
                    name: refused.clone(),
                    waits_on: waiting,
                }
                .message();
                assert!(message.contains("not available on this OneUptime server yet"));
                assert!(message.contains("Nothing was done"));
                // Each of Node's tools names the open issue the work it waits on is tracked in.
                let issue = waiting
                    .issue
                    .ok_or_else(|| format!("'{name}' names no issue"))?;
                assert!(
                    message.ends_with(&format!("It is tracked in {issue}.")),
                    "{message}"
                );
                assert!(!issue.ends_with("/14784"), "{name}: #14784 is closed");
            }
            Err(other) => return Err(format!("'{name}' is refused as {other:?}").into()),
        }
    }
    // Every name the server refuses this way is a retired legacy alias superseded by its
    // canonical tool name (all 92 active Node hand-written tools are offered).
    for name in catalog.tools_not_offered_yet() {
        assert!(
            RETIRED_LEGACY_TOOL_ALIASES.contains(&name),
            "'{name}' is refused as not offered, but is not in RETIRED_LEGACY_TOOL_ALIASES"
        );
    }
    Ok(())
}

/// Node's telemetry tools: a `list_` and a `count_` tool for each ClickHouse model that has an
/// API path and MCP (`generateAnalyticsModelTools`).
const NODE_TELEMETRY_TOOLS: &[&str] = &[
    "list_change_events",
    "count_change_events",
    "list_exception_instances",
    "count_exception_instances",
    "list_kubernetes_cost_allocations",
    "count_kubernetes_cost_allocations",
    "list_logs",
    "count_logs",
    "list_metrics",
    "count_metrics",
    "list_monitor_logs",
    "count_monitor_logs",
    "list_security_events",
    "count_security_events",
    "list_spans",
    "count_spans",
    "list_threat_intel_indicators",
    "count_threat_intel_indicators",
];

/// OneUptime AI's read-only tools are offered as Node offered them: to a read-only connection, in
/// the toolsets of what they read, and the ones an agent starts with in the core toolset.
#[test]
fn the_investigating_tools_are_offered_read_only_and_in_nodes_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    let core = [
        "get_trace",
        "log_histogram",
        "top_exceptions",
        "baseline_anomaly",
        "get_profile_hotspots",
        "recent_changes",
    ];
    for (name, toolsets) in [
        ("lookup_context", &["telemetry"][..]),
        ("get_trace", &["telemetry"]),
        ("query_traces", &["telemetry"]),
        ("search_logs", &["telemetry"]),
        ("log_histogram", &["telemetry"]),
        ("query_metrics", &["telemetry"]),
        ("baseline_anomaly", &["telemetry"]),
        ("top_exceptions", &["telemetry"]),
        ("get_profile_hotspots", &["telemetry"]),
        ("compare_profiles", &["telemetry"]),
        ("get_profile_function", &["telemetry"]),
        ("recent_changes", &["telemetry"]),
        ("query_incidents", &["incidents"]),
        ("search_incidents", &["incidents"]),
        ("get_incident_timeline", &["incidents"]),
        ("query_alerts", &["alerts"]),
        ("search_alerts", &["alerts"]),
        ("get_alert_timeline", &["alerts"]),
        (
            "get_ai_investigation",
            &["incidents", "alerts", "closed-loop"],
        ),
        ("query_monitors", &["monitors"]),
        ("query_slos", &["slos"]),
        ("query_on_call_policies", &["on-call"]),
        ("get_on_call_status", &["on-call"]),
        ("query_on_call_pages", &["on-call"]),
        ("query_runbooks", &["workflows"]),
        ("query_rum_applications", &["telemetry"]),
        ("query_rum_web_vitals", &["telemetry"]),
        ("query_ai_insights", &["telemetry"]),
        ("query_telemetry_resources", &["infrastructure"]),
        ("query_resource_telemetry", &["telemetry", "infrastructure"]),
        ("query_containers", &["infrastructure"]),
        ("search_security_events", &["security"]),
        ("security_event_summary", &["security"]),
    ] {
        let tool = catalog.find_tool(name).ok_or(name)?;
        assert!(!tool.is_mutating(), "{name}");
        assert!(tool.annotations.read_only_hint, "{name}");
        let mut listed_in: Vec<&str> = Vec::new();
        for toolset in AVAILABLE_TOOLSETS {
            let listed = catalog.list_tools(Some(&[*toolset]), read_only);
            if listed.iter().any(|tool| tool.name == name) {
                listed_in.push(toolset);
            }
        }
        let mut wanted = vec!["all", "sre"];
        wanted.extend(toolsets);
        wanted.extend(core.contains(&name).then_some("core"));
        wanted.sort_unstable();
        listed_in.sort_unstable();
        assert_eq!(listed_in, wanted, "{name}");
    }
    Ok(())
}

#[test]
fn the_telemetry_tools_are_offered_read_only_and_in_nodes_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    assert_eq!(catalog.ch_mcp_table_count(), NODE_TELEMETRY_TOOLS.len() / 2);
    for name in NODE_TELEMETRY_TOOLS {
        let tool = catalog.find_tool(name).ok_or(*name)?;
        assert!(tool.is_analytics, "{name}");
        assert!(!tool.is_mutating(), "{name}");
        assert!(catalog.not_offered_yet(name).is_none(), "{name}");
        assert!(
            catalog
                .resolve_callable_tool(name, None, WritePolicy::default())
                .is_ok(),
            "{name}"
        );
    }
    // Nothing else is made of a ClickHouse model: no generated tool writes telemetry (an agent
    // records a deployment with `record_deployment`, which is no model's tool).
    let listed = catalog.list_tools(Some(&["all"]), WritePolicy::default());
    let telemetry: BTreeSet<&str> = listed
        .iter()
        .filter(|t| t.is_analytics)
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(
        telemetry,
        NODE_TELEMETRY_TOOLS
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
    );

    // The core profile lists the logs, spans, metrics, exceptions and changes, as Node's does.
    let core: BTreeSet<String> = catalog
        .list_tools(None, WritePolicy::default())
        .into_iter()
        .map(|t| t.name.clone())
        .collect();
    for name in [
        "list_logs",
        "list_spans",
        "list_metrics",
        "list_exception_instances",
        "list_change_events",
    ] {
        assert!(core.contains(name), "core lacks {name}");
    }

    // Each is in the domain toolsets Node's `Toolsets` put its table in, and no other.
    let in_toolset = |toolset: &str| -> BTreeSet<String> {
        catalog
            .list_tools(Some(&[toolset]), WritePolicy::default())
            .into_iter()
            .filter(|t| t.is_analytics)
            .map(|t| t.name.clone())
            .collect()
    };
    let named =
        |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| (*n).to_string()).collect() };
    assert_eq!(
        in_toolset("telemetry"),
        named(&[
            "list_logs",
            "count_logs",
            "list_metrics",
            "count_metrics",
            "list_spans",
            "count_spans",
            "list_exception_instances",
            "count_exception_instances",
            "list_monitor_logs",
            "count_monitor_logs",
            "list_change_events",
            "count_change_events",
        ])
    );
    let monitor_logs = named(&["list_monitor_logs", "count_monitor_logs"]);
    assert_eq!(in_toolset("monitors"), monitor_logs);
    assert_eq!(in_toolset("infrastructure"), monitor_logs);
    assert_eq!(
        in_toolset("security"),
        named(&[
            "list_security_events",
            "count_security_events",
            "list_threat_intel_indicators",
            "count_threat_intel_indicators",
        ])
    );
    assert_eq!(
        in_toolset("cloud-costs"),
        named(&[
            "list_kubernetes_cost_allocations",
            "count_kubernetes_cost_allocations",
        ])
    );
    for toolset in [
        "incidents",
        "alerts",
        "on-call",
        "status-pages",
        "slos",
        "workflows",
    ] {
        assert!(in_toolset(toolset).is_empty(), "{toolset}");
    }
    Ok(())
}

#[test]
fn record_deployment_is_offered_as_a_write_of_the_closed_loop_and_telemetry_toolsets() -> TestResult
{
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("record_deployment")
        .ok_or("record_deployment")?;
    // `writeToolAnnotations({ openWorld: false })`: a write, which the agent is asked about.
    assert_eq!(tool.access, McpToolAccess::Write);
    assert!(tool.is_mutating());
    assert_eq!(tool.annotations.title, "Record Deployment");
    assert!(!tool.annotations.read_only_hint);
    assert!(tool.annotations.destructive_hint);
    assert!(!tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    assert_eq!(
        catalog.domain_toolsets_of(tool),
        vec!["closed-loop", "telemetry"]
    );

    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "record_deployment")
    };
    for toolset in ["closed-loop", "telemetry", "all"] {
        assert!(
            listed(Some(&[toolset]), WritePolicy::default()),
            "{toolset}"
        );
    }
    // Not in the core listing, and callable by name all the same.
    assert!(!listed(None, WritePolicy::default()));
    assert!(catalog
        .resolve_callable_tool("record_deployment", None, WritePolicy::default())
        .is_ok());
    // MCP_READ_ONLY takes it off the server; MCP_ALLOW_DESTRUCTIVE=false keeps it, as it deletes
    // nothing.
    let read_only = WritePolicy {
        read_only: true,
        allow_destructive: true,
    };
    assert!(!listed(Some(&["all"]), read_only));
    assert!(matches!(
        catalog.resolve_callable_tool("record_deployment", None, read_only),
        Err(ToolCallRefusal::TurnedOff(_))
    ));
    let no_deletes = WritePolicy {
        read_only: false,
        allow_destructive: false,
    };
    assert!(listed(Some(&["closed-loop"]), no_deletes));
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
        permissions: vec![UserPermission::allow("ProjectOwner")],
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
            key_id: None,
            key_name: "RW Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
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
async fn retired_tool_names_and_unwired_setup_tools_are_refused_and_not_audited_as_done(
) -> TestResult {
    let (state, _) = state();
    let app = build_router(Arc::clone(&state));

    // A retired earlier tool name is refused in words and not recorded as done.
    let (status, retired) = rpc(
        &app,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "sre_trace_waterfall", "arguments": {} }
        }),
        Some(RW_KEY),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let retired_result = &retired["result"];
    assert_eq!(retired_result["isError"], true, "{retired}");
    assert_eq!(retired_result["structuredContent"]["success"], false);
    let retired_error = retired_result["structuredContent"]["error"]
        .as_str()
        .ok_or("error")?;
    assert!(
        retired_error
            .contains("'sre_trace_waterfall' tool is not available on this OneUptime server:"),
        "{retired_error}"
    );
    assert!(retired_error.contains("Nothing was done"));
    assert_eq!(
        retired_result["structuredContent"]["suggestion"],
        NOT_OFFERED_YET_SUGGESTION
    );

    // `invite_people` is offered now; on the in-memory backend (with no API route wired), it is
    // refused cleanly as nothing done and never recorded as done.
    let (status, body) = rpc(
        &app,
        json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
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
    assert!(error.contains("Nothing was done"), "{error}");
    assert!(
        !state.audit_entries().iter().any(|e| e.success),
        "a refused call is never recorded as done"
    );

    // A telemetry tool, on a backend that holds no telemetry, says so rather than answer that
    // there is none.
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
        .is_some_and(|e| e.contains("Nothing was read")));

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
        (
            json!({ "tool": "record_deployment", "arguments": { "title": "Deploy v2" } }),
            "Tool 'record_deployment' modifies data and cannot be invoked through 'oneuptime_call_read_tool', which is strictly read-only.",
            "Do not retry write tools through 'oneuptime_call_read_tool'. Reconnect with ?toolsets=core,closed-loop or ?toolsets=all to call 'record_deployment' directly.",
        ),
    ] {
        let (_, body) = rpc(&app, call(2, "oneuptime_call_read_tool", arguments), Some(RW_KEY)).await?;
        assert_eq!(refused(&body), (true, error.to_owned(), suggestion.to_owned()), "{body}");
    }

    // A tool not offered yet (a retired legacy alias) is refused through it in the same words as
    // directly.
    let (_, body) = rpc(
        &app,
        call(
            3,
            "oneuptime_call_read_tool",
            json!({ "tool": "sre_trace_waterfall" }),
        ),
        Some(RW_KEY),
    )
    .await?;
    let (is_error, error, suggestion) = refused(&body);
    assert!(
        is_error
            && error
                .contains("'sre_trace_waterfall' tool is not available on this OneUptime server:"),
        "{body}"
    );
    assert_eq!(suggestion, NOT_OFFERED_YET_SUGGESTION);

    // A write outside the toolsets the client named is refused as a write all the same
    // (`isMutatingWorkflowTool`).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp?toolsets=core")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(HEADER_X_API_KEY, RW_KEY)
                .body(Body::from(
                    call(
                        4,
                        "oneuptime_call_read_tool",
                        json!({ "tool": "record_deployment" }),
                    )
                    .to_string(),
                ))?,
        )
        .await?;
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(
        refused(&body),
        (
            true,
            "Tool 'record_deployment' modifies data and cannot be invoked through 'oneuptime_call_read_tool', which is strictly read-only.".to_owned(),
            "Do not retry write tools through 'oneuptime_call_read_tool'. Connect with ?toolsets=all (when write tools are enabled on this server) to call 'record_deployment' directly.".to_owned(),
        ),
        "{body}"
    );

    // A mutating setup tool outside `core` (`apply_setup_health_fix`) is refused as a write,
    // while read-only `who_is_told` is never refused as mutating.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp?toolsets=core")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(HEADER_X_API_KEY, RW_KEY)
                .body(Body::from(
                    call(
                        5,
                        "oneuptime_call_read_tool",
                        json!({ "tool": "apply_setup_health_fix", "arguments": {} }),
                    )
                    .to_string(),
                ))?,
        )
        .await?;
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(
        refused(&body),
        (
            true,
            "Tool 'apply_setup_health_fix' modifies data and cannot be invoked through 'oneuptime_call_read_tool', which is strictly read-only.".to_owned(),
            "Do not retry write tools through 'oneuptime_call_read_tool'. Connect with ?toolsets=all (when write tools are enabled on this server) to call 'apply_setup_health_fix' directly.".to_owned(),
        ),
        "{body}"
    );
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp?toolsets=core")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(HEADER_X_API_KEY, RW_KEY)
                .body(Body::from(
                    call(
                        6,
                        "oneuptime_call_read_tool",
                        json!({ "tool": "who_is_told", "arguments": { "monitor": "example.com" } }),
                    )
                    .to_string(),
                ))?,
        )
        .await?;
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    let (_, error, _) = refused(&body);
    assert!(
        !error.contains("modifies data"),
        "who_is_told is read-only and must never be refused as mutating: {body}"
    );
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
    // Telemetry is described, with the tools that read it.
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
    assert_eq!(
        body["result"]["structuredContent"]["tableName"],
        "LogItemV3"
    );
    assert_eq!(
        body["result"]["structuredContent"]["tools"],
        json!({ "list": "list_logs", "count": "count_logs" })
    );
    assert!(body["result"]["structuredContent"]
        .get("toolsNotOfferedYet")
        .is_none());

    let (_, body) = rpc(&app, call(5, "oneuptime_list_resources", json!({})), None).await?;
    let answer = &body["result"]["structuredContent"];
    assert!(answer["postgresTables"]
        .as_array()
        .is_some_and(|tables| tables.iter().any(|t| t == "Incident")));
    assert!(answer.get("telemetryNotOfferedYet").is_none());
    assert!(answer["telemetryTables"]
        .as_array()
        .is_some_and(|tables| tables.iter().any(|t| t["name"] == "LogItemV3"
            && t["tools"] == json!({ "list": "list_logs", "count": "count_logs" }))));
    Ok(())
}

#[test]
fn list_ai_insights_is_offered_read_only_in_the_closed_loop_sre_and_telemetry_toolsets(
) -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("list_ai_insights")
        .ok_or("list_ai_insights")?;
    // `readOnlyToolAnnotations({ idempotent: true })`.
    assert_eq!(tool.access, McpToolAccess::Read);
    assert!(!tool.is_mutating());
    assert_eq!(tool.annotations.title, "List AI Insights");
    assert!(tool.annotations.read_only_hint);
    assert!(!tool.annotations.destructive_hint);
    assert!(tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["closed-loop", "sre", "telemetry"]);
    // A read-only server keeps it; it is not in the core listing, and is callable by name.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "list_ai_insights")
    };
    // `ai` names `closed-loop` where a request names its toolsets.
    assert_eq!(
        ou_mcp::catalog::normalize_toolset_name("ai"),
        Some("closed-loop")
    );
    for toolset in ["closed-loop", "sre", "telemetry", "all"] {
        assert!(listed(Some(&[toolset]), read_only), "{toolset}");
    }
    assert!(!listed(None, WritePolicy::default()));
    assert!(catalog
        .resolve_callable_tool("list_ai_insights", None, read_only)
        .is_ok());
    Ok(())
}

#[test]
fn start_code_task_is_offered_as_a_write_of_the_closed_loop_toolset() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("start_code_task")
        .ok_or("start_code_task")?;
    // `writeToolAnnotations({ openWorld: true })`.
    assert_eq!(tool.access, McpToolAccess::Write);
    assert!(tool.is_mutating());
    assert_eq!(tool.annotations.title, "Start Code Task");
    assert!(!tool.annotations.read_only_hint);
    assert!(tool.annotations.destructive_hint);
    assert!(!tool.annotations.idempotent_hint);
    assert!(tool.annotations.open_world_hint);
    assert_eq!(catalog.domain_toolsets_of(tool), vec!["closed-loop"]);
    assert_eq!(
        tool.input_schema["required"],
        serde_json::json!(["repositoryId", "message"])
    );
    // A read-only server does not offer it, nor the core listing; the closed-loop toolset does.
    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "start_code_task")
    };
    for toolset in ["closed-loop", "all"] {
        assert!(
            listed(Some(&[toolset]), WritePolicy::default()),
            "{toolset}"
        );
    }
    assert!(!listed(Some(&["sre"]), WritePolicy::default()));
    assert!(!listed(None, WritePolicy::default()));
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    assert!(!listed(Some(&["closed-loop"]), read_only));
    assert!(catalog
        .resolve_callable_tool("start_code_task", None, read_only)
        .is_err());
    Ok(())
}

#[test]
fn trigger_runbook_is_offered_as_a_write_of_the_closed_loop_and_workflows_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("trigger_runbook")
        .ok_or("trigger_runbook")?;
    // `writeToolAnnotations({ openWorld: true })`.
    assert_eq!(tool.access, McpToolAccess::Write);
    assert!(tool.is_mutating());
    assert_eq!(tool.annotations.title, "Trigger Runbook");
    assert!(!tool.annotations.read_only_hint);
    assert!(tool.annotations.destructive_hint);
    assert!(!tool.annotations.idempotent_hint);
    assert!(tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["closed-loop", "workflows"]);
    assert_eq!(
        tool.input_schema["required"],
        serde_json::json!(["runbookId"])
    );
    assert_eq!(
        tool.input_schema["properties"]["inputs"]["additionalProperties"],
        serde_json::json!(true)
    );
    // A read-only server does not offer it.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    assert!(!catalog
        .list_tools(Some(&["closed-loop"]), read_only)
        .iter()
        .any(|t| t.name == "trigger_runbook"));
    assert!(catalog
        .resolve_callable_tool("trigger_runbook", None, read_only)
        .is_err());
    Ok(())
}

#[test]
fn trigger_workflow_is_offered_as_a_write_of_the_closed_loop_and_workflows_toolsets() -> TestResult
{
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("trigger_workflow")
        .ok_or("trigger_workflow")?;
    // `writeToolAnnotations({ openWorld: true })`.
    assert_eq!(tool.access, McpToolAccess::Write);
    assert!(tool.is_mutating());
    assert_eq!(tool.annotations.title, "Trigger Workflow");
    assert!(!tool.annotations.read_only_hint);
    assert!(tool.annotations.destructive_hint);
    assert!(!tool.annotations.idempotent_hint);
    assert!(tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["closed-loop", "workflows"]);
    assert_eq!(
        tool.input_schema["required"],
        serde_json::json!(["workflowId"])
    );
    let mut arguments: Vec<&String> = tool.input_schema["properties"]
        .as_object()
        .ok_or("properties")?
        .keys()
        .collect();
    arguments.sort_unstable();
    assert_eq!(
        arguments,
        vec![
            "data",
            "failOnUnresolvedReferences",
            "isDryRun",
            "workflowId"
        ]
    );
    // A read-only server does not offer it.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    assert!(!catalog
        .list_tools(Some(&["workflows"]), read_only)
        .iter()
        .any(|t| t.name == "trigger_workflow"));
    assert!(catalog
        .resolve_callable_tool("trigger_workflow", None, read_only)
        .is_err());
    Ok(())
}

#[test]
fn get_ai_outcomes_is_offered_read_only_in_the_closed_loop_and_sre_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("get_ai_outcomes")
        .ok_or("get_ai_outcomes")?;
    // `readOnlyToolAnnotations({ idempotent: true })`.
    assert_eq!(tool.access, McpToolAccess::Read);
    assert!(!tool.is_mutating());
    assert_eq!(tool.annotations.title, "Get AI Outcomes");
    assert!(tool.annotations.read_only_hint);
    assert!(!tool.annotations.destructive_hint);
    assert!(tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["closed-loop", "sre"]);
    // Node's input schema: a part of AI Results, one of its outcomes, and a page.
    let schema = &tool.input_schema;
    assert_eq!(
        schema["properties"]["part"]["enum"],
        serde_json::json!([
            "pages",
            "remediationFixes",
            "pullRequestFixes",
            "rootCauses",
            "dataSecurityAnalyses",
            "dataSecurityChanges",
            "dataSecurityProposals",
            "issueVerdicts",
            "leaks"
        ])
    );
    assert_eq!(schema["properties"]["limit"]["maximum"], 50);
    assert_eq!(schema["properties"]["skip"]["maximum"], 1000);
    assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    assert!(schema.get("required").is_none());
    // A read-only server offers it too.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    for toolset in ["closed-loop", "sre", "all"] {
        assert!(
            catalog
                .list_tools(Some(&[toolset]), read_only)
                .iter()
                .any(|t| t.name == "get_ai_outcomes"),
            "{toolset}"
        );
    }
    assert!(catalog
        .resolve_callable_tool("get_ai_outcomes", None, read_only)
        .is_ok());
    Ok(())
}

#[test]
fn list_code_tasks_is_offered_read_only_in_the_closed_loop_and_sre_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("list_code_tasks")
        .ok_or("list_code_tasks")?;
    // `readOnlyToolAnnotations({ idempotent: true })`.
    assert_eq!(tool.access, McpToolAccess::Read);
    assert!(!tool.is_mutating());
    assert_eq!(tool.annotations.title, "List Code Tasks");
    assert!(tool.annotations.read_only_hint);
    assert!(!tool.annotations.destructive_hint);
    assert!(tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["closed-loop", "sre"]);
    // Node's input schema: its six arguments and no other.
    let schema = &tool.input_schema;
    let mut arguments: Vec<&str> = schema["properties"]
        .as_object()
        .map(|properties| properties.keys().map(String::as_str).collect())
        .unwrap_or_default();
    arguments.sort_unstable();
    assert_eq!(
        arguments,
        [
            "filter",
            "includeProductionReviews",
            "limit",
            "repositoryId",
            "search",
            "skip"
        ]
    );
    assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    assert_eq!(
        schema["properties"]["filter"]["enum"],
        serde_json::json!([
            "all",
            "inProgress",
            "waitingForYou",
            "pullRequestOpen",
            "failed",
            "done"
        ])
    );
    assert_eq!(
        schema["properties"]["search"]["maxLength"],
        serde_json::json!(200)
    );
    // A read-only server keeps it; it is not in the core listing, and is callable by name.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "list_code_tasks")
    };
    for toolset in ["closed-loop", "sre", "all"] {
        assert!(listed(Some(&[toolset]), read_only), "{toolset}");
    }
    assert!(!listed(Some(&["incidents"]), read_only));
    assert!(!listed(None, WritePolicy::default()));
    assert!(catalog
        .resolve_callable_tool("list_code_tasks", None, read_only)
        .is_ok());
    Ok(())
}

#[test]
fn list_auto_remediation_suggestions_is_offered_read_only_in_nodes_toolsets() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("list_auto_remediation_suggestions")
        .ok_or("list_auto_remediation_suggestions")?;
    // `readOnlyToolAnnotations({ idempotent: true })`.
    assert_eq!(tool.access, McpToolAccess::Read);
    assert!(!tool.is_mutating());
    assert_eq!(tool.annotations.title, "List Auto-Remediation Suggestions");
    assert!(tool.annotations.read_only_hint);
    assert!(!tool.annotations.destructive_hint);
    assert!(tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    let mut toolsets = catalog.domain_toolsets_of(tool);
    toolsets.sort_unstable();
    assert_eq!(toolsets, vec!["alerts", "closed-loop", "incidents", "sre"]);
    // A read-only server keeps it; it is not in the core listing, and is callable by name.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "list_auto_remediation_suggestions")
    };
    for toolset in ["closed-loop", "sre", "incidents", "alerts", "all"] {
        assert!(listed(Some(&[toolset]), read_only), "{toolset}");
    }
    assert!(!listed(None, WritePolicy::default()));
    assert!(catalog
        .resolve_callable_tool("list_auto_remediation_suggestions", None, read_only)
        .is_ok());
    // The name this server used before Node's came back stays refused.
    assert!(catalog
        .resolve_callable_tool("list_auto_remediations", None, read_only)
        .is_err());
    Ok(())
}

#[test]
fn confirm_or_dismiss_insight_is_offered_as_a_write_of_the_closed_loop_toolset() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool("confirm_or_dismiss_insight")
        .ok_or("confirm_or_dismiss_insight")?;
    // `writeToolAnnotations({ idempotent: true, openWorld: false })`.
    assert_eq!(tool.access, McpToolAccess::Write);
    assert!(tool.is_mutating());
    assert_eq!(tool.annotations.title, "Confirm or Dismiss AI Insight");
    assert!(!tool.annotations.read_only_hint);
    assert!(tool.annotations.destructive_hint);
    assert!(tool.annotations.idempotent_hint);
    assert!(!tool.annotations.open_world_hint);
    assert_eq!(catalog.domain_toolsets_of(tool), vec!["closed-loop"]);
    let listed = |toolsets: Option<&[&str]>, policy: WritePolicy| {
        catalog
            .list_tools(toolsets, policy)
            .iter()
            .any(|t| t.name == "confirm_or_dismiss_insight")
    };
    for toolset in ["closed-loop", "all"] {
        assert!(
            listed(Some(&[toolset]), WritePolicy::default()),
            "{toolset}"
        );
    }
    // A read-only server does not offer it; it is not in the core listing.
    let read_only = WritePolicy {
        read_only: true,
        ..WritePolicy::default()
    };
    assert!(!listed(Some(&["closed-loop"]), read_only));
    assert!(!listed(None, WritePolicy::default()));
    Ok(())
}

#[test]
fn a_name_this_server_offered_before_nodes_came_back_points_at_nodes_name() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    for (old, new) in [
        ("sre_trace_waterfall", "get_trace"),
        ("sre_metric_anomaly", "baseline_anomaly"),
        ("sre_top_exceptions", "top_exceptions"),
        ("sre_log_histogram", "log_histogram"),
        ("sre_profile_hotspots", "get_profile_hotspots"),
        ("sre_recent_changes", "recent_changes"),
        (
            "list_auto_remediations",
            "list_auto_remediation_suggestions",
        ),
    ] {
        assert!(catalog.find_tool(new).is_some(), "{new} is offered");
        let refusal = catalog
            .resolve_callable_tool(old, None, WritePolicy::default())
            .err()
            .ok_or_else(|| format!("'{old}' was offered"))?;
        assert_eq!(
            refusal.message(),
            format!("The '{old}' tool is not available on this OneUptime server: it is this server's earlier name for {new}: call {new} instead. Nothing was done.")
        );
    }
    Ok(())
}
