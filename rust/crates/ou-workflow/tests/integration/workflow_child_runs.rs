//! Run Workflow: which workflows a run may start, and the refusals, as
//! Node's `WorkflowRunAsAuthority.assertMayStart` gives them; the step run
//! by the engine, and the checks a queued child meets again when it starts.

use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, WorkflowDefinition,
    WorkflowEdge, WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowNode, WorkflowRunAs,
    WorkflowRunAsAuthority, WorkflowStatus, MAX_WORKFLOW_CALL_DEPTH,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const PARENT: &str = "11111111-1111-4111-8111-111111111111";
const CHILD: &str = "22222222-2222-4222-8222-222222222222";

fn role(name: Option<&str>, permissions: &[&str]) -> WorkflowRunAs {
    WorkflowRunAs::CustomRole {
        role_id: "role".to_string(),
        role_name: name.map(str::to_string),
        permissions: permissions
            .iter()
            .map(|p| p.to_string())
            .collect::<BTreeSet<_>>(),
    }
}

/// `None` when the parent may start the child, else the refusal.
fn refusal(
    caller: &WorkflowRunAs,
    target: &WorkflowRunAs,
    name: Option<&str>,
) -> Option<WorkflowError> {
    WorkflowRunAsAuthority::assert_may_start(caller, target, name).err()
}

#[test]
fn a_raised_child_is_started_only_by_a_parent_holding_its_permissions() {
    let owner = WorkflowRunAs::ProjectOwner;
    let default = WorkflowRunAs::Default;
    let reader = role(Some("Reader"), &["ReadIncident"]);
    let editor = role(Some("Editor"), &["ReadIncident", "EditIncident"]);
    let owner_role = role(Some("Owners"), &["ProjectOwner"]);
    // A member's own permissions are held by every raised parent.
    let member_only = role(
        Some("Member"),
        &["ProjectUser", "CurrentUser", "UnAuthorizedSsoUser"],
    );
    let cases = [
        (&default, &default),
        (&owner, &default),
        (&reader, &default),
        (&owner, &owner),
        (&owner, &editor),
        (&editor, &reader),
        (&reader, &reader),
        (&reader, &member_only),
        (&owner_role, &owner),
        (&owner_role, &editor),
    ];
    let allowed: Vec<Option<WorkflowError>> = cases
        .iter()
        .map(|(caller, target)| refusal(caller, target, Some("Child")))
        .collect();
    assert_eq!(allowed, vec![None; cases.len()]);

    let refused = [
        (&default, &owner),
        (&default, &reader),
        (&reader, &editor),
        (&reader, &owner),
        (&editor, &owner_role),
    ];
    let messages: Vec<bool> = refused
        .iter()
        .map(|(caller, target)| refusal(caller, target, Some("Child")).is_some())
        .collect();
    assert_eq!(messages, vec![true; refused.len()]);
}

#[test]
fn a_refusal_names_the_child_and_what_it_runs_as() {
    let reader = role(Some("Reader"), &["ReadIncident"]);
    let tail = "which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more.";
    let refused = |message: String| Some(WorkflowError::BadData(message));
    let messages = [
        refusal(
            &WorkflowRunAs::Default,
            &WorkflowRunAs::ProjectOwner,
            Some("Nightly"),
        ),
        refusal(&reader, &role(Some("Billing"), &["ManageBilling"]), None),
        refusal(&reader, &role(Some(""), &["ManageBilling"]), Some("")),
        refusal(&reader, &role(None, &["ManageBilling"]), Some("Sync")),
    ];
    assert_eq!(
        messages,
        [
            refused(format!("\"Nightly\" runs as Project Owner, {tail}")),
            refused(format!(
                "The workflow this step starts runs as the custom role \"Billing\", {tail}"
            )),
            refused(format!(
                "The workflow this step starts runs as a custom role, {tail}"
            )),
            refused(format!("\"Sync\" runs as a custom role, {tail}")),
        ]
    );
}

fn node(id: &str, component_id: &str, is_trigger: bool, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger,
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: None,
    }
}

fn workflow(id: &str, run_as: WorkflowRunAs, nodes: Vec<WorkflowNode>) -> WorkflowDefinition {
    let edges = nodes
        .windows(2)
        .map(|pair| WorkflowEdge {
            source_node_id: pair[0].id.clone(),
            source_port_id: if pair[0].is_trigger { "success" } else { "out" }.to_string(),
            target_node_id: pair[1].id.clone(),
        })
        .collect();
    WorkflowDefinition {
        id: id.to_string(),
        project_id: "project".to_string(),
        name: "Child".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: serde_json::Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as,
        graph: WorkflowGraph { nodes, edges },
    }
}

fn request(id: &str, chain: Vec<String>, caller: Option<WorkflowRunAs>) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: id.to_string(),
        workflow_log_id: None,
        data: json!({}).into(),
        is_test_run: false,
        is_dry_run: false,
        call_chain: chain,
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: None,
        caller_run_as: caller,
        timeout_ms: None,
        fail_on_unresolved_references: false,
    }
}

#[tokio::test]
async fn a_run_workflow_step_queues_the_child_and_the_child_runs(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    store.upsert_workflow(workflow(
        PARENT,
        WorkflowRunAs::Default,
        vec![
            node("t", "manual", true, json!({})),
            node(
                "run",
                "workflow-run",
                false,
                json!({ "workflowId": CHILD, "arguments": "{\"k\": 1}" }),
            ),
        ],
    ));
    store.upsert_workflow(workflow(
        CHILD,
        WorkflowRunAs::Default,
        vec![node("t", "manual", true, json!({}))],
    ));

    let parent = engine.execute(request(PARENT, Vec::new(), None)).await?;
    assert_eq!(parent.workflow_status, WorkflowStatus::Success);
    assert!(parent
        .logs
        .contains(&format!("Enqueuing child workflow {CHILD}")));
    assert!(parent
        .logs
        .contains(&format!("Child workflow {CHILD} enqueued successfully.")));
    let job = queue.pop_front().ok_or("the child was not queued")?;
    assert_eq!(job.request.call_chain, [PARENT]);
    assert_eq!(job.request.data, json!({ "k": 1 }));

    let child = engine.execute(job.request).await?;
    assert_eq!(child.workflow_status, WorkflowStatus::Success);
    Ok(())
}

#[tokio::test]
async fn a_queued_child_meets_the_rules_again_when_it_starts() -> Result<(), WorkflowError> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    store.upsert_workflow(workflow(
        CHILD,
        WorkflowRunAs::ProjectOwner,
        vec![node("t", "manual", true, json!({}))],
    ));
    let deep: Vec<String> = (0..MAX_WORKFLOW_CALL_DEPTH)
        .map(|i| format!("w{i}"))
        .collect();
    let refusals = [
        request(CHILD, vec![CHILD.to_string(), PARENT.to_string()], None),
        request(CHILD, deep, None),
        request(
            CHILD,
            vec![PARENT.to_string()],
            Some(WorkflowRunAs::Default),
        ),
    ];
    let mut messages = Vec::new();
    for refused in refusals {
        messages.push(
            engine
                .execute(refused)
                .await
                .map_err(|err| err.to_string())
                .err(),
        );
    }
    assert_eq!(
        messages,
        [
            Some(format!("Cyclic sub-workflow call detected for workflow '{CHILD}'.")),
            Some("Maximum sub-workflow call depth (10) exceeded.".to_string()),
            Some("\"Child\" runs as Project Owner, which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more.".to_string()),
        ]
    );

    let started = engine
        .execute(request(
            CHILD,
            vec![PARENT.to_string()],
            Some(WorkflowRunAs::ProjectOwner),
        ))
        .await?;
    assert_eq!(started.workflow_status, WorkflowStatus::Success);
    Ok(())
}
