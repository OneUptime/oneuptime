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
use crate::engine::{QueuedWorkflowJob, WorkflowQueue, WorkflowStore};
use crate::js;
use crate::types::{
    ExecuteWorkflowRequest, WorkflowError, WorkflowRunAs, WorkflowRunAsAuthority,
    MAX_WORKFLOW_CALL_DEPTH,
};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Runs a Run Workflow step.
pub(crate) async fn run_workflow_run(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> ComponentRunOutcome {
    start_child(args, ctx.workflow_id, ctx.child_invoker.as_ref(), ctx.logs).await
}

/// The step's outcome: nothing on `out` once the child is queued, else the
/// reason on `error`, logged as Node logs it.
async fn start_child(
    args: &Map<String, Value>,
    workflow_id: &str,
    invoker: &dyn ChildWorkflowInvoker,
    logs: &mut Vec<String>,
) -> ComponentRunOutcome {
    match queue_child(args, workflow_id, invoker, logs).await {
        Ok(()) => ComponentRunOutcome::ok("out", json!({})),
        Err(message) => {
            logs.push(format!("Failed to execute child workflow: {message}"));
            ComponentRunOutcome::ok("error", json!({ "error": message }))
        }
    }
}

async fn queue_child(
    args: &Map<String, Value>,
    workflow_id: &str,
    invoker: &dyn ChildWorkflowInvoker,
    logs: &mut Vec<String>,
) -> Result<(), String> {
    let child_id = match args.get("workflowId").filter(|value| js::is_truthy(value)) {
        None => return Err("Workflow ID is required.".to_string()),
        Some(Value::String(id)) if is_uuid(id) => id,
        Some(other) => {
            return Err(format!(
                "Workflow ID is not a valid ObjectID: {}",
                js::value_to_string(other)
            ))
        }
    };
    if child_id == workflow_id {
        return Err("A workflow cannot execute itself. Use a different workflow ID.".to_string());
    }

    let payload = match args.get("arguments").filter(|value| js::is_truthy(value)) {
        None => json!({}),
        Some(value @ (Value::Object(_) | Value::Array(_))) => value.clone(),
        Some(Value::String(text)) => serde_json::from_str(text)
            .map_err(|err| format!("Arguments must be valid JSON: {err}"))?,
        Some(_) => return Err("Arguments must be a JSON object or a JSON string.".to_string()),
    };

    logs.push(format!("Enqueuing child workflow {child_id}"));
    logs.push("Payload:".to_string());
    logs.push(js::json_stringify(&payload));
    invoker
        .invoke_child(child_id, payload)
        .await
        .map_err(|err| err.to_string())?;
    logs.push(format!("Child workflow {child_id} enqueued successfully."));
    Ok(())
}

/// `ObjectID.isValidUUID`: hex digits in groups of 8-4-4-4-12, any case.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Queues the workflow a Run Workflow step names, after checking the call
/// chain, the target and the Run As rules.
#[derive(Debug)]
pub(crate) struct EngineChildInvoker {
    /// The calling run's project.
    pub(crate) parent_project_id: String,
    /// What the calling run acts as.
    pub(crate) caller_run_as: WorkflowRunAs,
    /// The workflows that led to the calling run, the calling one last.
    pub(crate) call_chain: Vec<String>,
    pub(crate) store: Arc<dyn WorkflowStore>,
    pub(crate) queue: Arc<dyn WorkflowQueue>,
}

#[async_trait]
impl ChildWorkflowInvoker for EngineChildInvoker {
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        payload: Value,
    ) -> Result<(), WorkflowError> {
        if self.call_chain.contains(&target_workflow_id.to_string()) {
            return Err(WorkflowError::CyclicWorkflow(format!(
                "Cyclic sub-workflow call detected for '{target_workflow_id}'."
            )));
        }
        if self.call_chain.len() >= MAX_WORKFLOW_CALL_DEPTH {
            return Err(WorkflowError::BadData(format!(
                "Maximum workflow call depth ({MAX_WORKFLOW_CALL_DEPTH}) reached."
            )));
        }

        let target = self
            .store
            .get_workflow(target_workflow_id)
            .await?
            .ok_or_else(|| {
                WorkflowError::NotFound(format!("Child workflow '{target_workflow_id}' not found."))
            })?;

        if target.project_id != self.parent_project_id {
            return Err(WorkflowError::NotAuthorized(
                "Sub-workflows can only invoke workflows within the same project.".to_string(),
            ));
        }
        if target.is_archived {
            return Err(WorkflowError::BadData(
                "Cannot invoke an archived child workflow.".to_string(),
            ));
        }
        if !target.is_enabled {
            return Err(WorkflowError::BadData(
                "Cannot invoke a disabled child workflow.".to_string(),
            ));
        }

        WorkflowRunAsAuthority::assert_may_start(
            &self.caller_run_as,
            &target.run_as,
            Some(&target.name),
        )?;

        self.queue
            .enqueue(QueuedWorkflowJob {
                request: ExecuteWorkflowRequest {
                    workflow_id: target.id.clone(),
                    workflow_log_id: None,
                    data: payload,
                    is_test_run: false,
                    is_dry_run: false,
                    call_chain: self.call_chain.clone(),
                    run_only_component_id: None,
                    pinned_step_outputs: BTreeMap::new(),
                    resume_state: None,
                    started_by_user_id: None,
                    caller_run_as: Some(self.caller_run_as.clone()),
                    timeout_ms: None,
                },
                delay_ms: 0,
                idempotency_key: None,
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's step and run do with the same
    //! arguments.

    use super::*;
    use parking_lot::Mutex;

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
        async fn invoke_child(&self, id: &str, payload: Value) -> Result<(), WorkflowError> {
            self.calls.lock().push((id.to_string(), payload));
            self.refusal.clone().map_or(Ok(()), Err)
        }
    }

    async fn step(args: Value, invoker: &Invoker) -> (String, Value, Vec<String>) {
        let mut logs = Vec::new();
        let args = args.as_object().cloned().unwrap_or_default();
        let outcome = start_child(&args, PARENT, invoker, &mut logs).await;
        (outcome.execute_port, outcome.return_values, logs)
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

        let (_, _, logs) = step(
            json!({ "workflowId": CHILD, "arguments": { "k": "v" } }),
            &invoker,
        )
        .await;
        assert_eq!(
            logs,
            [
                format!("Enqueuing child workflow {CHILD}"),
                "Payload:".to_string(),
                "{\"k\":\"v\"}".to_string(),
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
}
