//! Loops in loops without end in a step's argument: followed as deep as one rendering expands
//! blocks, and past that left as they are written, not a step of the thread's stack for every
//! level the text holds.

use ou_config::js_json::JsObject;
use ou_testkit::{block_on_a_server_thread, on_a_server_thread};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, TemplateEngine,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowLogRecord,
    WorkflowNode, WorkflowRunAs, WorkflowStatus, MAX_EACH_BLOCKS_PER_EXPANSION,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPENING: &str = "{{#each orders}}";
const CLOSING: &str = "{{/each}}";

/// `inner` within `levels` loops over the orders.
fn in_loops(levels: usize, inner: &str) -> String {
    format!(
        "{}{inner}{}",
        OPENING.repeat(levels),
        CLOSING.repeat(levels)
    )
}

/// `template` rendered on a server's thread over a list of one order, which each loop inside the
/// first finds again.
fn rendered(template: String) -> std::io::Result<String> {
    on_a_server_thread(move || {
        let storage = JsObject::from([("orders", json!([{"id": 42}]).into())]);
        TemplateEngine::render_string(&storage, &template, false, None)
    })
}

#[test]
fn loops_are_followed_as_deep_as_one_rendering_expands_blocks() -> TestResult {
    let template = in_loops(MAX_EACH_BLOCKS_PER_EXPANSION, "order {{id}}");
    assert_eq!(rendered(template)?, "order 42");
    Ok(())
}

#[test]
fn loops_past_that_depth_stay_as_they_are_written() -> TestResult {
    let template = in_loops(MAX_EACH_BLOCKS_PER_EXPANSION + 2, "order {{id}}");
    assert_eq!(rendered(template)?, in_loops(2, "order 42"));
    Ok(())
}

#[test]
fn loops_in_loops_without_end_are_not_followed() -> TestResult {
    let levels = 20_000;
    let text = rendered(in_loops(levels, "order {{id}}"))?;
    assert_eq!(
        text,
        in_loops(levels - MAX_EACH_BLOCKS_PER_EXPANSION, "order 42")
    );
    Ok(())
}

/// A step of a workflow.
fn step(id: &str, component: &str, is_trigger: bool, arguments: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_owned(),
        component_id: component.to_owned(),
        is_trigger,
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        title: Some(id.to_owned()),
    }
}

/// A run in which one script hands `value` to the next, on a server's thread.
fn run_handing_on(value: &str) -> Result<WorkflowLogRecord, Box<dyn std::error::Error>> {
    let nodes = vec![
        step("start", "manual", true, json!({})),
        step(
            "make",
            "javascript",
            false,
            json!({ "code": format!("{value} return {{ made: value }};") }),
        ),
        step(
            "read",
            "javascript",
            false,
            json!({
                "arguments": { "made": "{{local.components.make.returnValues.returnValue}}" },
                "code": "return { read: typeof args.made };",
            }),
        ),
    ];
    let edges = [("start", "success", "make"), ("make", "success", "read")]
        .into_iter()
        .map(|(source, port, target)| WorkflowEdge {
            source_node_id: source.to_owned(),
            source_port_id: port.to_owned(),
            target_node_id: target.to_owned(),
        })
        .collect();
    let workflow = WorkflowDefinition {
        id: "nested".to_owned(),
        project_id: "project".to_owned(),
        name: "Nested".to_owned(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_owned()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph { nodes, edges },
    };
    let ran = block_on_a_server_thread(move || async move {
        let store = Arc::new(InMemoryWorkflowStore::default());
        store.upsert_workflow(workflow);
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        WorkflowEngine::in_memory(store as _, queue as _)
            .execute(ExecuteWorkflowRequest {
                workflow_id: "nested".to_owned(),
                workflow_log_id: None,
                data: json!({}).into(),
                is_test_run: false,
                is_dry_run: false,
                call_chain: vec![],
                run_only_component_id: None,
                pinned_step_outputs: BTreeMap::new(),
                resume_state: None,
                started_by_user_id: None,
                caller_run_as: None,
                timeout_ms: None,
                fail_on_unresolved_references: false,
                record_trigger_chain: Vec::new(),
            })
            .await
            .map_err(|error| error.to_string())
    })??;
    Ok(ran)
}

/// A script hands on a value of as many levels as it can make one of.
#[test]
fn a_scripts_value_nested_as_deep_as_one_can_be_goes_through_the_run() -> TestResult {
    for around in ["[value]", "{ value }"] {
        let ran = run_handing_on(&format!(
            "let value = 1; for (let level = 0; level < 990; level++) {{ value = {around}; }}"
        ))?;
        assert_eq!(ran.workflow_status, WorkflowStatus::Success, "{around}");
        let read = ran.step_trace.last().ok_or("no step ran")?;
        assert_eq!(
            read.return_values,
            json!({ "returnValue": { "read": "string" } }),
            "{around}: {:?}",
            read.error_message
        );
    }
    Ok(())
}
