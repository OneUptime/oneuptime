//! What the skills OneUptime publishes for coding agents tell an agent to call is a tool of
//! this server, with arguments the tool takes. The skills
//! (`Scripts/MCP/CodingAgentPlugin/skills`) go to Cursor, Claude, ChatGPT and Codex with a
//! release, so a tool, an argument or a column renamed here would break them unseen.

use ou_mcp::{McpCatalog, McpToolDescriptor, WritePolicy, CALL_READ_TOOL_NAME};
use ou_schema_ir::{ch_tables, pg_tables};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Each skill's name and text.
fn skills() -> TestResult<Vec<(String, String)>> {
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Scripts/MCP/CodingAgentPlugin/skills");
    let mut skills = Vec::new();
    for skill in fs::read_dir(folder)? {
        let skill = skill?;
        skills.push((
            skill.file_name().to_string_lossy().into_owned(),
            fs::read_to_string(skill.path().join("SKILL.md"))?,
        ));
    }
    skills.sort();
    Ok(skills)
}

/// The arguments a skill shows, each a block of JSON that says which tool they are for.
fn examples(skill: &str) -> TestResult<Vec<(&str, Value)>> {
    skill
        .split("\n```json ")
        .skip(1)
        .map(|block| {
            let (tool, rest) = block.split_once('\n').ok_or("a block that never ends")?;
            let arguments = rest.split("\n```").next().unwrap_or_default();
            Ok((tool, serde_json::from_str(arguments)?))
        })
        .collect()
}

/// The names in backticks, outside the blocks of code, that begin with a verb of `verbs` as the
/// tools' names do: `list_logs`, not `feature_flag` or `serviceId`.
fn tools_named<'a>(skill: &'a str, verbs: &BTreeSet<&str>) -> Vec<&'a str> {
    skill
        .split("\n```")
        .step_by(2)
        .flat_map(|prose| prose.split('`').skip(1).step_by(2))
        .filter(|name| {
            name.split_once('_')
                .is_some_and(|(verb, _)| verbs.contains(verb))
                && name
                    .chars()
                    .all(|c| c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        .collect()
}

/// What of `value` its `schema` does not take, each with the place it stands at.
fn refused(schema: &Value, value: &Value, place: &str) -> Vec<String> {
    let kind = schema["type"].as_str().unwrap_or_default();
    let is_of_its_kind = match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" | "integer" => value.is_number(),
        "boolean" => value.is_boolean(),
        _ => true,
    };
    let mut found = Vec::new();
    if !is_of_its_kind {
        found.push(format!("{place} takes a value of type {kind}"));
    }
    if schema["enum"]
        .as_array()
        .is_some_and(|choices| !choices.contains(value))
    {
        found.push(format!("{place} takes one of {}", schema["enum"]));
    }
    for item in value.as_array().into_iter().flatten() {
        found.extend(refused(&schema["items"], item, place));
    }
    let Some(given) = value.as_object() else {
        return found;
    };
    for name in schema["required"].as_array().into_iter().flatten() {
        if name.as_str().is_none_or(|name| !given.contains_key(name)) {
            found.push(format!("{place} needs {name}"));
        }
    }
    let Some(known) = schema["properties"].as_object() else {
        return found;
    };
    for (name, value) in given {
        match known.get(name) {
            Some(schema) => found.extend(refused(schema, value, &format!("{place}.{name}"))),
            None => found.push(format!("{place} takes no {name}")),
        }
    }
    found
}

/// The columns named in a read's filter, sort and select that the tool's table does not have.
fn unknown_columns(tool: &McpToolDescriptor, arguments: &Value) -> Vec<String> {
    let Some(table) = tool.table_name.as_deref() else {
        return Vec::new();
    };
    let is_column = |name: &str| {
        pg_tables()
            .iter()
            .any(|known| known.table_name == table && known.find_column(name).is_some())
            || ch_tables()
                .iter()
                .any(|known| known.table_name == table && known.find_column(name).is_some())
    };
    let selected = arguments["select"].as_array().into_iter().flatten();
    ["query", "sort"]
        .into_iter()
        .filter_map(|part| arguments[part].as_object())
        .flat_map(|part| part.keys().map(String::as_str))
        .chain(selected.filter_map(Value::as_str))
        .filter(|name| !is_column(name))
        .map(|name| format!("{table} has no column {name}"))
        .collect()
}

/// What is wrong with a call of `tool` with these arguments, and with the call inside it when
/// the tool calls another.
fn wrong_with(catalog: &McpCatalog, tool: &str, arguments: &Value) -> Vec<String> {
    let Some(found) = catalog.find_tool(tool) else {
        return vec![format!("no tool is called {tool}")];
    };
    let mut wrong = refused(&found.input_schema, arguments, tool);
    wrong.extend(unknown_columns(found, arguments));
    if tool == CALL_READ_TOOL_NAME {
        let inner = arguments["tool"].as_str().unwrap_or_default();
        wrong.extend(wrong_with(catalog, inner, &arguments["arguments"]));
        if catalog
            .find_tool(inner)
            .is_some_and(McpToolDescriptor::is_mutating)
        {
            wrong.push(format!("{inner} changes something, so {tool} refuses it"));
        }
    }
    wrong
}

#[test]
fn every_tool_a_skill_names_is_a_tool_of_this_server() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let verbs: BTreeSet<&str> = catalog
        .list_tools(Some(&["all"]), WritePolicy::default())
        .into_iter()
        .filter_map(|tool| tool.name.split_once('_').map(|(verb, _)| verb))
        .collect();
    let mut named = BTreeSet::new();
    let mut unknown = Vec::new();
    for (skill, text) in &skills()? {
        for tool in tools_named(text, &verbs) {
            named.insert(tool.to_owned());
            if catalog.find_tool(tool).is_none() {
                unknown.push(format!("{skill}: {tool}"));
            }
        }
    }
    assert_eq!(unknown, Vec::<String>::new());
    // The skills are read, and the names in them.
    assert!(named.len() > 30, "only {named:?}");
    Ok(())
}

#[test]
fn the_arguments_a_skill_shows_are_ones_the_tool_takes() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let mut shown = 0;
    let mut wrong = Vec::new();
    for (skill, text) in &skills()? {
        for (tool, arguments) in examples(text)? {
            shown += 1;
            for problem in wrong_with(&catalog, tool, &arguments) {
                wrong.push(format!("{skill}: {problem}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    assert!(shown > 30, "only {shown} examples");
    Ok(())
}

#[test]
fn a_call_a_tool_does_not_take_is_told() {
    let catalog = McpCatalog::build_from_schema_ir();
    for (tool, arguments, told) in [
        (
            "list_incident",
            json!({}),
            "no tool is called list_incident",
        ),
        ("get_incident", json!({}), "get_incident needs \"id\""),
        (
            "list_incidents",
            json!({ "limit": "5" }),
            "list_incidents.limit takes a value of type number",
        ),
        (
            "list_incidents",
            json!({ "first": 5 }),
            "list_incidents takes no first",
        ),
        (
            "list_incidents",
            json!({ "query": { "incidentState": "x" } }),
            "Incident has no column incidentState",
        ),
        (
            "list_incidents",
            json!({ "sort": { "created": "DESC" } }),
            "Incident has no column created",
        ),
        (
            "list_logs",
            json!({ "select": ["severity"] }),
            "has no column severity",
        ),
        (
            "set_up_paging",
            json!({ "reachMeBy": ["sms", "pigeon"] }),
            "set_up_paging.reachMeBy takes one of [\"sms\"",
        ),
        (
            CALL_READ_TOOL_NAME,
            json!({ "tool": "list_incidents", "arguments": { "first": 5 } }),
            "list_incidents takes no first",
        ),
        (
            CALL_READ_TOOL_NAME,
            json!({ "tool": "create_monitor", "arguments": { "name": "Checkout" } }),
            "create_monitor changes something",
        ),
    ] {
        let wrong = wrong_with(&catalog, tool, &arguments);
        assert!(
            wrong.iter().any(|problem| problem.contains(told)),
            "{tool} {arguments}: {wrong:?}"
        );
    }
    let taken = json!({ "query": { "title": "Checkout" }, "sort": { "createdAt": "DESC" } });
    assert_eq!(
        wrong_with(&catalog, "list_incidents", &taken),
        Vec::<String>::new()
    );
}
