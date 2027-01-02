//! What a run writes down about its steps: the lines of its log, and the trace behind the Steps
//! view.

use std::error::Error;
use std::sync::Arc;

use chrono::{NaiveDateTime, TimeDelta, Utc};
use ou_config::js_json;
use ou_workflow::{
    serialize_step_trace, RecordingIntegrationBackend, WorkflowLogRecord, WorkflowRunAs,
    WorkflowStatus,
};
use serde_json::{json, Value};

use crate::workflow_engine_suite::{
    edge, engine_with, node, request, said, text_variable, workflow, wrote,
};

type TestResult = Result<(), Box<dyn Error>>;

/// When each line of a run's log was written.
fn times(log: &WorkflowLogRecord) -> Result<Vec<NaiveDateTime>, Box<dyn Error>> {
    let lines = log.logs.lines();
    lines
        .map(|line| {
            let time = line.split_once(" UTC: ").map(|(time, _)| time);
            let time = time.ok_or_else(|| format!("no time: {line}"))?;
            Ok(NaiveDateTime::parse_from_str(time, "%b %d, %Y, %H:%M:%S")?)
        })
        .collect()
}

/// The steps of a run's trace as its row holds them, without their times.
fn traced(log: &WorkflowLogRecord) -> Vec<Value> {
    let mut row = serialize_step_trace(log);
    let mut steps = match row["steps"].take() {
        Value::Array(steps) => steps,
        _ => Vec::new(),
    };
    for step in steps.iter_mut().filter_map(Value::as_object_mut) {
        for time in ["startedAt", "completedAt", "durationInMs"] {
            step.remove(time);
        }
    }
    steps
}

#[tokio::test]
async fn the_log_says_what_each_step_was_given_did_and_returned() -> TestResult {
    let version = "{{local.components.start.returnValues.value.version}}";
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("start", "manual", json!({})),
            node(
                "check",
                "if-else",
                json!({ "input-2": "1.2", "input-1": version, "operator": "==" }),
            ),
            node(
                "say",
                "log",
                json!({ "value": format!("Rolled out {version} with {{{{local.variables.token}}}}") }),
            ),
        ],
        vec![
            edge("start", "success", "check"),
            edge("check", "yes", "say"),
        ],
    )]);
    let mut token = text_variable("token", Some("wf"), "tk-314159");
    token.is_secret = true;
    store.upsert_variable(token);
    let mut run = request("wf");
    run.data = js_json::parse(r#"{"value":{"version":"1.2","by":"Ann"}}"#).ok_or("no JSON")?;

    let before = Utc::now().naive_utc() - TimeDelta::seconds(1);
    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success);
    assert_eq!(
        said(&log),
        [
            "Executing Component: start",
            "Component Args:",
            r#"{"value":{"version":"1.2","by":"Ann"}}"#,
            "Component Logs: start",
            "Completed Execution Component: start",
            "Data Returned",
            r#"{"value":{"version":"1.2","by":"Ann"}}"#,
            "Executing Port: Execute",
            "Executing Component: check",
            "Component Args:",
            r#"{"input-1":"1.2","operator":"==","input-2":"1.2"}"#,
            "Component Logs: check",
            "Completed Execution Component: check",
            "Data Returned",
            "{}",
            "Executing Port: Yes",
            "Executing Component: say",
            "Component Args:",
            r#"{"value":"Rolled out 1.2 with [REDACTED]"}"#,
            "Component Logs: say",
            "Value: ",
            "Rolled out 1.2 with [REDACTED]",
            "Completed Execution Component: say",
            "Data Returned",
            "{}",
            "Executing Port: Out",
        ]
    );
    let times = times(&log)?;
    assert!(times.is_sorted());
    assert!(times
        .iter()
        .all(|time| (before..=Utc::now().naive_utc()).contains(time)));
    Ok(())
}

// It has line breaks, which JSON writes as `\n`.
#[tokio::test]
async fn a_private_key_is_hidden_where_a_run_writes_json() -> TestResult {
    const CHILD: &str = "6ba7b810-9dad-41d1-80b4-00c04fd430c8";
    let about = json!({ "key": "{{local.variables.key}}", "title": "Renew" });
    let text = "{{local.components.text.returnValues.text}}";
    let (engine, store) = engine_with(vec![
        workflow(
            "wf",
            vec![
                node("start", "manual", json!({})),
                node("text", "json-to-text", json!({ "json": about })),
                node("say", "log", json!({ "value": about })),
                node(
                    "hand-on",
                    "workflow-run",
                    json!({ "workflowId": CHILD, "arguments": about }),
                ),
                node("again", "log", json!({ "value": { "text": text } })),
            ],
            vec![
                edge("start", "success", "text"),
                edge("text", "success", "say"),
                edge("say", "out", "hand-on"),
                edge("hand-on", "out", "again"),
            ],
        ),
        workflow(CHILD, vec![node("start", "manual", json!({}))], vec![]),
    ]);
    let key = "-----BEGIN KEY-----\nMIIBmadeup\n-----END KEY-----\n";
    let mut key = text_variable("key", Some("wf"), key);
    key.is_secret = true;
    store.upsert_variable(key);

    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    let hidden = r#"{"key":"[REDACTED]","title":"Renew"}"#;
    assert_eq!(wrote(&log, "say"), ["Value: ", hidden]);
    assert_eq!(
        wrote(&log, "hand-on")[1..3],
        ["Payload:", hidden],
        "{}",
        log.logs
    );
    assert_eq!(
        wrote(&log, "again"),
        [
            "Value: ",
            r#"{"text":"{\"key\":\"[REDACTED]\",\"title\":\"Renew\"}"}"#
        ]
    );
    let trace = serialize_step_trace(&log);
    assert_eq!(trace["steps"][1]["returnValues"]["text"], hidden);
    let written = format!("{}{trace}", log.logs);
    assert!(!written.contains("madeup"), "{written}");
    Ok(())
}

// A setting in JSON takes a secret that is JSON in itself as that JSON: no text then holds it whole,
// and a later step can take a part of it. A secret that no step has hides none of its words.
#[tokio::test]
async fn a_secret_that_is_json_in_itself_is_hidden_as_the_value_it_is() -> TestResult {
    let about = r#"{"title": "Renew production", "count": 2, "pin": {{local.variables.pin}}, "as": [{{local.variables.account}}]}"#;
    let text = "{{local.components.text.returnValues.text}}";
    let who = "{{local.components.read.returnValues.json.as}} {{local.components.read.returnValues.json.as[0].password}}";
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("start", "manual", json!({})),
            node("text", "json-to-text", json!({ "json": about })),
            node("read", "text-to-json", json!({ "text": text })),
            node("say", "log", json!({ "value": who })),
        ],
        vec![
            edge("start", "success", "text"),
            edge("text", "success", "read"),
            edge("read", "success", "say"),
        ],
    )]);
    let account = r#"{ "user": "svc", "password": "correct-horse", "port": 5432 }"#;
    let unused = r#"{ "stage": "production" }"#;
    for (name, secret) in [("pin", "4711"), ("account", account), ("unused", unused)] {
        let mut secret = text_variable(name, Some("wf"), secret);
        secret.is_secret = true;
        store.upsert_variable(secret);
    }

    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    let shown = json!({
        "title": "Renew production", "count": 2, "pin": "[REDACTED]", "as": ["[REDACTED]"]
    });
    let steps = traced(&log);
    assert_eq!(steps[1]["argumentValues"], json!({ "json": shown }));
    assert_eq!(
        steps[1]["returnValues"]["text"],
        r#"{"title":"Renew production","count":2,"pin":[REDACTED],"as":[[REDACTED]]}"#
    );
    assert_eq!(steps[2]["returnValues"], json!({ "json": shown }));
    let said = [
        "[",
        "  {",
        r#"    "user": "svc","#,
        r#"    "password": "[REDACTED]","#,
        r#"    "port": 5432"#,
        "  }",
        "] [REDACTED]",
    ];
    assert_eq!(steps[3]["argumentValues"]["value"], said.join("\n"));
    let written = format!("{}{}", log.logs, serialize_step_trace(&log));
    for secret in ["4711", "correct-horse"] {
        assert!(!written.contains(secret), "{written}");
    }
    Ok(())
}

#[tokio::test]
async fn the_trace_says_by_which_output_each_step_left_and_why() -> TestResult {
    let severity = "{{local.components.start.returnValues.value}}";
    let gone = "{{local.components.gone.returnValues.id}}";
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("start", "manual", json!({})),
            node(
                "check",
                "if-else",
                json!({ "input-1": severity, "operator": "==", "input-2": "low" }),
            ),
            node(
                "pick",
                "switch",
                json!({
                    "value": severity,
                    "cases": [
                        { "id": "a", "comparison": "==", "value": "low" },
                        { "id": "b", "comparison": "starts with", "value": "hi" }
                    ]
                }),
            ),
            node(
                "create",
                "label-create-one",
                json!({ "json": { "_id": gone } }),
            ),
            node("read", "text-to-json", json!({ "text": "not JSON" })),
            node("say", "log", json!({ "value": "over" })),
        ],
        vec![
            edge("start", "success", "check"),
            edge("check", "yes", "say"),
            edge("check", "no", "pick"),
            edge("pick", "a", "say"),
            edge("pick", "b", "create"),
            edge("create", "error", "read"),
            edge("read", "error", "say"),
        ],
    )]);
    let mut run = request("wf");
    run.data = json!({ "value": "high" }).into();

    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    let unresolved = format!("{gone} in \"JSON Object\" did not resolve to anything and was left as literal text. Check the step id and the return value name.");
    assert_eq!(
        traced(&log),
        [
            json!({
                "componentId": "start",
                "metadataId": "manual",
                "title": "Manual",
                "status": "Success",
                "argumentNames": [],
                "argumentValues": { "value": "high" },
                "returnValueNames": [{ "id": "value", "name": "JSON" }],
                "returnValues": { "value": "high" },
                "executedPort": "success",
                "executedPortTitle": "Execute",
                "executedPortDescription":
                    "Connect the steps to run when the workflow is started.",
                "nextSteps": [{ "componentId": "check", "title": "If / Else" }]
            }),
            json!({
                "componentId": "check",
                "metadataId": "if-else",
                "title": "If / Else",
                "status": "Success",
                "argumentNames": [
                    { "id": "input-1", "name": "Value to check" },
                    { "id": "operator", "name": "Comparison" },
                    { "id": "input-2", "name": "Compare with" },
                    { "id": "input-1-type", "name": "Value to check type" },
                    { "id": "input-2-type", "name": "Compare with type" }
                ],
                "argumentTemplates": { "input-1": severity },
                "argumentValues": { "input-1": "high", "operator": "==", "input-2": "low" },
                "returnValueNames": [],
                "returnValues": {},
                "executedPort": "no",
                "executedPortTitle": "No",
                "executedPortDescription": "Runs next when the condition is not met.",
                "nextSteps": [{ "componentId": "pick", "title": "Switch / Case" }]
            }),
            json!({
                "componentId": "pick",
                "metadataId": "switch",
                "title": "Switch / Case",
                "status": "Success",
                "argumentNames": [
                    { "id": "value", "name": "Value to check" },
                    { "id": "cases", "name": "Cases" }
                ],
                "argumentTemplates": { "value": severity },
                "argumentValues": {
                    "value": "high",
                    "cases": [
                        { "id": "a", "comparison": "==", "value": "low" },
                        { "id": "b", "comparison": "starts with", "value": "hi" }
                    ]
                },
                "returnValueNames": [],
                "returnValues": {},
                "executedPort": "b",
                "executedPortTitle": "starts with hi",
                "executedPortTitleIsFromSettings": true,
                "executedPortDescription":
                    "Runs next when the value starts with “hi” and no case above it matches.",
                "executedPortReason":
                    "Case 2 matched: the value starts with “hi”. Case 1 did not.",
                "nextSteps": [{ "componentId": "create", "title": "Create One Label" }]
            }),
            json!({
                "componentId": "create",
                "metadataId": "label-create-one",
                "title": "Create One Label",
                "status": "Error",
                "argumentNames": [{ "id": "json", "name": "JSON Object" }],
                "argumentTemplates": { "json": { "_id": gone } },
                "argumentValues": { "json": { "_id": gone } },
                "warnings": [{
                    "message": unresolved,
                    "argumentId": "json",
                    "unresolvedReferences": [gone]
                }],
                "returnValueNames": [{ "id": "model", "name": "Label" }],
                "returnValues": {},
                "executedPort": "error",
                "executedPortTitle": "Error",
                "executedPortDescription":
                    "This is executed when there is an error creating data from the database",
                "executedPortReason": format!("Field \"_id\" on Label still holds the unresolved reference {gone}: nothing filled it in when this step ran. Check that the upstream step ran before this one and returned a valid ID."),
                "nextSteps": [{ "componentId": "read", "title": "Text to JSON" }]
            }),
            json!({
                "componentId": "read",
                "metadataId": "text-to-json",
                "title": "Text to JSON",
                "status": "Error",
                "argumentNames": [{ "id": "text", "name": "Text" }],
                "argumentValues": { "text": "not JSON" },
                "returnValueNames": [{ "id": "json", "name": "JSON" }],
                "returnValues": {},
                "executedPort": "error",
                "executedPortTitle": "Error",
                "executedPortDescription":
                    "This is executed when there is an error in conversion",
                "nextSteps": [{ "componentId": "say", "title": "Log" }]
            }),
            json!({
                "componentId": "say",
                "metadataId": "log",
                "title": "Log",
                "status": "Success",
                "argumentNames": [{ "id": "value", "name": "Value" }],
                "argumentValues": { "value": "over" },
                "returnValueNames": [],
                "returnValues": {},
                "executedPort": "out",
                "executedPortTitle": "Out",
                "executedPortDescription": "Connect to this port if you want other components to execute after the value has been logged.",
                "nextSteps": []
            }),
        ]
    );
    Ok(())
}

/// What somebody saved through the API reaches the step, but neither the log nor the trace shows
/// it: nobody knows whether it is a secret.
#[tokio::test]
async fn a_setting_that_a_step_does_not_have_reaches_it_and_is_shown_nowhere() -> TestResult {
    let (mut engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("start", "manual", json!({})),
            node(
                "send",
                "slack-send-message-to-channel",
                json!({
                    "x-note": "for {{local.components.start.returnValues.name}}",
                    "text": "Hello"
                }),
            ),
        ],
        vec![edge("start", "success", "send")],
    )]);
    let backend = Arc::new(RecordingIntegrationBackend::default());
    engine.integration_backend = Arc::clone(&backend) as _;
    let mut run = request("wf");
    run.data = json!({ "name": "Ann" }).into();

    let log = engine.execute(run).await?;
    let calls = backend.recorded_calls();
    let settings: Vec<&Value> = calls.iter().map(|(_, _, settings)| settings).collect();
    assert_eq!(settings, [&json!({ "text": "Hello", "x-note": "for Ann" })]);

    let shown = json!({ "text": "Hello", "x-note": "[REDACTED]" });
    let steps = traced(&log);
    assert_eq!(steps[1]["argumentValues"], shown);
    assert_eq!(steps[1].get("argumentTemplates"), None);
    assert!(said(&log).contains(&r#"{"text":"Hello","x-note":"[REDACTED]"}"#));
    assert!(!log.logs.contains("for Ann"), "{}", log.logs);
    Ok(())
}

#[tokio::test]
async fn a_run_with_more_than_its_projects_permissions_says_so_first() -> TestResult {
    let mut raised = workflow(
        "wf",
        vec![
            node("start", "manual", json!({})),
            node("say", "log", json!({ "value": "over" })),
        ],
        vec![edge("start", "success", "say")],
    );
    raised.run_as = WorkflowRunAs::ProjectOwner;
    let (engine, _) = engine_with(vec![raised]);

    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    assert_eq!(
        said(&log)[..2],
        [
            "Running as Project Owner, with the permissions a person gave this workflow.",
            "Executing Component: start",
        ]
    );
    Ok(())
}
