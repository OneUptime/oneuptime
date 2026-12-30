//! What the server offers and says of itself, against what Node's server did: its tools, and what
//! the tools that help an agent find its way answer.
//! `fixtures/node_mcp_server.json.gz` holds that server's tools and toolsets, the answers of its
//! helper tools and the fields each record had, recorded from its own code. A field or a kind of
//! record added since is no difference.

use crate::tools_do_what_they_say::{call, rpc, state};
use axum::Router;
use flate2::read::GzDecoder;
use ou_mcp::{build_router, McpCatalog, WritePolicy, AVAILABLE_TOOLSETS, CORE_TOOL_NAMES};
use ou_schema_ir::{find_pg_table, PgColumnDescriptor};
use ou_testkit::tool_schemas::lists_without_items;
use serde_json::{json, Map, Value};
use std::io::Read as _;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

fn node() -> Result<Value, AnyError> {
    let packed = include_bytes!("../fixtures/node_mcp_server.json.gz");
    let mut text = String::new();
    GzDecoder::new(packed.as_slice()).read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text)?)
}

/// What a tool can be asked for since Node's server.
const ASKED_FOR_SINCE: [(&str, &[&str]); 2] = [
    ("top_exceptions", &["serviceId", "skip"]),
    ("set_up_website_monitoring", &["emailOnStatusChange"]),
];

/// Tools whose own description was intentionally updated after Node's snapshot.
const REWORDED_TOOL_DESCRIPTIONS: [&str; 1] = ["set_up_website_monitoring"];

/// Model fields whose schema descriptions were intentionally updated after Node's snapshot
/// (their types, filters, sorts, enums, and other metadata still match Node).
const REWORDED_FIELD_DESCRIPTIONS: [(&str, &str); 34] = [
    ("AlertState", "isAcknowledgedState"),
    ("AlertState", "isCreatedState"),
    ("AlertState", "isResolvedState"),
    ("CloudBudget", "scope"),
    ("CloudBudget", "unusualDayThreshold"),
    ("CloudBudget", "unusualDayThresholdUnit"),
    ("CloudCostGroup", "automaticKey"),
    ("CloudRequiredTag", "allowedValues"),
    ("DataSecuritySetting", "declareIncidentsForCriticalIssues"),
    ("DataSecuritySetting", "openCasesForCriticalIssues"),
    ("DataSecuritySetting", "raiseAlertsForCriticalIssues"),
    ("DataStore", "kind"),
    ("DataStore", "lastActivityAt"),
    ("IncidentPostmortemComment", "mentionedUserIds"),
    ("IncidentState", "isAcknowledgedState"),
    ("IncidentState", "isCreatedState"),
    ("IncidentState", "isResolvedState"),
    ("MonitorStatus", "isOfflineState"),
    ("MonitorStatus", "isOperationalState"),
    ("OnCallDutyPolicySchedule", "timezone"),
    ("Runbook", "steps"),
    ("ScheduledMaintenanceState", "isEndedState"),
    ("ScheduledMaintenanceState", "isOngoingState"),
    ("ScheduledMaintenanceState", "isResolvedState"),
    ("ScheduledMaintenanceState", "isScheduledState"),
    ("SecurityPlaybook", "detectionSource"),
    ("SecurityPlaybook", "isEnabled"),
    ("SecurityPlaybook", "trigger"),
    ("Service", "metricCardinalityBudget"),
    ("Service", "metricDownsamplingRetentionDays"),
    ("ServiceLevelObjective", "atRiskThresholdPercentage"),
    ("ServiceLevelObjective", "sliType"),
    ("ServiceLevelObjective", "targetPercentage"),
    ("StatusPage", "ipWhitelist"),
];

/// What a relation sorts by since Node's server.
const SORTED_BY_SINCE: [(&str, &str, &[&str]); 1] = [
    // Whoever reads an incident may read its episode's number, as they could an alert episode's.
    (
        "Incident",
        "incidentEpisode",
        &["episodeNumber", "episodeNumberWithPrefix"],
    ),
];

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

/// The creates that Node asked for a name, which OneUptime gives when nobody does.
const CREATES_WITHOUT_A_NAME: [&str; 2] = ["create_host", "create_security_case_evidence"];

fn is_kept_secret(table: &str, column: &str) -> bool {
    let column = find_pg_table(table).and_then(|table| table.find_column(column));
    column.is_some_and(PgColumnDescriptor::is_kept_secret)
}

/// The fields `table` has gained since Node's server.
fn new_fields(node: &Value, table: &str) -> Vec<&'static str> {
    let known = node["columns"][table].as_array();
    let fields = find_pg_table(table).map_or(&[][..], |table| table.field_order());
    let is_new = |name: &str| known.is_some_and(|known| !known.iter().any(|each| each == name));
    fields.iter().copied().filter(|name| is_new(name)).collect()
}

/// What a tool says of its `select`, "Omit for all but description, customFields.", without the
/// fields that are new.
fn without(words: &str, is_new: impl Fn(&str) -> bool) -> String {
    let named = words.strip_prefix("Omit for all but ");
    let Some(named) = named.and_then(|named| named.strip_suffix('.')) else {
        return words.to_owned();
    };
    let known: Vec<&str> = named.split(", ").filter(|name| !is_new(name)).collect();
    match known.is_empty() {
        true => "Omit for all.".to_owned(),
        false => format!("Omit for all but {}.", known.join(", ")),
    }
}

/// A tool of `table` as the server lists it, without the fields its record has gained since
/// Node's, and without saying that a read leaves its secrets out: Node's answered them.
fn as_node_knew_it(mut tool: Value, table: &str, new_fields: &[&str]) -> Value {
    let schema = &mut tool["inputSchema"];
    let fields = schema.get_mut("properties").and_then(Value::as_object_mut);
    if let Some(fields) = fields {
        fields.retain(|name, _| !new_fields.contains(&name.as_str()));
        if let Some(Value::String(words)) = fields
            .get_mut("select")
            .and_then(|select| select.get_mut("description"))
        {
            *words = without(words, |name| {
                new_fields.contains(&name) || is_kept_secret(table, name)
            });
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

#[test]
fn every_tool_is_described_as_node_described_it() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let node = node()?;
    let mut differences = Vec::new();
    for wanted in node["tools"].as_array().ok_or("tools")? {
        let name = wanted["name"].as_str().ok_or("name")?;
        if TOOLS_NOBODY_MAY_USE.contains(&name) {
            continue;
        }
        let mut wanted = wanted.clone();
        for (_, since) in ASKED_FOR_SINCE.iter().filter(|(tool, _)| *tool == name) {
            let tool = catalog.find_tool(name).ok_or(name)?.to_mcp_wire_json();
            for argument in *since {
                wanted["inputSchema"]["properties"][*argument] =
                    tool["inputSchema"]["properties"][*argument].clone();
            }
        }
        if name.ends_with("_service") {
            // Nobody may write the language of a service.
            let fields = wanted["inputSchema"]["properties"].as_object_mut();
            fields.map(|fields| fields.remove("serviceLanguage"));
        }
        if CREATES_WITHOUT_A_NAME.contains(&name) {
            // Only a field that a create cannot leave out says what it means.
            let schema = &mut wanted["inputSchema"];
            let required = schema["required"].as_array_mut().ok_or("required")?;
            required.retain(|field| field != "name");
            let field = schema["properties"]["name"].as_object_mut();
            field.ok_or("name")?.remove("description");
        }
        let tool = catalog.find_tool(name).ok_or(name)?;
        let table = tool.table_name.as_deref().unwrap_or_default();
        let tool = as_node_knew_it(tool.to_mcp_wire_json(), table, &new_fields(&node, table));
        if REWORDED_TOOL_DESCRIPTIONS.contains(&name) {
            let here_desc = tool["description"].as_str().unwrap_or_default();
            assert!(!here_desc.trim().is_empty(), "{name}: empty description");
            wanted["description"] = tool["description"].clone();
        }
        if let (Some(here_props), Some(wanted_props)) = (
            tool["inputSchema"]["properties"].as_object(),
            wanted["inputSchema"]["properties"].as_object_mut(),
        ) {
            for (_, field) in REWORDED_FIELD_DESCRIPTIONS
                .iter()
                .filter(|(t, _)| *t == table)
            {
                if let (Some(here_desc), Some(wanted_field)) = (
                    here_props
                        .get(*field)
                        .and_then(|prop| prop.get("description")),
                    wanted_props.get_mut(*field).and_then(Value::as_object_mut),
                ) {
                    if wanted_field.contains_key("description") {
                        assert!(
                            here_desc.as_str().is_some_and(|s| !s.trim().is_empty()),
                            "{name}.{field}: empty description"
                        );
                        wanted_field.insert("description".to_owned(), here_desc.clone());
                    }
                }
            }
        }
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
    }
    Ok(())
}

/// What the server answers a caller without credentials that asks one of the tools which help an
/// agent find its way. A refusal is written as Node's are in the fixture.
async fn asked(app: &Router, tool: &str, arguments: Value) -> Result<Value, AnyError> {
    let (_, body) = rpc(app, call(1, tool, arguments), None).await?;
    let result = &body["result"];
    let answer = result["structuredContent"].clone();
    Ok(match result["isError"] == true {
        true => json!({ "__thrown": answer["error"] }),
        false => answer,
    })
}

/// A resource as Node told of it, without the tools nobody may use. `described` is what Node said
/// of each resource, by its table.
fn as_offered_here(mut resource: Value, table: &str, described: &Value) -> Value {
    let is_offered = |does: &str| {
        let tool = described[table]["tools"][does].as_str();
        !tool.is_some_and(|tool| TOOLS_NOBODY_MAY_USE.contains(&tool))
    };
    for operations in ["operations", "availableOperations"] {
        if let Some(operations) = resource.get_mut(operations).and_then(Value::as_array_mut) {
            operations.retain(|does| does.as_str().is_some_and(is_offered));
        }
    }
    if let Some(tools) = resource.get_mut("tools").and_then(Value::as_object_mut) {
        tools.retain(|does, _| is_offered(does));
    }
    resource
}

/// [`as_offered_here`] for every resource of a list.
fn list_as_offered_here(mut list: Value, described: &Value) -> Value {
    let resources = list.get_mut("resources").and_then(Value::as_array_mut);
    for resource in resources.into_iter().flatten() {
        let table = resource["name"].as_str().unwrap_or_default().to_owned();
        *resource = as_offered_here(resource.take(), &table, described);
    }
    list
}

#[tokio::test]
async fn help_says_what_node_said_and_names_tools_that_exist() -> TestResult {
    let (state, _) = state();
    let app = build_router(state.clone());
    let node = node()?;
    let is_name = |c: char| c.is_ascii_lowercase() || c == '_';
    for (topic, wanted) in node["help"].as_object().ok_or("help")? {
        let answer = asked(&app, "oneuptime_help", json!({ "topic": topic })).await?;
        let wanted = match topic.as_str() {
            "resources" => {
                let data = list_as_offered_here(wanted["data"].clone(), &node["describe"]);
                json!({ "success": true, "topic": topic, "data": data })
            }
            _ => wanted.clone(),
        };
        assert_eq!(answer, wanted, "{topic}");
        let said = answer.to_string();
        for word in said
            .split(|c| !is_name(c))
            .filter(|word| word.contains('_'))
        {
            // Words of the examples' own, and the ends of a family of names.
            let is_example = ["_type", "error_logs", "slow_requests"].contains(&word);
            let is_family = word.ends_with('_');
            assert!(
                is_example || is_family || state.catalog.find_tool(word).is_some(),
                "{topic}: {word}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn resources_are_found_and_listed_as_node_did() -> TestResult {
    let app = build_router(state().0);
    let node = node()?;
    for each in node["list"].as_array().ok_or("list")? {
        let answer = asked(&app, "oneuptime_list_resources", each["args"].clone()).await?;
        let wanted = list_as_offered_here(each["answer"].clone(), &node["describe"]);
        assert_eq!(answer, wanted, "{}", each["args"]);
    }
    Ok(())
}

/// What Node told of `table`, as this server tells it: nobody sorts by a secret, a read leaves it
/// out unless it is named, nobody reads or writes the language of a service, and no list of
/// records is compared with one value.
fn described_here(mut wanted: Value, table: &str) -> Value {
    let of_a_list = wanted.pointer_mut("/operatorsByType/Entity Array");
    if let Some(operators) = of_a_list.and_then(Value::as_array_mut) {
        operators.retain(|operator| operator != "EqualTo");
    }
    if let Some(fields) = wanted.get_mut("fields").and_then(Value::as_object_mut) {
        for (name, field) in fields.iter_mut() {
            let Some(field) = field
                .as_object_mut()
                .filter(|_| is_kept_secret(table, name))
            else {
                continue;
            };
            field.remove("sort");
            if !field.contains_key("writeOnly") {
                field.insert("secret".to_owned(), json!(true));
            }
        }
        if table == "Service" {
            fields.remove("serviceLanguage");
        }
    }
    if let Some(Value::String(words)) = wanted.pointer_mut("/usage/select") {
        *words = words.replace(
            "those marked large, which",
            "those marked large or secret, which",
        );
    }
    wanted
}

#[tokio::test]
async fn every_resource_is_described_as_node_described_it() -> TestResult {
    let app = build_router(state().0);
    let node = node()?;
    let described = &node["describe"];
    let mut differences = Vec::new();
    for (table, wanted) in described.as_object().ok_or("describe")? {
        let answer = asked(
            &app,
            "oneuptime_describe_resource",
            json!({ "resource": table }),
        )
        .await?;
        let wanted = as_offered_here(described_here(wanted.clone(), table), table, described);
        let fields = |of: &Value| of["fields"].as_object().cloned().unwrap_or_default();
        let (mut here, mut there) = (fields(&answer), fields(&wanted));
        for name in new_fields(&node, table) {
            here.remove(name);
        }
        for (_, relation, since) in SORTED_BY_SINCE.iter().filter(|(t, _, _)| *t == table) {
            let sort_by = here
                .get_mut(*relation)
                .and_then(|field| field.get_mut("sortBy"))
                .and_then(Value::as_array_mut)
                .ok_or(*relation)?;
            let all = sort_by.len();
            sort_by.retain(|name| !since.iter().any(|since| name == since));
            assert_eq!(
                sort_by.len() + since.len(),
                all,
                "SORTED_BY_SINCE stale entry: {table}.{relation}"
            );
        }
        for (_, field) in REWORDED_FIELD_DESCRIPTIONS
            .iter()
            .filter(|(t, _)| *t == table)
        {
            if let (Some(here_desc), Some(there_field)) = (
                here.get(*field).and_then(|prop| prop.get("description")),
                there.get_mut(*field).and_then(Value::as_object_mut),
            ) {
                assert!(
                    here_desc.as_str().is_some_and(|s| !s.trim().is_empty()),
                    "{table}.{field}: empty description"
                );
                assert_ne!(
                    there_field.get("description"),
                    Some(here_desc),
                    "REWORDED_FIELD_DESCRIPTIONS stale entry: {table}.{field}"
                );
                there_field.insert("description".to_owned(), here_desc.clone());
            }
        }
        for field in here
            .keys()
            .chain(there.keys().filter(|name| !here.contains_key(*name)))
        {
            if here.get(field) != there.get(field) {
                differences.push(format!(
                    "{table}.{field}\n  here {:?}\n  Node {:?}",
                    here.get(field),
                    there.get(field)
                ));
            }
        }
        let mut parts = answer.as_object().cloned().unwrap_or_default();
        // A type of field that only new ones have is as new as they are.
        if let Some(types) = parts
            .get_mut("operatorsByType")
            .and_then(Value::as_object_mut)
        {
            types.retain(|name, _| {
                wanted["operatorsByType"].get(name).is_some()
                    || here.values().any(|field| field["type"] == *name)
            });
        }
        for (part, told) in parts.iter().filter(|(part, _)| *part != "fields") {
            if *told != wanted[part] {
                differences.push(format!(
                    "{table} {part}\n  here {told}\n  Node {}",
                    wanted[part]
                ));
            }
        }
        assert_eq!(
            parts.len(),
            wanted.as_object().map_or(0, Map::len),
            "{table}"
        );
    }
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
    // A resource is found by any of its names and by its tools', and one unknown is refused.
    for (name, wanted) in node["describeBy"].as_object().ok_or("describeBy")? {
        let named: Value = serde_json::from_str(name)?;
        let answer = asked(
            &app,
            "oneuptime_describe_resource",
            json!({ "resource": named }),
        )
        .await?;
        assert_eq!(answer["resource"], wanted["resource"], "{name}");
        assert_eq!(answer["__thrown"], wanted["__thrown"], "{name}");
    }
    // The first releases with this server took a resource's table as `tableName`.
    let by_table = json!({ "tableName": "Incident" });
    let answer = asked(&app, "oneuptime_describe_resource", by_table).await?;
    assert_eq!(answer["resource"], "Incident");
    let by_first_name = json!({ "resource": "list_maintenance_events" });
    let answer = asked(&app, "oneuptime_describe_resource", by_first_name).await?;
    assert_eq!(answer["tools"]["list"], "list_scheduled_maintenance_events");
    Ok(())
}
