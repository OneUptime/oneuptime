//! What the server offers and says of itself, against what Node's server did.
//! `fixtures/node_mcp_server.json.gz` holds that server's tools and toolsets, the answers of its
//! helper tools and the fields each record had, recorded from its own code. A field added since
//! is no difference.

use flate2::read::GzDecoder;
use ou_mcp::{McpCatalog, WritePolicy, AVAILABLE_TOOLSETS, CORE_TOOL_NAMES};
use ou_schema_ir::find_pg_table;
use ou_testkit::tool_schemas::lists_without_items;
use serde_json::Value;
use std::io::Read as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn node() -> Result<Value, Box<dyn std::error::Error>> {
    let packed = include_bytes!("../fixtures/node_mcp_server.json.gz");
    let mut text = String::new();
    GzDecoder::new(packed.as_slice()).read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text)?)
}

/// Tools Node listed that nobody may use, so that each could only refuse.
const TOOLS_NOBODY_MAY_USE: [&str; 13] = [
    "create_security_detection",
    "create_data_store_finding",
    "create_data_store_access_entry",
    "create_data_security_identity",
    "delete_data_security_identity",
    "create_data_flow",
    "create_data_security_issue",
    "create_data_security_scan",
    "create_data_pipeline",
    "create_bi_dashboard",
    "delete_bi_dashboard",
    "create_warehouse_job",
    "delete_warehouse_job",
];

/// The fields `table` has gained since Node's server.
fn new_fields(node: &Value, table: &str) -> Vec<&'static str> {
    let known = node["columns"][table].as_array();
    let fields = find_pg_table(table).map_or(&[][..], |table| table.field_order());
    let is_new = |name: &str| known.is_some_and(|known| !known.iter().any(|each| each == name));
    fields.iter().copied().filter(|name| is_new(name)).collect()
}

/// A tool as the server lists it, without the fields its record has gained since Node's.
fn as_node_knew_it(mut tool: Value, new_fields: &[&str]) -> Value {
    let schema = &mut tool["inputSchema"];
    let fields = schema.get_mut("properties").and_then(Value::as_object_mut);
    if let Some(fields) = fields {
        fields.retain(|name, _| !new_fields.contains(&name.as_str()));
        // "Omit for all but description, customFields."
        if let Some(Value::String(words)) = fields
            .get_mut("select")
            .and_then(|select| select.get_mut("description"))
        {
            for name in new_fields {
                *words = words
                    .replace(&format!(", {name}"), "")
                    .replace(&format!("{name}, "), "");
            }
        }
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|name| !name.as_str().is_some_and(|name| new_fields.contains(&name)));
    }
    tool
}

fn listed<'a>(catalog: &'a McpCatalog, toolsets: Option<&[&str]>) -> Vec<&'a str> {
    catalog
        .list_tools(toolsets, WritePolicy::default())
        .into_iter()
        .map(|tool| tool.name.as_str())
        .collect()
}

#[test]
fn every_toolset_lists_the_tools_node_listed_in_its_order() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let node = node()?;
    for toolset in AVAILABLE_TOOLSETS {
        let names = node["toolsets"][*toolset].as_array().ok_or(*toolset)?;
        let wanted: Vec<&str> = names
            .iter()
            .filter_map(Value::as_str)
            .filter(|name| !TOOLS_NOBODY_MAY_USE.contains(name))
            .collect();
        assert_eq!(listed(&catalog, Some(&[*toolset])), wanted, "{toolset}");
    }
    // A request that names no toolset is offered the curated ones.
    assert_eq!(listed(&catalog, None), listed(&catalog, Some(&["core"])));
    Ok(())
}

/// The four tools that help an agent find its way are described with what they answer.
const HELPERS: [&str; 4] = [
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_whoami",
];

#[test]
fn every_tool_is_described_as_node_described_it() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let node = node()?;
    let mut differences = Vec::new();
    for wanted in node["tools"].as_array().ok_or("tools")? {
        let name = wanted["name"].as_str().ok_or("name")?;
        if TOOLS_NOBODY_MAY_USE.contains(&name) || HELPERS.contains(&name) {
            continue;
        }
        let tool = catalog.find_tool(name).ok_or(name)?;
        let table = tool.table_name.as_deref().unwrap_or_default();
        let tool = as_node_knew_it(tool.to_mcp_wire_json(), &new_fields(&node, table));
        for told in ["title", "description", "inputSchema", "annotations"] {
            if tool[told] != wanted[told] {
                differences.push(format!(
                    "{name}.{told}\n  here {}\n  Node {}",
                    tool[told], wanted[told]
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
    Ok(())
}

/// `#17310`: a client hands these schemas to its model, and OpenAI and Azure OpenAI refuse a
/// whole request for one list, in whichever tool, that does not say what is in it.
#[test]
fn every_list_a_tool_takes_says_what_is_in_it() {
    let catalog = McpCatalog::build_from_schema_ir();
    for tool in catalog.list_tools(Some(&["all"]), WritePolicy::default()) {
        let refused = lists_without_items(&tool.input_schema);
        assert!(refused.is_empty(), "{}: {refused:?}", tool.name);
    }
}

#[test]
fn every_core_tool_exists() {
    let catalog = McpCatalog::build_from_schema_ir();
    let offered = listed(&catalog, None);
    for name in CORE_TOOL_NAMES {
        assert!(offered.contains(name), "no tool is named {name}");
    }
}

#[test]
fn a_call_takes_the_names_of_the_first_releases_and_no_list_has_them() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let all = listed(&catalog, Some(&["all"]));
    for (first, name) in [
        ("list_on_call_policies", "list_on_call_duty_policies"),
        ("count_on_call_policies", "count_on_call_duty_policies"),
        (
            "list_on_call_schedules",
            "list_on_call_duty_policy_schedules",
        ),
        (
            "count_on_call_schedules",
            "count_on_call_duty_policy_schedules",
        ),
        (
            "list_maintenance_events",
            "list_scheduled_maintenance_events",
        ),
        (
            "count_maintenance_events",
            "count_scheduled_maintenance_events",
        ),
    ] {
        assert!(!all.contains(&first), "{first}");
        let called = catalog
            .resolve_callable_tool(first, None, WritePolicy::default())
            .map_err(|refusal| refusal.message())?;
        assert_eq!(called.name, name);
        assert_eq!(
            catalog.resolve_resource(first),
            catalog.resolve_resource(name)
        );
    }
    Ok(())
}
