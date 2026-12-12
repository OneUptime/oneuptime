//! The database record steps and triggers, run against a
//! [`BaseModelStore`]: Find, Create, Update and Delete One or Many, and On
//! Create, On Update, On Delete and On Create or Update, as the schema IR
//! offers them for each table.

use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};

use crate::components::{
    pascal_case_to_dashes, workflow_private_record_refusal, BaseModelStore, ComponentCategory,
    ComponentDescriptor, ComponentRunOutcome,
};
use crate::types::WorkflowError;

/// Generates dynamic BaseModel triggers and CRUD actions for a single `ou-schema-ir` table.
pub fn base_model_descriptors_for_table(table: &PgTableDescriptor) -> Vec<ComponentDescriptor> {
    if !(table.workflow_create
        || table.workflow_read
        || table.workflow_update
        || table.workflow_delete)
    {
        return Vec::new();
    }

    let model_id = pascal_case_to_dashes(table.table_name);
    let mut out = Vec::new();

    let mut mk = |suffix: &str,
                  title_prefix: &str,
                  category: ComponentCategory,
                  is_trigger: bool,
                  dry_run: bool,
                  json_args: &[&str]| {
        out.push(ComponentDescriptor {
            id: format!("{model_id}-{suffix}"),
            title: format!("{title_prefix} {}", table.singular_name),
            category,
            is_trigger,
            is_dry_run_executable: dry_run,
            out_ports: if is_trigger {
                vec!["success".to_string()]
            } else {
                vec!["success".to_string(), "error".to_string()]
            },
            json_argument_ids: json_args.iter().map(|s| (*s).to_string()).collect(),
            sensitive_argument_ids: Vec::new(),
            sensitive_return_value_ids: Vec::new(),
            table_name: Some(table.table_name.to_string()),
        });
    };

    if table.workflow_create {
        mk(
            "on-create",
            "On Create",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select"],
        );
        mk(
            "create-one",
            "Create One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["data"],
        );
        mk(
            "create-many",
            "Create Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["data"],
        );
    }
    if table.workflow_read {
        mk(
            "find-one",
            "Find One",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
        mk(
            "find-many",
            "Find Many",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
    }
    if table.workflow_update {
        mk(
            "on-update",
            "On Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
        mk(
            "update-one",
            "Update One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
        mk(
            "update-many",
            "Update Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
    }
    if table.workflow_create && table.workflow_update {
        mk(
            "on-create-or-update",
            "On Create or Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
    }
    if table.workflow_delete {
        mk(
            "on-delete",
            "On Delete",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select"],
        );
        mk(
            "delete-one",
            "Delete One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
        mk(
            "delete-many",
            "Delete Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
    }
    out
}

/// Runs the database step or trigger `component_id` of `table_name` in the
/// project `project_id`.
pub(crate) async fn run_base_model_component(
    component_id: &str,
    table_name: &str,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    project_id: &str,
    logs: &mut Vec<String>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    if component_id.ends_with("-on-create")
        || component_id.ends_with("-on-update")
        || component_id.ends_with("-on-create-or-update")
        || component_id.ends_with("-on-delete")
    {
        let mut data = args
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(id_val) = args.get("_id") {
            data.insert("_id".to_string(), id_val.clone());
        }
        if let Some(record_id) = data.get("_id").and_then(Value::as_str) {
            if store.is_private_record(table_name, record_id).await {
                let msg = workflow_private_record_refusal(table_name);
                logs.push(msg.clone());
                return Err(WorkflowError::PrivateRecordRefused(msg));
            }
        }
        let mut rv = Map::new();
        rv.insert("model".to_string(), Value::Object(data));
        if let Some(wh) = args.get("what-happened") {
            rv.insert("what-happened".to_string(), wh.clone());
        }
        return Ok(ComponentRunOutcome::ok("success", Value::Object(rv)));
    }

    let query = extract_json_map(args.get("query"));
    let data = extract_json_map(args.get("data"));

    if component_id.ends_with("-create-one") {
        return match store.create_one(table_name, project_id, data).await {
            Ok(rec) => Ok(ComponentRunOutcome::ok("success", json!({ "model": rec }))),
            Err(e) => Ok(ComponentRunOutcome::ok(
                "error",
                json!({ "error": e.to_string() }),
            )),
        };
    }
    if component_id.ends_with("-create-many") {
        let items = args
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut created = Vec::new();
        for item in items {
            if let Value::Object(m) = item {
                match store.create_one(table_name, project_id, m).await {
                    Ok(rec) => created.push(rec),
                    Err(e) => {
                        return Ok(ComponentRunOutcome::ok(
                            "error",
                            json!({ "error": e.to_string() }),
                        ));
                    }
                }
            }
        }
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": created }),
        ));
    }
    if component_id.ends_with("-find-one") {
        let found = store.find_many(table_name, project_id, &query, 1).await?;
        let model = found.into_iter().next().unwrap_or(Value::Null);
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "model": model }),
        ));
    }
    if component_id.ends_with("-find-many") {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| l as usize)
            .unwrap_or(100)
            .min(1_000);
        let found = store
            .find_many(table_name, project_id, &query, limit)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": found }),
        ));
    }
    if component_id.ends_with("-update-one") {
        let updated = store
            .update_many(table_name, project_id, &query, &data, 1)
            .await?;
        let model = updated.into_iter().next().unwrap_or(Value::Null);
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "model": model }),
        ));
    }
    if component_id.ends_with("-update-many") {
        let updated = store
            .update_many(table_name, project_id, &query, &data, 1_000)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": updated }),
        ));
    }
    if component_id.ends_with("-delete-one") {
        let count = store.delete_many(table_name, project_id, &query, 1).await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "deletedCount": count }),
        ));
    }
    if component_id.ends_with("-delete-many") {
        let count = store
            .delete_many(table_name, project_id, &query, 1_000)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "deletedCount": count }),
        ));
    }

    Err(WorkflowError::BadData(format!(
        "Unsupported BaseModel component action: {component_id}"
    )))
}

fn extract_json_map(val: Option<&Value>) -> Map<String, Value> {
    match val {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Map<String, Value>>(s).unwrap_or_default(),
        _ => Map::new(),
    }
}
