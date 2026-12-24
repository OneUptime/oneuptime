//! What OneUptime AI's tools tell a model they do and take.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::ask_ai::actions::{offered_actions, PermissionMode};
use crate::auto_remediation::round_run::ExplainNoFixTool;
use crate::code_fix::agent_telemetry_tools;
use crate::dashboard_record_pages::record_kinds;
use crate::investigation_engine::RunTool as _;
use crate::llm::LLMToolDefinition;
use crate::toolbox::{build_full_toolbox_definitions, tool_definition, ALL_AI_READ_TOOL_NAMES};
use ou_testkit::tool_schemas::lists_without_items;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The reads whose definition still says less than Node's, because the tool does not answer all
/// that Node's did. A read that answers as Node's takes Node's definition and leaves this list.
const NOT_AS_NODE_YET: [&str; 9] = [
    "query_data_stores",
    "query_data_security_issues",
    "query_data_store_access",
    "get_data_table_freshness",
    "get_data_table_lineage",
    "query_security_cases",
    "lookup_threat_intel",
    "security_entity_activity",
    "query_security_playbooks",
];

/// Where another definition is not Node's word for word, and why.
const OTHERWISE_THAN_NODE: [(&str, &[&str], &str); 15] = [
    (
        "open_code_pull_request",
        &["description", "title.description"],
        "a colon for a dash",
    ),
    (
        "commit_code_to_branch",
        &["description"],
        "a colon for a dash",
    ),
    (
        "query_probes",
        &["skip"],
        "a long list can be read on, as Node's others can",
    ),
    (
        "query_scheduled_maintenance",
        &["skip"],
        "a long list can be read on, as Node's others can",
    ),
    (
        "query_cloud_accounts",
        &["limit", "skip"],
        "a long list can be read on, as Node's others can",
    ),
    (
        "query_telemetry_resources",
        &["limit.description", "skip.description"],
        "two missing spaces",
    ),
    (
        "log_histogram",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "query_metrics",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "query_traces",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "search_security_events",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "security_event_summary",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "recent_changes",
        &["startTime.description"],
        "without a start, both servers read 24 hours",
    ),
    (
        "query_resource_telemetry",
        &[
            "limit.description",
            "mode.description",
            "signal.description",
        ],
        "missing spaces, and what the signal is",
    ),
    (
        "get_profile_function",
        &["description"],
        "it names the functions that call it, not whole chains",
    ),
    (
        "top_exceptions",
        &["serviceId", "skip"],
        "one service's, and the ones after the first",
    ),
];

/// The toolbox as Node's server sent it to a model.
fn of_node() -> Result<Vec<LLMToolDefinition>, serde_json::Error> {
    serde_json::from_str(include_str!("../tests/fixtures/node_tool_definitions.json"))
}

/// The places where two definitions differ: "description", "required", or a parameter's own.
fn differences(node: &LLMToolDefinition, ours: &LLMToolDefinition) -> Vec<String> {
    fn walk(at: &str, node: &Value, ours: &Value, found: &mut Vec<String>) {
        let (Value::Object(of_node), Value::Object(of_ours)) = (node, ours) else {
            if node != ours {
                found.push(at.to_string());
            }
            return;
        };
        for key in of_node
            .keys()
            .chain(of_ours.keys())
            .collect::<BTreeSet<_>>()
        {
            let place = match (at, key.as_str()) {
                ("", key) => key.to_string(),
                ("properties", key) => key.to_string(),
                (at, key) => format!("{at}.{key}"),
            };
            match (of_node.get(key), of_ours.get(key)) {
                (Some(node), Some(ours)) => walk(&place, node, ours, found),
                _ => found.push(place),
            }
        }
    }
    let mut found = Vec::new();
    if node.description != ours.description {
        found.push("description".to_string());
    }
    walk("", &node.input_schema, &ours.input_schema, &mut found);
    found
}

/// `#16992`: a model is told of each tool what Node told it - what it is for, what each of its
/// parameters means, and which values it takes.
#[test]
fn the_tools_are_defined_as_node_defined_them() -> TestResult {
    let ours: BTreeMap<String, LLMToolDefinition> = build_full_toolbox_definitions(true, false)
        .into_iter()
        .map(|tool| (tool.name.clone(), tool))
        .collect();
    let node = of_node()?;
    assert_eq!(node.len(), 106);
    assert_eq!(ours.len(), 106);
    let mut wrong = Vec::new();
    for node in &node {
        let Some(ours) = ours.get(&node.name) else {
            wrong.push(format!("{}: missing", node.name));
            continue;
        };
        let found = differences(node, ours);
        if NOT_AS_NODE_YET.contains(&node.name.as_str()) {
            if found.is_empty() {
                wrong.push(format!("{}: as Node's now, so off the list", node.name));
            }
            continue;
        }
        let expected = OTHERWISE_THAN_NODE
            .iter()
            .find(|(name, ..)| *name == node.name)
            .map_or(&[][..], |(_, places, _)| places);
        if found != expected {
            wrong.push(format!("{}: {found:?}", node.name));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Every parameter says what it is for, and a read that is not as Node's yet at least takes what
/// Node's took.
#[test]
fn every_parameter_says_what_it_is_for() -> TestResult {
    let node: BTreeMap<String, LLMToolDefinition> = of_node()?
        .into_iter()
        .map(|tool| (tool.name.clone(), tool))
        .collect();
    let parameters = |tool: &LLMToolDefinition| -> Vec<(String, Value)> {
        tool.input_schema["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, parameter)| (name.clone(), parameter.clone()))
            .collect()
    };
    let mut wrong = Vec::new();
    for tool in build_full_toolbox_definitions(true, true) {
        if NOT_AS_NODE_YET.contains(&tool.name.as_str()) {
            let names = |tool: &LLMToolDefinition| -> Vec<String> {
                parameters(tool).into_iter().map(|(name, _)| name).collect()
            };
            let of_node = node.get(&tool.name).ok_or("not one of Node's")?;
            if names(&tool) != names(of_node) {
                wrong.push(format!("{} takes {:?}", tool.name, names(&tool)));
            }
            continue;
        }
        for (name, parameter) in parameters(&tool) {
            if parameter["description"]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
            {
                wrong.push(format!("{}: {name}", tool.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// The data file holds each read once, in the toolbox's own order, and the kinds of record whose
/// pages can be found are those the server knows.
#[test]
fn the_reads_are_all_defined() -> TestResult {
    let built: Vec<String> = build_full_toolbox_definitions(false, false)
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    assert_eq!(built, ALL_AI_READ_TOOL_NAMES);
    let find_page = tool_definition("find_dashboard_page").ok_or("find_dashboard_page")?;
    let kinds: Vec<&str> = record_kinds()
        .iter()
        .map(|kind| kind.kind.as_str())
        .collect();
    assert_eq!(
        find_page.input_schema["properties"]["recordType"]["enum"],
        serde_json::json!(kinds)
    );
    Ok(())
}

/// `#17310`: OpenAI and Azure OpenAI refuse a whole question for one list, in whichever tool, that
/// does not say what is in it. The tools a round of fixes is offered beside these are walked where
/// they are built.
#[test]
fn every_list_a_tool_takes_says_what_is_in_it() {
    let of_coding_agents = agent_telemetry_tools::tool_definitions();
    let tools = build_full_toolbox_definitions(true, true)
        .into_iter()
        .chain(offered_actions(PermissionMode::AskForApproval))
        .chain([ExplainNoFixTool.definition()])
        .map(|tool| (tool.name, tool.input_schema))
        .chain(of_coding_agents.iter().map(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            (name.to_string(), tool["inputSchema"].clone())
        }));
    let mut walked = 0;
    let mut refused = Vec::new();
    for (name, schema) in tools {
        assert!(schema.is_object(), "{name} takes nothing it can say");
        walked += 1;
        for list in lists_without_items(&schema) {
            refused.push(format!("{name}: {list}"));
        }
    }
    assert!(walked > 150, "only {walked} tools");
    assert!(refused.is_empty(), "{refused:#?}");
}
