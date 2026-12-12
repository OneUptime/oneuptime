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

/// Tables Node offers no Create, Update or Delete step for, as OneUptime
/// alone writes them (`EnableWorkflowOn.writeSteps: false`): the schema IR
/// does not carry that setting.
const TABLES_WITHOUT_WRITE_STEPS: &[&str] = &["IncomingCallLog"];

/// The steps and triggers Node's `BaseModelComponent.getComponents` offers
/// for a table: the Find steps where workflows read it, the Create, Update
/// and Delete steps and triggers where they write it, and On Create or
/// Update where they both create and update it. A Many step is titled with
/// the plural name ("Find Many Labels"). The arguments listed as JSON are
/// those Node types JSON, Query or Select, which a run fills in as JSON.
pub fn base_model_descriptors_for_table(table: &PgTableDescriptor) -> Vec<ComponentDescriptor> {
    if !(table.workflow_create
        || table.workflow_read
        || table.workflow_update
        || table.workflow_delete)
    {
        return Vec::new();
    }

    let model_id = pascal_case_to_dashes(table.table_name);
    let writes = !TABLES_WITHOUT_WRITE_STEPS.contains(&table.table_name);
    let mut out = Vec::new();

    let mut mk = |suffix: &str,
                  title_prefix: &str,
                  category: ComponentCategory,
                  is_trigger: bool,
                  dry_run: bool,
                  json_args: &[&str]| {
        let name = if suffix.ends_with("-many") {
            table.plural_name
        } else {
            table.singular_name
        };
        out.push(ComponentDescriptor {
            id: format!("{model_id}-{suffix}"),
            title: format!("{title_prefix} {name}"),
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
    }
    if table.workflow_create && writes {
        mk(
            "create-one",
            "Create One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["json"],
        );
        // Its JSON Array is a list of JSON, which Node does not fill in as JSON.
        mk(
            "create-many",
            "Create Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &[],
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
    }
    if table.workflow_update && writes {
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
        // On Delete has no settings in Node.
        mk(
            "on-delete",
            "On Delete",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &[],
        );
    }
    if table.workflow_delete && writes {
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

#[cfg(test)]
mod tests {
    //! Expected values are what Node's steps and triggers do with the same
    //! arguments, run against a database holding the same records.

    use super::*;
    use ou_schema_ir::pg_tables;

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
}
