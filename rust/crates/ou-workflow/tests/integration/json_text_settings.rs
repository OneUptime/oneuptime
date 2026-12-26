//! Settings that are saved as text and that their step reads as JSON itself: the headers of a
//! request, the records of a Create Many step, the items of a loop, the cases of a Switch and the
//! like (#19189).

use std::error::Error;
use std::future::IntoFuture;

use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workflow::WorkflowStatus;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::workflow_engine_suite::{edge, engine_with, node, request, workflow};

const TITLE: &str = r#"Disk "db-1" is full: C:\temp"#;

/// The title a request has in its headers.
async fn title_sent(headers: HeaderMap) -> Json<Value> {
    let title = headers.get("x-title").and_then(|title| title.to_str().ok());
    Json(json!({ "title": title }))
}

#[tokio::test]
async fn a_value_with_quotes_stays_one_value_in_settings_their_step_reads_as_json(
) -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/title", listener.local_addr()?);
    let app = Router::new().route("/title", get(title_sent));
    tokio::spawn(axum::serve(listener, app).into_future());

    let title = "{{local.components.about.returnValues.json.title}}";
    let list = format!(r#"["{title}", "other"]"#);
    let record = format!(r#"{{ "title": "{title}" }}"#);
    let case = format!(r#"{{ "id": "full", "comparison": "==", "value": "{title}" }}"#);
    let nodes = vec![
        node("start", "manual", json!({})),
        node(
            "about",
            "merge-json",
            json!({ "json1": { "title": TITLE }, "json2": {} }),
        ),
        node(
            "items",
            "for-each",
            json!({ "items": list, "operation": "map-template", "template": "{{this}}", "delimiter": "|" }),
        ),
        node(
            "join",
            "transform-data",
            json!({ "input": list, "operation": "join", "join-delimiter": "|" }),
        ),
        node("read", "text-to-json", json!({ "text": record })),
        node(
            "pick",
            "switch",
            json!({ "value": title, "cases": format!("[{case}]") }),
        ),
        node(
            "create",
            "incident-create-many",
            json!({ "json-array": format!("[{record}]") }),
        ),
        node(
            "send",
            "api-get",
            json!({ "url": url, "request-headers": format!(r#"{{ "X-Title": "{title}" }}"#) }),
        ),
    ];
    let edges = vec![
        edge("start", "success", "about"),
        edge("about", "success", "items"),
        edge("items", "success", "join"),
        edge("join", "success", "read"),
        edge("read", "success", "pick"),
        edge("pick", "full", "create"),
        edge("create", "success", "send"),
    ];
    let (mut engine, _) = engine_with(vec![workflow("wf", nodes, edges)]);
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };

    let run = engine.execute(request("wf")).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    let returned = |step: &str, value: &str| {
        let mut steps = run.step_trace.iter();
        let step = steps.find(|entry| entry.node_id == step);
        let value = step.and_then(|entry| entry.return_values.get(value));
        value.cloned().map(Value::from)
    };
    let joined = json!(format!("{TITLE}|other"));
    assert_eq!(returned("items", "joined"), Some(joined.clone()));
    assert_eq!(returned("join", "result"), Some(joined));
    assert_eq!(returned("read", "json"), Some(json!({ "title": TITLE })));
    let created = returned("create", "models").unwrap_or_default();
    assert_eq!(created[0]["title"], TITLE);
    assert_eq!(
        returned("send", "response-body"),
        Some(json!({ "title": TITLE }))
    );
    Ok(())
}
