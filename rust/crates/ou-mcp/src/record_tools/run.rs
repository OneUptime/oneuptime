//! Runs a record tool (Node's `OneUptimeApiService.executeOperation`): one request to the
//! table's own route of the API, made as the caller, so that a tool reads and writes what the
//! dashboard does and is held to the same checks. What the route would not take is refused
//! before it is sent, in words that say how to write it.

use super::select::select_of;
use crate::api_calls::{accepted, read_with_select_retry};
use crate::api_client::McpApiClient;
use crate::catalog::{
    extract_owners_on_create, extract_written, not_run_message, tool_name_form, McpOperation,
    McpToolDescriptor, McpToolFailure,
};
use crate::tool_answers::{
    count_answer, create_answer, list_answer, warned, with_plain_dates, Kind,
};
use crate::tool_inputs::{filter_problem, is_truthy, normalize_values};
use ou_db_pg::kept_from_read_only_refusal;
use ou_schema_ir::{api_singular_name, PgTableDescriptor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a record tool was asked for, checked and not sent yet.
#[derive(Debug)]
pub(crate) struct RecordRequest {
    table: &'static PgTableDescriptor,
    operation: McpOperation,
    /// The record the call names, for a tool that works on one.
    id: String,
    path: String,
    body: Map<String, Value>,
}

impl RecordRequest {
    /// What `tool`, a tool of `table`, sends for these arguments of a caller who `can_write`, or
    /// may only read, or why it sends nothing.
    pub(crate) fn of(
        tool: &McpToolDescriptor,
        table: &'static PgTableDescriptor,
        arguments: &Map<String, Value>,
        can_write: bool,
    ) -> Result<Self, McpToolFailure> {
        let operation = tool.operation;
        let route = table
            .crud_api_path
            .ok_or_else(|| not_run_message(&tool.name))?;
        let type_of = |field: &str| type_of_field(table, field);
        if matches!(operation, McpOperation::List | McpOperation::Count) {
            if let Some(problem) = filter_problem(arguments.get("query"), type_of) {
                return Err(problem.into());
            }
        }
        let written = extract_written(table.table_name, operation, arguments);
        let id = id_of(operation, arguments)?;
        let mut body = Map::new();
        let path = match operation {
            McpOperation::Create => {
                let owners = extract_owners_on_create(table.table_name, arguments)?;
                if written.is_empty() && owners.is_empty() {
                    return Err(names_no_field("create"));
                }
                body.insert("data".into(), normalize_values(written, type_of)?.into());
                if !owners.is_empty() {
                    body.insert("miscDataProps".into(), owners.into());
                }
                format!("/api{route}")
            }
            McpOperation::Update => {
                if written.is_empty() {
                    return Err(names_no_field("update"));
                }
                body.insert("data".into(), normalize_values(written, type_of)?.into());
                format!("/api{route}/{id}")
            }
            McpOperation::Delete => format!("/api{route}/{id}"),
            McpOperation::Read => {
                read_only_what_may_be_read(&mut body, table, arguments, can_write)?;
                format!("/api{route}/{id}/get-item")
            }
            McpOperation::List => {
                body.insert("query".into(), query_of(arguments, type_of)?);
                read_only_what_may_be_read(&mut body, table, arguments, can_write)?;
                for argument in ["skip", "limit", "sort"] {
                    if let Some(asked) = arguments.get(argument) {
                        body.insert(argument.into(), asked.clone());
                    }
                }
                format!("/api{route}/get-list")
            }
            McpOperation::Count => {
                body.insert("query".into(), query_of(arguments, type_of)?);
                format!("/api{route}/count")
            }
            McpOperation::Custom => return Err(not_run_message(&tool.name).into()),
        };
        Ok(Self {
            table,
            operation,
            id,
            path,
            body,
        })
    }

    /// Makes the request as the caller, whose credential `headers` are, a list sorted by the
    /// columns in the order of `sort_order`, and says what came of it (`formatToolResponse`).
    pub(crate) async fn send(
        self,
        api: &dyn McpApiClient,
        sort_order: &[String],
        headers: &[(String, String)],
    ) -> Result<Value, McpToolFailure> {
        let (one, many) = (self.table.singular_name, self.table.plural_name);
        let kind = Kind { one, many };
        let (path, id) = (self.path.as_str(), self.id);
        match self.operation {
            McpOperation::Create => {
                let made = api.post_record(path, self.body.into(), headers).await?;
                let answer = create_answer(kind, accepted(made.answer)?, &made.left_out);
                Ok(warned(answer, made.warning.as_deref()))
            }
            McpOperation::Read => {
                let record = read_with_select_retry(api, path, self.body, &[], headers).await?;
                Ok(json!({
                    "success": true,
                    "operation": "read",
                    "resourceType": one,
                    "resourceId": id,
                    "data": with_plain_dates(record),
                }))
            }
            McpOperation::List => {
                let asked = |argument: &str| self.body.get(argument).cloned();
                let (skip, limit) = (asked("skip"), asked("limit"));
                let page =
                    read_with_select_retry(api, path, self.body, sort_order, headers).await?;
                Ok(list_answer(kind, page, skip.as_ref(), limit.as_ref()))
            }
            McpOperation::Count => {
                let counted = accepted(api.post_json(path, self.body.into(), headers).await?)?;
                Ok(count_answer(kind, &counted))
            }
            McpOperation::Update => {
                let changed = api.put_record(path, self.body.into(), headers).await?;
                accepted(changed.answer)?;
                let get = tool_name_form(api_singular_name(self.table));
                let answer = json!({
                    "success": true,
                    "operation": "update",
                    "resourceType": one,
                    "resourceId": id,
                    "message": format!("Successfully updated {one} (ID: {id})."),
                    "note": format!("Use get_{get} with this id to see the updated record."),
                });
                Ok(warned(answer, changed.warning.as_deref()))
            }
            McpOperation::Delete => {
                accepted(api.delete_json(path, headers).await?)?;
                Ok(json!({
                    "success": true,
                    "operation": "delete",
                    "resourceType": one,
                    "resourceId": id,
                    "message": format!("Successfully deleted {one} (ID: {id})"),
                }))
            }
            McpOperation::Custom => Err(not_run_message(path).into()),
        }
    }
}

/// The type of a field of `table`, as its model gives it (`TableColumnType`).
fn type_of_field(table: &PgTableDescriptor, field: &str) -> Option<&'static str> {
    if let Some(column) = table.find_column(field) {
        return column.column_type;
    }
    let mut relations = table.relations().iter();
    let relation = relations.find(|relation| relation.property_name == field)?;
    Some(match relation.relation_type {
        "many-to-many" => "Entity Array",
        _ => "Entity",
    })
}

/// The ID a call names, as the path of its request holds it. It goes into an address, so only a
/// UUID does, also where the tool has no use for one.
fn id_of(
    operation: McpOperation,
    arguments: &Map<String, Value>,
) -> Result<String, McpToolFailure> {
    let Some(id) = arguments.get("id").filter(|id| is_truthy(id)) else {
        let operation = match operation {
            McpOperation::Read => "read",
            McpOperation::Update => "update",
            McpOperation::Delete => "delete",
            _ => return Ok(String::new()),
        };
        return Err(format!("ID is required for {operation} operation").into());
    };
    let text = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
    if text.len() != 36 || Uuid::try_parse(&text).is_err() {
        return Err(format!(
            "Invalid id '{text}': expected a UUID like \"550e8400-e29b-41d4-a716-446655440000\". Use the list tool to find valid IDs."
        )
        .into());
    }
    Ok(text)
}

fn names_no_field(operation: &str) -> McpToolFailure {
    format!("At least one data field is required for {operation} operation").into()
}

/// The records a list or a count is of.
fn query_of(
    arguments: &Map<String, Value>,
    type_of: impl Fn(&str) -> Option<&'static str>,
) -> Result<Value, McpToolFailure> {
    let query = arguments.get("query").and_then(Value::as_object);
    let query = normalize_values(query.cloned().unwrap_or_default(), type_of)?;
    Ok(Value::Object(query))
}

/// The fields a read answers. Of those the call does not say, or says and its caller may not
/// read, the API leaves the unreadable ones out instead of refusing the read (#12183). One it
/// keeps from whoever may only read is refused here where the call names it, for the agent to
/// know why, and what would change it.
fn read_only_what_may_be_read(
    body: &mut Map<String, Value>,
    table: &PgTableDescriptor,
    arguments: &Map<String, Value>,
    can_write: bool,
) -> Result<(), McpToolFailure> {
    let select = select_of(table, arguments.get("select"));
    if !can_write {
        let asked = select.iter().filter(|(_, asked)| is_truthy(asked));
        let mut columns = asked.filter_map(|(name, _)| table.find_column(name));
        if let Some(why) = columns.find_map(|column| kept_from_read_only_refusal(table, column)) {
            return Err(why.into());
        }
    }
    body.insert("select".into(), select.into());
    body.insert("readableColumnsOnly".into(), Value::Bool(true));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{McpCatalog, WritePolicy};
    use crate::record_tools::select::is_readable;
    use ou_schema_ir::find_pg_table;
    use std::collections::BTreeSet;

    type TestResult = Result<(), String>;

    const ID: &str = "550e8400-e29b-41d4-a716-446655440000";
    const TEAM: &str = "660e8400-e29b-41d4-a716-446655440000";

    /// The path and the body `tool` sends for `arguments`, or why it sends nothing.
    fn sent(tool: &str, arguments: Value) -> Result<(String, Value), String> {
        let catalog = McpCatalog::build_from_schema_ir();
        sent_by(catalog.find_tool(tool).ok_or("no such tool")?, arguments)
    }

    /// [`sent`], for a tool of a catalog that is built already.
    fn sent_by(tool: &McpToolDescriptor, arguments: Value) -> Result<(String, Value), String> {
        let table = tool.table_name.as_deref().and_then(find_pg_table);
        let arguments = arguments.as_object().ok_or("not an object")?;
        let request = RecordRequest::of(tool, table.ok_or("no table")?, arguments, true);
        let request = request.map_err(|failure| failure.message)?;
        Ok((request.path, request.body.into()))
    }

    #[test]
    fn a_create_sends_its_owners_beside_its_fields() -> TestResult {
        let owners = json!({ "ownerUsers": [ID.to_uppercase()], "ownerTeams": [TEAM] });
        let expected = json!({ "data": { "title": "Checkout is down" }, "miscDataProps": owners });
        // One ID named twice is one owner, and one owner may be named without a list.
        let beside = json!({
            "title": "Checkout is down",
            "ownerUsers": [ID.to_uppercase(), ID],
            "ownerTeams": TEAM,
        });
        for arguments in [beside.clone(), json!({ "data": beside })] {
            let (path, body) = sent("create_incident", arguments)?;
            assert_eq!(path, "/api/incident");
            assert_eq!(body, expected);
        }
        // A kind that takes no owners has a field of that name refused by its route.
        let label = json!({ "name": "Production", "ownerTeams": [TEAM] });
        let (_, body) = sent("create_label", label.clone())?;
        assert_eq!(body, json!({ "data": label }));

        let refused = sent(
            "create_alert",
            json!({ "title": "x", "ownerTeams": ["SRE"] }),
        );
        let refused = refused.err().ok_or("taken")?;
        assert!(
            refused.starts_with("Invalid ownerTeams entry 'SRE'"),
            "{refused}"
        );
        assert!(refused.contains("list_teams"), "{refused}");
        Ok(())
    }

    #[test]
    fn an_update_sends_its_fields_alone() -> TestResult {
        let expected = json!({ "data": {
            "name": "Production",
            "color": { "_type": "Color", "value": "#ff0000" },
        } });
        let fields = json!({ "name": "Production", "color": "#F00" });
        let mut beside = fields.clone();
        beside["id"] = json!(ID);
        for arguments in [beside, json!({ "id": ID, "data": fields })] {
            let (path, body) = sent("update_label", arguments)?;
            assert_eq!(path, format!("/api/label/{ID}"));
            assert_eq!(body, expected);
        }
        Ok(())
    }

    #[test]
    fn a_read_says_which_records_and_which_fields() -> TestResult {
        let page = json!({
            "query": { "createdAt": "2026-07-04", "name": "Production" },
            "select": ["name"],
            "sort": { "createdAt": "DESC" },
            "skip": 20,
            "limit": 5,
        });
        let since = json!({ "_type": "DateTime", "value": "2026-07-04T00:00:00.000Z" });
        let (path, body) = sent("list_labels", page.clone())?;
        assert_eq!(path, "/api/label/get-list");
        assert_eq!(
            body,
            json!({
                "query": { "createdAt": since, "name": "Production" },
                "select": { "name": true },
                "readableColumnsOnly": true,
                "sort": { "createdAt": "DESC" },
                "skip": 20,
                "limit": 5,
            })
        );
        // A count takes the filter alone, and a filter the API would not read is not sent.
        let (path, body) = sent("count_labels", page)?;
        assert_eq!(path, "/api/label/count");
        assert_eq!(
            body,
            json!({ "query": { "createdAt": since, "name": "Production" } })
        );
        let mongo = json!({ "query": { "name": { "$regex": "prod" } } });
        for tool in ["list_labels", "count_labels"] {
            let refused = sent(tool, mongo.clone()).err().ok_or("sent")?;
            assert!(
                refused.starts_with("Not a value or an operator"),
                "{refused}"
            );
        }

        let (path, body) = sent("get_incident", json!({ "id": ID }))?;
        assert_eq!(path, format!("/api/incident/{ID}/get-item"));
        assert_eq!(body["select"]["title"], json!(true));
        let state = json!({ "name": true, "isResolvedState": true });
        assert_eq!(body["select"]["currentIncidentState"], state);
        Ok(())
    }

    /// The secrets of records with tools that some caller may read.
    const READABLE_SECRETS: [(&str, &str); 8] = [
        ("DataProduct", "badgeToken"),
        ("Monitor", "incomingEmailSecretKey"),
        ("Monitor", "incomingRequestSecretKey"),
        ("Monitor", "serverMonitorSecretKey"),
        ("StatusPage", "embeddedOverallStatusToken"),
        ("StatusPage", "masterPassword"),
        ("Workflow", "incomingEmailSecretKey"),
        ("Workflow", "webhookSecretKey"),
    ];

    #[test]
    fn a_read_of_any_record_answers_a_secret_only_to_a_call_that_names_it() -> TestResult {
        let catalog = McpCatalog::build_from_schema_ir();
        let mut told = BTreeSet::new();
        for tool in catalog.list_tools(Some(&["all"]), WritePolicy::default()) {
            let table = tool.table_name.as_deref().and_then(find_pg_table);
            let is_read = matches!(tool.operation, McpOperation::Read | McpOperation::List);
            let Some(table) = table.filter(|_| is_read) else {
                continue;
            };
            let (_, unasked) = sent_by(tool, json!({ "id": ID }))?;
            let words = tool.input_schema["properties"]["select"]["description"].to_string();
            for column in table.columns().iter().filter(|each| each.is_kept_secret()) {
                let (called, secret) = (&tool.name, column.name);
                let asked = unasked["select"].get(secret);
                assert_eq!(asked, None, "{called} asks for {secret}");
                if is_readable(table, column) {
                    assert!(words.contains(secret), "{called} says only: {words}");
                    let (_, named) = sent_by(tool, json!({ "id": ID, "select": [secret] }))?;
                    assert_eq!(named["select"], json!({ secret: true }), "{called}");
                    told.insert((table.table_name, secret));
                }
            }
        }
        assert_eq!(told, BTreeSet::from(READABLE_SECRETS));
        Ok(())
    }

    #[test]
    fn a_call_without_its_record_or_a_field_sends_nothing() {
        let no_id = |id: &str| {
            format!("Invalid id '{id}': expected a UUID like \"550e8400-e29b-41d4-a716-446655440000\". Use the list tool to find valid IDs.")
        };
        for (tool, arguments, refusal) in [
            (
                "create_label",
                json!({}),
                "At least one data field is required for create operation".to_owned(),
            ),
            (
                "update_label",
                json!({ "id": ID, "data": {} }),
                "At least one data field is required for update operation".to_owned(),
            ),
            (
                "get_label",
                json!({ "id": "" }),
                "ID is required for read operation".to_owned(),
            ),
            (
                "update_label",
                json!({ "name": "Production" }),
                "ID is required for update operation".to_owned(),
            ),
            (
                "delete_label",
                json!({}),
                "ID is required for delete operation".to_owned(),
            ),
            ("get_label", json!({ "id": "INC-1" }), no_id("INC-1")),
            // An address in the place of an ID reaches no other route.
            (
                "delete_label",
                json!({ "id": "../project/get-list" }),
                no_id("../project/get-list"),
            ),
        ] {
            assert_eq!(sent(tool, arguments), Err(refusal), "{tool}");
        }
    }
}
