//! Expected values are what Node's steps and triggers do with the same
//! arguments, run against a database holding the same records.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::*;
use crate::components::{InMemoryBaseModelStore, NamedMembers};
use async_trait::async_trait;
use ou_db_pg::left_undone::tell;

const PROJECT: &str = "00000000-0000-0000-0000-0000000000a1";
const OTHER_PROJECT: &str = "00000000-0000-0000-0000-0000000000b2";

/// A run of a workflow in `project`, with the default permissions.
fn principal(project: &str) -> RunPrincipal {
    RunPrincipal {
        project_id: project.to_string(),
        workflow_id: "wf-1".to_string(),
        ..RunPrincipal::default()
    }
}

fn uid(n: u32) -> String {
    format!("00000000-0000-0000-0000-{n:012}")
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Labels a, b, a and c in the run's project, a in another project and a
/// private a; label `n` is described as "label n".
fn labels() -> InMemoryBaseModelStore {
    let store = InMemoryBaseModelStore::default();
    for (n, project, name, private) in [
        (1, PROJECT, "a", false),
        (2, PROJECT, "b", false),
        (3, PROJECT, "a", false),
        (4, OTHER_PROJECT, "a", false),
        (5, PROJECT, "a", true),
        (6, PROJECT, "c", false),
    ] {
        let fields = json!({ "name": name, "description": format!("label {n}") });
        store.seed_record("Label", project, &uid(n), object(fields), private);
    }
    store
}

/// A value as a step hands it on, with its type.
fn typed(kind: &str, value: &str) -> Value {
    json!({ "_type": kind, "value": value })
}

/// A record of the run's project as a step hands it on: the one the store holds, its project an
/// ID with its type.
fn handed_on(record: &Value) -> Value {
    let mut handed_on = record.clone();
    handed_on["projectId"] = typed("ObjectID", PROJECT);
    handed_on
}

/// A label as the store holds it.
fn label(n: u32, name: &str) -> Value {
    json!({
        "_id": uid(n),
        "projectId": PROJECT,
        "name": name,
        "description": format!("label {n}")
    })
}

/// What a component did: the port it took, its values and the reason,
/// or how it stopped the run.
fn summary(result: Result<ComponentRunOutcome, WorkflowError>) -> Value {
    match result {
        Ok(outcome) => json!({
            "port": outcome.execute_port,
            "values": outcome.return_values,
            "reason": outcome.execute_port_reason
        }),
        Err(WorkflowError::PrivateRecordRefused(message)) => json!({ "private": message }),
        Err(err) => json!({ "stopped": err.to_string() }),
    }
}

fn success(values: Value) -> Value {
    json!({ "port": "success", "values": values, "reason": null })
}

/// The Error output, with no values and the reason.
fn error_port(reason: &str) -> Value {
    json!({ "port": "error", "values": {}, "reason": reason })
}

fn stopped(message: &str) -> Value {
    json!({ "stopped": message })
}

/// The log of a failure Node's step reports with `options.onError`.
fn refused_log(message: &str) -> Vec<String> {
    vec![
        message.to_string(),
        ERROR_RUNNING_COMPONENT.to_string(),
        message.to_string(),
    ]
}

fn failed_log(reason: &str) -> Vec<String> {
    vec![ERROR_RUNNING_COMPONENT.to_string(), reason.to_string()]
}

/// Runs `{table}-{action}` in the run's project.
async fn run_on(
    store: &dyn BaseModelStore,
    table: &str,
    action: &str,
    args: Value,
) -> (Value, Vec<String>) {
    let mut logs = StepLog::default();
    let component_id = format!("{}-{action}", pascal_case_to_dashes(table));
    let result = run_base_model_component(
        &component_id,
        table,
        &object(args),
        store,
        &principal(PROJECT),
        &mut logs,
    )
    .await;
    (summary(result), logs.to_vec())
}

async fn run_label(store: &dyn BaseModelStore, action: &str, args: Value) -> (Value, Vec<String>) {
    run_on(store, "Label", action, args).await
}

/// The labels the store shows in the run's project and in the other.
async fn rows(store: &dyn BaseModelStore) -> Result<Vec<Value>, WorkflowError> {
    let mut rows = store
        .find_many("Label", &principal(PROJECT), &Map::new(), None, usize::MAX)
        .await?;
    rows.extend(
        store
            .find_many(
                "Label",
                &principal(OTHER_PROJECT),
                &Map::new(),
                None,
                usize::MAX,
            )
            .await?,
    );
    Ok(rows)
}

/// A store that fails whatever it is asked to do, but a delete when `deletes` says how many
/// records it takes, and a create when `created` counts them.
#[derive(Debug, Default)]
struct BrokenStore {
    deletes: Option<usize>,
    created: Option<AtomicU32>,
}

fn broken() -> WorkflowError {
    WorkflowError::Internal("the database is down".to_string())
}

#[async_trait]
impl BaseModelStore for BrokenStore {
    async fn is_private_record(&self, _: &str, _: &str) -> bool {
        false
    }

    async fn create_one(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let created = self.created.as_ref().ok_or_else(broken)?;
        let count = created.fetch_add(1, Relaxed) + 1;
        Ok(json!({ "_id": uid(count) }))
    }

    async fn resolve_project_member_user_ids(
        &self,
        _: &str,
        _: &[String],
        _: &[String],
    ) -> Result<NamedMembers, WorkflowError> {
        Err(broken())
    }

    async fn find_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: Option<&Map<String, Value>>,
        _: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        Err(broken())
    }

    async fn update_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        Err(broken())
    }

    async fn delete_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        self.deletes.ok_or_else(broken)
    }

    async fn count_kept_on_delete(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
    ) -> Result<u64, WorkflowError> {
        Err(broken())
    }
}

/// A store whose saves leave something undone beside the record they save.
#[derive(Debug)]
struct TellingStore(InMemoryBaseModelStore);

#[async_trait]
impl BaseModelStore for TellingStore {
    async fn is_private_record(&self, table: &str, id: &str) -> bool {
        self.0.is_private_record(table, id).await
    }

    async fn create_one(
        &self,
        table: &str,
        principal: &RunPrincipal,
        record: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        tell("Its monitor could not be made.");
        self.0.create_one(table, principal, record).await
    }

    async fn find_many(
        &self,
        table: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        select: Option<&Map<String, Value>>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        self.0
            .find_many(table, principal, query, select, limit)
            .await
    }

    async fn update_many(
        &self,
        table: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        tell("Its monitor could not follow it.");
        self.0
            .update_many(table, principal, query, data, skip, limit)
            .await
    }

    async fn delete_many(
        &self,
        table: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        self.0
            .delete_many(table, principal, query, skip, limit)
            .await
    }
}

// ------------------------------------------------------------------
// The components a table offers
// ------------------------------------------------------------------

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    pg_tables()
        .iter()
        .find(|table| table.table_name == name)
        .ok_or(format!("no table {name}"))
}

#[test]
fn a_table_offers_node_s_steps_and_triggers() -> Result<(), String> {
    let offered: Vec<Value> = base_model_descriptors_for_table(table("Label")?)
        .into_iter()
        .map(|desc| {
            json!([
                desc.id,
                desc.title,
                desc.category == ComponentCategory::BaseModelTrigger,
                desc.is_trigger,
                desc.is_dry_run_executable,
                desc.out_ports,
                desc.json_argument_ids,
                desc.table_name
            ])
        })
        .collect();
    let step = |id: &str, title: &str, dry_run: bool, json: Value| {
        json!([
            id,
            title,
            false,
            false,
            dry_run,
            ["success", "error"],
            json,
            "Label"
        ])
    };
    let trigger = |id: &str, title: &str, json: Value| {
        json!([id, title, true, true, true, ["success"], json, "Label"])
    };
    assert_eq!(
        offered,
        vec![
            trigger("label-on-create", "On Create Label", json!(["select"])),
            step(
                "label-create-one",
                "Create One Label",
                false,
                json!(["json"])
            ),
            step("label-create-many", "Create Many Labels", false, json!([])),
            step(
                "label-find-one",
                "Find One Label",
                true,
                json!(["query", "select"])
            ),
            step(
                "label-find-many",
                "Find Many Labels",
                true,
                json!(["query", "select"])
            ),
            trigger(
                "label-on-update",
                "On Update Label",
                json!(["select", "listen-on"])
            ),
            step(
                "label-update-one",
                "Update One Label",
                false,
                json!(["query", "data"])
            ),
            step(
                "label-update-many",
                "Update Many Labels",
                false,
                json!(["query", "data"])
            ),
            trigger(
                "label-on-create-or-update",
                "On Create or Update Label",
                json!(["select", "listen-on"])
            ),
            trigger("label-on-delete", "On Delete Label", json!([])),
            step(
                "label-delete-one",
                "Delete One Label",
                false,
                json!(["query"])
            ),
            step(
                "label-delete-many",
                "Delete Many Labels",
                false,
                json!(["query"])
            ),
        ]
    );
    Ok(())
}

#[test]
fn a_table_offers_only_what_workflows_may_do_with_it() -> Result<(), String> {
    let ids = |name: &str| -> Result<Vec<String>, String> {
        Ok(base_model_descriptors_for_table(table(name)?)
            .into_iter()
            .map(|desc| desc.id)
            .collect())
    };
    // Workflows only read probes.
    assert_eq!(ids("Probe")?, ["probe-find-one", "probe-find-many"]);
    // They create, read and delete data assets, but do not update them.
    assert_eq!(
        ids("DataAsset")?,
        [
            "data-asset-on-create",
            "data-asset-create-one",
            "data-asset-create-many",
            "data-asset-find-one",
            "data-asset-find-many",
            "data-asset-on-delete",
            "data-asset-delete-one",
            "data-asset-delete-many",
        ]
    );
    // OneUptime alone writes incoming call logs: workflows hear of and
    // read them.
    assert_eq!(
        ids("IncomingCallLog")?,
        [
            "incoming-call-log-on-create",
            "incoming-call-log-find-one",
            "incoming-call-log-find-many",
            "incoming-call-log-on-update",
            "incoming-call-log-on-create-or-update",
        ]
    );
    let hidden = pg_tables()
        .iter()
        .find(|table| {
            !(table.workflow_create
                || table.workflow_read
                || table.workflow_update
                || table.workflow_delete)
        })
        .ok_or("every table is offered")?;
    assert!(base_model_descriptors_for_table(hidden).is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unknown_component_or_table_stops_the_run() {
    let store = labels();
    for (table, component_id) in [
        ("Label", "label-explode"),
        ("Label", "monitor-find-one"),
        ("Label", "labelfind-one"),
        ("NoSuchTable", "no-such-table-find-one"),
    ] {
        let mut logs = StepLog::default();
        let result = run_base_model_component(
            component_id,
            table,
            &Map::new(),
            &store,
            &principal(PROJECT),
            &mut logs,
        )
        .await;
        assert_eq!(
            summary(result),
            stopped(&format!(
                "Unsupported BaseModel component action: {component_id}"
            ))
        );
        assert!(logs.is_empty());
    }
}

// ------------------------------------------------------------------
// Reading the settings of a step
// ------------------------------------------------------------------

#[tokio::test]
async fn a_step_stops_the_run_when_a_setting_is_missing_or_not_an_object(
) -> Result<(), WorkflowError> {
    let query_missing = "Query is undefined.";
    let query_not_object = "Query is should be of type object.";
    let select_missing = "Fields to pass on is empty. Choose the fields the next steps need.";
    let select_not_object = "Fields to pass on could not be read. Choose the fields again.";
    let json_missing = "JSON is undefined.";
    let json_not_object = "JSON is should be of type object.";
    let list_missing = "json-array is undefined.";
    let list_not_list = "json-array is should be of type object.";
    for (action, args, message) in [
        ("find-one", json!({}), query_missing),
        ("find-one", json!({ "query": "" }), query_missing),
        ("find-one", json!({ "query": null }), query_missing),
        ("find-one", json!({ "query": 0 }), query_missing),
        ("find-one", json!({ "query": false }), query_missing),
        ("find-one", json!({ "query": 5 }), query_not_object),
        ("find-one", json!({ "query": true }), query_not_object),
        ("find-one", json!({ "query": "\"text\"" }), query_not_object),
        ("find-one", json!({ "query": {} }), select_missing),
        (
            "find-one",
            json!({ "query": {}, "select": "" }),
            select_missing,
        ),
        (
            "find-one",
            json!({ "query": {}, "select": 5 }),
            select_not_object,
        ),
        (
            "find-one",
            json!({ "query": {}, "select": "\"x\"" }),
            select_not_object,
        ),
        (
            "find-many",
            json!({ "query": { "name": "a" } }),
            select_missing,
        ),
        (
            "find-many",
            json!({ "query": { "name": "a" }, "select": 7 }),
            select_not_object,
        ),
        ("create-one", json!({}), json_missing),
        // The record is the JSON Object setting, not Data.
        (
            "create-one",
            json!({ "data": { "name": "new" } }),
            json_missing,
        ),
        ("create-one", json!({ "json": "" }), json_missing),
        ("create-one", json!({ "json": 5 }), json_not_object),
        ("create-one", json!({ "json": "\"text\"" }), json_not_object),
        ("create-many", json!({}), list_missing),
        (
            "create-many",
            json!({ "data": [{ "name": "new" }] }),
            list_missing,
        ),
        ("create-many", json!({ "json-array": "" }), list_missing),
        ("create-many", json!({ "json-array": {} }), list_not_list),
        ("create-many", json!({ "json-array": "{}" }), list_not_list),
        ("create-many", json!({ "json-array": 5 }), list_not_list),
        (
            "create-many",
            json!({ "json-array": "null" }),
            list_not_list,
        ),
        // Update reads its data before its query.
        ("update-one", json!({}), json_missing),
        ("update-one", json!({ "query": {} }), json_missing),
        ("update-one", json!({ "data": "" }), json_missing),
        ("update-one", json!({ "data": 5 }), json_not_object),
        (
            "update-one",
            json!({ "data": { "name": "z" } }),
            query_missing,
        ),
        (
            "update-one",
            json!({ "data": { "name": "z" }, "query": 5 }),
            query_not_object,
        ),
        ("update-many", json!({ "query": {} }), json_missing),
        (
            "update-many",
            json!({ "data": { "name": "z" } }),
            query_missing,
        ),
        ("delete-one", json!({}), query_missing),
        ("delete-one", json!({ "query": 7 }), query_not_object),
        ("delete-many", json!({ "query": "" }), query_missing),
    ] {
        let store = labels();
        let before = rows(&store).await?;
        let (outcome, logs) = run_label(&store, action, args.clone()).await;
        assert_eq!(outcome, stopped(message), "{action} {args}");
        assert_eq!(logs, refused_log(message), "{action} {args}");
        assert_eq!(rows(&store).await?, before, "{action} {args}");
    }
    Ok(())
}

#[tokio::test]
async fn a_step_takes_its_error_output_when_it_cannot_read_a_setting() -> Result<(), WorkflowError>
{
    for (action, args, reason) in [
        // JavaScript cannot read the keys of null.
        ("find-one", json!({ "query": "null", "select": { "name": true } }), NULL_DOCUMENT),
        ("find-one", json!({ "query": { "name": "a" }, "select": "null" }), NULL_DOCUMENT),
        ("create-one", json!({ "json": "null" }), NULL_DOCUMENT),
        ("update-one", json!({ "data": "null", "query": { "name": "a" } }), NULL_DOCUMENT),
        ("update-one", json!({ "data": { "name": "z" }, "query": "null" }), NULL_DOCUMENT),
        ("update-many", json!({ "data": "null", "query": 5 }), NULL_DOCUMENT),
        ("delete-one", json!({ "query": "null" }), NULL_DOCUMENT),
        // Text that is not JSON.
        (
            "find-one",
            json!({ "query": "{bad", "select": 5 }),
            "Query could not be read as JSON: key must be a string at line 1 column 2",
        ),
        (
            "find-one",
            json!({ "query": {}, "select": "{\"name\": true" }),
            "Fields to pass on could not be read as JSON: EOF while parsing an object at line 1 column 13",
        ),
        (
            "create-one",
            json!({ "json": "{oops" }),
            "JSON Object could not be read as JSON: key must be a string at line 1 column 2",
        ),
        (
            "create-many",
            json!({ "json-array": "[1" }),
            "JSON Array could not be read as JSON: EOF while parsing a list at line 1 column 2",
        ),
        (
            "update-one",
            json!({ "data": "{", "query": {} }),
            "Data (JSON Object) could not be read as JSON: EOF while parsing an object at line 1 column 1",
        ),
    ] {
        let store = labels();
        let before = rows(&store).await?;
        let (outcome, logs) = run_label(&store, action, args.clone()).await;
        assert_eq!(outcome, error_port(reason), "{action} {args}");
        assert_eq!(logs, failed_log(reason), "{action} {args}");
        assert_eq!(rows(&store).await?, before, "{action} {args}");
    }
    Ok(())
}

#[tokio::test]
async fn a_step_takes_its_error_output_when_the_store_fails() {
    let reason = "the database is down";
    for (action, args) in [
        (
            "find-one",
            json!({ "query": {}, "select": { "name": true } }),
        ),
        (
            "find-many",
            json!({ "query": {}, "select": { "name": true } }),
        ),
        ("create-one", json!({ "json": { "name": "new" } })),
        ("create-many", json!({ "json-array": [{ "name": "new" }] })),
        (
            "update-one",
            json!({ "data": { "name": "z" }, "query": {} }),
        ),
        (
            "update-many",
            json!({ "data": { "name": "z" }, "query": {} }),
        ),
        ("delete-one", json!({ "query": {} })),
        ("delete-many", json!({ "query": {} })),
    ] {
        let (outcome, logs) = run_label(&BrokenStore::default(), action, args).await;
        assert_eq!(outcome, error_port(reason), "{action}");
        assert_eq!(logs, failed_log(reason), "{action}");
    }
}

/// The records are gone before the step counts what stayed: it tells of the delete, and leaves
/// by Success.
#[tokio::test]
async fn a_delete_whose_kept_records_cannot_be_counted_is_a_delete_all_the_same() {
    let store = BrokenStore {
        deletes: Some(4),
        ..BrokenStore::default()
    };
    for action in ["delete-one", "delete-many"] {
        let query = json!({ "query": { "monitorId": uid(7) } });
        let (outcome, logs) = run_on(&store, "MonitorStatusTimeline", action, query).await;
        assert_eq!(outcome, success(json!({ "items-deleted": 4 })), "{action}");
        assert_eq!(logs, ["Deleted 4 Monitor Status Event(s)."], "{action}");
    }
}

#[tokio::test]
async fn a_step_that_saves_says_in_the_log_what_the_save_left_undone() {
    let store = TellingStore(labels());
    let (not_made, not_followed) = (
        "Its monitor could not be made.",
        "Its monitor could not follow it.",
    );
    for (action, args, said) in [
        (
            "create-one",
            json!({ "json": { "name": "new" } }),
            vec![not_made],
        ),
        (
            "create-many",
            json!({ "json-array": [{ "name": "one" }, { "name": "two" }] }),
            vec![not_made, not_made],
        ),
        (
            "update-one",
            json!({ "data": { "name": "z" }, "query": { "name": "b" } }),
            vec![not_followed],
        ),
        (
            "update-many",
            json!({ "data": { "name": "z" }, "query": { "name": "a" } }),
            vec![not_followed],
        ),
    ] {
        let (outcome, logs) = run_label(&store, action, args).await;
        assert_eq!(outcome["port"], "success", "{action}: {outcome}");
        let told: Vec<&str> = logs
            .iter()
            .map(String::as_str)
            .filter(|line| line.starts_with("Its monitor"))
            .collect();
        assert_eq!(told, said, "{action}");
    }
}

#[tokio::test]
async fn create_takes_its_error_output_when_the_store_refuses_a_private_record(
) -> Result<(), WorkflowError> {
    let refusal = workflow_private_record_refusal("Incident");
    let store = InMemoryBaseModelStore::default();
    let (outcome, logs) = run_on(
        &store,
        "Incident",
        "create-one",
        json!({ "json": { "title": "secret", "isPrivate": true } }),
    )
    .await;
    assert_eq!(outcome, error_port(&refusal));
    assert_eq!(logs, failed_log(&refusal));

    // Create Many stops at the record refused; those before it stay.
    let (outcome, logs) = run_on(
        &store,
        "Incident",
        "create-many",
        json!({ "json-array": [
            { "_id": uid(1), "title": "open" },
            { "_id": uid(2), "title": "secret", "isPrivate": true },
            { "_id": uid(3), "title": "never" }
        ] }),
    )
    .await;
    assert_eq!(outcome, error_port(&refusal));
    assert_eq!(logs, failed_log(&refusal));
    let incidents = store
        .find_many("Incident", &principal(PROJECT), &Map::new(), None, 10)
        .await?;
    assert_eq!(
        incidents,
        [json!({ "_id": uid(1), "projectId": PROJECT, "title": "open" })]
    );
    Ok(())
}

// ------------------------------------------------------------------
// Find One and Find Many
// ------------------------------------------------------------------

#[tokio::test]
async fn find_one_reads_the_first_record_its_query_matches_in_the_project() {
    let store = labels();
    let name = json!({ "name": true });
    for (query, model) in [
        (
            json!({ "name": "a" }),
            json!({ "_id": uid(1), "name": "a" }),
        ),
        (
            json!({ "name": "c" }),
            json!({ "_id": uid(6), "name": "c" }),
        ),
        // "id" is the "_id" column, unless "_id" is given too.
        (
            json!({ "id": uid(2) }),
            json!({ "_id": uid(2), "name": "b" }),
        ),
        (
            json!({ "id": uid(2), "_id": uid(3) }),
            json!({ "_id": uid(3), "name": "a" }),
        ),
        // The run's project, whatever the query says.
        (
            json!({ "projectId": OTHER_PROJECT, "name": "b" }),
            json!({ "_id": uid(2), "name": "b" }),
        ),
        (json!({ "_id": uid(4) }), Value::Null),
        // Never a private record.
        (json!({ "_id": uid(5) }), Value::Null),
        (json!({ "name": "zzz" }), Value::Null),
        // A list has no keys of its own to match on.
        (json!([]), json!({ "_id": uid(1), "name": "a" })),
        (
            json!("{\"name\":\"b\"}"),
            json!({ "_id": uid(2), "name": "b" }),
        ),
    ] {
        let args = json!({ "query": query, "select": name });
        let (outcome, logs) = run_label(&store, "find-one", args.clone()).await;
        assert_eq!(outcome, success(json!({ "model": model })), "{args}");
        assert!(logs.is_empty());
    }
}

#[tokio::test]
async fn find_returns_the_fields_its_select_names_and_the_id() {
    let store = labels();
    for (select, model) in [
        (
            json!({ "name": true, "description": false }),
            json!({ "_id": uid(1), "name": "a" }),
        ),
        // Only false leaves a field out.
        (
            json!({ "name": "false", "description": null }),
            json!({ "_id": uid(1), "name": "a", "description": "label 1" }),
        ),
        (json!({}), json!({ "_id": uid(1) })),
        (json!({ "id": true }), json!({ "_id": uid(1) })),
        (
            json!("{\"description\":true}"),
            json!({ "_id": uid(1), "description": "label 1" }),
        ),
    ] {
        let args = json!({ "query": { "name": "a" }, "select": select });
        let (outcome, _) = run_label(&store, "find-one", args.clone()).await;
        assert_eq!(outcome, success(json!({ "model": model })), "{args}");
    }
    let (outcome, _) = run_label(
        &store,
        "find-many",
        json!({ "query": { "name": "a" }, "select": { "description": true } }),
    )
    .await;
    assert_eq!(
        outcome,
        success(json!({ "models": [
            { "_id": uid(1), "description": "label 1" },
            { "_id": uid(3), "description": "label 3" }
        ] }))
    );
}

#[tokio::test]
async fn find_returns_each_of_a_list_of_related_records_as_a_record() {
    let store = InMemoryBaseModelStore::default();
    let fields = json!({ "title": "t", "labels": [{ "_id": uid(9), "name": "l", "x": 1 }] });
    store.seed_record("Incident", PROJECT, &uid(1), object(fields), false);
    let (outcome, _) = run_on(
        &store,
        "Incident",
        "find-one",
        json!({ "query": {}, "select": { "labels": true } }),
    )
    .await;
    assert_eq!(
        outcome,
        success(json!({ "model": {
            "_id": uid(1),
            "labels": [{ "_id": uid(9), "name": "l" }]
        } }))
    );
}

#[tokio::test]
async fn a_file_is_handed_on_with_a_number_for_each_byte() {
    let store = InMemoryBaseModelStore::default();
    let note = |file: &[u8]| {
        let file = json!({ "_id": uid(9), "file": ou_wire::hold_bytes(file) });
        object(json!({ "note": "n", "attachments": [file] }))
    };
    store.seed_record("IncidentPublicNote", PROJECT, &uid(1), note(b"hi"), false);
    let select = json!({ "attachments": { "file": true } });
    let find = json!({ "query": {}, "select": select });
    let (outcome, _) = run_on(&store, "IncidentPublicNote", "find-many", find.clone()).await;
    let file = json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [104, 105] } });
    let model = json!({ "_id": uid(1), "attachments": [{ "_id": uid(9), "file": file }] });
    assert_eq!(outcome, success(json!({ "models": [model] })));

    let large = note(&vec![0; MAX_FILE_BYTES + 3]);
    store.seed_record("IncidentPublicNote", PROJECT, &uid(2), large, false);
    let (outcome, _) = run_on(&store, "IncidentPublicNote", "find-many", find).await;
    let refusal = "The files in the selected records are larger than 4 MB together, which is the most a step can hand on. Leave \"file\" out of Select, or read fewer records.";
    assert_eq!(outcome, error_port(refusal));
}

#[tokio::test]
async fn a_record_is_handed_on_with_the_type_of_each_value() {
    let store = InMemoryBaseModelStore::default();
    // As the database gives a date: in microseconds, with an offset.
    let fields = json!({
        "title": "The database is down",
        "createdAt": "2026-12-23T13:52:44.018935+00:00",
        "declaredAt": "2026-12-23T15:52:46+02:00",
        "rootCause": null,
        "incidentSeverityId": uid(2),
        "incidentSeverity": { "_id": uid(2), "name": "Critical", "color": "#b70400" },
        "createdByUser": { "_id": uid(3), "name": "Ann Fox", "email": "ann@example.com" },
        "labels": [{ "_id": uid(4), "name": "db", "color": "#16a34a" }],
        "customFields": { "at": "2026-12-23T13:52:44.018935+00:00" }
    });
    store.seed_record("Incident", PROJECT, &uid(1), object(fields), false);
    let select = json!({
        "title": true, "createdAt": true, "declaredAt": true, "rootCause": true,
        "projectId": true, "incidentSeverityId": true,
        "incidentSeverity": { "name": true, "color": true },
        "createdByUser": { "name": true, "email": true },
        "labels": { "name": true, "color": true },
        "customFields": true
    });
    let model = json!({
        "_id": uid(1),
        "title": "The database is down",
        "createdAt": typed("DateTime", "2026-12-23T13:52:44.018Z"),
        "declaredAt": typed("DateTime", "2026-12-23T13:52:46.000Z"),
        "rootCause": null,
        "projectId": typed("ObjectID", PROJECT),
        "incidentSeverityId": typed("ObjectID", &uid(2)),
        "incidentSeverity": {
            "_id": uid(2), "name": "Critical", "color": typed("Color", "#b70400")
        },
        "createdByUser": {
            "_id": uid(3),
            "name": typed("Name", "Ann Fox"),
            "email": typed("Email", "ann@example.com")
        },
        "labels": [{ "_id": uid(4), "name": "db", "color": typed("Color", "#16a34a") }],
        "customFields": { "at": "2026-12-23T13:52:44.018935+00:00" }
    });
    for (action, args, values) in [
        (
            "find-one",
            json!({ "query": {}, "select": select }),
            json!({ "model": model }),
        ),
        (
            "find-many",
            json!({ "query": {}, "select": select }),
            json!({ "models": [model] }),
        ),
        (
            "on-create",
            json!({ "_id": uid(1), "select": select }),
            json!({ "model": model }),
        ),
    ] {
        let (outcome, _) = run_on(&store, "Incident", action, args).await;
        assert_eq!(outcome, success(values), "{action}");
    }
}

#[tokio::test]
async fn a_query_and_a_record_take_a_value_with_its_type_as_what_it_holds(
) -> Result<(), WorkflowError> {
    let store = labels();
    for query in [
        json!({ "_id": typed("ObjectID", &uid(2)) }),
        json!({ "id": typed("ObjectID", &uid(2)), "name": "b" }),
        json!(json!({ "_id": typed("ObjectID", &uid(2)) }).to_string()),
    ] {
        let args = json!({ "query": query, "select": { "name": true } });
        let (outcome, _) = run_label(&store, "find-one", args).await;
        let model = json!({ "_id": uid(2), "name": "b" });
        assert_eq!(outcome, success(json!({ "model": model })), "{query}");
    }

    let given = |n: u32| {
        json!({
            "_id": uid(n),
            "title": "t",
            "incidentSeverityId": typed("ObjectID", &uid(8)),
            "declaredAt": typed("DateTime", "2026-12-23T13:52:44.018Z"),
            "createdByUser": { "_id": typed("ObjectID", &uid(9)), "name": typed("Name", "Ann") },
            "labels": [{ "_id": typed("ObjectID", &uid(10)) }],
            // What a person keeps in a JSON column is theirs.
            "customFields": { "kept": typed("ObjectID", &uid(11)) }
        })
    };
    let kept = |n: u32| {
        json!({
            "_id": uid(n),
            "projectId": PROJECT,
            "title": "t",
            "incidentSeverityId": uid(8),
            "declaredAt": "2026-12-23T13:52:44.018Z",
            "createdByUser": { "_id": uid(9), "name": "Ann" },
            "labels": [{ "_id": uid(10) }],
            "customFields": { "kept": typed("ObjectID", &uid(11)) }
        })
    };
    let one = json!({ "json": given(70) });
    let (outcome, _) = run_on(&store, "Incident", "create-one", one).await;
    assert_eq!(outcome["port"], "success", "{outcome}");
    let many = json!({ "json-array": [given(71)] });
    let (outcome, _) = run_on(&store, "Incident", "create-many", many).await;
    assert_eq!(outcome["port"], "success", "{outcome}");
    let update = json!({
        "query": { "_id": typed("ObjectID", &uid(71)) },
        "data": { "incidentSeverityId": typed("ObjectID", &uid(12)) }
    });
    let (outcome, _) = run_on(&store, "Incident", "update-one", update).await;
    assert_eq!(outcome, success(json!({ "items-updated": 1 })));

    let mut updated = kept(71);
    updated["incidentSeverityId"] = json!(uid(12));
    let incidents = store
        .find_many("Incident", &principal(PROJECT), &Map::new(), None, 10)
        .await?;
    assert_eq!(incidents, [kept(70), updated]);
    Ok(())
}

// ------------------------------------------------------------------
// Create One and Create Many
// ------------------------------------------------------------------

/// What Create says of keys that are not columns of a label.
fn ignored_on_label(prefix: &str, keys: &str) -> String {
    format!(
        "{prefix}Ignored {keys}: not columns on Label. Columns you can use: _id, archivedAt, \
         archivedByUser, archivedByUserId, color, createdAt, createdByActorId, \
         createdByActorType, createdByUser, createdByUserId, deletedAt, description, \
         isArchived, lastModifiedAt, lastModifiedByActorId, lastModifiedByActorType, \
         lastModifiedByUser, lastModifiedByUserId, name, nameSortKey, project, projectId, \
         slug, updatedAt, version."
    )
}

#[tokio::test]
async fn create_one_writes_the_columns_of_a_record_in_the_run_s_project(
) -> Result<(), WorkflowError> {
    for (json, model, logs) in [
        (
            json!({ "_id": uid(10), "name": "new", "description": "d" }),
            json!({ "_id": uid(10), "projectId": PROJECT, "name": "new", "description": "d" }),
            vec![],
        ),
        // Keys that are not columns are left out, and the log says so.
        (
            json!({ "_id": uid(11), "name": "new", "foo": 1, "bar": "x" }),
            json!({ "_id": uid(11), "projectId": PROJECT, "name": "new" }),
            vec![ignored_on_label("", "bar, foo")],
        ),
        // "id" is the "_id" column, and wins over it.
        (
            json!({ "id": uid(12), "name": "aliased" }),
            json!({ "_id": uid(12), "projectId": PROJECT, "name": "aliased" }),
            vec![],
        ),
        (
            json!({ "id": uid(13), "_id": uid(14), "name": "both" }),
            json!({ "_id": uid(13), "projectId": PROJECT, "name": "both" }),
            vec![],
        ),
        // The run's project, whichever the record names.
        (
            json!({ "_id": uid(15), "name": "moved", "projectId": OTHER_PROJECT, "project": { "_id": OTHER_PROJECT } }),
            json!({ "_id": uid(15), "projectId": PROJECT, "name": "moved" }),
            vec![],
        ),
        (
            json!(format!("{{\"_id\":\"{}\",\"name\":\"text\"}}", uid(16))),
            json!({ "_id": uid(16), "projectId": PROJECT, "name": "text" }),
            vec![],
        ),
    ] {
        let store = InMemoryBaseModelStore::default();
        let args = json!({ "json": json });
        let (outcome, log) = run_label(&store, "create-one", args.clone()).await;
        let handed_on = handed_on(&model);
        assert_eq!(outcome, success(json!({ "model": handed_on })), "{args}");
        assert_eq!(log, logs, "{args}");
        assert_eq!(rows(&store).await?, [model], "{args}");
    }
    Ok(())
}

#[tokio::test]
async fn create_reads_related_records_as_records_of_their_own() {
    let store = InMemoryBaseModelStore::default();
    for (related, model) in [
        // "id" wins over "_id", and what is not a column is left out.
        (
            json!({ "id": uid(41), "_id": uid(43), "name": "n", "project": { "id": PROJECT, "bad": 1 } }),
            json!({ "_id": uid(41), "name": typed("Name", "n") }),
        ),
        // One record: the first of a list.
        (
            json!([{ "id": uid(41), "foo": 1 }, { "id": uid(42) }]),
            json!({ "_id": uid(41) }),
        ),
        (json!([]), json!([])),
        (json!("abc"), json!({})),
        (json!(0), json!(0)),
    ] {
        let json = json!({ "createdByUser": related });
        let (outcome, _) = run_label(&store, "create-one", json!({ "json": json })).await;
        let created = outcome.pointer("/values/model/createdByUser").cloned();
        assert_eq!(created, Some(model), "{related}");
    }
    // Many records: each of a list that has an ID, or a lone one as a list of one.
    let incident = json!({
        "title": "t",
        "labels": [{ "id": uid(50), "foo": 1 }, "x"],
        "monitors": { "id": uid(51) },
        "hosts": [uid(52), { "name": "web-1" }, { "_id": null }],
        "onCallDutyPolicies": []
    });
    let left_out = [
        "hosts: 3 entries name no record by their ID and were left out. Name each record as {\"_id\": \"...\"}.",
        "labels: 1 entry names no record by its ID and was left out. Name each record as {\"_id\": \"...\"}.",
    ];
    let args = json!({ "json": incident });
    let (outcome, logs) = run_on(&store, "Incident", "create-one", args).await;
    assert_eq!(logs, left_out);
    assert_eq!(
        outcome.pointer("/values/model/labels"),
        Some(&json!([{ "_id": uid(50) }]))
    );
    assert_eq!(outcome.pointer("/values/model/hosts"), Some(&json!([])));
    assert_eq!(
        outcome.pointer("/values/model/monitors"),
        Some(&json!([{ "_id": uid(51) }]))
    );
    assert_eq!(
        outcome.pointer("/values/model/onCallDutyPolicies"),
        Some(&json!([]))
    );
    let args = json!({ "json-array": [{ "title": "u" }, incident] });
    let (outcome, logs) = run_on(&store, "Incident", "create-many", args).await;
    assert_eq!(logs, left_out.map(|line| format!("Item 2: {line}")));
    assert_eq!(outcome["port"], "success", "{outcome}");
}

#[tokio::test]
async fn create_many_creates_each_record_and_logs_the_keys_it_ignores() -> Result<(), WorkflowError>
{
    let store = InMemoryBaseModelStore::default();
    let (outcome, logs) = run_label(&store, "create-many", json!({ "json-array": [] })).await;
    assert_eq!(outcome, success(json!({ "models": [] })));
    assert!(logs.is_empty());

    let (outcome, logs) = run_label(
        &store,
        "create-many",
        json!({ "json-array": [
            { "_id": uid(20), "name": "one" },
            { "_id": uid(21), "name": "two", "bad": 1, "worse": 2 }
        ] }),
    )
    .await;
    let one = json!({ "_id": uid(20), "projectId": PROJECT, "name": "one" });
    let two = json!({ "_id": uid(21), "projectId": PROJECT, "name": "two" });
    assert_eq!(
        outcome,
        success(json!({ "models": [handed_on(&one), handed_on(&two)] }))
    );
    assert_eq!(logs, [ignored_on_label("Item 2: ", "bad, worse")]);

    let text = format!(
        "[{{\"_id\":\"{}\",\"name\":\"t\"}},{{\"id\":\"{}\",\"name\":\"u\",\"projectId\":\"{OTHER_PROJECT}\"}}]",
        uid(22),
        uid(23)
    );
    let (outcome, logs) = run_label(&store, "create-many", json!({ "json-array": text })).await;
    let t = json!({ "_id": uid(22), "projectId": PROJECT, "name": "t" });
    let u = json!({ "_id": uid(23), "projectId": PROJECT, "name": "u" });
    assert_eq!(
        outcome,
        success(json!({ "models": [handed_on(&t), handed_on(&u)] }))
    );
    assert!(logs.is_empty());
    assert_eq!(rows(&store).await?, [one, two, t, u]);

    // What is not an object is a record with no columns of its own.
    let empty = InMemoryBaseModelStore::default();
    let (outcome, logs) = run_label(
        &empty,
        "create-many",
        json!({ "json-array": [null, 5, "ab", [1], false] }),
    )
    .await;
    let created = outcome
        .pointer("/values/models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .map(|model| model["projectId"].clone())
                .collect::<Vec<_>>()
        });
    assert_eq!(created, Some(vec![typed("ObjectID", PROJECT); 5]));
    assert_eq!(
        logs,
        [
            ignored_on_label("Item 3: ", "0, 1"),
            ignored_on_label("Item 4: ", "0")
        ]
    );
    assert_eq!(rows(&empty).await?.len(), 5);
    Ok(())
}

#[test]
fn columns_are_listed_in_javascript_s_locale_order() {
    let mut names = vec!["b", "_id", "B", "a1", "aB", "ab", "a", "A", "a_", "2"];
    names.sort_by(|a, b| locale_order(a, b));
    assert_eq!(
        names,
        ["_id", "2", "a", "A", "a_", "a1", "ab", "aB", "b", "B"]
    );
}

/// The members and the teams that Owner Users and Owner Teams name own the record, in whatever
/// shape an earlier step gives them. The run's log names the others (#18662).
#[tokio::test]
async fn a_record_has_the_owners_named_and_the_log_names_who_is_left_out(
) -> Result<(), WorkflowError> {
    let store = InMemoryBaseModelStore::default();
    for (n, project, email) in [
        (1, PROJECT, "ada@example.com"),
        (2, PROJECT, "grace@example.com"),
        (3, OTHER_PROJECT, "alan@example.com"),
    ] {
        let user = object(json!({ "email": email }));
        store.seed_record("User", project, &uid(n), user, false);
    }
    for (n, project) in [(11, PROJECT), (12, OTHER_PROJECT)] {
        let team = object(json!({ "name": "On call" }));
        store.seed_record("Team", project, &uid(n), team, false);
    }

    let args = json!({
        "json": { "title": "The lift is stuck" },
        "ownerUsers": [
            typed("ObjectID", &uid(1)),
            "Grace@Example.com nobody@example.com ada@example.com",
            { "_id": uid(3) },
            "Ada"
        ],
        "ownerTeams": format!("{}; {}", uid(12), uid(11))
    });
    let (outcome, logs) = run_on(&store, "Alert", "create-one", args).await;
    assert_eq!(outcome["port"], "success", "{logs:?}");
    assert_eq!(
        logs,
        [
            "Owner Users also held \"Ada\", which is not a user's ID or email address: left out."
                .to_string(),
            format!(
                "Owner Users: no member of this project has the ID or email address \"{}\", \"nobody@example.com\": left out.",
                uid(3)
            ),
            format!(
                "Owner Teams: no team of this project has the ID \"{}\": left out.",
                uid(12)
            ),
        ]
    );
    for (table, column, owners) in [
        ("AlertOwnerUser", "userId", vec![uid(1), uid(2)]),
        ("AlertOwnerTeam", "teamId", vec![uid(11)]),
    ] {
        let rows = store
            .find_many(table, &principal(PROJECT), &Map::new(), None, usize::MAX)
            .await?;
        let mut held: Vec<&str> = rows.iter().filter_map(|row| row[column].as_str()).collect();
        held.sort_unstable();
        assert_eq!(held, owners, "{table}");
    }

    // Fifty are looked up, and each of them that is not there is named.
    let teams: Vec<String> = (100..152).map(uid).collect();
    let args = json!({ "json": { "title": "The lift is stuck" }, "ownerTeams": teams });
    let (_, logs) = run_on(&store, "Alert", "create-one", args).await;
    let named: Vec<String> = teams[..50].iter().map(|id| format!("\"{id}\"")).collect();
    assert_eq!(
        logs,
        [
            "Owner Teams named 52: the first 50 are owners, the rest left out.".to_string(),
            format!(
                "Owner Teams: no team of this project has the ID {}: left out.",
                named.join(", ")
            ),
        ]
    );
    Ok(())
}

/// Nobody can say whether the owners named are there: the step fails, and no record is created
/// without them (#18662).
#[tokio::test]
async fn no_record_is_created_while_its_owners_cannot_be_looked_up() {
    let store = BrokenStore {
        created: Some(AtomicU32::new(0)),
        ..BrokenStore::default()
    };
    let reason = "the database is down";
    let record = json!({ "title": "The lift is stuck" });
    for table in ["Incident", "Alert"] {
        for (setting, owner) in [
            ("ownerUsers", "ada@example.com".to_string()),
            ("ownerTeams", uid(1)),
        ] {
            let args = json!({ "json": record, setting: owner });
            let (outcome, logs) = run_on(&store, table, "create-one", args).await;
            assert_eq!(outcome, error_port(reason), "{table}: {setting}");
            assert_eq!(logs, failed_log(reason), "{table}: {setting}");
        }
    }
    assert_eq!(
        store.created.as_ref().map(|created| created.load(Relaxed)),
        Some(0)
    );

    // One that names no owners asks for none.
    let args = json!({ "json": record, "ownerUsers": "", "ownerTeams": [] });
    let (outcome, _) = run_on(&store, "Incident", "create-one", args).await;
    assert_eq!(outcome["port"], "success");
}

// ------------------------------------------------------------------
// Update and Delete
// ------------------------------------------------------------------

#[tokio::test]
async fn update_one_updates_the_first_record_its_query_matches() -> Result<(), WorkflowError> {
    let store = labels();
    let (outcome, logs) = run_label(
        &store,
        "update-one",
        json!({ "data": { "name": "z" }, "query": { "name": "a" } }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 1 })));
    assert_eq!(logs, ["Updated 1 Label(s)."]);
    let (outcome, logs) = run_label(
        &store,
        "update-one",
        json!({ "data": "{\"description\":\"new\"}", "query": "{\"name\":\"c\"}" }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 1 })));
    assert_eq!(logs, ["Updated 1 Label(s)."]);
    // A record stays in its project.
    let (outcome, _) = run_label(
        &store,
        "update-one",
        json!({
            "data": { "name": "y", "projectId": OTHER_PROJECT, "project": { "_id": OTHER_PROJECT } },
            "query": { "id": uid(2) }
        }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 1 })));
    let (outcome, logs) = run_label(
        &store,
        "update-one",
        json!({ "data": { "name": "z" }, "query": { "name": "nothing" } }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 0 })));
    assert_eq!(logs, ["Updated 0 Label(s)."]);

    let mut described = label(6, "c");
    described["description"] = json!("new");
    let mut other = label(4, "a");
    other["projectId"] = json!(OTHER_PROJECT);
    assert_eq!(
        rows(&store).await?,
        [
            label(1, "z"),
            label(2, "y"),
            label(3, "a"),
            described,
            other
        ]
    );
    Ok(())
}

#[tokio::test]
async fn update_many_updates_the_records_its_query_matches() -> Result<(), WorkflowError> {
    let store = labels();
    let (outcome, logs) = run_label(
        &store,
        "update-many",
        json!({ "data": { "description": "seen" }, "query": { "name": "a" } }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 2 })));
    assert_eq!(logs, ["Updated 2 Label(s)."]);
    let descriptions: Vec<Value> = rows(&store)
        .await?
        .into_iter()
        .map(|row| row["description"].clone())
        .collect();
    assert_eq!(
        descriptions,
        ["seen", "label 2", "seen", "label 6", "label 4"]
    );
    Ok(())
}

#[tokio::test]
async fn delete_deletes_the_records_its_query_matches() -> Result<(), WorkflowError> {
    let store = labels();
    let (outcome, logs) =
        run_label(&store, "delete-one", json!({ "query": { "name": "a" } })).await;
    assert_eq!(outcome, success(json!({ "items-deleted": 1 })));
    assert_eq!(logs, ["Deleted 1 Label(s)."]);
    let (outcome, logs) = run_label(
        &store,
        "delete-one",
        json!({ "query": format!("{{\"id\":\"{}\"}}", uid(6)) }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-deleted": 1 })));
    assert_eq!(logs, ["Deleted 1 Label(s)."]);
    let (outcome, logs) =
        run_label(&store, "delete-one", json!({ "query": { "name": "none" } })).await;
    assert_eq!(outcome, success(json!({ "items-deleted": 0 })));
    assert_eq!(logs, ["Deleted 0 Label(s)."]);
    let (outcome, logs) = run_label(&store, "delete-many", json!({ "query": {} })).await;
    assert_eq!(outcome, success(json!({ "items-deleted": 2 })));
    assert_eq!(logs, ["Deleted 2 Label(s)."]);
    // What is left: the other project's label, and the private one.
    let mut other = label(4, "a");
    other["projectId"] = json!(OTHER_PROJECT);
    assert_eq!(rows(&store).await?, [other]);
    assert!(store.is_private_record("Label", &uid(5)).await);
    Ok(())
}

// ------------------------------------------------------------------
// Skip and Limit
// ------------------------------------------------------------------

#[test]
fn parse_int_reads_text_as_javascript_does() {
    for (text, number) in [
        ("2", 2.0),
        ("+3", 3.0),
        ("-2", -2.0),
        ("3abc", 3.0),
        ("\n 2 ", 2.0),
        (" 0x2", 2.0),
        ("0X1f", 31.0),
        ("-0x10", -16.0),
        ("1e3", 1.0),
        ("2.9", 2.0),
        ("12345678901234567890", 12_345_678_901_234_567_890.0),
    ] {
        assert_eq!(parse_int(text), number, "{text}");
    }
    assert!(parse_int("-0").is_sign_negative());
    for text in ["", "x", "0x", "-", "0xg", "\u{00a0}"] {
        assert!(parse_int(text).is_nan(), "{text}");
    }
}

/// Twelve labels, `n` named "label n", all in the run's project.
fn twelve_labels() -> InMemoryBaseModelStore {
    let store = InMemoryBaseModelStore::default();
    for n in 1..=12 {
        let fields = json!({ "name": format!("label {n}") });
        store.seed_record("Label", PROJECT, &uid(n), object(fields), false);
    }
    store
}

/// The labels Find Many returns with Skip and Limit `page`, by number.
async fn found(store: &dyn BaseModelStore, page: Value) -> (Value, Vec<String>) {
    let mut args = json!({ "query": {}, "select": { "name": true } });
    for (key, value) in object(page) {
        args[key] = value;
    }
    let (outcome, logs) = run_label(store, "find-many", args).await;
    let numbers = outcome
        .pointer("/values/models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model["_id"].as_str()?.get(24..)?.parse::<u32>().ok())
                .collect::<Vec<_>>()
        });
    (numbers.map_or(outcome, |numbers| json!(numbers)), logs)
}

#[tokio::test]
async fn find_many_reads_skip_and_limit_as_node_does() {
    let store = twelve_labels();
    let all: Vec<u32> = (1..=12).collect();
    let first_ten: Vec<u32> = (1..=10).collect();
    let capped = vec![
        "Limit cannot be 20000".to_string(),
        "Setting the limit to 10000".to_string(),
    ];
    for (page, numbers, logs) in [
        // Ten unless told otherwise.
        (json!({}), json!(first_ten), vec![]),
        (json!({ "limit": "", "skip": "" }), json!(first_ten), vec![]),
        (json!({ "limit": null }), json!(first_ten), vec![]),
        (json!({ "limit": 2 }), json!([1, 2]), vec![]),
        (json!({ "limit": "2", "skip": "1" }), json!([2, 3]), vec![]),
        (json!({ "limit": 3, "skip": 10 }), json!([11, 12]), vec![]),
        (json!({ "skip": 20 }), json!([]), vec![]),
        (json!({ "limit": "3abc" }), json!([1, 2, 3]), vec![]),
        (json!({ "limit": " 0x2" }), json!([1, 2]), vec![]),
        (json!({ "limit": 2.5 }), json!([1, 2]), vec![]),
        // No more than 10,000, said in the log.
        (json!({ "limit": 20000 }), json!(all), capped.clone()),
        (json!({ "limit": "20000" }), json!(all), capped.clone()),
        (
            json!({ "limit": 1e21 }),
            json!(all),
            vec![
                "Limit cannot be 1e+21".to_string(),
                "Setting the limit to 10000".to_string(),
            ],
        ),
        // Limit 0 returns no records; non-numeric Limit or Skip takes the Error output.
        (json!({ "limit": 0 }), json!([]), vec![]),
        (json!({ "limit": "-0" }), json!([]), vec![]),
        (json!({ "limit": 0, "skip": 2 }), json!([]), vec![]),
    ] {
        let (outcome, log) = found(&store, page.clone()).await;
        assert_eq!(outcome, numbers, "{page}");
        assert_eq!(log, logs, "{page}");
    }
}

#[tokio::test]
async fn limit_zero_and_non_numeric_limit_or_skip_touch_no_records() -> Result<(), WorkflowError> {
    let store = twelve_labels();

    // Limit 0 returns 0 models and updates/deletes 0 records.
    for limit in [json!(0), json!("0"), json!("-0")] {
        let (outcome, _) = found(&store, json!({ "limit": limit })).await;
        assert_eq!(outcome, json!([]), "find-many limit={limit}");

        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "name": "changed" }, "query": {}, "limit": limit }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "items-updated": 0 })),
            "update-many {limit}"
        );
        assert_eq!(logs, vec!["Updated 0 Label(s)."], "update-many {limit}");

        let (outcome, logs) = run_label(
            &store,
            "delete-many",
            json!({ "query": {}, "limit": limit }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "items-deleted": 0 })),
            "delete-many {limit}"
        );
        assert_eq!(logs, vec!["Deleted 0 Label(s)."], "delete-many {limit}");
    }

    // Non-numeric Limit (unresolved reference, text, boolean, object) or Skip takes Error output
    // and leaves all 12 records untouched.
    let bad_limit = "Limit must be a number.";
    let bad_skip = "Skip must be a number.";
    for (page, reason) in [
        (json!({ "limit": "abc" }), bad_limit),
        (
            json!({ "limit": "{{local.components.nothere.returnValues.count}}" }),
            bad_limit,
        ),
        (json!({ "limit": true }), bad_limit),
        (json!({ "limit": { "n": 1 } }), bad_limit),
        (json!({ "skip": "x" }), bad_skip),
        (json!({ "skip": true }), bad_skip),
        (json!({ "limit": "abc", "skip": "x" }), bad_limit),
    ] {
        let (outcome, logs) = found(&store, page.clone()).await;
        assert_eq!(outcome, error_port(reason), "find-many {page}");
        assert_eq!(logs, failed_log(reason), "find-many {page}");

        let mut update_args = page.as_object().cloned().unwrap_or_default();
        update_args.insert("query".to_string(), json!({}));
        update_args.insert("data".to_string(), json!({ "name": "changed" }));
        let (outcome, logs) = run_label(&store, "update-many", Value::Object(update_args)).await;
        assert_eq!(outcome, error_port(reason), "update-many {page}");
        assert_eq!(logs, failed_log(reason), "update-many {page}");

        let mut delete_args = page.as_object().cloned().unwrap_or_default();
        delete_args.insert("query".to_string(), json!({}));
        let (outcome, logs) = run_label(&store, "delete-many", Value::Object(delete_args)).await;
        assert_eq!(outcome, error_port(reason), "delete-many {page}");
        assert_eq!(logs, failed_log(reason), "delete-many {page}");
    }

    let remaining = rows(&store).await?;
    assert_eq!(remaining.len(), 12);
    assert!(remaining
        .iter()
        .all(|row| row.get("name").and_then(Value::as_str) != Some("changed")));
    Ok(())
}

#[tokio::test]
async fn a_skip_or_limit_below_zero_takes_the_error_output() -> Result<(), WorkflowError> {
    let reason = "positiveNumber cannot be less than 0";
    let store = twelve_labels();
    for page in [
        json!({ "limit": -1 }),
        json!({ "skip": -2 }),
        json!({ "skip": "-2" }),
        json!({ "limit": "-1", "skip": 1 }),
    ] {
        let (outcome, logs) = found(&store, page.clone()).await;
        assert_eq!(outcome, error_port(reason), "{page}");
        assert_eq!(logs, failed_log(reason), "{page}");
    }
    for (action, args) in [
        (
            "update-many",
            json!({ "data": { "name": "z" }, "query": {}, "limit": -3 }),
        ),
        ("delete-many", json!({ "query": {}, "skip": "-1" })),
    ] {
        let (outcome, logs) = run_label(&store, action, args).await;
        assert_eq!(outcome, error_port(reason), "{action}");
        assert_eq!(logs, failed_log(reason), "{action}");
    }
    assert_eq!(rows(&store).await?.len(), 12);
    Ok(())
}

#[tokio::test]
async fn a_step_reads_skip_and_limit_where_node_s_does() {
    let store = twelve_labels();
    let capped = [
        "Limit cannot be 20000".to_string(),
        "Setting the limit to 10000".to_string(),
    ];
    // Find Many reads Skip and Limit before the keys of its select, and
    // checks them last.
    let (outcome, logs) = found(&store, json!({ "select": "null", "limit": 20000 })).await;
    assert_eq!(outcome, error_port(NULL_DOCUMENT));
    assert_eq!(logs, [&capped[..], &failed_log(NULL_DOCUMENT)].concat());
    let (outcome, _) = found(&store, json!({ "select": "null", "limit": -1 })).await;
    assert_eq!(outcome, error_port(NULL_DOCUMENT));
    // ... and after the keys of its query.
    let (outcome, logs) = found(&store, json!({ "query": "null", "limit": 20000 })).await;
    assert_eq!(outcome, error_port(NULL_DOCUMENT));
    assert_eq!(logs, failed_log(NULL_DOCUMENT));
    let (outcome, logs) = run_label(
        &store,
        "update-many",
        json!({ "data": { "name": "z" }, "query": "null", "limit": 20000 }),
    )
    .await;
    assert_eq!(outcome, error_port(NULL_DOCUMENT));
    assert_eq!(logs, failed_log(NULL_DOCUMENT));
    let (outcome, logs) = run_label(
        &store,
        "delete-many",
        json!({ "query": {}, "limit": 20000, "skip": -1 }),
    )
    .await;
    let reason = "positiveNumber cannot be less than 0";
    assert_eq!(outcome, error_port(reason));
    assert_eq!(logs, [&capped[..], &failed_log(reason)].concat());
}

#[tokio::test]
async fn update_many_and_delete_many_act_on_the_page_of_records() -> Result<(), WorkflowError> {
    let store = twelve_labels();
    let (outcome, logs) = run_label(
        &store,
        "update-many",
        json!({ "data": { "name": "z" }, "query": {}, "limit": "2", "skip": 1 }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 2 })));
    assert_eq!(logs, ["Updated 2 Label(s)."]);
    let (outcome, logs) = run_label(
        &store,
        "update-many",
        json!({ "data": { "description": "d" }, "query": {} }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 10 })));
    assert_eq!(logs, ["Updated 10 Label(s)."]);
    let names: Vec<Value> = rows(&store)
        .await?
        .into_iter()
        .map(|row| row["name"].clone())
        .collect();
    assert_eq!(
        names[..4],
        [json!("label 1"), json!("z"), json!("z"), json!("label 4")]
    );
    let (outcome, logs) = run_label(
        &store,
        "update-many",
        json!({ "data": { "name": "all" }, "query": {}, "limit": 99999 }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-updated": 12 })));
    assert_eq!(
        logs,
        [
            "Limit cannot be 99999",
            "Setting the limit to 10000",
            "Updated 12 Label(s)."
        ]
    );

    let (outcome, logs) = run_label(
        &store,
        "delete-many",
        json!({ "query": {}, "limit": 2, "skip": 1 }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-deleted": 2 })));
    assert_eq!(logs, ["Deleted 2 Label(s)."]);
    let ids: Vec<Value> = rows(&store)
        .await?
        .into_iter()
        .map(|row| row["_id"].clone())
        .collect();
    assert_eq!(ids[..2], [json!(uid(1)), json!(uid(4))]);
    let (outcome, logs) = run_label(
        &store,
        "delete-many",
        json!({ "query": {}, "limit": 10001 }),
    )
    .await;
    assert_eq!(outcome, success(json!({ "items-deleted": 10 })));
    assert_eq!(
        logs,
        [
            "Limit cannot be 10001",
            "Setting the limit to 10000",
            "Deleted 10 Label(s)."
        ]
    );
    assert!(rows(&store).await?.is_empty());
    Ok(())
}

// ------------------------------------------------------------------
// Triggers
// ------------------------------------------------------------------

const TRIGGERS: [&str; 3] = ["on-create", "on-update", "on-delete"];

#[tokio::test]
async fn a_trigger_passes_on_the_record_the_event_carried() {
    let store = labels();
    for (args, values) in [
        (json!({}), json!({ "model": {} })),
        // Columns only, and what the event says of it besides.
        (
            json!({ "data": {
                "_id": uid(1),
                "name": "a",
                "foo": 1,
                "miscData": { "updatedFields": { "name": "a" }, "heardOnlyWhereWatched": true }
            } }),
            json!({
                "model": { "_id": uid(1), "name": "a" },
                "updatedFields": { "name": "a" },
                "heardOnlyWhereWatched": true
            }),
        ),
        (
            json!({ "data": { "_id": uid(1), "miscData": { "model": "x", "list": [1] } } }),
            json!({ "model": "x", "list": [1] }),
        ),
        // A run that a release before queued: the names of what a check had changed (#17554).
        (
            json!({ "data": {
                "_id": uid(1),
                "miscData": { "updatedFields": ["currentMonitorStatusId"] }
            } }),
            json!({ "model": { "_id": uid(1) }, "updatedFields": ["currentMonitorStatusId"] }),
        ),
        (
            json!({ "data": { "_id": uid(1), "miscData": "ab" } }),
            json!({ "model": { "_id": uid(1) }, "0": "a", "1": "b" }),
        ),
        // The ID the run was asked about is the record's.
        (
            json!({ "data": { "_id": uid(1), "name": "a" }, "_id": uid(2) }),
            json!({ "model": { "_id": uid(2), "name": "a" } }),
        ),
        (
            json!({ "data": { "name": "a" }, "_id": "" }),
            json!({ "model": { "name": "a" } }),
        ),
        (
            json!({ "data": { "_id": 5, "name": "a" } }),
            json!({ "model": { "_id": 5, "name": "a" } }),
        ),
        (json!({ "data": "not a record" }), json!({ "model": {} })),
        // No fields to pass on: nothing is read again.
        (
            json!({ "data": { "_id": uid(2), "name": "kept" }, "select": {} }),
            json!({ "model": { "_id": uid(2), "name": "kept" } }),
        ),
        (
            json!({ "data": { "_id": uid(2), "name": "kept" }, "select": 5 }),
            json!({ "model": { "_id": uid(2), "name": "kept" } }),
        ),
        (
            json!({ "data": { "name": "kept" }, "select": { "name": true } }),
            json!({ "model": { "name": "kept" } }),
        ),
    ] {
        for trigger in TRIGGERS {
            let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
            assert_eq!(outcome, success(values.clone()), "{trigger} {args}");
            assert!(logs.is_empty());
        }
    }
}

#[tokio::test]
async fn a_trigger_writes_a_list_of_related_records_as_records() {
    let store = InMemoryBaseModelStore::default();
    let (outcome, _) = run_on(
        &store,
        "Incident",
        "on-create",
        json!({ "data": {
            "_id": uid(30),
            "labels": [{ "id": uid(50), "foo": 1 }, { "_id": uid(51), "name": "l", "foo": 1 }],
            "createdByUser": { "id": uid(41), "zzz": 1 }
        } }),
    )
    .await;
    assert_eq!(
        outcome,
        success(json!({ "model": {
            "_id": uid(30),
            "labels": [{}, { "_id": uid(51), "name": "l" }],
            "createdByUser": { "id": uid(41), "zzz": 1 }
        } }))
    );
}

#[tokio::test]
async fn a_trigger_reads_the_fields_to_pass_on_again() {
    let store = labels();
    for (args, model) in [
        (
            json!({ "data": { "_id": uid(1), "name": "payload" }, "select": { "description": true } }),
            json!({ "_id": uid(1), "description": "label 1" }),
        ),
        // "true" and "false" written as text are true and false.
        (
            json!({ "data": { "_id": uid(1) }, "select": { "name": "true", "description": "false" } }),
            json!({ "_id": uid(1), "name": "a" }),
        ),
        (
            json!({ "data": { "_id": uid(2) }, "select": "{\"description\":true}" }),
            json!({ "_id": uid(2), "description": "label 2" }),
        ),
        (
            json!({ "_id": uid(6), "select": { "id": true, "name": true } }),
            json!({ "_id": uid(6), "name": "c" }),
        ),
        (
            json!({ "_id": uid(6), "select": "5" }),
            json!({ "_id": uid(6) }),
        ),
        (
            json!({ "_id": uid(6), "select": "null" }),
            json!({ "_id": uid(6) }),
        ),
    ] {
        for trigger in TRIGGERS {
            let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
            assert_eq!(
                outcome,
                success(json!({ "model": model })),
                "{trigger} {args}"
            );
            assert!(logs.is_empty());
        }
    }
}

#[tokio::test]
async fn a_trigger_refuses_a_private_record() {
    let store = labels();
    let refusal = workflow_private_record_refusal("Label");
    assert!(refusal.starts_with("This label was not found"));
    for args in [
        json!({ "data": { "_id": uid(5), "name": "a" } }),
        json!({ "data": { "_id": uid(1) }, "_id": uid(5), "select": { "name": true } }),
    ] {
        for trigger in TRIGGERS {
            let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
            assert_eq!(outcome, json!({ "private": refusal }), "{trigger} {args}");
            assert_eq!(logs, std::slice::from_ref(&refusal));
        }
    }
    // Only an ID that is a UUID is looked up.
    store.seed_record("Label", PROJECT, "not-a-uuid", Map::new(), true);
    let (outcome, logs) = run_label(
        &store,
        "on-create",
        json!({ "data": { "_id": "not-a-uuid", "name": "a" } }),
    )
    .await;
    assert_eq!(
        outcome,
        success(json!({ "model": { "_id": "not-a-uuid", "name": "a" } }))
    );
    assert!(logs.is_empty());

    let incidents = InMemoryBaseModelStore::default();
    let secret = object(json!({ "title": "secret", "isPrivate": true }));
    incidents.seed_record("Incident", PROJECT, &uid(31), secret, false);
    let refusal = workflow_private_record_refusal("Incident");
    let (outcome, logs) = run_on(
        &incidents,
        "Incident",
        "on-update",
        json!({ "_id": uid(31) }),
    )
    .await;
    assert_eq!(outcome, json!({ "private": refusal }));
    assert_eq!(logs, [refusal]);
}

#[tokio::test]
async fn a_trigger_stops_the_run_when_it_cannot_read_the_record_again() {
    let store = labels();
    let missing = format!("Model not found with id {}", uid(99));
    let (outcome, logs) = run_label(
        &store,
        "on-update",
        json!({ "data": { "_id": uid(99) }, "select": { "name": true } }),
    )
    .await;
    assert_eq!(outcome, stopped(&missing));
    assert_eq!(logs, [missing]);
    // Not found, on a table with private records, may be private.
    let refusal = workflow_private_record_refusal("Incident");
    let (outcome, logs) = run_on(
        &InMemoryBaseModelStore::default(),
        "Incident",
        "on-create",
        json!({ "data": { "_id": uid(99) }, "select": { "title": true } }),
    )
    .await;
    assert_eq!(outcome, stopped(&refusal));
    assert_eq!(logs, [refusal]);
    // Node throws these without saying them in the log first.
    let (outcome, logs) = run_label(
        &store,
        "on-create",
        json!({ "data": { "_id": uid(1) }, "select": "abc" }),
    )
    .await;
    assert_eq!(
        outcome,
        stopped("Fields to pass on could not be read as JSON: expected value at line 1 column 1")
    );
    assert!(logs.is_empty());
    let (outcome, logs) = run_label(
        &BrokenStore::default(),
        "on-delete",
        json!({ "_id": uid(1), "select": { "name": true } }),
    )
    .await;
    assert_eq!(outcome, stopped("the database is down"));
    assert!(logs.is_empty());
}

#[tokio::test]
async fn on_create_or_update_says_which_happened() {
    let store = labels();
    let long = format!("{} \n\t {}", "x".repeat(30), "y".repeat(30));
    for (what_happened, said) in [
        (None, Ok("created")),
        (Some(json!(null)), Ok("created")),
        (Some(json!("")), Ok("created")),
        (Some(json!("  ")), Ok("created")),
        (Some(json!("created")), Ok("created")),
        (Some(json!("CREATED")), Ok("created")),
        (Some(json!(" Updated ")), Ok("updated")),
        (Some(json!("\u{00a0}updated\u{00a0}")), Ok("updated")),
        (Some(json!("deleted")), Err("deleted")),
        (Some(json!(5)), Err("5")),
        (Some(json!(true)), Err("true")),
        (Some(json!({})), Err("{}")),
        (Some(json!(["a"])), Err("[\"a\"]")),
        (
            Some(json!(long)),
            Err("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx yyyyyyyy…"),
        ),
    ] {
        let mut args =
            json!({ "data": { "_id": uid(1), "miscData": { "what-happened": "the event's" } } });
        if let Some(value) = what_happened.clone() {
            args["what-happened"] = value;
        }
        let (outcome, logs) = run_label(&store, "on-create-or-update", args).await;
        match said {
            Ok(said) => {
                let values = json!({ "model": { "_id": uid(1) }, "what-happened": said });
                assert_eq!(outcome, success(values), "{what_happened:?}");
                assert!(logs.is_empty());
            }
            Err(quoted) => {
                let refusal =
                    format!("What Happened must be \"created\" or \"updated\", not \"{quoted}\".");
                assert_eq!(outcome, stopped(&refusal), "{what_happened:?}");
                assert_eq!(logs, [refusal]);
            }
        }
    }
    let (outcome, _) = run_label(
        &store,
        "on-create-or-update",
        json!({ "_id": uid(2), "select": { "name": true }, "what-happened": "updated" }),
    )
    .await;
    assert_eq!(
        outcome,
        success(json!({ "model": { "_id": uid(2), "name": "b" }, "what-happened": "updated" }))
    );
}

#[test]
fn a_refusal_quotes_the_start_of_a_value_on_one_line() {
    for (value, quoted) in [
        (json!("short"), "short".to_string()),
        (json!("  padded\n"), "padded".to_string()),
        (json!("w".repeat(40)), "w".repeat(40)),
        (json!("é".repeat(41)), format!("{}…", "é".repeat(39))),
        (
            json!(format!("{}{}", "z".repeat(159), "  tail")),
            format!("{}…", "z".repeat(39)),
        ),
        (json!(1.5), "1.5".to_string()),
        (json!(null), "null".to_string()),
    ] {
        assert_eq!(quote(&value), quoted, "{value}");
    }
    // Only the first 160 UTF-16 units are read: an emoji is two.
    let emoji = "😀".repeat(100);
    assert_eq!(quote(&json!(emoji)), format!("{}…", "😀".repeat(39)));
    assert_eq!(
        quote(&json!(format!("{}😀", "a".repeat(159)))),
        format!("{}…", "a".repeat(39))
    );
}

#[test]
fn is_uuid_accepts_a_uuid_in_either_case() {
    assert!(is_uuid(&uid(1)));
    assert!(is_uuid("ABCDEF00-0000-0000-0000-00000000000a"));
    for id in [
        "",
        "not-a-uuid",
        "00000000-0000-0000-0000-00000000000",
        "00000000-0000-0000-0000-0000000000000",
        "00000000x0000-0000-0000-000000000000",
        "0000000g-0000-0000-0000-000000000000",
        "00000000-0000-0000-0000-00000000000é",
    ] {
        assert!(!is_uuid(id), "{id}");
    }
}

// ------------------------------------------------------------------
// The in-memory store
// ------------------------------------------------------------------

/// The labels' store, with a monitor beside them and a label that is
/// private by its own column.
fn mixed_store() -> InMemoryBaseModelStore {
    let store = labels();
    store.seed_record(
        "Monitor",
        PROJECT,
        &uid(7),
        object(json!({ "name": "a" })),
        false,
    );
    let private = object(json!({ "name": "a", "isPrivate": true }));
    store.seed_record("Label", PROJECT, &uid(8), private, false);
    store
}

fn ids(records: &[Value]) -> Vec<Value> {
    records.iter().map(|record| record["_id"].clone()).collect()
}

#[tokio::test]
async fn the_store_finds_a_project_s_records_that_are_not_private() -> Result<(), WorkflowError> {
    let store = mixed_store();
    let name_a = object(json!({ "name": "a" }));
    let found = store
        .find_many("Label", &principal(PROJECT), &name_a, None, 10)
        .await?;
    assert_eq!(found, [label(1, "a"), label(3, "a")]);
    assert_eq!(
        ids(&store
            .find_many("Label", &principal(PROJECT), &name_a, None, 1)
            .await?),
        [json!(uid(1))]
    );
    let by_alias = object(json!({ "id": uid(2) }));
    assert_eq!(
        ids(&store
            .find_many("Label", &principal(PROJECT), &by_alias, None, 10)
            .await?),
        [json!(uid(2))]
    );
    let nothing = object(json!({ "color": "red" }));
    assert!(store
        .find_many("Label", &principal(PROJECT), &nothing, None, 10)
        .await?
        .is_empty());
    assert_eq!(
        ids(&store
            .find_many("Monitor", &principal(PROJECT), &name_a, None, 10)
            .await?),
        [json!(uid(7))]
    );
    assert_eq!(
        ids(&store
            .find_many("Label", &principal(OTHER_PROJECT), &Map::new(), None, 10)
            .await?),
        [json!(uid(4))]
    );

    assert!(store.is_private_record("Label", &uid(5)).await);
    assert!(store.is_private_record("Label", &uid(8)).await);
    assert!(!store.is_private_record("Label", &uid(1)).await);
    assert!(!store.is_private_record("Monitor", &uid(5)).await);
    assert!(!store.is_private_record("Label", &uid(99)).await);
    Ok(())
}

#[tokio::test]
async fn the_store_creates_a_record_in_the_project_it_is_given() -> Result<(), WorkflowError> {
    let store = InMemoryBaseModelStore::default();
    let created = store
        .create_one(
            "Label",
            &principal(PROJECT),
            object(json!({ "name": "new", "projectId": OTHER_PROJECT })),
        )
        .await?;
    let id = created["_id"].as_str().unwrap_or_default().to_string();
    assert!(is_uuid(&id), "{id}");
    assert_eq!(
        created,
        json!({ "_id": id, "name": "new", "projectId": PROJECT })
    );
    let kept = store
        .create_one(
            "Label",
            &principal(PROJECT),
            object(json!({ "_id": uid(1), "isPrivate": true })),
        )
        .await?;
    assert_eq!(
        kept,
        json!({ "_id": uid(1), "isPrivate": true, "projectId": PROJECT })
    );
    assert!(store.is_private_record("Label", &uid(1)).await);

    // A private incident is refused, an open one is not.
    let refused = store
        .create_one(
            "Incident",
            &principal(PROJECT),
            object(json!({ "isPrivate": true })),
        )
        .await;
    assert_eq!(
        refused.map_err(|err| err.to_string()),
        Err(workflow_private_record_refusal("Incident"))
    );
    let open = store
        .create_one(
            "Incident",
            &principal(PROJECT),
            object(json!({ "_id": uid(2), "isPrivate": false })),
        )
        .await?;
    assert_eq!(open["isPrivate"], json!(false));
    assert_eq!(rows(&store).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_store_updates_a_project_s_records_but_not_their_id_or_project(
) -> Result<(), WorkflowError> {
    let store = mixed_store();
    let name_a = object(json!({ "name": "a" }));
    let data = object(json!({ "description": "new", "_id": uid(9), "projectId": OTHER_PROJECT }));
    let updated = store
        .update_many("Label", &principal(PROJECT), &name_a, &data, 0, 1)
        .await?;
    assert_eq!(updated, 1);
    let updated = store
        .update_many("Label", &principal(PROJECT), &name_a, &data, 0, 10)
        .await?;
    assert_eq!(updated, 2);
    let mut first = label(1, "a");
    first["description"] = json!("new");
    let mut third = label(3, "a");
    third["description"] = json!("new");
    // Neither the other project's label, the private ones nor the monitor.
    let mut other = label(4, "a");
    other["projectId"] = json!(OTHER_PROJECT);
    assert_eq!(
        rows(&store).await?,
        [first, label(2, "b"), third, label(6, "c"), other]
    );
    let monitors = store
        .find_many("Monitor", &principal(PROJECT), &Map::new(), None, 10)
        .await?;
    assert_eq!(
        monitors,
        [json!({ "_id": uid(7), "projectId": PROJECT, "name": "a" })]
    );
    Ok(())
}

#[tokio::test]
async fn the_store_deletes_a_project_s_records_that_are_not_private() -> Result<(), WorkflowError> {
    let store = mixed_store();
    let name_a = object(json!({ "name": "a" }));
    assert_eq!(
        store
            .delete_many("Label", &principal(PROJECT), &name_a, 0, 1)
            .await?,
        1
    );
    assert_eq!(
        store
            .delete_many("Label", &principal(PROJECT), &Map::new(), 0, 10)
            .await?,
        3
    );
    assert!(store
        .find_many("Label", &principal(PROJECT), &Map::new(), None, 10)
        .await?
        .is_empty());
    assert_eq!(
        store
            .delete_many("Label", &principal(PROJECT), &Map::new(), 0, 10)
            .await?,
        0
    );
    assert!(store.is_private_record("Label", &uid(5)).await);
    assert!(store.is_private_record("Label", &uid(8)).await);
    assert_eq!(rows(&store).await?.len(), 1);
    assert_eq!(
        store
            .find_many("Monitor", &principal(PROJECT), &Map::new(), None, 10)
            .await?
            .len(),
        1
    );
    Ok(())
}
