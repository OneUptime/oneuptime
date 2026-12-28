//! Run Workflow: the step (`ExecuteWorkflow` in `Components/Workflow.ts`)
//! and the checks a run makes before it queues the workflow the step names
//! (`executeWorkflow` in `RunWorkflow.ts`).
//!
//! Where this differs from Node, on purpose:
//! - Arguments text that is not JSON is refused with the JSON reader's own
//!   reason after "Arguments must be valid JSON: ", not V8's.
//! - A Workflow ID that is not text is refused as not an ID. Node turns a
//!   list holding one ID into that ID with `String()` and then loses it in
//!   `ObjectID`, which takes only text.

use crate::components::{ChildWorkflowInvoker, ComponentRunContext, ComponentRunOutcome};
use crate::engine::{enqueue_workflow_run, WorkflowQueue, WorkflowStore};
use crate::js;
use crate::run_as;
use crate::step_log::StepLog;
use crate::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError, WorkflowRunAs,
    MAX_WORKFLOW_CALL_DEPTH,
};
use async_trait::async_trait;
use ou_config::js_json::{self, JsObject, JsValue};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Runs a Run Workflow step.
pub(crate) async fn run_workflow_run(
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
) -> ComponentRunOutcome {
    start_child(args, ctx.workflow_id, ctx.child_invoker.as_ref(), ctx.logs).await
}

/// The step's outcome: nothing on `out` once the child is queued, else the
/// reason on `error`, logged as Node logs it.
async fn start_child(
    args: &JsObject,
    workflow_id: &str,
    invoker: &dyn ChildWorkflowInvoker,
    logs: &mut StepLog,
) -> ComponentRunOutcome {
    match queue_child(args, workflow_id, invoker, logs).await {
        Ok(()) => ComponentRunOutcome::ok("out", JsObject::new()),
        Err(message) => {
            logs.push(format!("Failed to execute child workflow: {message}"));
            ComponentRunOutcome::ok("error", JsObject::from([("error", message.into())]))
        }
    }
}

async fn queue_child(
    args: &JsObject,
    workflow_id: &str,
    invoker: &dyn ChildWorkflowInvoker,
    logs: &mut StepLog,
) -> Result<(), String> {
    let child_id = match args.get("workflowId").filter(js::is_truthy) {
        None => return Err("Workflow ID is required.".to_string()),
        Some(JsValue::String(id)) if is_uuid(id) => id,
        Some(other) => {
            return Err(format!(
                "Workflow ID is not a valid ObjectID: {}",
                js::value_to_string(other)
            ))
        }
    };
    if child_id.eq_ignore_ascii_case(workflow_id) {
        return Err("A workflow cannot execute itself. Use a different workflow ID.".to_string());
    }

    let payload = match args.get("arguments").filter(js::is_truthy) {
        None => JsObject::new().into(),
        Some(value @ (JsValue::Object(_) | JsValue::Array(_))) => value.clone(),
        Some(JsValue::String(text)) => crate::json_tolerant::parse_tolerant(text)
            .map_err(|err| format!("Arguments must be valid JSON: {err}"))?,
        Some(_) => return Err("Arguments must be a JSON object or a JSON string.".to_string()),
    };

    logs.push(format!("Enqueuing child workflow {child_id}"));
    logs.push("Payload:".to_string());
    logs.push(js_json::stringify(&payload));
    invoker
        .invoke_child(child_id, payload)
        .await
        .map_err(|err| err.to_string())?;
    logs.push(format!("Child workflow {child_id} enqueued successfully."));
    Ok(())
}

/// `ObjectID.isValidUUID`: hex digits in groups of 8-4-4-4-12, any case.
pub(crate) fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether a run of `workflow` may start with the call chain and caller
/// `req` gives it.
///
/// A run a Run Workflow step queued was checked when it was queued
/// ([`EngineChildInvoker`], as Node's `executeWorkflow`). Node checks
/// nothing more when the child starts; it is checked again here, so a job
/// queued some other way, or a workflow raised in the meantime, cannot get
/// past the cycle, depth and Run As rules.
pub(crate) fn assert_run_may_start(
    req: &ExecuteWorkflowRequest,
    workflow: &WorkflowDefinition,
) -> Result<(), WorkflowError> {
    if req
        .call_chain
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&workflow.id))
    {
        return Err(WorkflowError::CyclicWorkflow(format!(
            "Cyclic sub-workflow call detected for workflow '{}'.",
            workflow.id
        )));
    }
    if req.call_chain.len() >= MAX_WORKFLOW_CALL_DEPTH {
        return Err(WorkflowError::BadData(format!(
            "Maximum sub-workflow call depth ({MAX_WORKFLOW_CALL_DEPTH}) exceeded."
        )));
    }
    match &req.caller_run_as {
        Some(caller) => run_as::assert_may_start(
            &workflow.project_id,
            caller,
            &workflow.run_as,
            Some(&workflow.name),
        ),
        None => Ok(()),
    }
}

/// Queues the workflow a Run Workflow step names, after the checks Node's
/// run makes (`executeWorkflow`).
#[derive(Debug)]
pub(crate) struct EngineChildInvoker {
    /// The calling run's project.
    pub(crate) parent_project_id: String,
    /// What the calling run acts as, as its grant was resolved.
    pub(crate) caller_run_as: WorkflowRunAs,
    /// The workflows that led to the calling run, the calling one last.
    pub(crate) call_chain: Vec<String>,
    /// The record-trigger workflow chain carried into the child run (#21709).
    pub(crate) record_trigger_chain: Vec<String>,
    pub(crate) store: Arc<dyn WorkflowStore>,
    pub(crate) queue: Arc<dyn WorkflowQueue>,
}

#[async_trait]
impl ChildWorkflowInvoker for EngineChildInvoker {
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        payload: JsValue,
    ) -> Result<(), WorkflowError> {
        let chain = self.call_chain.join(" -> ");
        if self
            .call_chain
            .iter()
            .any(|id| id.eq_ignore_ascii_case(target_workflow_id))
        {
            return Err(WorkflowError::CyclicWorkflow(format!(
                "Workflow cycle detected: {chain} -> {target_workflow_id}. Refusing to enqueue to prevent infinite recursion."
            )));
        }
        if self.call_chain.len() >= MAX_WORKFLOW_CALL_DEPTH {
            return Err(WorkflowError::BadData(format!(
                "Workflow call depth exceeded (max {MAX_WORKFLOW_CALL_DEPTH}). Chain: {chain}"
            )));
        }

        let Some(target) = self.store.get_workflow(target_workflow_id).await? else {
            return Err(WorkflowError::NotFound(format!(
                "Target workflow not found: {target_workflow_id}"
            )));
        };
        if target.project_id != self.parent_project_id {
            return Err(WorkflowError::BadData(
                "Target workflow does not belong to this project.".to_string(),
            ));
        }
        // `getChildWorkflowArchivedMessage` and
        // `getChildWorkflowTurnedOffMessage`: archived first, as turning an
        // archived workflow on would not make it run.
        let name = js::js_trim(&target.name);
        let named = if name.is_empty() {
            target_workflow_id.to_string()
        } else {
            format!("\"{name}\"")
        };
        if target.is_archived {
            return Err(WorkflowError::BadData(format!(
                "The workflow {named} is archived, so this step could not start it. Unarchive it to run it again."
            )));
        }
        if !target.is_enabled {
            return Err(WorkflowError::BadData(format!(
                "The workflow {named} is turned off, so this step could not start it. Turn it on with the Enabled switch at the top of its Builder."
            )));
        }
        run_as::assert_may_start(
            &self.parent_project_id,
            &self.caller_run_as,
            &target.run_as,
            Some(&target.name),
        )?;

        enqueue_workflow_run(
            self.store.as_ref(),
            self.queue.as_ref(),
            ExecuteWorkflowRequest {
                workflow_id: target.id.clone(),
                workflow_log_id: None,
                data: payload,
                is_test_run: false,
                is_dry_run: false,
                call_chain: self.call_chain.clone(),
                record_trigger_chain: self.record_trigger_chain.clone(),
                run_only_component_id: None,
                pinned_step_outputs: BTreeMap::new(),
                resume_state: None,
                started_by_user_id: None,
                caller_run_as: Some(self.caller_run_as.clone()),
                timeout_ms: None,
                fail_on_unresolved_references: false,
            },
            None,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's step and run do with the same
    //! arguments.

    use super::*;
    use crate::engine::{InMemoryWorkflowQueue, InMemoryWorkflowStore};
    use crate::types::{WorkflowDefinition, WorkflowGraph};
    use parking_lot::Mutex;
    use serde_json::{json, Map, Value};

    const PARENT: &str = "11111111-1111-4111-8111-111111111111";
    const CHILD: &str = "22222222-2222-4222-8222-222222222222";

    /// Takes every child it is asked for, or refuses with `refusal`.
    #[derive(Debug, Default)]
    struct Invoker {
        refusal: Option<WorkflowError>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    #[async_trait]
    impl ChildWorkflowInvoker for Invoker {
        async fn invoke_child(&self, id: &str, payload: JsValue) -> Result<(), WorkflowError> {
            self.calls.lock().push((id.to_string(), payload.into()));
            self.refusal.clone().map_or(Ok(()), Err)
        }
    }

    async fn step(args: Value, invoker: &Invoker) -> (String, Value, Vec<String>) {
        let mut logs = StepLog::default();
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        let outcome = start_child(&args.into(), PARENT, invoker, &mut logs).await;
        (
            outcome.execute_port,
            outcome.return_values.into(),
            logs.to_vec(),
        )
    }

    #[tokio::test]
    async fn the_child_is_queued_with_its_arguments() {
        let invoker = Invoker::default();
        let payloads = [
            json!({ "workflowId": CHILD }),
            json!({ "workflowId": CHILD, "arguments": { "k": "v" } }),
            json!({ "workflowId": CHILD, "arguments": "{\"k\": [1, 2]}" }),
            json!({ "workflowId": CHILD, "arguments": "[1]" }),
            json!({ "workflowId": CHILD, "arguments": "" }),
            json!({ "workflowId": CHILD, "arguments": false }),
            json!({ "workflowId": CHILD.to_uppercase(), "arguments": ["a"] }),
        ];
        let mut ports = Vec::new();
        for args in payloads {
            let (port, values, _) = step(args, &invoker).await;
            ports.push((port, values));
        }
        assert_eq!(ports, vec![("out".to_string(), json!({})); 7]);
        let calls = invoker.calls.lock().clone();
        assert_eq!(
            calls,
            [
                (CHILD.to_string(), json!({})),
                (CHILD.to_string(), json!({ "k": "v" })),
                (CHILD.to_string(), json!({ "k": [1, 2] })),
                (CHILD.to_string(), json!([1])),
                (CHILD.to_string(), json!({})),
                (CHILD.to_string(), json!({})),
                (CHILD.to_uppercase(), json!(["a"])),
            ]
        );

        let as_written = r#"{"type":"fired","id":"evt_1"}"#;
        let args = json!({ "workflowId": CHILD, "arguments": as_written });
        let (_, _, logs) = step(args, &invoker).await;
        assert_eq!(
            logs,
            [
                format!("Enqueuing child workflow {CHILD}"),
                "Payload:".to_string(),
                as_written.to_string(),
                format!("Child workflow {CHILD} enqueued successfully."),
            ]
        );
    }

    #[tokio::test]
    async fn arguments_that_cannot_be_read_go_to_the_error_port() {
        let invoker = Invoker::default();
        let refused = [
            (json!({}), "Workflow ID is required."),
            (json!({ "workflowId": "" }), "Workflow ID is required."),
            (json!({ "workflowId": 0 }), "Workflow ID is required."),
            (json!({ "workflow-id": CHILD }), "Workflow ID is required."),
            (
                json!({ "workflowId": "abc" }),
                "Workflow ID is not a valid ObjectID: abc",
            ),
            (
                json!({ "workflowId": format!(" {CHILD}") }),
                &format!("Workflow ID is not a valid ObjectID:  {CHILD}"),
            ),
            (
                json!({ "workflowId": 5 }),
                "Workflow ID is not a valid ObjectID: 5",
            ),
            (
                json!({ "workflowId": { "id": CHILD } }),
                "Workflow ID is not a valid ObjectID: [object Object]",
            ),
            (
                json!({ "workflowId": "22222222-2222-4222-8222-22222222222g" }),
                "Workflow ID is not a valid ObjectID: 22222222-2222-4222-8222-22222222222g",
            ),
            (
                json!({ "workflowId": "2222222-22222-4222-8222-222222222222" }),
                "Workflow ID is not a valid ObjectID: 2222222-22222-4222-8222-222222222222",
            ),
            (
                json!({ "workflowId": PARENT }),
                "A workflow cannot execute itself. Use a different workflow ID.",
            ),
            (
                json!({ "workflowId": CHILD, "arguments": 5 }),
                "Arguments must be a JSON object or a JSON string.",
            ),
            (
                json!({ "workflowId": CHILD, "arguments": true }),
                "Arguments must be a JSON object or a JSON string.",
            ),
        ];
        let mut outcomes = Vec::new();
        for (args, _) in &refused {
            let (port, values, logs) = step(args.clone(), &invoker).await;
            outcomes.push((port, values, logs));
        }
        let expected: Vec<(String, Value, Vec<String>)> = refused
            .iter()
            .map(|(_, message)| {
                (
                    "error".to_string(),
                    json!({ "error": message }),
                    vec![format!("Failed to execute child workflow: {message}")],
                )
            })
            .collect();
        assert_eq!(outcomes, expected);
        assert!(invoker.calls.lock().is_empty());

        // Text that is not JSON is refused with the reader's reason.
        let (port, values, _) =
            step(json!({ "workflowId": CHILD, "arguments": "{" }), &invoker).await;
        let error = values["error"].as_str().unwrap_or_default();
        assert_eq!(port, "error");
        assert!(error.starts_with("Arguments must be valid JSON: "));
        assert!(error.len() > "Arguments must be valid JSON: ".len());
    }

    #[tokio::test]
    async fn a_refusal_from_the_run_goes_to_the_error_port() {
        let invoker = Invoker {
            refusal: Some(WorkflowError::BadData(
                "Target workflow does not belong to this project.".to_string(),
            )),
            ..Invoker::default()
        };
        let (port, values, logs) = step(json!({ "workflowId": CHILD }), &invoker).await;
        assert_eq!(port, "error");
        assert_eq!(
            values,
            json!({ "error": "Target workflow does not belong to this project." })
        );
        assert_eq!(
            logs,
            [
                format!("Enqueuing child workflow {CHILD}"),
                "Payload:".to_string(),
                "{}".to_string(),
                "Failed to execute child workflow: Target workflow does not belong to this project."
                    .to_string(),
            ]
        );
    }

    fn workflow(id: &str, project: &str, name: &str, run_as: WorkflowRunAs) -> WorkflowDefinition {
        WorkflowDefinition {
            id: id.to_string(),
            project_id: project.to_string(),
            name: name.to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: None,
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as,
            graph: WorkflowGraph {
                nodes: Vec::new(),
                edges: Vec::new(),
            },
        }
    }

    #[tokio::test]
    async fn the_run_queues_a_child_only_after_nodes_checks() -> Result<(), WorkflowError> {
        let store = Arc::new(InMemoryWorkflowStore::default());
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        store.upsert_workflow(workflow("ok", "project", "Child", WorkflowRunAs::Default));
        store.upsert_workflow(workflow(
            "elsewhere",
            "other",
            "Child",
            WorkflowRunAs::Default,
        ));
        let mut archived = workflow("archived", "project", " Old ", WorkflowRunAs::Default);
        archived.is_archived = true;
        archived.is_enabled = false;
        store.upsert_workflow(archived);
        let mut off = workflow("off", "project", "", WorkflowRunAs::Default);
        off.is_enabled = false;
        store.upsert_workflow(off);
        store.upsert_workflow(workflow(
            "owner",
            "project",
            "Owner",
            WorkflowRunAs::ProjectOwner,
        ));
        let invoker = |chain: &[&str]| EngineChildInvoker {
            parent_project_id: "project".to_string(),
            caller_run_as: WorkflowRunAs::CustomRole {
                role_id: "r".to_string(),
                role_name: None,
                permissions: Vec::new(),
            },
            call_chain: chain.iter().map(|id| id.to_string()).collect(),
            store: Arc::clone(&store) as Arc<dyn WorkflowStore>,
            queue: Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
            record_trigger_chain: Vec::new(),
        };

        let deep: Vec<String> = (0..MAX_WORKFLOW_CALL_DEPTH)
            .map(|i| format!("w{i}"))
            .collect();
        let deep: Vec<&str> = deep.iter().map(String::as_str).collect();
        let refusals = [
            (invoker(&["a", "parent"]), "a"),
            (invoker(&deep), "ok"),
            (invoker(&["parent"]), "missing"),
            (invoker(&["parent"]), "elsewhere"),
            (invoker(&["parent"]), "archived"),
            (invoker(&["parent"]), "off"),
            (invoker(&["parent"]), "owner"),
        ];
        let mut messages = Vec::new();
        for (invoker, child) in &refusals {
            messages.push(
                invoker
                    .invoke_child(child, json!({}).into())
                    .await
                    .map_err(|err| err.to_string()),
            );
        }
        assert_eq!(
            messages,
            [
                Err("Workflow cycle detected: a -> parent -> a. Refusing to enqueue to prevent infinite recursion.".to_string()),
                Err("Workflow call depth exceeded (max 10). Chain: w0 -> w1 -> w2 -> w3 -> w4 -> w5 -> w6 -> w7 -> w8 -> w9".to_string()),
                Err("Target workflow not found: missing".to_string()),
                Err("Target workflow does not belong to this project.".to_string()),
                Err("The workflow \"Old\" is archived, so this step could not start it. Unarchive it to run it again.".to_string()),
                Err("The workflow off is turned off, so this step could not start it. Turn it on with the Enabled switch at the top of its Builder.".to_string()),
                Err("\"Owner\" runs as Project Owner, which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more.".to_string()),
            ]
        );
        assert!(queue.queued_jobs().is_empty());

        invoker(&["parent"])
            .invoke_child("ok", json!({ "k": 1 }).into())
            .await?;
        let jobs = queue.queued_jobs();
        let queued: Vec<(String, Value, Vec<String>, bool, u64)> = jobs
            .iter()
            .map(|job| {
                (
                    job.request.workflow_id.clone(),
                    job.request.data.clone().into(),
                    job.request.call_chain.clone(),
                    job.request.is_test_run,
                    job.delay_ms,
                )
            })
            .collect();
        assert_eq!(
            queued,
            [(
                "ok".to_string(),
                json!({ "k": 1 }),
                vec!["parent".to_string()],
                false,
                0
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn self_execution_and_cycles_are_refused_regardless_of_uuid_case(
    ) -> Result<(), WorkflowError> {
        let hex_parent = "aaaa1111-bbbb-4ccc-8ddd-eeee2222ffff";
        let hex_parent_upper = hex_parent.to_uppercase();
        let hex_parent_mixed = "AaAa1111-bBbB-4CcC-8dDd-EeEe2222fFfF";
        let hex_child = "1111aaaa-2222-4bbb-8ccc-3333dddd4444";
        let hex_child_upper = hex_child.to_uppercase();

        // 1. queue_child refuses uppercase and mixed-case self-execution
        //    in both directions, without calling the invoker.
        let step_invoker = Invoker::default();
        for (current_id, requested_id) in [
            (hex_parent, hex_parent_upper.as_str()),
            (hex_parent, hex_parent_mixed),
            (hex_parent_upper.as_str(), hex_parent),
        ] {
            let mut logs = StepLog::default();
            let args: Map<String, Value> = json!({ "workflowId": requested_id })
                .as_object()
                .cloned()
                .unwrap_or_default();
            let outcome = start_child(&args.into(), current_id, &step_invoker, &mut logs).await;
            assert_eq!(outcome.execute_port, "error");
            assert_eq!(
                Value::from(outcome.return_values),
                json!({
                    "error": "A workflow cannot execute itself. Use a different workflow ID."
                })
            );
        }
        assert!(step_invoker.calls.lock().is_empty());

        // An uppercase UUID of a different workflow still passes queue_child.
        let mut logs = StepLog::default();
        let args: Map<String, Value> = json!({ "workflowId": hex_child_upper })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let outcome = start_child(&args.into(), hex_parent, &step_invoker, &mut logs).await;
        assert_eq!(outcome.execute_port, "out");
        assert_eq!(step_invoker.calls.lock().len(), 1);

        // 2. EngineChildInvoker::invoke_child refuses cycles regardless of UUID letter case.
        let store = Arc::new(InMemoryWorkflowStore::default());
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        store.upsert_workflow(workflow(
            hex_parent,
            "project",
            "Parent",
            WorkflowRunAs::Default,
        ));
        store.upsert_workflow(workflow(
            &hex_parent_upper,
            "project",
            "Parent Upper",
            WorkflowRunAs::Default,
        ));
        let make_invoker = |chain: Vec<String>| EngineChildInvoker {
            parent_project_id: "project".to_string(),
            caller_run_as: WorkflowRunAs::Default,
            call_chain: chain,
            store: Arc::clone(&store) as Arc<dyn WorkflowStore>,
            queue: Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
            record_trigger_chain: Vec::new(),
        };

        for (chain, target) in [
            (
                vec![hex_parent.to_string(), hex_child.to_string()],
                hex_parent_upper.as_str(),
            ),
            (
                vec![hex_parent.to_string(), hex_child.to_string()],
                hex_parent_mixed,
            ),
            (
                vec![hex_parent_upper.clone(), hex_child.to_string()],
                hex_parent,
            ),
        ] {
            let err = make_invoker(chain)
                .invoke_child(target, json!({}).into())
                .await;
            assert!(
                matches!(err, Err(WorkflowError::CyclicWorkflow(_))),
                "expected CyclicWorkflow for target {target}, got {err:?}"
            );
        }
        assert!(queue.queued_jobs().is_empty());

        // 3. assert_run_may_start refuses cycles regardless of UUID letter case.
        let make_req = |workflow_id: &str, call_chain: Vec<String>| ExecuteWorkflowRequest {
            workflow_id: workflow_id.to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain,
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        };
        let parent_def = workflow(hex_parent, "project", "Parent", WorkflowRunAs::Default);
        let upper_def = workflow(
            &hex_parent_upper,
            "project",
            "Parent",
            WorkflowRunAs::Default,
        );
        for (req, def) in [
            (
                make_req(hex_parent, vec![hex_parent_upper.clone()]),
                &parent_def,
            ),
            (
                make_req(hex_parent, vec![hex_parent_mixed.to_string()]),
                &parent_def,
            ),
            (
                make_req(&hex_parent_upper, vec![hex_parent.to_string()]),
                &upper_def,
            ),
        ] {
            let err = assert_run_may_start(&req, def);
            assert!(
                matches!(err, Err(WorkflowError::CyclicWorkflow(_))),
                "expected CyclicWorkflow from assert_run_may_start, got {err:?}"
            );
        }
        assert!(
            assert_run_may_start(&make_req(hex_parent, vec![hex_child_upper]), &parent_def).is_ok()
        );
        Ok(())
    }
}
