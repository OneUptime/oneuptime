//! Ask AI's Data Security actions as MCP tools (Node's `DataSecurityTools.ts`, #10378, #10889):
//! what a person does in Data Security, one call each, rather than one record at a time - Scrub
//! It on a finding, Confirm or Not Sensitive, Accept Risk, Not an Issue, Reopen or Assign on an
//! issue, a store's owners, a rule drafted from a sentence and saved, a response action on a
//! store, Fix with AI, Approve or Dismiss on what OneUptime AI proposes - and the two reads
//! beside them: a rule's draft with the stores it matches today, and OneUptime AI's proposals,
//! the data types it found among them.
//!
//! They build nothing here. Each call is sent to `POST /api/data-security-actions/run` as the
//! caller, which runs Ask AI's own tool for it - the same prepare, the same checks, the very
//! server code each button calls, as the person - so an agent and Ask AI act alike, and cannot
//! drift.

use serde_json::{json, Map, Value};

use crate::api_client::McpApiClient;
use crate::catalog::{
    McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure, ToolAnnotations,
    ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;

/// The route that runs them (`/api` + `DATA_SECURITY_ACTION_RUN_ROUTE`).
pub const DATA_SECURITY_ACTION_RUN_PATH: &str = "/api/data-security-actions/run";

/// The sentence each change ends with: who it acts as.
const AS_THE_PERSON: &str =
    "Acts as the person signed in (OAuth), with their permissions; an API key cannot.";

/// The sentence each action that asks in every mode carries.
const ASKS_A_PERSON: &str = "OneUptime asks a person first, in every mode: it is refused here, with the page in OneUptime where they do it.";

/// Which kind of rule a saved draft's field belongs to.
const RESIDENCY_ONLY: &str = "Residency rules only.";
const OWNER_OR_LABEL_ONLY: &str = "Owner and label rules only.";

/// All eight Data Security response actions (`ALL_DATA_SECURITY_RESPONSE_ACTIONS`).
const ALL_DATA_SECURITY_RESPONSE_ACTIONS: [&str; 8] = [
    "Block public access",
    "Revoke sharing",
    "Turn on versioning",
    "Turn on soft delete",
    "Turn off object ACLs",
    "Turn on uniform access",
    "Require secure transfer",
    "Turn on point-in-time recovery",
];

/// The ten Data Security tools this server runs, by name.
pub const DATA_SECURITY_TOOL_NAMES: [&str; 10] = [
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

/// The two read-only Data Security tools.
pub const DATA_SECURITY_READ_TOOL_NAMES: [&str; 2] =
    ["query_data_security_proposals", "draft_data_security_rule"];

/// The eight mutating Data Security tools.
pub const DATA_SECURITY_WRITE_TOOL_NAMES: [&str; 8] = [
    "scrub_data_security_finding",
    "judge_data_security_finding",
    "change_data_security_issue",
    "set_data_store_owners",
    "save_data_security_rule",
    "respond_on_data_store",
    "fix_data_security_issue_with_ai",
    "decide_data_security_proposal",
];

/// `getDataSecurityActionApiKeyRefusal`: each write acts as the signed-in person, never an API key.
pub fn data_security_api_key_refusal(action: &str) -> String {
    format!("{action} acts as the person signed in to OneUptime, as Data Security's buttons do: what it changes is changed with their permissions, and its record says they did it. A project API key is not a person, so it cannot change Data Security. Connect this MCP client by signing in to OneUptime (OAuth) to use it.")
}

struct DataSecurityTool {
    name: &'static str,
    title: &'static str,
    description: String,
    input_schema: Value,
    read_only: bool,
    reaches_outside: bool,
}

fn array_of_strings(description: &str) -> Value {
    json!({
        "type": "array",
        "items": { "type": "string" },
        "description": description,
    })
}

fn definitions() -> Vec<DataSecurityTool> {
    vec![
        DataSecurityTool {
            name: "query_data_security_proposals",
            title: "Query Data Security Proposals",
            description: "What OneUptime AI proposes in Data Security, waiting for a person: each proposal's kind, title, risk and the issue or store it is about, riskiest first. which=\"data-types\" lists the data types OneUptime AI found that scans do not look for yet: each one's name, category and sensitivity, how it was proven, the stores and fields it is in (never a value), and how many more are still being checked. Read-only.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "which": {
                        "type": "string",
                        "enum": ["waiting", "data-types"],
                        "description": "Default \"waiting\".",
                    },
                    "dataSecurityIssueId": {
                        "type": "string",
                        "description": "Only the proposals of this issue.",
                    },
                    "limit": {
                        "type": "number",
                        "description": "Maximum proposals to list (default 10, max 25).",
                    },
                },
                "additionalProperties": false,
            }),
            read_only: true,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "draft_data_security_rule",
            title: "Draft Data Security Rule",
            description: "Draft a residency, owner or label rule from a sentence, such as \"EU personal data must stay in the EU\" or \"the payments team owns every store named payments-\": OneUptime AI drafts the kind the sentence asks for, and the answer names the stores it matches today and, for a residency rule, those that break it. Saves nothing; uses OneUptime AI. Read-only.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "sentence": {
                        "type": "string",
                        "description": "The rule, in the person's own words.",
                    },
                },
                "required": ["sentence"],
                "additionalProperties": false,
            }),
            read_only: true,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "scrub_data_security_finding",
            title: "Scrub Data Security Finding",
            description: format!("Scrub It on a telemetry finding: a narrow scrub rule, proven on the records it was found in, that hides its data type at that place as new data arrives. When a monitor, dashboard, saved view, recording rule, SLO or Security Events reads what it hides, {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreFindingId": { "type": "string" },
                },
                "required": ["dataStoreFindingId"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "judge_data_security_finding",
            title: "Judge Data Security Finding",
            description: format!("Confirm a finding (\"confirm\": it counts for certain) or mark it not sensitive (\"not-sensitive\", with reason). Not Sensitive, and Confirm in a project that pages someone for a Critical issue: {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreFindingId": { "type": "string" },
                    "decision": {
                        "type": "string",
                        "enum": ["confirm", "not-sensitive"],
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why it is not sensitive, in the person's words.",
                    },
                    "alsoSimilar": {
                        "type": "boolean",
                        "description": "Also decide the findings like it the same way.",
                    },
                },
                "required": ["dataStoreFindingId", "decision"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "change_data_security_issue",
            title: "Change Data Security Issue",
            description: format!("Change an issue: \"reopen\" (it counts again), \"assign\", \"unassign\", \"accept-risk\" or \"not-an-issue\". Accept Risk and Not an Issue stop an issue counting: {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataSecurityIssueId": { "type": "string" },
                    "change": {
                        "type": "string",
                        "enum": ["accept-risk", "not-an-issue", "reopen", "assign", "unassign"],
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why, in the person's words (accept-risk, not-an-issue).",
                    },
                    "acceptedUntil": {
                        "type": "string",
                        "description": "For accept-risk: YYYY-MM-DD, at most a year away.",
                    },
                    "assignee": {
                        "type": "string",
                        "description": "For assign: a member by name or email, or a team by name.",
                    },
                },
                "required": ["dataSecurityIssueId", "change"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "set_data_store_owners",
            title: "Set Data Store Owners",
            description: format!("Add or remove a store's owners: members by name or email, teams by name. Owners are emailed each new issue on the store. {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreId": { "type": "string" },
                    "add": { "type": "array", "items": { "type": "string" } },
                    "remove": { "type": "array", "items": { "type": "string" } },
                },
                "required": ["dataStoreId"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "save_data_security_rule",
            title: "Save Data Security Rule",
            description: format!("Save a rule draft_data_security_rule drafted: pass the draft's fields unchanged. A person sees what their words became, and the stores it matches, before it is saved: {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["residency", "owner", "label"] },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "dataCategories": array_of_strings(RESIDENCY_ONLY),
                    "subjectCountries": array_of_strings(RESIDENCY_ONLY),
                    "allowedRegions": array_of_strings(RESIDENCY_ONLY),
                    "nameRegexPattern": { "type": "string", "description": OWNER_OR_LABEL_ONLY },
                    "descriptionRegexPattern": { "type": "string", "description": OWNER_OR_LABEL_ONLY },
                    "cloudTagPattern": { "type": "string", "description": OWNER_OR_LABEL_ONLY },
                    "matchLabels": array_of_strings(OWNER_OR_LABEL_ONLY),
                    "owners": array_of_strings("Owner rules only."),
                    "labelsToAdd": array_of_strings("Label rules only."),
                },
                "required": ["kind", "name"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
        DataSecurityTool {
            name: "respond_on_data_store",
            title: "Respond On Data Store",
            description: format!("A response action on a store, such as \"Block public access\", through its cloud connection: it changes the store's settings in its cloud, and can stop what reads it working. {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreId": { "type": "string" },
                    "action": {
                        "type": "string",
                        "enum": ALL_DATA_SECURITY_RESPONSE_ACTIONS,
                    },
                    "dataSecurityIssueId": {
                        "type": "string",
                        "description": "The store's issue it is run from, if any.",
                    },
                },
                "required": ["dataStoreId", "action"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: true,
        },
        DataSecurityTool {
            name: "fix_data_security_issue_with_ai",
            title: "Fix Data Security Issue With AI",
            description: format!("Fix with AI on an issue: OneUptime AI opens a pull request that fixes it, for someone to review and merge - nothing is merged or deployed - in a repository the person may change in Code; a service's or RUM application's telemetry leak gets one pull request for all its leaks. A fix on its way is not started twice. It uses OneUptime AI credits. {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataSecurityIssueId": { "type": "string" },
                    "codeRepositoryId": {
                        "type": "string",
                        "description": "The repository, when the first answer asked to choose one.",
                    },
                },
                "required": ["dataSecurityIssueId"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: true,
        },
        DataSecurityTool {
            name: "decide_data_security_proposal",
            title: "Decide Data Security Proposal",
            description: format!("Approve or dismiss one of OneUptime AI's proposals. A person decides what OneUptime AI proposes: {ASKS_A_PERSON} {AS_THE_PERSON}"),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataSecurityAiProposalId": { "type": "string" },
                    "decision": { "type": "string", "enum": ["approve", "dismiss"] },
                    "reason": {
                        "type": "string",
                        "description": "For dismiss: why, in the person's words.",
                    },
                },
                "required": ["dataSecurityAiProposalId", "decision"],
                "additionalProperties": false,
            }),
            read_only: false,
            reaches_outside: false,
        },
    ]
}

/// Whether this module runs the tool `name`.
pub fn is_data_security_tool(name: &str) -> bool {
    DATA_SECURITY_TOOL_NAMES.contains(&name)
}

/// Whether `name` is one of the eight mutating Data Security tools.
pub fn is_mutating_data_security_tool(name: &str) -> bool {
    DATA_SECURITY_WRITE_TOOL_NAMES.contains(&name)
}

/// Whether a call deletes something, refused under `MCP_ALLOW_DESTRUCTIVE=false`
/// (`DataSecurityTools.isDeletingCall`): removing a store's owners.
pub fn is_deleting_call(name: &str, arguments: &Map<String, Value>) -> bool {
    name == "set_data_store_owners"
        && arguments
            .get("remove")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
}

/// The ten Data Security tool descriptors (`generateWorkflowTools`).
pub fn data_security_tool_descriptors() -> Vec<McpToolDescriptor> {
    definitions()
        .into_iter()
        .map(|tool| McpToolDescriptor {
            name: tool.name.to_owned(),
            description: tool.description,
            input_schema: tool.input_schema,
            annotations: ToolAnnotations {
                title: tool.title.to_owned(),
                read_only_hint: tool.read_only,
                destructive_hint: !tool.read_only,
                idempotent_hint: false,
                open_world_hint: tool.reaches_outside,
            },
            access: if tool.read_only {
                McpToolAccess::Read
            } else {
                McpToolAccess::Write
            },
            operation: McpOperation::Custom,
            table_name: None,
            crud_api_path: None,
            required_permissions: Vec::new(),
            readable_columns: Vec::new(),
            is_analytics: false,
        })
        .collect()
}

/// Runs the tool `name`, or answers `None` when it is not this module's.
pub async fn run_data_security_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    if !is_data_security_tool(name) {
        return None;
    }
    Some(handle_data_security_tool(api, ctx, name, arguments).await)
}

/// What the tool answers for what the route ran (`handleDataSecurityTool`).
fn data_security_answer(name: &str, result: &Value) -> Value {
    let mut answer = Map::new();
    answer.insert("success".to_owned(), json!(true));
    answer.insert("operation".to_owned(), json!(name));
    if let Some(title) = result.get("title").and_then(Value::as_str) {
        answer.insert("done".to_owned(), json!(title));
    }
    let array_field = |key: &str| match result.get(key) {
        Some(Value::Array(items)) => Value::Array(items.clone()),
        _ => json!([]),
    };
    answer.insert("details".to_owned(), array_field("details"));
    answer.insert("changes".to_owned(), array_field("changes"));
    answer.insert("stopsWorking".to_owned(), array_field("stopsWorking"));
    answer.insert("costs".to_owned(), array_field("costs"));
    answer.insert(
        "message".to_owned(),
        json!(result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Done.")),
    );
    if let Some(record) = result.get("record").filter(|record| is_truthy(record)) {
        answer.insert("record".to_owned(), record.clone());
    }
    Value::Object(answer)
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

async fn handle_data_security_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    if is_mutating_data_security_tool(name) && !ctx.is_oauth {
        return Err(data_security_api_key_refusal(name).into());
    }
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| {
        format!(
            "The '{name}' tool cannot run on this server: it has no API to run Data Security actions through. Nothing was done."
        )
    })?;
    let response = api
        .post_json(
            DATA_SECURITY_ACTION_RUN_PATH,
            json!({ "action": name, "arguments": arguments }),
            &headers,
        )
        .await?;
    if !response.is_success() {
        return Err(McpToolFailure::from_api(
            format!(
                "API request failed: {} - {}",
                response.status,
                response.error_message()
            ),
            response.status,
            response.body,
        ));
    }
    let result = match &response.body {
        Value::Object(_) => response.body.clone(),
        _ => json!({}),
    };
    Ok(data_security_answer(name, &result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_done_is_said_in_the_cards_words() {
        let answer = data_security_answer(
            "change_data_security_issue",
            &json!({
                "action": "change_data_security_issue",
                "title": "Reopen \"Public S3 bucket\" on \"billing\"",
                "details": [],
                "changes": ["The issue is Open again and counts in Data Security."],
                "stopsWorking": [],
                "costs": [],
                "message": "Reopened the issue.",
                "record": { "type": "DataSecurityIssueView", "params": { "dataSecurityIssueId": "i1" } },
            }),
        );
        assert_eq!(
            answer,
            json!({
                "success": true,
                "operation": "change_data_security_issue",
                "done": "Reopen \"Public S3 bucket\" on \"billing\"",
                "details": [],
                "changes": ["The issue is Open again and counts in Data Security."],
                "stopsWorking": [],
                "costs": [],
                "message": "Reopened the issue.",
                "record": { "type": "DataSecurityIssueView", "params": { "dataSecurityIssueId": "i1" } },
            })
        );
        assert_eq!(
            data_security_answer("query_data_security_proposals", &json!({})),
            json!({
                "success": true,
                "operation": "query_data_security_proposals",
                "details": [],
                "changes": [],
                "stopsWorking": [],
                "costs": [],
                "message": "Done.",
            })
        );
    }

    #[test]
    fn the_ten_tools_match_node_annotations_and_schemas() {
        let tools = data_security_tool_descriptors();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, DATA_SECURITY_TOOL_NAMES);

        let reads: Vec<&str> = tools
            .iter()
            .filter(|t| t.annotations.read_only_hint)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(reads, DATA_SECURITY_READ_TOOL_NAMES);

        let writes: Vec<&str> = tools
            .iter()
            .filter(|t| !t.annotations.read_only_hint)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(writes, DATA_SECURITY_WRITE_TOOL_NAMES);

        let open_world: Vec<&str> = tools
            .iter()
            .filter(|t| t.annotations.open_world_hint)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(
            open_world,
            ["respond_on_data_store", "fix_data_security_issue_with_ai"]
        );

        for tool in &tools {
            assert_eq!(tool.input_schema["additionalProperties"], json!(false));
            if tool.annotations.read_only_hint {
                assert_eq!(tool.access, McpToolAccess::Read, "{}", tool.name);
                assert!(!tool.annotations.destructive_hint, "{}", tool.name);
                assert!(tool.description.ends_with("Read-only."), "{}", tool.name);
            } else {
                assert_eq!(tool.access, McpToolAccess::Write, "{}", tool.name);
                assert!(tool.annotations.destructive_hint, "{}", tool.name);
                assert!(tool.description.ends_with(AS_THE_PERSON), "{}", tool.name);
            }
        }
    }

    #[test]
    fn removing_owners_is_a_deleting_call() {
        let remove = Map::from_iter([
            ("dataStoreId".to_owned(), json!("s1")),
            ("remove".to_owned(), json!(["alice@example.com"])),
        ]);
        assert!(is_deleting_call("set_data_store_owners", &remove));

        let add_only = Map::from_iter([
            ("dataStoreId".to_owned(), json!("s1")),
            ("add".to_owned(), json!(["alice@example.com"])),
            ("remove".to_owned(), json!([])),
        ]);
        assert!(!is_deleting_call("set_data_store_owners", &add_only));
        assert!(!is_deleting_call("change_data_security_issue", &remove));
    }
}
